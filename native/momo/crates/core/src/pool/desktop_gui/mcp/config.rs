//! Only Momo files are active. Imports never execute or write the source.
use super::{Fault, R, Value, json};
use crate::agent::user_mcp::native_directory as safe_dir;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
use url::Url;

pub(super) fn invalid(message: &str) -> Fault {
    Fault::new("invalid_mcp", message.to_owned())
}

fn document(path: &Path) -> R<Value> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => {}
        _ => return Err(invalid("Cannot read MCP configuration.")),
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
        .filter(Value::is_object)
        .ok_or_else(|| invalid("Invalid MCP configuration. Check the JSON file."))
}

pub(super) fn read(root: &Path, file: &str) -> R<Value> {
    if !safe_dir(root) {
        return Err(invalid("Unsafe Momo configuration folder."));
    }
    document(&root.join(file))
}

pub(super) fn update(root: &Path, file: &str, apply: impl FnOnce(&mut Value) -> R<()>) -> R<()> {
    static WRITE: Mutex<()> = Mutex::new(());
    let _guard = WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut doc = read(root, file)?;
    apply(&mut doc)?;
    let body =
        serde_json::to_vec_pretty(&doc).map_err(|_| invalid("Cannot encode MCP configuration."))?;
    if body.len() > 4 * 1024 * 1024 {
        return Err(invalid("MCP configuration is too large."));
    }
    momo_base::disk::tree::write_atomic_if(&root.join(file), &body, Some(0o600), 0o700, &|| {
        safe_dir(root)
    })?;
    Ok(())
}

pub(super) struct Store {
    pub root: PathBuf,
    pub project: PathBuf,
    pub user: Value,
    pub local: Value,
    pub allowed: Option<Vec<String>>,
}
impl Store {
    pub fn open(home: &Path, cwd: &Path, allowed: Option<Vec<String>>) -> R<Self> {
        let root = home.join(".momo");
        let project = cwd.join(".momo");
        let user = read(&root, "mcp.json")?;
        let local = if root == project || !safe_dir(&project) {
            json!({})
        } else {
            read(&project, "mcp.json")?
        };
        Ok(Self {
            root,
            project,
            user,
            local,
            allowed,
        })
    }
    pub fn allows(&self, name: &str) -> bool {
        self.allowed
            .as_ref()
            .is_none_or(|names| names.iter().any(|s| s == name))
    }
    pub fn enabled(&self, name: &str, entry: &Value) -> bool {
        let listed = |key: &str| {
            self.user[key]
                .as_array()
                .is_some_and(|a| a.iter().any(|n| n == name))
        };
        let off = entry["enabled"] == false
            || entry["enabled"]
                .as_str()
                .is_some_and(|v| v == "0" || v.eq_ignore_ascii_case("false"));
        self.allows(name)
            && !self.project_off(name)
            && !listed("disabledServers")
            && (!off || listed("enabledServers"))
    }
    pub fn project_off(&self, name: &str) -> bool {
        self.user["enableProjectConfig"] == false
            && self.local["mcpServers"].get(name).is_some()
            && self.user["mcpServers"].get(name).is_none()
    }
    pub fn get(&self, name: &str) -> Option<(&'static str, &Value)> {
        if self.user["enableProjectConfig"] == false
            && let Some(user) = self.user["mcpServers"].get(name)
        {
            return Some(("user", user));
        }
        self.local["mcpServers"]
            .get(name)
            .map(|v| ("project", v))
            .or_else(|| self.user["mcpServers"].get(name).map(|v| ("user", v)))
    }
    pub fn change(&self, name: &str, action: &str, scope: &str, config: &Value) -> R<Value> {
        if !valid_name(name) || !self.allows(name) {
            return Err(invalid("Invalid or disallowed MCP server name."));
        }
        let mut entry = Value::Null;
        let root = match scope {
            "project" if self.project != self.root && self.user["enableProjectConfig"] != false => {
                &self.project
            }
            "user" => &self.root,
            _ => return Err(invalid("Invalid or unavailable scope.")),
        };
        update(root, "mcp.json", |doc| {
            if doc.get("mcpServers").is_none() {
                doc["mcpServers"] = json!({});
            }
            let servers = doc["mcpServers"]
                .as_object_mut()
                .ok_or_else(|| invalid("Invalid mcpServers."))?;
            let old = servers.get(name);
            match action {
                "remove" => {
                    servers
                        .remove(name)
                        .ok_or_else(|| invalid("Server not found in this scope."))?;
                }
                "add" | "adopt" => {
                    if config["edit"] == true && old.is_none() {
                        return Err(invalid("Server no longer exists."));
                    }
                    if config["edit"] != true && old.is_some() {
                        return Err(invalid("Server already exists."));
                    }
                    entry = if action == "adopt" {
                        config.clone()
                    } else {
                        input(config, old)?
                    };
                    servers.insert(name.into(), entry.clone());
                }
                "enable" | "disable" => {
                    let old = servers
                        .get_mut(name)
                        .ok_or_else(|| invalid("Server not found."))?;
                    if !old.is_object() {
                        return Err(invalid("Invalid server."));
                    }
                    old["enabled"] = json!(action == "enable");
                }
                _ => return Err(invalid("Unknown MCP action.")),
            }
            if root == &self.root && config["edit"] != true {
                for key in ["enabledServers", "disabledServers"] {
                    if let Some(list) = doc[key].as_array_mut() {
                        list.retain(|v| v != name);
                    }
                }
            }
            Ok(())
        })?;
        Ok(entry)
    }

