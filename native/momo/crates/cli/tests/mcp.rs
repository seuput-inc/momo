//! A real stdio MCP process and independently authenticated host connections.
use serde_json::{Value, json};
use std::{io, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

async fn send(writer: &mut (impl AsyncWrite + Unpin), value: Value) {
    writer
        .write_all(format!("{value}\n").as_bytes())
        .await
        .unwrap();
}
async fn host(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    events: mpsc::UnboundedSender<&'static str>,
) {
    let (r, mut w) = tokio::io::split(stream);
    let mut input = BufReader::new(r).lines();
    let hello: Value = serde_json::from_str(&input.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(hello["sessionLease"], "fixture");
    send(
        &mut w,
        json!({"id":hello["id"],"ok":true,"result":{"caller":"worker"}}),
    )
    .await;
    let Some(line) = input.next_line().await.unwrap() else {
        return;
    };
    let req: Value = serde_json::from_str(&line).unwrap();
    let result = match (req["method"].as_str(), req["tool"].as_str()) {
        (Some("hostTools"), _) => json!([
            {"name":"momo_session_open","inputSchema":{"type":"object"}},
            {"name":"momo_home_search","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
            {"name":"momo_home_read","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
            {"name":"momo_home_links","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
            {"name":"momo_home_propose","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":false}},
        ]),
        (Some("tool"), Some("momo_session_open")) => {
            assert_eq!(req["args"]["item"], "#1");
            json!({"text":"Item #1 held."})
        }
        (Some("tool"), Some("momo_session_result")) => {
            events.send("waiting").unwrap();
            assert!(input.next_line().await.unwrap().is_none());
            events.send("disconnected").unwrap();
            return;
        }
        other => panic!("unexpected {other:?}"),
    };
    send(&mut w, json!({"id":req["id"],"ok":true,"result":result})).await;
}

async fn next_reply(
    reader: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) -> Value {
    serde_json::from_str(&reader.next_line().await.unwrap().expect("MCP reply")).unwrap()
}

async fn exercise(
    cli: &mut tokio::process::Child,
    received: &mut mpsc::UnboundedReceiver<&str>,
) -> io::Result<()> {
    let mut stdin = cli.stdin.take().unwrap();
    let mut replies = BufReader::new(cli.stdout.take().unwrap()).lines();
    let init = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
    send(&mut stdin, init).await;
    assert_eq!(
        next_reply(&mut replies).await["result"]["protocolVersion"],
        "2025-06-18"
    );

    let wait = json!({"jsonrpc":"2.0","id":"wait","method":"tools/call","params":{
        "name":"momo_session_result", "arguments":{"wait":true}
    }});
    send(&mut stdin, wait.clone()).await;
    assert_eq!(received.recv().await, Some("waiting"));

    stdin.write_all(b"{\n").await?;
    let bad = next_reply(&mut replies).await;
    assert_eq!(bad["error"]["code"], -32700);
    assert!(bad["id"].is_null());
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    send(&mut stdin, list.clone()).await;
    let reply = next_reply(&mut replies).await;
    let tools = &reply["result"]["tools"];
    assert_eq!(tools[0]["name"], "momo_session_open");
    for (i, read) in [false, true, true, true, false].into_iter().enumerate() {
        assert_eq!(tools[i]["annotations"]["readOnlyHint"], read);
    }
    let open = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"momo_session_open","arguments":{"item":"#1"}
    }});
    send(&mut stdin, open).await;
    let opened = next_reply(&mut replies).await;
    assert_eq!(opened["id"], 3);
    assert_eq!(opened["result"]["content"][0]["text"], "Item #1 held.");

    let cancel =
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"wait"}});
    send(&mut stdin, cancel).await;
    assert_eq!(received.recv().await, Some("disconnected"));
    send(&mut stdin, wait).await;
    assert_eq!(received.recv().await, Some("waiting"));

    // A half-closed batch still receives its fast reply. The abandoned wait is then disconnected.
    send(&mut stdin, list).await;
    drop(stdin);
    assert_eq!(next_reply(&mut replies).await["id"], 2);
    assert_eq!(received.recv().await, Some("disconnected"));
    assert!(cli.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn a_wait_leaves_other_tools_responsive_and_cancel_closes_only_its_connection() {
    let root = std::env::temp_dir().join(format!("momo-mcp-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let token = root.join("token");
    std::fs::write(&token, b"test-token\n").unwrap();
    let (events, mut received) = mpsc::unbounded_channel();
    #[cfg(unix)]
    let (path, server) = {
        use std::os::unix::fs::PermissionsExt;
        let socket = root.join("s");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        for (file, mode) in [(&root, 0o700), (&token, 0o600), (&socket, 0o600)] {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        (
            socket.display().to_string(),
            tokio::spawn(async move {
                loop {
                    let (s, _) = listener.accept().await.unwrap();
                    tokio::spawn(host(s, events.clone()));
                }
            }),
        )
    };
    #[cfg(windows)]
    let (path, server) = {
        use tokio::net::windows::named_pipe::ServerOptions;
        let path = format!(r"\\.\pipe\momo-mcp-test-{}", std::process::id());
        let mut next = ServerOptions::new()
            .first_pipe_instance(true)
            .create(&path)
            .unwrap();
        (
            path.clone(),
            tokio::spawn(async move {
                loop {
                    next.connect().await.unwrap();
                    let listening = ServerOptions::new().create(&path).unwrap();
                    tokio::spawn(host(
                        std::mem::replace(&mut next, listening),
                        events.clone(),
                    ));
                }
            }),
        )
    };
    let mut cli = tokio::process::Command::new(env!("CARGO_BIN_EXE_momo"))
        .arg("mcp")
        .env("SSH_TTY", "/dev/fixture")
        .env("MOMO_SOCKET", path)
        .env("MOMO_CONTROL_DIR", &root)
        .env("MOMO_SESSION_LEASE", "fixture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let result =
        tokio::time::timeout(Duration::from_secs(10), exercise(&mut cli, &mut received)).await;
    server.abort();
    let _ = server.await;
    std::fs::remove_dir_all(root).unwrap();
    result.unwrap().unwrap();
}
