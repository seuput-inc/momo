//! Only host-selected configurations are eligible. Server and tool names are
//! literals checked before the first effect and never resolved from tool output.
use super::super::work::capabilities::{Capabilities, rank};
use super::{
    AgentControl, ControlTab, VerifiedCaller,
    budget::Checked,
    plan::{Plan, PtcTool},
};
use crate::agent::{
    ApprovalMode, SessionSpec, bot_guard, permission_scope,
    user_mcp::{
        Capability, CapabilityKind, CapabilityStatus, ReadOnlyMcp, UserMcp, UserMcpSkip,
        UserMcpSource,
    },
};
use crate::relock::Relock;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::Mutex;

async fn spec(ctl: &AgentControl, caller: &ControlTab) -> SessionSpec {
    // Only a live, matching host tab can attest to the mode. If its lane
    // disappears or cannot answer, neither probe nor start an MCP server.
    let mode = ctl
        .state_data(
            caller,
            serde_json::json!({"type":"get_settings","paths":["tools.approvalMode"]}),
        )
        .await
        .and_then(|data| {
            ApprovalMode::from_open_param(data["values"]["tools.approvalMode"].as_str()?)
        });
    let state = ctl.host.state();
    let current = state.enabled
        && state.tabs.iter().any(|t| {
            t.tab_id == caller.tab_id
                && t.lane_tab == caller.lane_tab
                && t.session_path == caller.session_path
                && t.backend == caller.backend
                && t.cwd == caller.cwd
                && t.device.is_none()
                && !t.viewing
                && !t.session_moved
                && t.status.is_up()
                && ctl.turn_scope_of(t).is_none()
        });
    let mut spec = SessionSpec::new(&caller.tab_id, &caller.cwd);
    spec.hosted = current;
    spec.approval_mode = mode.unwrap_or(ApprovalMode::ReadOnly);
    spec.backend = caller.backend;
    let bot = ctl.bot_of_folder(&caller.cwd);
    spec.bot_coordinator = bot.is_some();
    spec.user_mcp = Some(UserMcpSource {
        root: ctl.momo_home.join(".momo"),
        allowed: bot.and_then(|b| b.host_mcp),
    });
    spec
}

pub(super) async fn check_sources(
    ctl: &AgentControl,
    caller: &ControlTab,
    expected: &BTreeSet<String>,
) -> Checked<()> {
    // Re-resolve enabled servers, grants and credentials without reconnecting
    // to the network or executing a command during replay.
    let live = spec(ctl, caller).await;
    let current: BTreeSet<_> = UserMcp::plan_snapshot(&live).1.into_values().collect();
    if expected.is_subset(&current) {
        Ok(())
    } else {
        Err("not_in_plan")
    }
}

// Only use the names from the shared, sanitized inventory. Backend
// reachability does not describe the host transport. The host still
// checks the grants, credentials and approval mode for those names.
pub(super) fn server_names(inventory: &Capabilities) -> BTreeSet<String> {
    inventory
        .0
        .iter()
        .filter_map(|c| match &c.kind {
            CapabilityKind::Mcp { server } if server != "<invalid-mcp>" => Some(server.clone()),
            _ => None,
        })
        .collect()
}

// Exact server names and qualified tool names need no other server's
// tools/list. A free-text query can match descriptions on any server.
fn query_servers(names: BTreeSet<String>, query: &str) -> BTreeSet<String> {
    let query = query.to_ascii_lowercase();
    let qualified = query.strip_prefix("mcp__");
    let selected: BTreeSet<_> = names
        .iter()
        .filter(|name| {
            name.eq_ignore_ascii_case(&query)
                || qualified.is_some_and(|tool| {
                    tool.strip_prefix(&name.to_ascii_lowercase())
                        .is_some_and(|tail| tail.starts_with("__"))
                })
        })
        .cloned()
        .collect();
    if selected.is_empty() { names } else { selected }
}

#[cfg(test)]
#[test]
fn lazy_mcp_exact_queries_avoid_launching_unrelated_servers() {
    let all = BTreeSet::from(["docs".to_string(), "calendar".to_string()]);
    for query in ["docs", "DOCS", "mcp__docs__read"] {
        assert_eq!(
            query_servers(all.clone(), query),
            BTreeSet::from(["docs".to_string()])
        );
    }
    assert_eq!(query_servers(all.clone(), "search"), all);
}

pub(super) async fn capabilities(
    ctl: &AgentControl,
    caller: &ControlTab,
    query: &str,
    names: BTreeSet<String>,
) -> Checked<Vec<Capability>> {
    let spec = spec(ctl, caller).await;
    let names = query_servers(names, query);
    let (mut caps, tools, evidence) = UserMcp::discover_for_find(&spec, &names).await;
    for cap in &mut caps {
        if cap.status == CapabilityStatus::Deferred {
            if tools.iter().any(|t| t.kind == cap.kind) {
                cap.status = CapabilityStatus::Ready;
            }
            cap.call_hint = format!(
                "Search for tools on {} or test it with extensions.mcp_manage.",
                cap.name
            );
        }
    }
    for mut tool in tools {
        if let CapabilityKind::Mcp { server } = &tool.kind
            && tool.read_only
        {
            tool.call_hint = format!(
                "momo_ptc mcp server={server} tool={} arguments={{}}",
                tool.name
            );
        }
        caps.push(tool);
    }
    let caps = rank(&caps, query);
    let mut fingerprints = BTreeSet::new();
    for cap in &caps {
        if let CapabilityKind::Mcp { server } = &cap.kind {
            fingerprints.insert(evidence.get(server).ok_or("not_in_plan")?.clone());
        }
    }
    if !fingerprints.is_empty() {
        check_sources(ctl, caller, &fingerprints).await?;
        let _ = super::CHILD.try_with(|child| child.sources.relock().mcp.extend(fingerprints));
    }
    Ok(caps)
}