    // Explicit OAuth sign-in replaces any header that would mask the new token.
    pub fn signed_in(&self, name: &str) -> R<Value> {
        let (scope, old) = self.get(name).ok_or_else(|| invalid("Server not found."))?;
        let mut entry = old.clone();
        let root = if scope == "project" {
            &self.project
        } else {
            &self.root
        };
        update(root, "mcp.json", |doc| {
            if &doc["mcpServers"][name] != old {
                return Err(invalid("Server changed during sign-in."));
            }
            if let Some(headers) = entry["headers"].as_object_mut() {
                headers.retain(|key, _| !key.eq_ignore_ascii_case("authorization"));
            }
            entry["auth"] = json!({"type":"oauth"});
            doc["mcpServers"][name] = entry.clone();
            Ok(())
        })?;
        Ok(entry)
    }

    pub fn imports(&self) -> BTreeMap<String, (&'static str, Value)> {
        let mut out = BTreeMap::new();
        let home = self.root.parent().unwrap();
        let cwd = self.project.parent().unwrap();
        let codex = fs::read_to_string(home.join(".codex/config.toml"))
            .ok()
            .and_then(|s| toml::from_str::<Value>(&s).ok())
            .unwrap_or_default();
        for (tool, items) in [
            ("Codex", codex["mcp_servers"].clone()),
            (
                "Claude Code",
                document(&home.join(".claude.json")).unwrap_or_default()["mcpServers"].clone(),
            ),
            (
                "Legacy",
                document(&home.join(".omp/agent/mcp.json")).unwrap_or_default()["mcpServers"]
                    .clone(),
            ),
            (
                "Legacy",
                document(&home.join(".omp/agent/.mcp.json")).unwrap_or_default()["mcpServers"]
                    .clone(),
            ),
            (
                "Project",
                document(&cwd.join(".omp/mcp.json")).unwrap_or_default()["mcpServers"].clone(),
            ),
            (
                "Project",
                document(&cwd.join(".omp/.mcp.json")).unwrap_or_default()["mcpServers"].clone(),
            ),
            (
                "Project",
                document(&cwd.join(".mcp.json")).unwrap_or_default()["mcpServers"].clone(),
            ),
        ] {
            for (name, raw) in items.as_object().into_iter().flatten() {
                if !valid_name(name) || !self.allows(name) || !raw.is_object() {
                    continue;
                }
                let mut draft = raw.clone();
                draft["transport"] = json!(transport(raw));
                if tool == "Codex" {
                    if !draft["env"].is_object() {
                        draft["env"] = json!({});
                    }
                    if let Some(keys) = raw["env_vars"].as_array() {
                        for key in keys.iter().filter_map(Value::as_str) {
                            draft["env"][key] = json!(format!("${{{key}}}"));
                        }
                    }
                    if !draft["headers"].is_object() {
                        draft["headers"] = json!({});
                    }
                    if let Some(headers) = raw["http_headers"].as_object() {
                        for (key, value) in headers {
                            draft["headers"][key] = value.clone();
                        }
                    }
                    if let Some(headers) = raw["env_http_headers"].as_object() {
                        for (key, var) in headers {
                            if let Some(v) = var.as_str() {
                                draft["headers"][key] = json!(format!("${{{v}}}"));
                            }
                        }
                    }
                    if let Some(key) = raw["bearer_token_env_var"].as_str() {
                        draft["headers"]["Authorization"] = json!(format!("Bearer ${{{key}}}"));
                    }
                }
                if let Ok(mut config) = input(&draft, None) {
                    for key in ["cwd", "enabled", "timeout", "envPolicy", "headerPolicy"] {
                        if raw.get(key).is_some() {
                            config[key] = raw[key].clone();
                        }
                    }
                    out.entry(name.clone()).or_insert((tool, config));
                }
            }
        }
        out
    }
}
pub fn transport(raw: &Value) -> &str {
    raw["type"]
        .as_str()
        .unwrap_or(if raw["command"].is_string() {
            "stdio"
        } else {
            "http"
        })
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.eq_ignore_ascii_case("momo")
        && !matches!(
            name,
            "__proto__" | "constructor" | "prototype" | "momo-memory" | "agent-desktop"
        )
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "_.:-".contains(c))
}
const MASK: &str = "••••••••";
fn display_url(value: &str) -> String {
    let Ok(mut url) = Url::parse(value) else {
        return String::new();
    };
    if url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        return value.into();
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.to_string()
}
pub fn edit(old: &Value) -> Value {
    let mut fields = json!({});
    if let Some(url) = old["url"].as_str() {
        fields["url"] = json!(display_url(url));
    }
    if old["command"].is_string() {
        fields["command"] = old["command"].clone();
    }
    for key in ["headers", "env"] {
        fields[key] = json!({});
        for (k, _) in old[key].as_object().into_iter().flatten() {
            fields[key][k] = json!(MASK);
        }
    }
    if let Some(args) = old["args"].as_array() {
        static SECRET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new("(?i)token|passw(or)?d|secret|api[-_]?key|authorization|credential")
                .unwrap()
        });
        let mut mask = false;
        fields["args"] = json!(
            args.iter()
                .map(|a| {
                    let text = a.as_str().unwrap_or_default();
                    let lower = text.to_ascii_lowercase();
                    let secret = SECRET.is_match(text);
                    let hidden = mask
                        || (secret && text.contains('='))
                        || [
                            "bearer ",
                            "ghp_",
                            "gho_",
                            "ghu_",
                            "ghs_",
                            "ghr_",
                            "github_pat_",
                            "sk-",
                        ]
                        .iter()
                        .any(|p| lower.starts_with(p))
                        || (text.contains("://") && display_url(text) != text);
                    mask = secret && !text.contains('=');
                    if hidden { MASK } else { text }
                })
                .collect::<Vec<_>>()
        );
    }
    fields
}

