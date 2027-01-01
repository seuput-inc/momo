use super::super::{test_support::*, *};
use super::*;
use crate::agent::user_mcp::{
    UserMcp, discover_mcp_tools,
    tests::{agent_dir, hosted_spec},
};
use std::fs;

struct Finder(SessionSpec);

impl ToolExecutor for Finder {
    fn list_tools(&self) -> Vec<ToolSchema> {
        ["momo_find", "momo_skill"]
            .map(|name| ToolSchema {
                name: name.into(),
                description: name.into(),
                input_schema: json!({"type":"object"}),
            })
            .to_vec()
    }

    fn execute(
        &self,
        call: ToolInvocation,
    ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
        assert_eq!(call.name, "momo_find");
        Box::pin(async {
            let servers = UserMcp::for_plan(&self.0)
                .servers
                .into_iter()
                .map(|s| s.name)
                .collect();
            let (_, hits, _) = UserMcp::discover_plan(&self.0, &servers).await;
            Ok(ToolExecutionResult {
                is_error: false,
                output: json!(hits.first()).to_string(),
            })
        })
    }
}

fn servers(count: usize, width: usize) -> (tempfile::TempDir, SessionSpec) {
    let mut config = json!({"mcpServers":{}});
    for i in 0..count {
        config["mcpServers"][format!("s{i}")] = json!({"command":"/bin/sh","args":["-c",r#"
            echo $$ >> launches
            read -r init
            echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18"}}'
            read -r notice
            read -r list
            echo "$list" >> requests
            cat listing
            read -r call
        "#]});
    }
    let dir = agent_dir(&config, &[]);
    let tools = (0..width)
        .map(|i| {
            json!({
                "name":format!("find{i}"),
                "description":"Search notes by author, date, subject and priority",
                "inputSchema":{"type":"object","properties":{"query":{
                    "type":"string","description":"Search terms ".repeat(96)
                }}}
            })
        })
        .collect::<Vec<_>>();
    fs::write(
        dir.path().join("listing"),
        format!(
            "{}\n",
            json!({"jsonrpc":"2.0","id":3,"result":{"tools":tools}})
        ),
    )
    .unwrap();
    let mut spec = hosted_spec(dir.path());
    spec.cwd = dir.path().into();
    spec.approval_mode = ApprovalMode::AutoApprove;
    spec.backend = Some(BackendId::DirectApi(DirectApiProvider::Anthropic));
    (dir, spec)
}

fn counts(spec: &SessionSpec) -> (usize, usize) {
    let log = |file| fs::read_to_string(spec.cwd.join(file)).unwrap_or_default();
    (
        log("launches").lines().count(),
        log("requests").matches("tools/list").count(),
    )
}

async fn run(spec: &SessionSpec, rounds: Vec<String>) -> Vec<DirectApiHttpRequest> {
    let transport = Arc::new(ScriptedSseTransport::new(rounds));
    let adapter =
        DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(Finder(spec.clone())))
            .with_api_key("test")
            .with_transport(transport.clone());
    let mut session = adapter.start(spec.clone()).await.unwrap();
    adapter
        .send_turn(&session, TurnInput::text("inspect"))
        .await
        .unwrap();
    finished_turn(session.events_mut().unwrap()).await;
    adapter.stop(&mut session).await.unwrap();
    transport.captured()
}

#[tokio::test]
async fn discovery_cost_with_twelve_servers() {
    let (_dir, spec) = servers(12, 32);
    let size = fs::metadata(spec.cwd.join("listing")).unwrap().len() as usize;
    let mut samples = vec![];
    for phase in ["cold", "warm"] {
        let (conn, list) = counts(&spec);
        let start = std::time::Instant::now();
        let requests = run(&spec, vec![scripted_round(&[])]).await;
        let elapsed = start.elapsed();
        let (connections, lists) = counts(&spec);
        let schema = requests[0].body["tools"].to_string();
        eprintln!(
            "{phase} init={} lists={} list_bytes={} provider_schema_bytes={} estimated_tokens={} first_scripted_turn={elapsed:?}",
            connections - conn,
            lists - list,
            (lists - list) * size,
            schema.len(),
            estimate_tokens(&schema)
        );
        samples.push((connections - conn, lists - list));
    }
    assert_eq!(samples, [(0, 0), (0, 0)]);
}

#[tokio::test]
async fn discovery_search_reuses_metadata_then_loads_one_live_schema() {
    let (_dir, spec) = servers(3, 3);
    let requests = run(
        &spec,
        vec![
            scripted_round(&[("find", "momo_find", "{}")]),
            scripted_round(&[("again", "momo_find", "{}")]),
            scripted_round(&[("load", LOAD, r#"{"names":["mcp__s0__find0"]}"#)]),
            scripted_round(&[]),
        ],
    )
    .await;
    assert_eq!(counts(&spec), (4, 4));
    assert!(!requests[0].body["tools"].to_string().contains("mcp__s0"));
    assert!(
        !requests[2].body["tools"]
            .to_string()
            .contains("Search terms")
    );
    assert_eq!(
        requests[3].body["tools"]
            .to_string()
            .matches("Search terms")
            .count(),
        96
    );
}

#[tokio::test]
async fn discovery_cli_cache_cannot_resurrect_revoked_or_replaced_metadata() {
    use crate::agent::ProviderCliKind::*;
    let (dir, mut spec) = servers(1, 1);
    let permissions = crate::agent::user_mcp::tests::bot_permissions(dir.path());
    spec.bot_coordinator = true;
    let list = |backend| discover_mcp_tools(&spec, BackendId::ProviderCli(backend));
    assert_eq!(list(ClaudeCode).await[0].name, "mcp__s0__find0");
    assert_eq!(list(Codex).await[0].when, list(Antigravity).await[0].when);
    assert_eq!(counts(&spec), (1, 1));
    fs::write(&permissions, "[]").unwrap();
    assert!(list(Codex).await.is_empty());
    let path = dir.path().join("listing");
    fs::write(
        &path,
        fs::read_to_string(&path)
            .unwrap()
            .replace("find0", "changed"),
    )
    .unwrap();
    fs::write(&permissions, "null").unwrap();
    assert_eq!(list(Antigravity).await[0].name, "mcp__s0__changed");
    let config = dir.path().join("mcp.json");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(&config, original.replace("echo $$", "echo $$ ")).unwrap();
    assert_eq!(list(Codex).await.len(), 1);
    fs::write(&config, original).unwrap();
    assert_eq!(list(ClaudeCode).await.len(), 1);
    assert_eq!(counts(&spec), (4, 4));
}

#[tokio::test]
async fn discovery_host_search_is_shared_by_omp_direct_and_cli_without_granting_access() {
    use crate::agent::ProviderCliKind::{Antigravity, ClaudeCode, Codex};
    let (dir, mut spec) = servers(1, 1);
    let names = BTreeSet::from(["s0".to_string()]);
    let direct = spec.backend.unwrap();
    spec.backend = Some(BackendId::Omp);
    assert!(UserMcp::discover_plan(&spec, &names).await.1.is_empty());
    assert!(discover_mcp_tools(&spec, BackendId::Omp).await.is_empty());
    assert_eq!(counts(&spec), (0, 0));
    for backend in [
        BackendId::ProviderCli(ClaudeCode),
        BackendId::Omp,
        BackendId::ProviderCli(Codex),
        BackendId::ProviderCli(Antigravity),
        direct,
    ] {
        spec.backend = Some(backend);
        let (_, tools, _) = UserMcp::discover_plan(&spec, &names).await;
        assert_eq!(tools[0].name, "mcp__s0__find0");
        assert_eq!(
            tools[0].call_hint.contains(LOAD),
            matches!(backend, BackendId::DirectApi(_))
        );
        assert_eq!(counts(&spec), (1, 1));
    }
    spec.backend = Some(BackendId::Omp);
    assert_eq!(discover_mcp_tools(&spec, BackendId::Omp).await.len(), 1);
    spec.approval_mode = ApprovalMode::ReadOnly;
    assert!(UserMcp::discover_plan(&spec, &names).await.1.is_empty());
    spec.approval_mode = ApprovalMode::AutoApprove;
    fs::write(
        dir.path().join("listing"),
        r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[]}}
"#,
    )
    .unwrap();
    assert!(UserMcp::discover_plan(&spec, &names).await.1.is_empty());
    assert_eq!(counts(&spec), (1, 1));
    spec.backend = Some(direct);
    assert!(UserMcp::discover_plan(&spec, &names).await.1.is_empty());
    assert_eq!(counts(&spec), (2, 2));
}
