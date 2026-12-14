//! Settings and approved app actions share one MCP route. Only an omp lane has
//! a live manager. Other lanes use the host worker and read changes next turn.
use super::{Ctx, Duration, Fault, R, Value, json, session};
use crate::sidecar::{LocalCommand, LocalLane};

pub(super) fn helper(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "get_mcp_servers" | "mcp_reload" => "folder.mcpServers",
        "mcp_add" => "mcp.add",
        "mcp_test" => "mcp.test",
        "mcp_reauth" => "mcp.signIn",
        "mcp_reauth_cancel" => "mcp.signInCancel",
        "mcp_action" => "mcp.action",
        _ => return None,
    })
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

async fn folder(lane: &LocalLane, method: &str, params: &Value, timeout: Duration) -> R<Value> {
    let (host, events) = crate::stock::desktop().ok_or_else(super::super::no_desktop)?;
    let request = crate::stock::request_in_process(&events, host, method, params, timeout);
    if method != "folder.mcpServers" {
        return request.await;
    }
    // An adapter may be switching or asleep. Its optional reachability report
    // must never hide the inventory from the folder.
    let own = lane.command(
        LocalCommand::internal(json!({"type":"get_session_mcp"})),
        timeout.min(Duration::from_secs(3)),
    );
    let (result, report) = tokio::join!(request, own);
    let mut list = result?;
    if let Ok(Some(reply)) = report
        && reply["success"] == true
    {
        with_session(&mut list, &reply["data"]);
    }
    Ok(list)
}

pub(super) async fn run(
    ctx: &Ctx,
    lane: &LocalLane,
    cwd: Option<&str>,
    route: (&str, &str),
    mut params: Value,
    timeout: Duration,
    omp: bool,
) -> R<Value> {
    let (method, helper) = route;
    if method == "mcp_add"
        && let Some(id) = params["config"]["preset"].as_str()
    {
        let config =
            crate::agentctl::app::catalog::mcp::resolve(id, params["config"]["input"].as_str())?;
        params["name"] = json!(id);
        params["scope"] = json!("user");
        params["config"] = config;
    }
    let allowed = cwd
        .and_then(crate::agentctl::service::bot_host_mcp)
        .flatten();
    if matches!(method, "mcp_add" | "mcp_action" | "mcp_test" | "mcp_reauth")
        && let Some(name) = params["name"].as_str()
        && let Some(allowed) = &allowed
        && !allowed.iter().any(|server| server == name)
    {
        return Err(Fault::new(
            "not_allowed",
            "This bot cannot manage that server.",
        ));
    }
    let result = if omp {
        session::bridge(lane, method, &params, timeout).await?
    } else {
        let cwd = cwd.ok_or_else(super::super::no_desktop)?;
        params["cwd"] = json!(cwd);
        params["hostMcp"] = json!(allowed);
        folder(lane, helper, &params, timeout).await?
    };
    if let Some(busy) = result["busy"].as_str() {
        return Err(Fault::new(
            "oauth_busy",
            format!("A sign-in for {busy} is already in progress."),
        ));
    }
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

/// Run separately because the desktop worker registration is process-wide.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires installed package omp and Bun on PATH"]
async fn mcp_adapter_app_add_is_visible_in_settings_without_a_bridge() {
    use crate::{
        agent::{BackendId, ProviderCliKind},
        pool, stock,
    };
    let (dir, ctx) = pool::desktop_resume::test_desktop();
    let cwd = dir.path().join("project");
    let agent = dir.path().join("agent");
    std::fs::create_dir(&cwd).unwrap();
    std::fs::create_dir(&agent).unwrap();
    let bin = std::env::home_dir().unwrap().join(".bun/bin/omp");
    let bridge =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../resources/gui-bridge");
    let (events, _hold, _frames) = crate::server::Events::capture();
    let _registry = crate::server::registry();
    super::desktop_launch::request_with(
        events.clone(),
        "stock.bind",
        json!({"bridgeDir":bridge,
        "env":{"HOME":dir.path(),"USERPROFILE":dir.path(),"PI_CODING_AGENT_DIR":agent,
        "PI_CONFIG_DIR":".omp-test","PATH":std::env::var("PATH").unwrap()}}),
        None,
    )
    .await
    .unwrap();
    stock::observe_install(stock::Installation::Present(Some(
        bin.to_string_lossy().into_owned(),
    )));
    let id = "mcp-adapter";
    let (task, mut calls) = crate::sidecar::register_test_bridge_lane(id);
    ctx.name_lane("held", Some(id.into()));
    crate::sidecar::unregister_test_lane(id);
    ctx.with(|p| {
        let e = p.entry_mut("held").unwrap();
        e.backend = Some(BackendId::ProviderCli(ProviderCliKind::Codex));
        e.cwd = Some(cwd.to_string_lossy().into_owned());
    });
    let app =
        |command| pool::desktop_control::command(&ctx, "held", command, Duration::from_secs(30));
    let add = app(json!({"type":"mcp_add","name":"docs","scope":"user","config":{"transport":"stdio","command":"test-docs"}})).await.unwrap();
    assert_eq!(add["data"]["added"], true, "{add}");
    let list = json!({"type":"get_mcp_servers","id":"list","cwd":"/wrong","hostMcp":[]});
    let settings = super::page(&ctx, "held", &json!({"command":list}))
        .await
        .unwrap();
    assert_eq!(settings["data"]["servers"][0]["name"], "docs", "{settings}");
    assert!(settings["data"]["servers"][0].get("offReason").is_none());
    assert_eq!(app(list).await.unwrap(), settings);
    assert!(agent.join("mcp.json").is_file());
    // The preset passes through the real writer. All four adapters read the
    // same change, including when a bot owner narrows its host access.
    use crate::agent::{
        DirectApiProvider,
        user_mcp::{UserMcp, UserMcpSource},
    };
    let added = super::page(
        &ctx,
        "held",
        &json!({"command":{"type":"mcp_add","name":"memory","config":{"preset":"memory"}}}),
    )
    .await
    .unwrap();
    assert_eq!(added["data"]["server"]["name"], "memory", "{added}");
    let check = |enabled: bool| {
        for backend in [
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            for allowed in [None, Some(vec!["docs".to_string()])] {
                let expected = enabled && allowed.is_none();
                let mut loaded = UserMcp::load(
                    &UserMcpSource {
                        agent_dir: agent.clone(),
                        allowed,
                    },
                    &cwd,
                    0,
                );
                loaded.keep_reachable(backend);
                assert_eq!(loaded.servers.iter().any(|s| s.name == "memory"), expected);
            }
        }
    };
    check(true);
    for action in ["disable", "enable", "remove"] {
        let reply =
            app(json!({"type":"mcp_action","action":action,"name":"memory","scope":"user"}))
                .await
                .unwrap();
        assert_eq!(reply["success"], true, "{reply}");
        check(action == "enable");
    }
    assert!(calls.try_recv().is_err());
    ctx.name_lane("held", None);
    task.await.unwrap();
    stock::close_all(&events).await;
}
