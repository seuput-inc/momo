//! Codex Ask reports an edit's targets on the item and requests approval by id.
//! Keep just those paths for this lease until the item ends. A refusal never becomes a card.
use super::codex_cli::app_server_approval_response_frame;
use crate::agent::ApprovalDecision;
use crate::agent::bot_guard::{coordinator_command, inside, policy};
use crate::agent::parsers::codex_stream::CodexServerRequest;
use serde_json::Value;
use std::{collections::HashMap, path::Path};

/// Custom MCP servers run outside Codex's filesystem sandbox. Keep the owner's existing
/// exclusions and remove known file mutation tools on both account and Momo-supplied servers.
/// Transport URLs, credentials and other settings never enter the command line.
pub(super) async fn mcp_limits(
    lease: &super::codex_shared::CodexServerLease,
    cwd: &Path,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, crate::agent::AgentError> {
    let config = lease
        .request(serde_json::json!({
            "id": lease.next_id(), "method":"config/read", "params":{"cwd":cwd}
        }))
        .await?;
    let Some(servers) = config["config"]["mcp_servers"].as_object() else {
        return Err(crate::agent::AgentError::Protocol {
            message: "Codex did not report the bot's MCP configuration".into(),
        });
    };
    Ok(disabled_tools(servers))
}

fn disabled_tools(
    servers: &serde_json::Map<String, Value>,
) -> std::collections::BTreeMap<String, Vec<String>> {
    servers
        .keys()
        .map(String::as_str)
        .filter(|name| *name != "momo")
        .map(|name| {
            let mut names =
                std::collections::BTreeSet::from_iter(policy().file_tools.iter().cloned());
            if let Some(existing) = servers
                .get(name)
                .and_then(|s| s["disabled_tools"].as_array())
            {
                names.extend(existing.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            (name.to_owned(), names.into_iter().collect())
        })
        .collect()
}

pub(super) fn deny_list(tools: &[String]) -> String {
    let names = tools
        .iter()
        .map(|tool| super::codex_cli::toml_basic_string(tool))
        .collect::<Vec<_>>()
        .join(",");
    format!("disabled_tools=[{names}]")
}

pub(super) fn apply_exec_limits(
    args: &mut Vec<String>,
    limits: std::collections::BTreeMap<String, Vec<String>>,
) {
    let mut quoted = Vec::new();
    for (name, tools) in limits {
        let setting = deny_list(&tools);
        if super::codex_cli::codex_server_name(&name) {
            // A leaf override preserves the injected transport even for a server the account also defines.
            args.extend(["-c".into(), format!("mcp_servers.{name}.{setting}")]);
        } else {
            // A name with dots needs an inline table. Set it BEFORE any individual injected servers:
            // a later whole-table override would discard the earlier command-line transports.
            quoted.push(format!(
                "{}={{{setting}}}",
                super::codex_cli::toml_basic_string(&name)
            ));
        }
    }
    if !quoted.is_empty() {
        args.splice(
            0..0,
            [
                "-c".to_string(),
                format!("mcp_servers={{{}}}", quoted.join(",")),
            ],
        );
    }
}

#[derive(Default)]
pub(super) struct BotApprovals {
    paths: HashMap<(String, String), Vec<String>>,
}

fn targets<'a>(changes: impl Iterator<Item = (&'a str, &'a Value)>) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    for (path, change) in changes {
        if !matches!(change["type"].as_str(), Some("add" | "delete" | "update")) {
            return None;
        }
        paths.push(path.to_owned());
        if !change["move_path"].is_null() {
            paths.push(change["move_path"].as_str()?.to_owned());
        }
    }
    (!paths.is_empty()).then_some(paths)
}

impl BotApprovals {
    pub fn refusal(&mut self, root: &Path, line: &str) -> Option<(Value, Value)> {
        let frame: Value = serde_json::from_str(line).ok()?;
        let method = frame["method"].as_str()?;
        let params = &frame["params"];
        let item = &params["item"];
        let key = || {
            Some((
                params["turnId"].as_str()?.to_owned(),
                params["itemId"]
                    .as_str()
                    .or_else(|| item["id"].as_str())?
                    .to_owned(),
            ))
        };
        if frame["id"].is_null() {
            match method {
                "item/started" if item["type"] == "fileChange" => {
                    self.update(key()?, &item["changes"])
                }
                "item/fileChange/patchUpdated" => self.update(key()?, &params["changes"]),
                "item/completed" => {
                    self.paths.remove(&key()?);
                }
                "turn/completed" => self.paths.clear(),
                _ => {}
            }
            return None;
        }
        let request = CodexServerRequest::from_method(method);
        let confined = |paths: Option<&Vec<String>>| {
            params["grantRoot"].is_null()
                && paths.is_some_and(|paths| paths.iter().all(|p| inside(root, p)))
        };
        let allowed = match request {
            CodexServerRequest::FileChangeApproval => {
                confined(key().and_then(|k| self.paths.get(&k)))
            }
            CodexServerRequest::LegacyPatchApproval => {
                let paths = params["fileChanges"]
                    .as_object()
                    .and_then(|map| targets(map.iter().map(|(p, v)| (p.as_str(), v))));
                confined(paths.as_ref())
            }
            CodexServerRequest::CommandApproval => {
                params["additionalPermissions"].is_null()
                    && params["networkApprovalContext"].is_null()
                    && params["command"]
                        .as_str()
                        .is_some_and(|cmd| coordinator_command(cmd, root, params, Some("cwd")))
            }
            CodexServerRequest::PermissionsApproval | CodexServerRequest::LegacyExecApproval => {
                false
            }
            _ => return None,
        };
        if allowed {
            return None;
        }
        let id = frame["id"].clone();
        let response = app_server_approval_response_frame(
            id.clone(),
            request,
            params,
            &ApprovalDecision::Deny {
                reason: Some(policy().refusal.clone()),
            },
        );
        Some((id, response))
    }

    fn update(&mut self, key: (String, String), changes: &Value) {
        self.paths.remove(&key);
        if let Some(changes) = changes.as_array() {
            let entries: Option<Vec<_>> = changes
                .iter()
                .map(|c| Some((c["path"].as_str()?, &c["kind"])))
                .collect();
            if let Some(paths) = entries.and_then(|entries| targets(entries.into_iter())) {
                self.paths.insert(key, paths);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn filesystem_tools_are_withheld_alongside_the_owners_existing_exclusions() {
        let servers =
            json!({"files":{"disabled_tools":["owner_disabled"]},"momo":{"args":["mcp"]}});
        let limits = disabled_tools(servers.as_object().unwrap());
        assert!(limits["files"].iter().any(|name| name == "owner_disabled"));
        for tools in limits.values() {
            assert!(tools.iter().any(|name| name == "write_file"));
            assert!(!tools.iter().any(|name| name == "read_file"));
        }
        assert!(!limits.contains_key("momo"));
        // A plan runs on the leased MCP server. A shell command with that name has no such grant.
        let mut guard = BotApprovals::default();
        let command = json!({"id":1, "method":"item/commandExecution/requestApproval",
            "params":{"command":"momo_ptc --json @plan.json"}});
        assert!(
            guard
                .refusal(Path::new("/bot"), &command.to_string())
                .is_some()
        );
    }

    #[test]
    fn exec_overrides_preserve_injected_transports_and_existing_exclusions() {
        let mut args = vec![
            "-c".into(),
            "mcp_servers.files={command=\"mcp-files\"}".into(),
        ];
        let servers = json!({"files":{"disabled_tools":["mine"]},"a.b":{}});
        apply_exec_limits(&mut args, disabled_tools(servers.as_object().unwrap()));
        assert!(args[1].starts_with("mcp_servers={\"a.b\"="));
        assert_eq!(args[3], "mcp_servers.files={command=\"mcp-files\"}");
        assert!(args[5].starts_with("mcp_servers.files.disabled_tools="));
        assert!(args[5].contains("\"mine\"") && args[5].contains("\"write_file\""));
    }

    #[test]
    fn asks_for_local_changes_and_declines_unknown_external_and_moved_targets() {
        let root = tempfile::tempdir().unwrap();
        let mut guard = BotApprovals::default();
        let mut change = json!({"method":"item/fileChange/patchUpdated","params":{"turnId":"t","itemId":"i","changes":[{"path":"SOUL.md","kind":{"type":"update"}}]}});
        let req = json!({"id":1,"method":"item/fileChange/requestApproval","params":{"turnId":"t","itemId":"i"}});
        let denied = |g: &mut BotApprovals| g.refusal(root.path(), &req.to_string()).is_some();
        assert!(denied(&mut guard));
        guard.refusal(root.path(), &change.to_string());
        assert!(!denied(&mut guard));
        change["params"]["changes"][0]["kind"]["move_path"] = json!("../outside");
        guard.refusal(root.path(), &change.to_string());
        assert!(denied(&mut guard));
    }
}
