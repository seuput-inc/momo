//! The native store owns every mutation. A lane may report live tools, but
//! never supplies a file path or a definition for another lane to run.
mod config;
mod oauth;
use super::{Ctx, Duration, Fault, R, Value, json, session};
use crate::sidecar::{LocalCommand, LocalLane};
use config::{Store, invalid};
use std::{collections::BTreeSet, path::Path};
use tokio::time::timeout;

pub(super) fn handles(kind: &str) -> bool {
    matches!(
        kind,
        "get_mcp_servers"
            | "mcp_reload"
            | "mcp_add"
            | "mcp_action"
            | "mcp_test"
            | "mcp_reauth"
            | "mcp_reauth_cancel"
    )
}

fn with_session(list: &mut Value, own: &Value) {
    let (Some(rows), Some(servers), Some(backend)) = (
        list["servers"].as_array_mut(),
        own["servers"].as_array(),
        own["backend"].as_str(),
    ) else {
        return;
    };
    for row in rows {
        if let Some(server) = servers
            .iter()
            .find(|s| s["name"] == row["name"] && s["passed"].is_boolean())
        {
            row["session"] = server.clone();
            row["session"]["backend"] = json!(backend);
        }
    }
}

fn row(store: &Store, name: &str, scope: &str, entry: &Value, auth: &Value) -> Value {
    let enabled = store.enabled(name, entry);
    let mut row = json!({"name":name,"scope":scope,"transport":config::transport(entry),
        "enabled":enabled,"status":"disconnected","toolCount":0,"authed":false,"authState":"none"});
    if !store.allows(name) {
        row["offReason"] = json!({"kind":"botScope"});
        return row;
    }
    if store.project_off(name) {
        row["offReason"] = json!({"kind":"projectConfigOff"});
        return row;
    }
    if !enabled {
        row["offReason"] = json!({"kind":"disabled"});
    }
    let edit = config::edit(entry);
    for key in ["command", "url"] {
        if edit[key].is_string() {
            row[key] = edit[key].clone();
        }
    }
    row["edit"] = edit;
    let token = &auth[entry["url"].as_str().unwrap_or_default()];
    let credentials = entry["headers"]
        .as_object()
        .is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")));
    if token["access"].is_string() || credentials {
        row["authed"] = json!(true);
        row["authState"] = json!(if !credentials
            && token["expires"]
                .as_u64()
                .is_some_and(|at| at <= crate::clock::wall_ms() + 30_000)
        {
            "expired"
        } else {
            "authorized"
        });
    } else if entry["auth"]["type"] == "oauth" || entry.get("oauth").is_some() {
        row["authState"] = json!("required");
    }
    row
}

