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
    let home = hello["homeMcp"] == true;
    let caller = if home {
        assert!(hello.get("sessionLease").is_none());
        "outside:home.mcp#1"
    } else {
        assert_eq!(hello["sessionLease"], "fixture");
        "worker"
    };
    send(
        &mut w,
        json!({"id":hello["id"],"ok":true,"result":{"caller":caller}}),
    )
    .await;
    while let Some(line) = input.next_line().await.unwrap() {
        let req: Value = serde_json::from_str(&line).unwrap();
        let result = match (req["method"].as_str(), req["tool"].as_str()) {
            (Some("hostTools"), _) => json!([
                {"name":"momo_session_open","inputSchema":{"type":"object"}},
                {"name":"momo_home_search","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
                {"name":"momo_home_read","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
                {"name":"momo_home_links","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},
                {"name":"momo_home_propose","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":false}},
            ]),
            (Some("tool"), Some(name)) if home => {
                events.send("home").unwrap();
                let data = match name {
                    "momo_home_search" if req["args"]["query"] == "needle" => {
                        json!({"hits":[{"ref":"ticket"}]})
                    }
                    "momo_home_read" if req["args"]["ref"] == "ticket" => json!({"text":"needle"}),
                    "momo_home_links" if req["args"]["ref"] == "ticket" => {
                        json!({"backlinks":[{"title":"Source"}]})
                    }
                    _ => panic!("unexpected forwarded request {req}"),
                };
                json!({"text":data.to_string(),"isError":false})
            }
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
    run_server(false).await;
}

#[tokio::test]
async fn home_mcp_only_lists_and_invokes_the_three_reads_on_one_socket() {
    run_server(true).await;
}

async fn exercise_home(
    cli: &mut tokio::process::Child,
    received: &mut mpsc::UnboundedReceiver<&str>,
) -> io::Result<()> {
    let mut stdin = cli.stdin.take().unwrap();
    let mut replies = BufReader::new(cli.stdout.take().unwrap()).lines();
    let mut rpc = async |method: &str, params: Value| {
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","method":method,"id":1,"params":params}),
        )
        .await;
        next_reply(&mut replies).await
    };
    let init = rpc("initialize", json!({"protocolVersion":"2025-06-18"})).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    let list = rpc("tools/list", json!({})).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    for (tool, name) in tools
        .iter()
        .zip(["momo_home_search", "momo_home_read", "momo_home_links"])
    {
        assert_eq!(tool["name"], name);
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
    }
    for name in [
        "momo_home_propose",
        "momo_session_open",
        "momo_bot",
        "momo_app",
        "momo_ptc",
        "momo_home_read ",
    ] {
        let denied = rpc("tools/call", json!({"name":name})).await;
        assert_eq!(denied["error"]["code"], -32602);
    }
    let mut call = async |name: &str, arguments: Value| {
        let reply = rpc("tools/call", json!({"name":name,"arguments":arguments})).await;
        assert_eq!(reply["result"]["isError"], false);
        serde_json::from_str::<Value>(reply["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let hits = call("momo_home_search", json!({"query":"needle"})).await;
    let args = json!({"ref":hits["hits"][0]["ref"]});
    assert_eq!(call("momo_home_read", args.clone()).await["text"], "needle");
    assert_eq!(
        call("momo_home_links", args).await["backlinks"][0]["title"],
        "Source"
    );
    assert_eq!(received.len(), 3);
    drop(stdin);
    assert!(cli.wait().await?.success());
    Ok(())
}

async fn run_server(home: bool) {
    let root = std::env::temp_dir().join(format!("momo-mcp-test-{}-{home}", std::process::id()));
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
        let path = format!(r"\\.\pipe\momo-mcp-test-{}-{home}", std::process::id());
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
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_momo"));
    if home {
        command.arg("home").env_remove("MOMO_SESSION_LEASE");
    } else {
        command.env("MOMO_SESSION_LEASE", "fixture");
    }
    let mut cli = command
        .arg("mcp")
        .env("SSH_TTY", "/dev/fixture")
        .env("MOMO_SOCKET", path)
        .env("MOMO_CONTROL_DIR", &root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        if home {
            exercise_home(&mut cli, &mut received).await
        } else {
            exercise(&mut cli, &mut received).await
        }
    })
    .await;
    server.abort();
    let _ = server.await;
    std::fs::remove_dir_all(root).unwrap();
    result.unwrap().unwrap();
}
