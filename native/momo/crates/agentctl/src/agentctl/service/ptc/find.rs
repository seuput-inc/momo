//! Shared standalone and plan discovery. Only trusted tool metadata can expand a call hint.
use super::super::{
    AgentControl, ControlTab, Tool,
    fail::{Fail, R, fail},
    work::capabilities,
};
use crate::agent::{BackendId, ToolSchema};
use crate::agentctl::app::{
    PortPorts, catalog,
    control::{Action, Registry},
};
use capabilities::{Capability, CapabilityKind, CapabilityStatus};
use serde_json::{Value, json};
use std::sync::LazyLock;

// Bound the serialized hint (including JSON escaping) once per response.
pub(super) const HINT_BYTES: usize = 384;

static TOOLS: LazyLock<Vec<ToolSchema>> = LazyLock::new(|| {
    let tools = serde_json::from_value(super::super::desktop::host_tools(true))
        .expect("desktop tool schemas");
    let (mut host, gui) = super::super::split_host_tools(tools, vec![]);
    host.extend(gui);
    host
});
static ACTIONS: LazyLock<Registry<PortPorts>> = LazyLock::new(catalog::shipped);

fn signature(schema: &Value) -> String {
    let required = schema["required"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut fields = Vec::new();
    let Some(properties) = schema["properties"].as_object() else {
        return "{}".into();
    };
    for (key, prop) in properties {
        let optional = !required.iter().any(|k| k == key);
        let array = prop["type"] == "array";
        let item = if array { &prop["items"] } else { prop };
        let mut values = if let Some(options) = item["enum"].as_array() {
            let mut values = options
                .iter()
                .filter_map(Value::as_str)
                .take(8)
                .collect::<Vec<_>>()
                .join("|");
            if options.len() > 8 {
                values.push_str("|…");
            }
            values
        } else if !optional || properties.len() <= 6 {
            item["type"].as_str().unwrap_or("value").to_owned()
        } else {
            continue;
        };
        if array {
            values = format!("[{values}]");
        }
        let suffix = if optional { "?" } else { "" };
        fields.push(format!("{key}{suffix}: {values}"));
    }
    format!("{{{}}}", fields.join(", "))
}

fn expand(cap: &mut Capability, shape: String, description: &str) {
    let mut hint = format!("{} {shape}", cap.name);
    if serde_json::to_vec(&hint).unwrap().len() > HINT_BYTES {
        return;
    }
    // The first sentence already appears in "when". Add complete usage notes only.
    for sentence in description
        .lines()
        .flat_map(|line| line.split_inclusive(". "))
        .skip(1)
    {
        let next = format!("{hint} {}", sentence.trim());
        if serde_json::to_vec(&next).unwrap().len() > HINT_BYTES {
            break;
        }
        hint = next;
    }
    cap.call_hint = hint;
}

fn app_hit(
    inventory: &capabilities::Capabilities,
    query: &str,
) -> Option<(Capability, &'static Action<PortPorts>)> {
    if !query.contains('.') {
        return None;
    }
    let action = ACTIONS.get(&query.to_ascii_lowercase())?;
    if action.run.is_none() || action.full_only.is_some() {
        return None;
    }
    let app = inventory
        .0
        .iter()
        .find(|c| c.kind == CapabilityKind::MomoTool && c.name == Tool::App.name())?;
    Some((app.clone(), action))
}

fn tool_rows(
    hits: Vec<Capability>,
    query: &str,
    app: Option<(Capability, &Action<PortPorts>)>,
) -> Vec<Value> {
    let mut tools: Vec<_> = hits
        .into_iter()
        .filter(|cap| cap.kind == CapabilityKind::MomoTool)
        .collect();
    let query = query.to_ascii_lowercase();
    let query = capabilities::identifier(&query);
    // The shared "momo" word scores every host tool. A qualified lookup
    // wants one name or a family, while "momo" still browses the catalog.
    if let Some(subject) = query
        .strip_prefix("momo_")
        .or_else(|| query.strip_prefix("momo "))
    {
        if tools.iter().any(|cap| cap.name == query) {
            tools.retain(|cap| cap.name == query);
        } else if tools.iter().any(|cap| cap.name.starts_with(query)) {
            tools.retain(|cap| cap.name.starts_with(query));
        } else {
            // Keep shorthand searches like momo_image useful without matching on "momo".
            tools = capabilities::rank(&tools, subject);
        }
    }
    // An exact action may not occur in the short momo_app summary.
    if let Some((mut cap, action)) = app {
        let args = signature(&action.args);
        cap.when = action.description.clone();
        expand(
            &mut cap,
            format!(
                "{{action: {}, args: {args}}} [{}]",
                action.id,
                action.tier.as_str()
            ),
            &action.description,
        );
        if let Some(existing) = tools.iter_mut().find(|c| c.name == cap.name) {
            *existing = cap;
        } else {
            tools.push(cap);
        }
    } else if let Some((first, rest)) = tools.split_first_mut() {
        // rank() places exact and substring hits ahead of description hits.
        // A single media hit can also come from a translated term (e.g. 효과음).
        // Other partial hits require a complete, unambiguous name component.
        let strong = first.name == query
            || (rest.is_empty()
                && matches!(
                    Tool::from_name(&first.name),
                    Some(Tool::GenerateImage | Tool::GenerateSound)
                ))
            || (query.len() >= 4
                && (first.name.split('_').any(|part| part == query)
                    || first.name.strip_prefix("momo_") == Some(query))
                && !rest.iter().any(|c| c.name.contains(query)));
        if strong && let Some(schema) = TOOLS.iter().find(|s| s.name == first.name) {
            expand(first, signature(&schema.input_schema), &schema.description);
        }
    }
    tools
        .into_iter()
        .map(|mut cap| {
            cap.read_only |= matches!(Tool::from_name(&cap.name), Some(Tool::Result | Tool::Find));
            row(cap)
        })
        .collect()
}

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
        let app = if wants("tool") && ctl.host.caps().app_ports {
            app_hit(&inventory, query)
        } else {
            None
        };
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
            result["tool"] = Value::Array(tool_rows(hits, query, app));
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