pub(super) async fn admitted(
    ctl: &AgentControl,
    caller: &VerifiedCaller,
    args: &Value,
) -> Checked<SessionSpec> {
    caller.check(ctl).map_err(|_| "caller_revoked")?;
    let state = ctl.host.state();
    let tab = state
        .tabs
        .iter()
        .find(|t| {
            t.tab_id == caller.tab
                && t.device.is_none()
                && std::path::Path::new(&t.cwd).is_absolute()
        })
        .ok_or("not_in_plan")?;
    let spec = spec(ctl, tab).await;
    caller.check(ctl).map_err(|_| "caller_revoked")?;
    if !spec.hosted || spec.approval_mode == ApprovalMode::ReadOnly {
        return Err("not_in_plan");
    }
    let server = args["server"].as_str().ok_or("not_in_plan")?;
    let tool = args["tool"].as_str().ok_or("not_in_plan")?;
    let name = format!("mcp__{server}__{tool}");
    if spec
        .user_mcp
        .as_ref()
        .and_then(|src| src.allowed.as_ref())
        .is_some_and(|a| !a.iter().any(|s| s == server))
        || (spec.bot_coordinator
            && bot_guard::refuses(&spec.cwd, &spec.cwd, &name, &args["arguments"]))
        || ctl.turn_scope_of(tab).is_some_and(|scope| {
            permission_scope::tool_refusal(scope.scope, &name, &args["arguments"]).is_some()
        })
    {
        return Err("not_in_plan");
    }
    Ok(spec)
}

// Distinct servers can run in parallel. Keep each connection for this
// plan only and serialize requests on the same stdio stream.
#[derive(Default)]
pub(super) struct Connections(BTreeMap<String, Mutex<ReadOnlyMcp>>);

fn unavailable(server: &str, spec: &SessionSpec) -> bool {
    // A configured server that failed to list its tools is not a missing
    // installation. It must fail closed even with a discovery condition.
    let config = UserMcp::for_plan(spec);
    !config.servers.iter().any(|s| s.name == server)
        && config.skipped.iter().all(|(name, reason)| {
            name != server
                || matches!(
                    reason,
                    UserMcpSkip::SignInNeeded
                        | UserMcpSkip::SignInExpired
                        | UserMcpSkip::CredentialSealed
                )
        })
}

impl Connections {
    pub(super) async fn preflight(
        &mut self,
        ctl: &AgentControl,
        caller: &VerifiedCaller,
        plan: &Plan,
    ) -> Checked<()> {
        if !plan.steps.iter().any(|s| s.tool == PtcTool::Mcp) {
            return Ok(());
        }
        let state = ctl.host.state();
        let tab = state
            .tabs
            .iter()
            .find(|t| t.tab_id == caller.tab && t.device.is_none())
            .ok_or("not_in_plan")?;
        let names = server_names(&ctl.capabilities(tab).await);
        for step in plan.steps.iter().filter(|s| s.tool == PtcTool::Mcp) {
            let spec = admitted(ctl, caller, &step.args).await?;
            let server = step.args["server"].as_str().ok_or("not_in_plan")?;
            let tool = step.args["tool"].as_str().ok_or("not_in_plan")?;
            if let std::collections::btree_map::Entry::Vacant(entry) = self.0.entry(server.into()) {
                let client = if names.contains(server) {
                    ReadOnlyMcp::connect(&spec, server).await
                } else {
                    None
                };
                let Some(client) = client else {
                    // An installation or sign-in may be conditional on discovery.
                    // No connection means this step can never issue a call.
                    if super::validate::guarded_server(&plan.steps, step)
                        && unavailable(server, &spec)
                    {
                        continue;
                    }
                    return Err("not_in_plan");
                };
                entry.insert(Mutex::new(client));
            }
            if !self
                .0
                .get_mut(server)
                .expect("admitted")
                .get_mut()
                .allows(tool)
            {
                return Err("not_in_plan");
            }
        }
        Ok(())
    }

    pub(super) async fn close(self) {
        futures_util::future::join_all(self.0.into_values().map(|v| v.into_inner().close())).await;
    }

    pub(super) async fn call(
        &self,
        ctl: &AgentControl,
        caller: &VerifiedCaller,
        args: &Value,
    ) -> Checked<(String, String)> {
        let server = args["server"].as_str().ok_or("not_in_plan")?;
        let tool = args["tool"].as_str().ok_or("not_in_plan")?;
        let mut client = self.0.get(server).ok_or("not_in_plan")?.lock().await;
        let empty = serde_json::json!({});
        let mut reply = client
            .call_checked(
                tool,
                args.get("arguments").unwrap_or(&empty),
                || async move { admitted(ctl, caller, args).await.ok() },
            )
            .await
            .ok_or("not_in_plan")?;
        if reply.is_error {
            return Err("tool_failed");
        }
        admitted(ctl, caller, args).await?;
        reply
            .output
            .truncate(reply.output.floor_char_boundary(super::budget::OUTPUT));
        Ok((reply.output, client.fingerprint().to_owned()))
    }
}
