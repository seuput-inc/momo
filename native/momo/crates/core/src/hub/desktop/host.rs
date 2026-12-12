//! Web-only channels. The edge checked the permission for this channel;
//! never take a device, connection, storage path or stock host from its payload.
use super::{R, Services, config, forbidden};
use crate::fs::{self, workspace};
use crate::ipc::fs::Workspace;
use crate::server::Fault;
use crate::web::{blobs, store::FileDevices};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn invalid() -> Fault {
    Fault::new("invalid_content", "Invalid request")
}

fn text(value: &Value, max: usize) -> R<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= max)
        .ok_or_else(invalid)
}

fn home() -> R<PathBuf> {
    std::env::home_dir().ok_or_else(workspace::no_workspace)
}

fn expand(path: &str) -> R<PathBuf> {
    if path == "~" {
        home()
    } else if let Some(tail) = path.strip_prefix("~/") {
        Ok(fs::path::host_join(&[&home()?.to_string_lossy(), tail]).into())
    } else {
        Ok(path.into())
    }
}

fn absolute(path: &str) -> R<PathBuf> {
    let path = expand(path)?;
    if !path.is_absolute() {
        return Err(Fault::new("not_absolute_path", "Not an absolute path"));
    }
    Ok(path)
}

fn file_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
        && Path::new(name).file_name().is_some_and(|n| n == name)
}

impl Services {
    pub(super) async fn page_host(
        &self,
        device: &str,
        window: i64,
        event: &Value,
        request: &Value,
    ) -> R<Option<Value>> {
        let devices = FileDevices::open(&self.profile);
        let paired = devices
            .get(device)
            .ok_or_else(|| forbidden("This device is no longer paired"))?;
        let cfg = config();
        let host = &cfg["host"];
        let ch = &event["ch"];
        if *ch == cfg["device"]["UI_PREFS_GET"] {
            return Ok(Some(paired.ui_prefs));
        }
        if *ch == cfg["device"]["UI_PREFS_SET"] {
            let key = text(&request["key"], 64 * 1024)?;
            return devices
                .set_ui_pref(device, key, request.get("value").cloned())
                .map(|ok| Some(json!(ok)));
        }
        if *ch == host["LIST_DIRS"] {
            return self.list_dirs(request, &event["connId"]).await.map(Some);
        }
        if *ch == host["BLOB_RELEASE"] {
            let url = if request.is_string() {
                request
            } else {
                &request["url"]
            };
            blobs::open(&self.profile).release(device, text(url, 512)?);
            return Ok(None);
        }
        if *ch == host["BLOB_OPEN"] {
            return Ok(Some(
                self.open_blob(device, window, request)
                    .await
                    .unwrap_or_else(workspace::failure),
            ));
        }
        if *ch == host["SAVE"] {
            return Ok(Some(
                self.save_web_file(device, request)
                    .await
                    .unwrap_or_else(workspace::failure),
            ));
        }
        if *ch == host["OPEN"] || *ch == host["REVEAL"] {
            let path = absolute(text(&request["path"], 4096)?)?;
            if tokio::fs::metadata(&path).await.is_err() {
                return Ok(Some(workspace::failure(Fault::new(
                    "file_not_found",
                    "File not found",
                ))));
            }
            let params = json!({"path":path});
            if *ch == host["REVEAL"]
                || fs::is_launcher(&path, cfg!(windows))
                || self.call("shell.openPath", params.clone()).await?["error"] != ""
            {
                self.call("shell.revealPath", params).await?;
            }
            return Ok(Some(json!({"ok":true})));
        }
        if *ch == host["OPEN_EXTERNAL"] {
            let url = text(&request["url"], 8192)?;
            crate::ipc::shell_request::<Value>("shell.openPageExternal", &json!({"url":url}))
                .await?;
            return Ok(None);
        }
        let dir = fs::path::omp_agent_dir();
        if *ch == host["MODELS_CONFIG_READ"] {
            return self.call("models.text", json!({"dir":dir})).await.map(Some);
        }
        if *ch == host["MODELS_CONFIG_WRITE"] {
            let raw = request["text"]
                .as_str()
                .filter(|s| s.encode_utf16().count() <= 512 * 1024)
                .ok_or_else(invalid)?;
            let stamp = text(&request["stamp"], 256)?;
            let (host, events) = crate::stock::desktop()
                .ok_or_else(|| Fault::new("stock_closed", "No stock host"))?;
            let params = json!({"dir":dir,"text":raw,"stamp":stamp,"host":host});
            let result = super::super::dispatch("models.saveText", params, events).await;
            return Ok(Some(match result {
                Ok(stamp) => json!({"ok":true,"stamp":stamp}),
                Err(e) => json!({"ok":false,"error":e.message,"code":"invalid_content"}),
            }));
        }
        Err(forbidden("Unknown web channel"))
    }

