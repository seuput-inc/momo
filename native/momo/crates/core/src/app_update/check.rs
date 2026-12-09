//! A background poll and all clicks during it share a check. Only the owner starts a
//! transfer, and no check can replace a transfer or an approved installation.
use super::*;
use crate::gh::Gh;
use crate::run::{Opts, Runner};
use crate::server::Scope;
use std::cmp::Ordering;

impl App {
    pub(super) fn join_check(&self) -> Outcome {
        if !self.checking.get() {
            return Outcome::ok(&self.status());
        }
        let (tx, rx) = oneshot::channel();
        self.waiters.borrow_mut().push(tx);
        Outcome::Later(Box::pin(async move {
            rx.await
                .map_err(|_| Fault::new("closed", "Update check ended with its owner"))
        }))
    }

    pub(super) fn check(self: &Rc<Self>, manual: bool) -> Outcome {
        let status = self.status();
        if self.checking.get() {
            if manual
                && status["state"] != "checking"
                && !self.held(&status)
                && status["state"] != "downloading"
                && status["state"] != "downloaded"
            {
                self.publish(json!({"state":"checking"}));
            }
            self.asked.set(self.asked.get() || manual);
            return self.join_check();
        }
        if self.local_busy.get()
            || status["state"] == "downloading"
            || (status["state"] == "downloaded" && !self.held(&status))
        {
            return Outcome::ok(&status);
        }
        self.checking.set(true);
        self.asked.set(manual);
        if (manual || self.opts.check_enabled) && !self.held(&status) {
            self.publish(json!({"state":"checking"}));
        }
        let app = self.clone();
        hub::spawn(async move {
            if let Err(e) = app.check_once().await
                && app.out.open()
                && !app.held(&app.status())
            {
                // A broken host bridge is a terminal failure too. A waiter must always settle.
                app.publish(
                    json!({"state":"error","message":e.message,"showInBanner":app.asked.get()}),
                );
            }
            if app.status()["state"] == "checking" {
                app.publish(json!({"state":"idle"}));
            }
            app.checking.set(false);
            let status = app.status();
            for waiter in app.waiters.borrow_mut().drain(..) {
                let _ = waiter.send(status.clone());
            }
        });
        self.join_check()
    }