pub fn input(raw: &Value, previous: Option<&Value>) -> R<Value> {
    let old = previous.unwrap_or(&Value::Null);
    let kind = raw["transport"]
        .as_str()
        .ok_or_else(|| invalid("Missing transport."))?;
    let mut next = json!({"type":kind});
    let reenter = || invalid("Re-enter credentials for a changed server.");
    let (map, same) = match kind {
        "stdio" => {
            let cmd = raw["command"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| invalid("Missing command."))?;
            next["command"] = json!(cmd);
            let args = raw["args"].as_array().cloned().unwrap_or_default();
            if args.iter().any(|a| !a.is_string()) {
                return Err(invalid("Invalid arguments."));
            }
            if args.iter().any(|v| v == MASK) {
                if cmd != old["command"] || edit(old)["args"] != json!(args) {
                    return Err(reenter());
                }
                next["args"] = old["args"].clone();
            } else if !args.is_empty() {
                next["args"] = json!(args);
            }
            (
                "env",
                cmd == old["command"]
                    && next["args"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        == old["args"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or_default(),
            )
        }
        "http" | "sse" => {
            let url = raw["url"]
                .as_str()
                .filter(|v| {
                    Url::parse(v)
                        .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
                })
                .ok_or_else(|| invalid("Invalid MCP URL."))?;
            next["url"] = if edit(old)["url"] == url {
                old["url"].clone()
            } else {
                json!(url)
            };
            ("headers", next["url"] == old["url"])
        }
        _ => return Err(invalid("Unsupported transport.")),
    };
    for (k, v) in raw[map].as_object().into_iter().flatten() {
        if !v.is_string() {
            return Err(invalid("Invalid MCP option."));
        }
        next[map][k] = if v == MASK {
            if !same || !old[map][k].is_string() {
                return Err(reenter());
            }
            old[map][k].clone()
        } else {
            v.clone()
        };
    }
    for key in [
        "enabled",
        "timeout",
        "auth",
        "oauth",
        "cwd",
        "envPolicy",
        "headerPolicy",
    ] {
        if old.get(key).is_some() && (same || matches!(key, "enabled" | "timeout")) {
            next[key] = old[key].clone();
        }
    }
    if raw["timeoutMs"].is_number() {
        next["timeout"] = raw["timeoutMs"].clone();
    }
    Ok(next)
}