    async fn list_dirs(&self, request: &Value, connection: &Value) -> R<Value> {
        let home = home()?;
        let dir = match request.get("path") {
            Some(path) if path != "" => absolute(text(path, 4096)?)?,
            _ => home.clone(),
        };
        let dir = fs::disk::real(&dir).await.unwrap_or(dir);
        let query = request
            .get("query")
            .map(|v| {
                v.as_str()
                    .filter(|q| q.encode_utf16().count() <= 255)
                    .ok_or_else(invalid)
            })
            .transpose()?;
        let package_caller = (request["botPackage"] == true).then_some(connection);
        let mut listing = self
            .call(
                "fs.listDirs",
                json!({"dir":dir,"query":query,
            "locale":self.opts["locale"].as_str().unwrap_or_default(),
            "web":{"files":request["files"]==true,"limit":500,"packageCaller":package_caller}}),
            )
            .await?;
        for entry in listing["entries"].as_array_mut().ok_or_else(invalid)? {
            entry["path"] = json!(dir.join(entry["name"].as_str().ok_or_else(invalid)?));
            entry["directory"] = json!(entry["size"].is_null());
        }
        listing["home"] = json!(home);
        listing["parent"] = json!(dir.parent());
        listing["path"] = json!(dir);
        Ok(listing)
    }

    async fn save_web_file(&self, device: &str, request: &Value) -> R<Value> {
        let name = text(&request["name"], 255)?;
        if !file_name(name) {
            return Err(Fault::new("invalid_name", "Invalid file name"));
        }
        let dir = absolute(text(&request["dir"], 4096)?)?;
        let (source, bytes) = match (request.get("data"), request.get("uploadPath")) {
            (Some(data), None) => {
                let data = data
                    .as_str()
                    .filter(|s| s.len() <= 1_000_000)
                    .ok_or_else(invalid)?;
                (
                    json!("inline"),
                    Some(STANDARD.decode(data).map_err(|_| invalid())?),
                )
            }
            (None, Some(path)) => {
                let path = text(path, 4096)?;
                (
                    json!({"upload":{"path":path,"deviceId":device,"userData":self.profile}}),
                    None,
                )
            }
            _ => {
                return Err(Fault::new(
                    "invalid_content",
                    "Give either data or uploadPath",
                ));
            }
        };
        let params = json!({"dir":dir,"target":dir.join(name),"source":source,"overwrite":request["overwrite"]==true});
        let reply = self.call_bin("web.host.save", &params, bytes).await?;
        serde_json::from_str(reply.result.get()).map_err(Fault::internal)
    }

    async fn open_blob(&self, device: &str, window: i64, request: &Value) -> R<Value> {
        let mut path = expand(text(&request["path"], 4096)?)?;
        if !path.is_absolute() {
            let tab = request
                .get("tabId")
                .map(|id| text(id, 128).map(str::to_owned))
                .transpose()?;
            let Workspace::Local(Some(root)) = crate::pool::ipc_workspace(window, tab).await?
            else {
                return Err(workspace::no_workspace());
            };
            path = workspace::within(&root, &path.to_string_lossy())?.into();
        }
        let info = self
            .call(
                "fs.resolveMedia",
                json!({"path":path,"webBlobMaxBytes":workspace::BINARY_MAX}),
            )
            .await?;
        let name = path
            .file_name()
            .ok_or_else(invalid)?
            .to_string_lossy()
            .into_owned();
        let mime = info["mime"].as_str().ok_or_else(invalid)?;
        let url = self.blob(
            device,
            blobs::Source::File(path),
            mime,
            &name,
            request["download"] == true,
        );
        Ok(json!({"ok":true,"url":url,"name":name,"mime":mime,"size":info["size"]}))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn save_name_cannot_change_the_target_directory() {
        for name in [
            "", ".", "..", " name", "name ", "/name", "..\\name", "a/b", "a\nname",
        ] {
            assert!(!super::file_name(name));
        }
        assert!(super::file_name("한글 파일.txt"));
    }
}
