//! Shared standalone and plan discovery. Only summaries cross this boundary.
use super::super::{
    AgentControl, ControlTab, Tool,
    fail::{Fail, R, fail},
    work::capabilities,
};
use crate::agent::BackendId;
use capabilities::{Capability, CapabilityKind, CapabilityStatus};
use serde_json::{Value, json};

fn row(cap: Capability) -> Value {
    use CapabilityStatus::*;
    let kind = match cap.kind {
        CapabilityKind::Skill => "skill",
        CapabilityKind::MomoTool => "tool",
        CapabilityKind::Mcp { .. } => "mcp",
    };
    let (status, hint) = match cap.status {
        Ready => ("ready", cap.call_hint.as_str()),
        Deferred => ("deferred", cap.call_hint.as_str()),
        SignInNeeded | CredentialSealed => {
            ("sign_in_needed", "Sign in to this MCP server in Settings.")
        }
        Expired => ("expired", "Sign in again to this MCP server in Settings."),
        NotInstalled => (
            "not_installed",
            "Check extensions.mcp_servers. If requested, use extensions.install_mcp outside a plan.",
        ),
        NotAllowed | Disabled | Reserved => {
            ("not_allowed", "Check the owner's MCP server permissions.")
        }
        Unsupported { .. } | Invalid | CommandValue => (
            "unsupported",
            "Check the server transport and configuration in Settings.",
        ),
    };
    let mut result = json!({"kind":kind,"name":cap.name,"when":Capability::summary(&cap.when),
        "status":status,"call_hint":hint,"read_only":cap.read_only});
    if let CapabilityKind::Mcp { server } = cap.kind {
        result["server"] = json!(server);
    }
    result
}

// Do not run a second, backend-specific tools/list for local hits. Only
// host discovery below can bind tools to a plan's server fingerprints.
async fn inventory(ctl: &AgentControl, caller: &ControlTab) -> capabilities::Capabilities {
    match caller.backend {
        None | Some(BackendId::Omp) => {
            capabilities::Capabilities(capabilities::find(ctl, caller, "", usize::MAX).await)
        }
        Some(_) => ctl.capabilities(caller).await,
    }
}

// Server descriptions must never affect the ranking of trusted hits.
fn local_hits(mut inventory: capabilities::Capabilities, query: &str) -> Vec<Capability> {
    inventory
        .0
        .retain(|c| !matches!(c.kind, CapabilityKind::Mcp { .. }));
    inventory.find(query, usize::MAX)
}

async fn skill_list(ctl: &AgentControl, caller: &ControlTab, args: &Value) -> R<Value> {
    let mut list = json!({"action":"list"});
    if let Some(scope) = args.get("scope") {
        list["scope"] = scope.clone();
    }
    let list = serde_json::from_value(list).map_err(|_| Fail::other("Invalid skill scope"))?;
    let response = ctl.skill_tool(caller, list).await?;
    serde_json::from_str(&response).map_err(|_| Fail::other("Invalid skill list"))
}

fn local_skill<'a>(list: &'a Value, cap: &Capability) -> Option<&'a Value> {
    let (scope, _) = cap.call_hint.split_once(' ')?;
    list["skills"]
        .as_array()?
        .iter()
        .find(|s| s["name"] == cap.name)
        .filter(|s| s["scope"] == scope && s.get("error").is_none())
}

// Explicit matching must not consume the session's automatic skill disclosure.
pub(in crate::agentctl::service) async fn skills(
    ctl: &AgentControl,
    caller: &ControlTab,
    args: &Value,
) -> R<Value> {
    let query = args["query"].as_str().unwrap_or_default().trim();
    if query.is_empty() {
        return fail("Provide a query to match skills.");
    }
    let list = skill_list(ctl, caller, args).await?;
    let matched: Vec<_> = local_hits(inventory(ctl, caller).await, query)
        .iter()
        .filter(|cap| cap.kind == CapabilityKind::Skill)
        .filter_map(|cap| local_skill(&list, cap))
        .collect();
    Ok(json!({"skills":matched}))
}

pub(in crate::agentctl::service) async fn find(
    ctl: &AgentControl,
    caller: &ControlTab,
    args: &Value,
) -> R<Value> {
    let query = args["query"].as_str().unwrap_or_default().trim();
    if query.is_empty()
        || caller.device.is_some()
        || caller.viewing
        || !std::path::Path::new(&caller.cwd).is_absolute()
        || ctl
            .host
            .state()
            .outside_callers
            .contains_key(&caller.tab_id)
        || caller.tab_id.starts_with("outside:")
    {
        return fail("Use a nonempty search query in a local session.");
    }
    let wants = |kind: &str| {
        args["kinds"]
            .as_array()
            .is_none_or(|a| a.iter().any(|v| v == kind))
    };
    let inventory = inventory(ctl, caller).await;
    let servers = super::mcp::server_names(&inventory);
    let mut result = json!({});
    if wants("skill") || wants("tool") {
        let hits = local_hits(inventory, query);
        if wants("skill") {
            let list = skill_list(ctl, caller, args).await?;
            result["skill"] = Value::Array(
                hits.iter()
                    .filter(|cap| cap.kind == CapabilityKind::Skill)
                    .filter_map(|cap| {
                        let mut entry = row(cap.clone());
                        if let Some(skill) = local_skill(&list, cap) {
                            let scope = skill["scope"].as_str()?;
                            entry["scope"] = json!(scope);
                            for key in ["version", "pack", "hidden"] {
                                if let Some(value) = skill.get(key) {
                                    entry[key] = value.clone();
                                }
                            }
                            entry["call_hint"] = json!(format!(
                                "momo_skill action=view scope={scope} name={}",
                                cap.name
                            ));
                        } else if !cap.call_hint.starts_with("momo skills get ") {
                            return None;
                        }
                        Some(entry)
                    })
                    .collect(),
            );
        }
        if wants("tool") {
            result["tool"] = Value::Array(
                hits.into_iter()
                    .filter(|cap| cap.kind == CapabilityKind::MomoTool)
                    .map(|mut cap| {
                        cap.read_only |=
                            matches!(Tool::from_name(&cap.name), Some(Tool::Result | Tool::Find));
                        row(cap)
                    })
                    .collect(),
            );
        }
    }
    if wants("mcp") {
        let mut caps = super::mcp::capabilities(ctl, caller, query, &servers)
            .await
            .map_err(Fail::other)?;
        if caps.is_empty() {
            caps.push(Capability {
                kind: CapabilityKind::Mcp {
                    server: query.into(),
                },
                name: query.into(),
                when: "MCP server".into(),
                status: CapabilityStatus::NotInstalled,
                call_hint: String::new(),
                read_only: false,
            });
        }
        caps.sort_by_key(|c| c.name != query);
        result["mcp"] = Value::Array(caps.into_iter().map(row).collect());
    }
    Ok(result)
}