    pub(super) async fn credential(&self) -> Result<(Option<String>, Option<&'static str>), Fault> {
        let usable = |s: &str| {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_owned())
        };
        if let Some(token) = ["GH_TOKEN", "GITHUB_TOKEN"]
            .into_iter()
            .find_map(|key| std::env::var(key).ok().and_then(|s| usable(&s)))
        {
            return Ok((Some(token), Some("env")));
        }
        let runner = self.out.ask_later("ghRunner", &Value::Null).await?;
        if let Ok(runner) = serde_json::from_value::<Runner>(runner) {
            let mut runner = runner.resolved().await;
            if let Some(token) = ["GH_TOKEN", "GITHUB_TOKEN"]
                .into_iter()
                .find_map(|key| runner.env.get(key).and_then(|s| usable(s)))
            {
                return Ok((Some(token), Some("env")));
            }
            runner.max_bytes = 1024 * 1024;
            runner.timeout_ms = 5000;
            let gh = Gh::new(Some(runner), Scope::detached()).await;
            let cwd = std::env::current_dir().unwrap_or_default();
            if let Ok(output) = gh
                .call(
                    &cwd.to_string_lossy(),
                    &["auth", "token", "--hostname", "github.com"],
                    Opts::default(),
                )
                .await
                && let Some(token) = usable(&output)
            {
                return Ok((Some(token), Some("gh")));
            }
        }
        let stored = self.out.ask_later("storedToken", &Value::Null).await?;
        let token = stored.as_str().and_then(usable);
        let source = token.as_ref().map(|_| "stored");
        Ok((token, source))
    }

    async fn access(&self, token: Option<&str>) -> Result<Value, Fault> {
        self.out.ask_later("access", &json!({"token":token})).await
    }

    pub(super) async fn auth(&self, method: &str, p: &Value) -> Result<Value, Fault> {
        if method == "authClear" {
            self.out.ask_later("clearToken", &Value::Null).await?;
        }
        if matches!(method, "authClear" | "authInfo") {
            let (_, source) = self.credential().await?;
            return self
                .out
                .ask_later("tokenInfo", &json!({"source":source}))
                .await;
        }
        let pasted = p["token"].as_str().map(str::trim).filter(|s| !s.is_empty());
        if method == "authSave" {
            let Some(token) = pasted else {
                return Ok(json!({"source":null,"access":"missing"}));
            };
            let access = self.access(Some(token)).await?;
            let source = if access == "ok" {
                self.out
                    .ask_later("saveToken", &json!({"token":token}))
                    .await?;
                Some("stored")
            } else {
                None
            };
            return Ok(json!({"source":source,"access":access}));
        }
        if let Some(token) = pasted {
            return Ok(json!({"source":null,"access":self.access(Some(token)).await?}));
        }
        let (token, source) = self.credential().await?;
        let mut access = self.access(token.as_deref()).await?;
        if source.is_none() && access == "denied" {
            access = "missing".into();
        }
        Ok(json!({"source":source,"access":access}))
    }

    async fn check_once(self: &Rc<Self>) -> Result<(), Fault> {
        let (configured, _) = self.credential().await?;
        let mut token = configured.clone();
        let mut rejected = false;
        let result = loop {
            let s = self.status();
            if self.local_busy.get() || s["local"] == true || s["installing"] == true {
                return Ok(());
            }
            let lookup = self
                .out
                .ask_later("lookup", &json!({"token":token}))
                .await?;
            if lookup["skipped"] == true {
                if self.status()["state"] == "checking" {
                    self.log(
                        "check",
                        &json!({"event":"error","kind":"no-result","manual":self.asked.get()}),
                    );
                    self.publish(if self.asked.get() {
                        json!({"state":"error","message":lookup["message"]})
                    } else {
                        json!({"state":"idle"})
                    });
                }
                return Ok(());
            }
            if lookup.get("error").is_some()
                && token.is_some()
                && self.access(token.as_deref()).await? == "invalid"
            {
                token = None;
                rejected = true;
                continue;
            }
            break lookup;
        };
        if self.local_busy.get()
            || self.status()["local"] == true
            || self.status()["installing"] == true
        {
            return Ok(());
        }
        if let Some(err) = result.get("error") {
            let mut s =
                json!({"state":"error","message":err["message"],"showInBanner":self.asked.get()});
            let detail = err["detail"].as_str().unwrap_or_default();
            let unsupported = &err["unsupported"];
            if unsupported["version"]
                .as_str()
                .is_some_and(|v| self.newer(v))
            {
                s = json!({"state":"not-available","version":self.opts.version,"unsupportedSystem":unsupported});
            } else {
                let mut access = self.access(token.as_deref()).await?;
                if access == "denied" && token.is_none() {
                    access = if rejected { "invalid" } else { "missing" }.into();
                }
                if matches!(access.as_str(), Some("invalid" | "denied" | "missing")) {
                    s = json!({"state":"auth-required","reason":access});
                } else if access == "ok" && err["code"] == "ERR_UPDATER_LATEST_VERSION_NOT_FOUND" {
                    s = json!({"state":"not-available","version":self.opts.version});
                } else if !detail.is_empty() && err["message"] != detail {
                    s["detail"] = detail.into();
                }
            }
            let held = self.held(&self.status());
            if held || s["state"] != "not-available" || !s["unsupportedSystem"].is_null() {
                let kind = if held {
                    "held".to_owned()
                } else if let Some(reason) = s["reason"].as_str() {
                    format!("auth-required:{reason}")
                } else {
                    err["code"].as_str().unwrap_or("check-failed").into()
                };
                let reason = self
                    .out
                    .ask_later(
                        "scrub",
                        &json!({"detail":detail,"secrets":[configured,token]}),
                    )
                    .await?;
                self.log(
                    "check",
                    &json!({"event":"error","kind":kind,"manual":self.asked.get(),"reason":reason}),
                );
            } else {
                self.log("check",&json!({"event":"no-update","current":self.opts.version,"manual":self.asked.get(),"note":"no release published"}));
            }
            if !held && self.status()["installing"] != true {
                self.publish(s);
            }
            return Ok(());
        }
        let info = &result["info"];
        let version = info["version"].as_str().unwrap_or_default();
        let current = self.status();
        if !self.newer(version) {
            self.log(
                "check",
                &json!({"event":"no-update","current":self.opts.version}),
            );
            if !self.held(&current) {
                self.publish(json!({"state":"not-available","version":self.opts.version}));
            }
            return Ok(());
        }
        self.log("check",&json!({"event":"found","version":version,"current":self.opts.version,"mode":self.opts.mode}));
        let held = self.held(&current) && current["version"] == version;
        if held && self.offer.borrow().is_some() {
            return Ok(());
        }
        self.token.replace(token);
        if held {
            self.offer.replace(Some(result.clone()));
            self.publish(state("downloaded", info));
        } else if let Some(error) = result.get("unsupportedArchitecture") {
            self.publish(json!({"state":"error","message":error}));
        } else {
            self.offer.replace(Some(result.clone()));
            self.publish(state("available", info));
            if self.opts.mode != "manual"
                && let Outcome::Later(future) = self.download(false)
            {
                hub::spawn(async move {
                    let _ = future.await;
                });
            }
        }
        Ok(())
    }

    fn newer(&self, v: &str) -> bool {
        crate::tailscale::compare_versions(v, &self.opts.version) == Some(Ordering::Greater)
    }

    pub(super) fn download(self: &Rc<Self>, manual: bool) -> Outcome {
        let s = self.status();
        if s["state"] != "available" {
            return Outcome::ok(&s);
        }
        let Some(offer) = self.offer.borrow().clone() else {
            return Outcome::ok(&s);
        };
        let info = &offer["info"];
        let mut downloading = state("downloading", info);
        downloading["percent"] = 0.into();
        self.publish(downloading);
        let mode = if self.opts.mode == "automatic" {
            "nsis"
        } else {
            &self.opts.mode
        };
        let start = clock::now_ms();
        let mut log = json!({"event":"started","version":info["version"],"mode":mode,"bytes":offer["installer"]["file"]["size"]});
        self.log("download", &log);
        let answer = self.out.ask_later(
            "transfer",
            &json!({"offer":offer,"token":*self.token.borrow(),"manual":manual}),
        );
        let app = self.clone();
        Outcome::Later(Box::pin(async move {
            let answer = match answer.await {
                Ok(answer) => answer,
                Err(e) => {
                    app.publish(json!({"state":"error","message":e.message,"showInBanner":manual}));
                    return Err(e);
                }
            };
            if let Some(failure) = answer.get("failure") {
                log.as_object_mut().unwrap().remove("bytes");
                log["event"] = "failed".into();
                log["reason"] = answer["reason"].clone();
                app.log("download", &log);
                app.publish(failure.clone());
            } else {
                app.publish(state("downloaded", &offer["info"]));
                log["event"] = "verified".into();
                log["ms"] = clock::now_ms().saturating_sub(start).into();
                app.log("download", &log);
            }
            Ok(app.status())
        }))
    }
}

fn state(name: &str, info: &Value) -> Value {
    let mut value = info.clone();
    value["state"] = name.into();
    value
}
