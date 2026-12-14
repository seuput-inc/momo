use super::*;
use crate::agent::{
    BackendId, DirectApiProvider, ProviderCliKind,
    user_mcp::{UserMcp, UserMcpSource},
};
use std::fs;

#[test]
fn settings_changes_reach_adapters_without_provider_files() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let open = || Store::open(home.path(), cwd.path(), None).unwrap();
    let source = UserMcpSource {
        root: open().root,
        allowed: None,
    };
    let draft = json!({"transport":"stdio","command":"native","args":["--token","secret"],"env":{"KEY":"private"}});
    for scope in ["user", "project"] {
        let entry = open().change("docs", "add", scope, &draft).unwrap();
        let store = open();
        assert_eq!(store.get("docs"), Some((scope, &entry)));
        let mut edit = config::edit(&entry);
        assert!(!edit.to_string().contains("secret") && !edit.to_string().contains("private"));
        edit["transport"] = json!("stdio");
        edit["edit"] = json!(true);
        assert_eq!(store.change("docs", "add", scope, &edit).unwrap(), entry);
        edit["command"] = json!("another");
        assert!(store.change("docs", "add", scope, &edit).is_err());
        for action in ["disable", "enable", "remove"] {
            store.change("docs", action, scope, &Value::Null).unwrap();
            for backend in [
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                BackendId::ProviderCli(ProviderCliKind::Antigravity),
                BackendId::ProviderCli(ProviderCliKind::Codex),
                BackendId::DirectApi(DirectApiProvider::Anthropic),
            ] {
                let mut active = UserMcp::load(&source, cwd.path(), 0);
                active.keep_reachable(backend);
                assert_eq!(active.servers.len(), usize::from(action == "enable"));
            }
        }
    }
    for dir in [home.path(), cwd.path()] {
        assert!(dir.join(".momo/mcp.json").is_file());
        assert!(!dir.join(".omp").exists());
        assert!(!dir.join(".mcp.json").exists());
    }
}

#[test]
fn only_explicit_import_activates_a_definition_and_never_changes_its_source() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let legacy = home.path().join(".omp/agent");
    fs::create_dir_all(&legacy).unwrap();
    let text = r#"{"mcpServers":{"legacy":{"command":"docs"}}}"#;
    fs::write(legacy.join("mcp.json"), text).unwrap();
    fs::create_dir(home.path().join(".codex")).unwrap();
    fs::write(
        home.path().join(".codex/config.toml"),
        "[mcp_servers.docs]\nurl='https://example.test'\nbearer_token_env_var='DOCS_KEY'",
    )
    .unwrap();
    let store = Store::open(home.path(), cwd.path(), None).unwrap();
    let imports = store.imports();
    assert_eq!(
        imports["docs"].1["headers"]["Authorization"],
        "Bearer ${DOCS_KEY}"
    );
    assert!(store.get("legacy").is_none());
    store
        .change("legacy", "adopt", "user", &imports["legacy"].1)
        .unwrap();
    let scoped = Store::open(home.path(), cwd.path(), Some(vec![])).unwrap();
    assert!(!scoped.enabled("legacy", scoped.get("legacy").unwrap().1));
    assert!(
        scoped
            .change("legacy", "remove", "user", &Value::Null)
            .is_err()
    );
    store
        .change("legacy", "remove", "user", &Value::Null)
        .unwrap();
    assert_eq!(fs::read_to_string(legacy.join("mcp.json")).unwrap(), text);
}
#[cfg(unix)]
#[test]
fn refuses_redirected_writes_and_invalid_documents() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let old = cwd.path().join(".omp");
    fs::create_dir(&old).unwrap();
    std::os::unix::fs::symlink(&old, cwd.path().join(".momo")).unwrap();
    let store = Store::open(home.path(), cwd.path(), None).unwrap();
    let draft = json!({"transport":"stdio","command":"sample"});
    assert!(store.change("docs", "add", "project", &draft).is_err());
    assert!(!old.join("mcp.json").exists());
    fs::create_dir(&store.root).unwrap();
    fs::write(store.root.join("mcp.json"), "{oops").unwrap();
    assert!(store.change("docs", "add", "user", &draft).is_err());
    assert_eq!(
        fs::read_to_string(store.root.join("mcp.json")).unwrap(),
        "{oops"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_test_lists_tools_without_installing() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"while read -r line; do
        case "$line" in
          *tools/list*) echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[{"name":"lookup"}]}}';;
          *notifications*) ;;
          *) echo '{"jsonrpc":"2.0","id":1,"result":{}}';;
        esac
    done"#;
    let entry = json!({"command":"sh","args":["-c",script]});
    let result = probe(&dir.path().join(".momo"), dir.path(), &entry).await;
    assert_eq!(result["toolNames"], json!(["lookup"]), "{result}");
    assert!(!dir.path().join(".omp").exists());
    assert!(!dir.path().join(".momo").exists());
}

#[test]
fn signing_in_replaces_stale_authorization_only_for_an_unchanged_server() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let open = || Store::open(home.path(), cwd.path(), None).unwrap();
    let draft = json!({"transport":"http","url":"https://example.test","headers":{"authorization":"old","other":"kept"}});
    open().change("example", "add", "user", &draft).unwrap();
    let before = open();
    let entry = before.signed_in("example").unwrap();
    assert_eq!(entry["headers"], json!({"other":"kept"}));
    assert_eq!(entry["auth"]["type"], "oauth");
    assert!(before.signed_in("example").is_err());
    assert_eq!(open().get("example").unwrap().1, &entry);
}

#[tokio::test]
async fn probe_follows_a_local_sse_endpoint_and_lists_tools() {
    use momo_base::http::test_support::read_request;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!("http://{}/sse", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert!(read_request(&mut stream).await.starts_with(b"GET /sse "));
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: endpoint\ndata: /messages?id=test\n\n").await.unwrap();
        for method in ["initialize", "notifications/initialized", "tools/list"] {
            let (mut post, _) = listener.accept().await.unwrap();
            let request = String::from_utf8(read_request(&mut post).await).unwrap();
            assert!(request.starts_with("POST /messages?id=test "));
            let message: Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(message["method"], method);
            post.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            if let Some(id) = message.get("id") {
                let data = json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{"name":"docs"}]}});
                stream
                    .write_all(format!("event: message\ndata: {data}\n\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let entry = json!({"type":"sse","url":url});
    let result = timeout(
        Duration::from_secs(10),
        probe(&dir.path().join(".momo"), dir.path(), &entry),
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(result["toolNames"], json!(["docs"]));
}

#[test]
fn project_configuration_off_is_visible_but_never_active() {
    let home = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let open = || Store::open(home.path(), cwd.path(), None).unwrap();
    let draft = json!({"transport":"stdio","command":"sample"});
    open().change("same", "add", "user", &draft).unwrap();
    for name in ["same", "only"] {
        open().change(name, "add", "project", &draft).unwrap();
    }
    config::update(&open().root, "mcp.json", |doc| {
        doc["enableProjectConfig"] = json!(false);
        Ok(())
    })
    .unwrap();
    let store = open();
    assert_eq!(store.get("same").unwrap().0, "user");
    let (scope, entry) = store.get("only").unwrap();
    assert!(!store.enabled("only", entry));
    let item = row(&store, "only", scope, entry, &json!({}));
    assert_eq!(item["offReason"]["kind"], "projectConfigOff");
    assert!(item.get("edit").is_none());
}