async fn list(store: &Store, lane: &LocalLane, omp: bool, budget: Duration) -> R<Value> {
    let mut names = BTreeSet::new();
    for doc in [&store.local, &store.user] {
        if let Some(map) = doc["mcpServers"].as_object() {
            names.extend(map.keys());
        }
    }
    let auth = config::read(&store.root, "mcp-auth.json")?;
    let mut imports = store.imports();
    let mut rows = Vec::new();
    let mut probes = tokio::task::JoinSet::new();
    for name in names {
        let (scope, entry) = store.get(name).unwrap();
        let mut item = row(store, name, scope, entry, &auth);
        if let Some((tool, _)) = imports.remove(name) {
            item["alsoIn"] = json!(tool);
        }
        if item["enabled"] == true
            && matches!(config::transport(entry), "http" | "sse")
            && entry["url"].is_string()
            && item["authState"] != "expired"
        {
            let index = rows.len();
            let root = store.root.clone();
            let cwd = store.project.parent().unwrap().to_owned();
            let entry = entry.clone();
            probes.spawn(async move { (index, probe(&root, &cwd, &entry).await) });
        }
        rows.push(item);
    }
    for (name, (tool, entry)) in imports {
        rows.push(json!({"name":name,"transport":config::transport(&entry),"status":"disconnected","toolCount":0,
            "enabled":false,"authed":false,"offReason":{"kind":"otherTool","provider":tool.to_lowercase(),"tool":tool}}));
    }
    let report = async {
        let wait = budget.min(Duration::from_secs(3));
        if omp {
            return session::bridge(lane, "get_mcp_servers", &json!({}), wait)
                .await
                .ok();
        }
        let reply = lane
            .command(
                LocalCommand::internal(json!({"type":"get_session_mcp"})),
                wait,
            )
            .await
            .ok()??;
        (reply["success"] == true).then(|| reply["data"].clone())
    };
    let collect = async {
        while let Some(Ok((index, live))) = probes.join_next().await {
            if live["ok"] == true {
                rows[index]["status"] = json!("connected");
                for key in ["toolNames", "toolCount"] {
                    rows[index][key] = live[key].clone();
                }
            } else if live["authRequired"] == true {
                rows[index]["authState"] = json!(if rows[index]["authed"] == true {
                    "expired"
                } else {
                    "required"
                });
            }
        }
    };
    let (own, _) = tokio::join!(report, timeout(Duration::from_secs(6), collect));
    let mut list = json!({"servers":rows});
    if let Some(own) = own {
        with_session(&mut list, &own);
        if omp {
            for live in own["servers"].as_array().into_iter().flatten() {
                let rows = list["servers"].as_array_mut().unwrap();
                if let Some(row) = rows.iter_mut().find(|r| r["name"] == live["name"]) {
                    if row["enabled"] == true && live["status"] == "connected" {
                        for key in ["status", "toolCount", "toolNames"] {
                            row[key] = live[key].clone();
                        }
                    }
                } else if matches!(live["name"].as_str(), Some("momo-memory" | "agent-desktop")) {
                    rows.push(live.clone());
                }
            }
        }
    }
    Ok(list)
}

async fn probe(root: &Path, cwd: &Path, entry: &Value) -> Value {
    let test = crate::agent::user_mcp::test_server(root, cwd, entry);
    if let Ok(Some(names)) = timeout(Duration::from_secs(30), test).await {
        return json!({"ok":true,"toolNames":names,"toolCount":names.len()});
    }
    json!({"ok":false,"authRequired":oauth::challenge(entry).await,"error":"MCP connection failed."})
}

