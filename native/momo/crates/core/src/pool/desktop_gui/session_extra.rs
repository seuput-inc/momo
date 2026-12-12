use super::session::Session;
use super::{
    Fault, R, Value,
    desktop_launch::{probe, resolve},
    json,
};
use momo_base::relock::Relock;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

impl Session<'_> {
    pub(super) async fn plugin(&self, kind: &str, c: &Value) -> R<Value> {
        let declarations = self.ask("get_gui_contributions", json!({})).await?;
        let mut p = json!({"userData":crate::accounts::shared_registry().user_data(),"plugins":declarations["plugins"]});
        let method = if kind == "get_plugin_ui" {
            if declarations["installed"].is_array() {
                p["installed"] = declarations["installed"].clone();
            }
            "ext.pluginUi.resolve"
        } else {
            for key in ["plugin", "contribution"] {
                p[key] = json!(
                    c[key]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 256)
                        .ok_or_else(|| Fault::invalid_params("Expected contribution name"))?
                );
            }
            if kind == "read_plugin_ui_surface" {
                if let Some(rows) = p["plugins"].as_array_mut() {
                    rows.retain(|row| row["id"] == c["plugin"]);
                }
                return probe("ext.pluginUi.surface", p).await;
            }
            p["decision"] = c["decision"].clone();
            p["acknowledgeWildcard"] = json!(c["acknowledgeWildcard"] == true);
            "ext.pluginUi.decide"
        };
        let data = probe(method, p).await?;
        Ok(json!({"contributions":data["contributions"]}))
    }

    pub(super) async fn archive(&self, kind: &str, c: &Value) -> R<Value> {
        static GRANTS: LazyLock<Mutex<HashMap<String, Value>>> = LazyLock::new(Mutex::default);
        if kind == "discard_session_archive" {
            let key = c["path"].as_str().unwrap_or_default();
            let Some(grant) = GRANTS.relock().remove(key) else {
                return Ok(json!({"removed":false}));
            };
            let result = probe("archive.discard", grant.clone()).await;
            if result.is_err() {
                GRANTS.relock().insert(key.into(), grant);
            }
            return result;
        }
        let grant = probe("archive.prepare", json!({})).await?;
        let path = grant["path"]
            .as_str()
            .ok_or_else(|| Fault::internal("Missing archive grant"))?;
        let anonymized = c["anonymized"] == true;
        let reply = self
            .ask(
                "session_dump_redacted",
                json!({"output":path,"anonymized":anonymized}),
            )
            .await;
        match reply {
            Ok(data)
                if data["path"] == path
                    && data["anonymized"] == anonymized
                    && data["redacted"] == true
                    && data["files"].is_array()
                    && data["subagentCount"].is_u64() =>
            {
                GRANTS.relock().insert(path.into(), grant);
                Ok(data)
            }
            result => {
                probe("archive.discard", grant).await?;
                if result?.is_null() {
                    return Err(Fault::new("no_messages", "No messages to dump yet"));
                }
                Err(Fault::new("remote_protocol", "Invalid redacted archive"))
            }
        }
    }

    pub(super) async fn slash(&self, kind: &str, c: &Value, cwd: Option<&str>) -> R<Value> {
        let line = match kind {
            "set_prewalk" if c["enabled"] == false => {
                return self.ask("composer.disarm_prewalk", json!({})).await;
            }
            "set_prewalk" => "/prewalk".into(),
            "retry" => "/retry".into(),
            "fresh" => "/fresh".into(),
            "reload_plugins" => "/reload-plugins".into(),
            "move_session" => {
                let target = self
                    .ask("workspace.resolve_path", json!({"path":c["path"]}))
                    .await?;
                let path = target["path"]
                    .as_str()
                    .filter(|p| !p.contains(['\n', '\r']))
                    .ok_or_else(|| Fault::invalid_params("Missing folder"))?;
                if !tokio::fs::metadata(path).await.is_ok_and(|m| m.is_dir()) {
                    return Err(Fault::new("file_not_found", "Folder does not exist"));
                }
                format!("/move {path}")
            }
            "shake_context" => match c["mode"].as_str() {
                Some(mode @ ("elide" | "images" | "thinking")) => format!("/shake {mode}"),
                _ => return Err(Fault::invalid_params("Invalid shake mode")),
            },
            _ => return Err(Fault::invalid_params("Unknown built-in command")),
        };
        if matches!(kind, "move_session" | "fresh") && self.state().await?["isStreaming"] == true {
            return Err(Fault::new("busy", "Session is busy"));
        }
        let runtime = resolve(false).await?;
        let commands = self.send(json!({"type":"get_available_commands"})).await?;
        let resolved=probe("tabCommands.slash",json!({"line":line,"version":runtime["runtime"]["version"],"commands":commands["commands"]})).await?;
        let data = self
            .send(json!({"type":"prompt","message":resolved["message"]}))
            .await?;
        Ok(match kind {
            "retry" => json!({"retried":data["agentInvoked"]==true}),
            "set_prewalk" => {
                if self.ask("composer.prewalk_armed", json!({})).await?["armed"] != true {
                    return Err(Fault::new("command_failed", "Prewalk was not armed"));
                }
                json!({"enabled":true})
            }
            "reload_plugins" => {
                let skills = self.ask("composer.skill_count", json!({})).await?;
                let commands = self.send(json!({"type":"get_available_commands"})).await?;
                let plugins=probe("omp.pluginCount",json!({"cwd":cwd,"bin":runtime["runtime"]["bin"],"env":crate::stock::desktop_env()})).await?;
                json!({"skills":skills["skills"],"plugins":plugins,"commands":commands["commands"].as_array().map_or(0,Vec::len)})
            }
            "move_session" => {
                let dirs = self.ask("workspace.directories", json!({})).await?;
                let moved = dirs["directories"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|d| d["primary"] == true)
                    .and_then(|d| d["path"].as_str())
                    .ok_or_else(|| Fault::new("command_failed", "Session has no working folder"))?;
                if Some(moved) == cwd && line != format!("/move {moved}") {
                    return Err(Fault::new(
                        "command_failed",
                        "Session folder did not change",
                    ));
                }
                json!({"cwd":moved})
            }
            _ => json!({}),
        })
    }
}
