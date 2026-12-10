//! A picked build and a release use the same install admission. The core copies the selected package before the host checks its manifest.
use super::*;
use std::path::Path;
mod package;
mod pe;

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

/// A record written by a newer build sets the floor even if the running build writes an older format.
fn data_format_floor(profile: &std::path::Path, own: u64) -> u64 {
    let recorded = std::fs::read(profile.join("data-format.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|record| {
            let format = &record["format"];
            // Older hosts used JSON.parse and Number.isInteger, so 2.0 and 2e0 are whole formats too.
            format.as_u64().or_else(|| {
                format
                    .as_f64()
                    .filter(|n| *n >= 1.0 && n.fract() == 0.0)
                    .map(|n| n as u64)
            })
        });
    own.max(recorded.unwrap_or_default())
}

impl App {
    pub(super) fn save_local(&self) {
        let local = self.local.borrow();
        self.out.push(&json!({"k":"local","snapshot":{"pick":local.pick,"staged":local.staged,"last":local.last}}));
    }

    fn data_format(&self) -> u64 {
        data_format_floor(&self.opts.user_data, self.opts.own_format.unwrap_or(1))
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

    async fn inspect_local(&self, request: &Value) -> Result<Option<Value>, Fault> {
        // The host waits for its startup sweep and checks the picked path before a previous pick is lost.
        let prepared = self.out.ask_later("prepareLocal", request).await?;
        if let Some(reason) = prepared["reason"].as_str() {
            return Ok(Some(self.refused(reason, prepared["detail"].as_str())));
        }
        let picked = request["path"]
            .as_str()
            .ok_or_else(|| Fault::internal("missing local build path"))?;
        let copy = prepared["copy"]
            .as_str()
            .ok_or_else(|| Fault::internal("missing private copy path"))?;
        let windows = prepared["platform"] == "windows";
        if windows && self.status()["local"] == true {
            // The staged NSIS installer still uses this exact file until the restart or cancellation.
            return Ok(Some(self.refused("busy", None)));
        }
        self.local.borrow_mut().pick = Value::Null;
        let dest = PathBuf::from(copy);
        let source = PathBuf::from(picked);
        let result =
            tokio::task::spawn_blocking(move || package::replace_pick(&source, &dest, windows))
                .await
                .map_err(Fault::internal)?;
        let facts = match result {
            Ok(facts) => facts,
            Err(error) => return Ok(Some(self.refused("path", Some(&error.to_string())))),
        };
        let reply = self.out.ask_later("inspectLocal", &json!({
            "copy":copy, "file":Path::new(picked).file_name().and_then(|s| s.to_str()), "platform":prepared["platform"],
            "facts":facts, "dataFormatSeen":self.data_format()
        })).await;
        if !reply.as_ref().is_ok_and(|v| !v["candidate"].is_null()) {
            tokio::fs::remove_file(copy).await.map_err(Fault::io)?;
            let reply = reply?;
            return Ok(Some(self.refused(
                reply["reason"].as_str().unwrap_or("malformed"),
                reply["detail"].as_str(),
            )));
        }
        let candidate = reply?["candidate"].take();
        self.log(
            "download",
            &json!({"event":"local-ready","version":candidate["version"],"arch":candidate["arch"]}),
        );
        self.local.borrow_mut().pick = candidate;
        Ok(None)
    }

    async fn mutate_local(&self, action: &str, request: &Value) -> Result<Option<Value>, Fault> {
        let candidate = self.local.borrow().pick.clone();
        match action {
            "inspect" => return self.inspect_local(request).await,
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

#[cfg(test)]
mod tests {
    use super::data_format_floor;

    #[test]
    fn recorded_format_only_raises_the_running_builds_floor() {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("data-format.json");
        assert_eq!(data_format_floor(profile.path(), 2), 2);
        for (record, expected) in [
            (r#"{"version":"0.5.0","format":3}"#, 3),
            (r#"{"format":3.0}"#, 3),
            (r#"{"format":3e0}"#, 3),
            (r#"{"format":1}"#, 2),
            (r#"{"format":0}"#, 2),
            (r#"{"format":3.5}"#, 2),
            (r#"{"format":"3"}"#, 2),
            ("null", 2),
            ("{", 2),
        ] {
            std::fs::write(&path, record).unwrap();
            assert_eq!(data_format_floor(profile.path(), 2), expected, "{record}");
        }
    }
}