pub(super) async fn run(
    ctx: &Ctx,
    lane: &LocalLane,
    cwd: &str,
    method: &str,
    mut params: Value,
    budget: Duration,
    omp: bool,
) -> R<Value> {
    if method == "mcp_add"
        && let Some(id) = params["config"]["preset"].as_str()
    {
        let config =
            crate::agentctl::app::catalog::mcp::resolve(id, params["config"]["input"].as_str())?;
        params["name"] = json!(id);
        params["scope"] = json!("user");
        params["config"] = config;
    }
    let allowed = crate::agentctl::service::bot_host_mcp(cwd).flatten();
    let cwd = Path::new(cwd);
    #[cfg(not(test))]
    let home = momo_base::paths::momo_home();
    #[cfg(test)]
    let home = ctx
        .with(|p| p.desktop.as_ref().unwrap().profile.clone())
        .join("home");
    let store = Store::open(&home, cwd, allowed)?;
    let name = params["name"].as_str().unwrap_or_default();
    if !matches!(method, "get_mcp_servers" | "mcp_reload") && !store.allows(name) {
        return Err(Fault::new(
            "not_allowed",
            "This bot cannot manage that server.",
        ));
    }
    let action = params["action"].as_str().unwrap_or_default();
    let get = || store.get(name).ok_or_else(|| invalid("Server not found."));
    let result = match method {
        "get_mcp_servers" | "mcp_reload" => list(&store, lane, omp, budget).await?,
        "mcp_add" => {
            let scope = params["scope"].as_str().unwrap_or("user");
            let entry = store.change(name, "add", scope, &params["config"])?;
            let mut item = row(
                &store,
                name,
                scope,
                &entry,
                &config::read(&store.root, "mcp-auth.json")?,
            );
            if item["authState"] == "none" && oauth::challenge(&entry).await {
                item["authState"] = json!("required");
            }
            json!({"added":true,"server":item})
        }
        "mcp_action" if action == "adopt" => {
            if store.get(name).is_some() {
                return Err(invalid("Already installed."));
            }
            let (tool, entry) = store
                .imports()
                .remove(name)
                .ok_or_else(|| invalid("External server not found."))?;
            let scope = if tool == "Project" { "project" } else { "user" };
            store.change(name, action, scope, &entry)?;
            json!({"name":name,"action":action,"from":tool})
        }
        "mcp_action" if action == "unauth" => {
            let (_, entry) = get()?;
            let url = entry["url"]
                .as_str()
                .ok_or_else(|| invalid("This server has no saved sign-in."))?;
            config::update(&store.root, "mcp-auth.json", |doc| {
                doc.as_object_mut()
                    .and_then(|auth| auth.remove(url))
                    .ok_or_else(|| invalid("This server has no saved sign-in."))?;
                Ok(())
            })?;
            json!({"name":name,"action":action})
        }
        "mcp_action" if action == "reconnect" => {
            let (_, entry) = get()?;
            if !store.enabled(name, entry) || probe(&store.root, cwd, entry).await["ok"] != true {
                return Err(invalid("Connection failed."));
            }
            json!({"name":name,"action":action,"status":"connected"})
        }
        "mcp_action" if matches!(action, "remove" | "enable" | "disable") => {
            let scope = params["scope"].as_str().unwrap_or(get()?.0);
            store.change(name, action, scope, &Value::Null)?;
            json!({"name":name,"action":action})
        }
        "mcp_test" => {
            let entry = if params["config"].is_object() {
                config::input(&params["config"], None)?
            } else {
                let (_, entry) = get()?;
                if !store.enabled(name, entry) {
                    return Err(invalid("Server disabled."));
                }
                entry.clone()
            };
            probe(&store.root, cwd, &entry).await
        }
        "mcp_reauth" => {
            let (_, entry) = get()?;
            if !store.enabled(name, entry) || !matches!(config::transport(entry), "http" | "sse") {
                return Err(invalid("Sign-in requires an enabled HTTP or SSE server."));
            }
            let mut signed = oauth::sign_in(&store.root, name, entry, budget).await?;
            if signed["ok"] == true {
                let current = store.signed_in(name)?;
                let test = probe(&store.root, cwd, &current).await;
                signed["connected"] = test["ok"].clone();
                signed["toolCount"] = test["toolCount"].clone();
                signed["connectError"] = test["error"].clone();
            }
            signed
        }
        "mcp_reauth_cancel" => oauth::cancel(name),
        _ => return Err(invalid("Unsupported MCP request.")),
    };
    let change = match method {
        "mcp_reload" => json!({"all":true}),
        "mcp_add" | "mcp_action" => json!({"names":[params["name"]]}),
        "mcp_reauth" if result["ok"] == true => json!({"names":[params["name"]]}),
        _ => return Ok(result),
    };
    // A successful write stays successful even when another tab is closing.
    if let Err(error) = ctx.mcp_changed(&change).await {
        eprintln!("momo-core: MCP sync failed: {}", error.code);
    }
    Ok(result)
}

#[test]
fn mcp_session_info_only_decorates_matching_folder_rows() {
    let mut listing = json!({"servers":[{"name":"docs"},{"name":"other"}]});
    with_session(
        &mut listing,
        &json!({"backend":"codex","servers":[
            {"name":"unlisted","passed":true},{"name":"docs","passed":false,"reason":"not_allowed"}
        ]}),
    );
    assert_eq!(
        listing["servers"][0]["session"],
        json!({"backend":"codex","name":"docs","passed":false,"reason":"not_allowed"})
    );
    assert_eq!(listing["servers"][1], json!({"name":"other"}));
    assert_eq!(listing["servers"].as_array().unwrap().len(), 2);
}

pub(in crate::pool) fn start_refresh() {
    let root = momo_base::paths::momo_home().join(".momo");
    crate::hub::spawn(async move {
        loop {
            let Some(ctx) = super::super::ctx_of(super::super::DESKTOP) else {
                break;
            };
            if oauth::refresh(&root).await {
                let _ = ctx.mcp_changed(&json!({"all":true})).await;
            }
            tokio::time::sleep(Duration::from_secs(240)).await;
        }
    });
}

#[cfg(test)]
mod tests;
