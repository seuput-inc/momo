//! A picked build and a release use the same install admission. The shell adapter supplies the verified files.
use super::*;

#[derive(Default)]
pub(super) struct LocalBuild {
    pub pick: Value,
    pub staged: Value,
    pub last: Value,
}

impl LocalBuild {
    pub(super) fn restore(v: Value) -> Self {
        Self {
            pick: v["pick"].clone(),
            staged: v["staged"].clone(),
            last: v["last"].clone(),
        }
    }
}

impl App {
    pub(super) fn save_local(&self) {
        let local = self.local.borrow();
        self.out.push(&json!({"k":"local","snapshot":{"pick":local.pick,"staged":local.staged,"last":local.last}}));
    }

    fn data_format(&self) -> u64 {
        let record = std::fs::read(self.opts.user_data.join("data-format.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["format"].as_u64());
        self.opts
            .own_format
            .unwrap_or(1)
            .max(record.unwrap_or_default())
    }

    pub(super) fn note_data_format(&self) {
        let n = self.data_format();
        if n >= (1 << 53) - 1 {
            return;
        }
        let bytes = json!({"version":self.opts.version,"format":n}).to_string();
        if let Err(e) = crate::disk::tree::write_atomic(
            &self.opts.user_data.join("data-format.json"),
            bytes.as_bytes(),
            0o600,
            0o700,
            &crate::server::Scope::detached(),
        ) {
            self.log(
                "swap",
                &json!({"event":"data-format-not-saved","reason":e.message}),
            );
        }
    }

    fn local_state(&self) -> Value {
        let s = self.local.borrow();
        if self.status()["local"] == true && !s.staged.is_null() {
            json!({"state":"staged","candidate":s.staged})
        } else if !s.pick.is_null() {
            json!({"state":"ready","candidate":s.pick})
        } else if !s.last.is_null() {
            json!({"state":"none","last":s.last})
        } else {
            json!({"state":"none"})
        }
    }

    fn refused(&self, reason: &str, detail: Option<&str>) -> Value {
        let mut verdict = json!({"state":"refused","reason":reason});
        let mut line = json!({"event":"local-refused","reason":reason});
        if let Some(detail) = detail {
            line["detail"] = detail.into();
            verdict["detail"] = detail.into();
        }
        self.log("download", &line);
        verdict
    }

    pub(super) async fn local_build(self: &Rc<Self>, request: Value) -> Result<Value, Fault> {
        if request["device"] == true {
            return Ok(self.refused(
                "unsupported",
                Some("a paired device cannot switch this computer's build"),
            ));
        }
        let action = request["action"].as_str().unwrap_or("");
        if action == "state" {
            return Ok(self.local_state());
        }
        let status = self.status();
        if self.local_busy.get()
            || status["installing"] == true
            || (action != "cancel" && status["state"] == "downloading")
        {
            return Ok(self.refused("busy", None));
        }
        // Set before the first await. Every path releases admission, including a broken host reply.
        self.local_busy.set(true);
        let answer = self.mutate_local(action, &request).await;
        self.local_busy.set(false);
        self.save_local();
        if action == "cancel" && status["local"] == true && self.status()["state"] == "idle" {
            self.check(false);
        }
        Ok(answer?.unwrap_or_else(|| self.local_state()))
    }

    async fn mutate_local(&self, action: &str, request: &Value) -> Result<Option<Value>, Fault> {
        let candidate = self.local.borrow().pick.clone();
        match action {
            "inspect" => {
                let reply = self
                    .out
                    .ask_later(
                        "inspectLocal",
                        &json!({"path":request["path"],"dataFormatSeen":self.data_format()}),
                    )
                    .await?;
                if reply["keptPick"] != true {
                    self.local.borrow_mut().pick = Value::Null;
                }
                if let Some(reason) = reply["reason"].as_str() {
                    return Ok(Some(self.refused(reason, reply["detail"].as_str())));
                }
                let candidate = &reply["candidate"];
                self.local.borrow_mut().pick = candidate.clone();
                self.log("download",&json!({"event":"local-ready","version":candidate["version"],"arch":candidate["arch"]}));
            }
            "switch" => {
                if candidate.is_null() {
                    return Ok(Some(self.refused("busy", Some("no checked local build"))));
                }
                if let Outcome::Later(check) = self.join_check() {
                    check.await?;
                }
                let s = self.status();
                if s["state"] == "downloading" || s["installing"] == true {
                    return Ok(Some(self.refused("busy", None)));
                }
                self.local.borrow_mut().pick = Value::Null;
                let reply = self
                    .out
                    .ask_later("stageLocal", &json!({"candidate":candidate}))
                    .await?;
                if let Some(reason) = reply["reason"].as_str() {
                    return Ok(Some(self.refused(reason, reply["detail"].as_str())));
                }
                self.local.borrow_mut().staged = candidate.clone();
                let version = &candidate["version"];
                self.log(
                    "download",
                    &json!({"event":"local-staged","version":version,"mode":self.opts.mode}),
                );
                self.offer.replace(None);
                self.publish(json!({"state":"downloaded","version":version,"mode":self.opts.mode,"local":true}));
            }
            "cancel" => {
                let staged = self.status()["local"] == true;
                self.out
                    .ask_later("dropLocal", &json!({"staged":staged,"pick":candidate}))
                    .await?;
                self.local.borrow_mut().pick = Value::Null;
                if staged {
                    self.local.borrow_mut().staged = Value::Null;
                    self.log("download", &json!({"event":"local-dropped"}));
                    self.publish(json!({"state":"idle"}));
                }
            }
            _ => return Ok(Some(self.refused("unsupported", None))),
        }
        Ok(None)
    }
}
