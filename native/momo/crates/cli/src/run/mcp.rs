//! The stdio reader stays responsive while independent, cancellable control connections wait for tools.
use super::*;
use std::io::{self, BufRead};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

// Match the host control server's default per-client in-flight limit.
const MAX_PENDING: usize = 16;

pub(super) fn serve(io: &mut Io) -> Result<(), String> {
    let Some(proof) = io.env.get("MOMO_SESSION_LEASE") else {
        return Err("Momo MCP requires a running Momo session.".into());
    };
    let (endpoint, hello) =
        session_hello(None, None, Some(proof), io).map_err(|why| why.message)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    // Authenticate before advertising any MCP capabilities. Each tool connection authenticates again.
    drop(runtime.block_on(session(&endpoint.path, &hello))?);
    let (send, input) = mpsc::channel(MAX_PENDING);
    std::thread::scope(|scope| {
        let stdin = &mut *io.stdin;
        let reader = scope.spawn(move || -> Result<(), String> {
            let mut input = io::BufReader::new(stdin);
            loop {
                let mut line = Vec::new();
                let n = (&mut input)
                    .take((MAX_FRAME_BYTES + 1) as u64)
                    .read_until(b'\n', &mut line)
                    .map_err(|e| e.to_string())?;
                if n == 0 {
                    return Ok(());
                }
                if n > MAX_FRAME_BYTES {
                    return Err("MCP request exceeds the frame limit.".into());
                }
                if send.blocking_send(line).is_err() {
                    return Ok(());
                }
            }
        });
        runtime.block_on(dispatch(input, io.stdout, &endpoint.path, &hello))?;
        reader.join().map_err(|_| "MCP input reader stopped.")?
    })
}

// A successful foreground Claude Bash call. Preserve all other fields,
// including stderr. A non-zero diff may be marked as success with an
// interpreted return code, so never replace an interpreted result.
fn bash_result(event: &Value) -> Option<Value> {
    let response = &event["tool_response"];
    let output = response["stdout"].as_str()?;
    if event["hook_event_name"] != "PostToolUse"
        || event["tool_name"] != "Bash"
        || response["interrupted"] != false
        || response["isImage"] != false
        || !response["returnCodeInterpretation"].is_null()
        || !response["backgroundTaskId"].is_null()
        || !response["persistedOutputPath"].is_null()
        || response.get("exitCode").is_some_and(|code| code != 0)
        || output.len() < 4096
    {
        return None;
    }
    Some(json!({"method":"tool","tool":"momo_output","args":{
        "command":event["tool_input"]["command"].as_str()?,
        "result":{"exit_code":0,"output":output}
    }}))
}

pub(super) fn output_hook(io: &mut Io) -> Option<Value> {
    let mut event: Value = serde_json::from_reader(io.stdin.take(MAX_FRAME_BYTES as u64)).ok()?;
    let query = bash_result(&event)?;
    let (endpoint, hello) =
        session_hello(None, None, Some(io.env.get("MOMO_SESSION_LEASE")?), io).ok()?;
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?
        .block_on(async {
            let mut stream = session(&endpoint.path, &hello).await.ok()?;
            exchange(&mut stream, 2, query).await.ok()
        })?;
    if result["isError"] != false || result["text"].as_str()?.is_empty() {
        return None;
    }
    event["tool_response"]["stdout"] = result["text"].clone();
    Some(
        json!({"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":event["tool_response"]}}),
    )
}

type RpcResult = Result<Value, (i32, String)>;

fn respond(output: &mut dyn Write, id: &Value, result: RpcResult) -> Result<(), String> {
    let frame = match result {
        Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
        Err((code, message)) => {
            json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
        }
    };
    writeln!(output, "{frame}")
        .and_then(|()| output.flush())
        .map_err(|e| e.to_string())
}

async fn dispatch(
    mut input: mpsc::Receiver<Vec<u8>>,
    output: &mut dyn Write,
    path: &str,
    hello: &Frame,
) -> Result<(), String> {
    let mut calls: JoinSet<(Value, RpcResult)> = JoinSet::new();
    let mut pending = HashMap::<String, tokio::task::AbortHandle>::new();
    let mut closing = false;
    let grace = tokio::time::sleep(std::time::Duration::ZERO);
    tokio::pin!(grace);
    loop {
        let line = tokio::select! {
            completed = calls.join_next_with_id(), if !calls.is_empty() => {
                if let Some(Ok((task, (id, result)))) = completed {
                    let key = id.to_string();
                    if pending.get(&key).is_some_and(|handle| handle.id() == task) {
                        pending.remove(&key);
                        respond(output, &id, result)?;
                    }
                }
                if closing && calls.is_empty() { return Ok(()); }
                continue;
            }
            line = input.recv(), if !closing => match line {
                Some(line) => line,
                None if calls.is_empty() => return Ok(()),
                None => {
                    // A piped batch can close stdin before reading its replies. Flush ready work, then
                    // drop remaining control connections so a disconnected client cannot strand a wait.
                    closing = true;
                    grace.as_mut().reset(tokio::time::Instant::now() + std::time::Duration::from_secs(1));
                    continue;
                }
            },
            () = &mut grace, if closing => return Ok(()),
        };
        let Ok(req) = serde_json::from_slice::<Value>(&line) else {
            respond(output, &Value::Null, Err((-32700, "Parse error".into())))?;
            continue;
        };
        let method = req["method"].as_str().unwrap_or("");
        let Some(id) = req.get("id") else {
            if method == "notifications/cancelled"
                && let Some(key) = req["params"].get("requestId")
                && let Some(handle) = pending.remove(&key.to_string())
            {
                handle.abort();
            }
            continue;
        };
        let result = match method {
            "initialize" => {
                let version = req["params"]["protocolVersion"]
                    .as_str()
                    .filter(|v| {
                        matches!(
                            *v,
                            "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                        )
                    })
                    .unwrap_or("2025-11-25");
                Ok(
                    json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"momo","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            "ping" => Ok(json!({})),
            "tools/list" | "tools/call" => {
                let key = id.to_string();
                if pending.contains_key(&key) {
                    Err((-32600, "Request ID already in use.".into()))
                } else if pending.len() >= MAX_PENDING {
                    Err((-32000, "Too many concurrent Momo tool requests.".into()))
                } else {
                    let (path, hello, id) = (path.to_owned(), hello.clone(), id.clone());
                    let task = calls.spawn(async move {
                        let result = tool(&path, hello, &req).await.map_err(|why| (-32000, why));
                        (id, result)
                    });
                    pending.insert(key, task);
                    continue;
                }
            }
            _ => Err((-32601, format!("Unknown MCP method {method}"))),
        };
        respond(output, id, result)?;
    }
}

#[cfg(unix)]
async fn connect(path: &str) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    tokio::net::UnixStream::connect(path).await
}

#[cfg(windows)]
async fn connect(path: &str) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            Err(e) if e.raw_os_error() == Some(231) && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            result => return result,
        }
    }
}

async fn session(
    path: &str,
    hello: &Frame,
) -> Result<BufReader<impl AsyncRead + AsyncWrite + Unpin>, String> {
    let mut stream = BufReader::new(connect(path).await.map_err(|e| e.to_string())?);
    let result = exchange(&mut stream, 1, Value::Object(hello.clone())).await?;
    if result["caller"]
        .as_str()
        .is_none_or(|id| id.starts_with("outside:"))
    {
        return Err("Momo did not authenticate the session lease".into());
    }
    Ok(stream)
}

async fn tool(path: &str, hello: Frame, req: &Value) -> Result<Value, String> {
    let mut stream = session(path, &hello).await?;
    if req["method"] == "tools/list" {
        let tools = exchange(&mut stream, 2, json!({"method":"hostTools"})).await?;
        return Ok(json!({"tools":tools}));
    }
    let result = exchange(&mut stream, 2, tool_frame(req)?).await?;
    Ok(
        json!({"content":[{"type":"text","text":result["text"].as_str().unwrap_or_default()}],"isError":result["isError"].as_bool().unwrap_or(false)}),
    )
}

fn tool_frame(req: &Value) -> Result<Value, String> {
    let params = &req["params"];
    let mut query = json!({
        "method": "tool",
        "tool": params["name"],
        "args": params.get("arguments").cloned().unwrap_or_else(|| json!({})),
    });
    if params["name"] == "momo_ptc" {
        // Every tool connection uses socket request 2. Preserve the distinct JSON-RPC
        // id across retries, and separate fresh stdio clients that restart numbering.
        static CLIENT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            let start = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            format!("{}-{start}", std::process::id())
        });
        let id = &req["id"];
        if !id.is_string() && !id.is_number() {
            return Err("A plan needs a numeric or string MCP request id.".into());
        }
        query["mcpInvocation"] = Value::String(format!("{}:{id}", *CLIENT));
    }
    Ok(query)
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut BufReader<S>,
    id: u64,
    mut frame: Value,
) -> Result<Value, String> {
    frame["id"] = json!(id);
    let mut bytes = serde_json::to_vec(&frame).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    stream
        .get_mut()
        .write_all(&bytes)
        .await
        .map_err(|e| e.to_string())?;
    let mut line = Vec::new();
    let n = stream
        .take((3 * MAX_FRAME_BYTES + 1) as u64)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|e| e.to_string())?;
    // The control protocol caps UTF-16 units. One BMP scalar can occupy three wire bytes.
    if n == 0
        || !line.ends_with(b"\n")
        || crate::json::utf16_units(&line[..n - 1]) > MAX_FRAME_BYTES
    {
        return Err("Momo connection ended or exceeded the frame limit.".into());
    }
    let mut result = crate::json::parse(&line).ok_or("Invalid Momo reply.")?;
    if result["id"] != id {
        return Err("Unexpected Momo reply ID.".into());
    }
    if result["ok"] != true {
        return Err(result["error"]["message"]
            .as_str()
            .unwrap_or("Momo connection ended.")
            .into());
    }
    Ok(result["result"].take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_output_hook_leaves_nonzero_and_background_results_alone() {
        let event = json!({"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"cargo test"},
            "tool_response":{"stdout":"line\n".repeat(1000),"stderr":"","interrupted":false,"isImage":false}});
        assert_eq!(
            bash_result(&event).unwrap()["args"]["result"]["output"],
            event["tool_response"]["stdout"]
        );
        for (field, value) in [
            ("interrupted", json!(true)),
            ("exitCode", json!(5)),
            ("isImage", json!(true)),
            ("returnCodeInterpretation", json!("Files differ")),
            ("backgroundTaskId", json!("test")),
            ("stdout", json!("tiny")),
        ] {
            let mut changed = event.clone();
            changed["tool_response"][field] = value;
            assert!(bash_result(&changed).is_none());
        }
    }

    #[test]
    fn find_and_plan_forward_only_the_declared_arguments() {
        let find = json!({"query":"notes","kinds":["mcp"]});
        let step = json!({"id":"f","tool":"momo_find","args":find});
        for (tool, args) in [
            ("momo_find", find),
            ("momo_ptc", json!({"steps":[step],"select":["f/mcp"]})),
        ] {
            let request = json!({"id":1,"params":{"name":tool,"arguments":args,"read_only":true,"caller":"other"}});
            let frame = tool_frame(&request).unwrap();
            assert_eq!(frame["tool"], tool);
            assert_eq!(frame["args"], args);
            assert_eq!(frame.get("mcpInvocation").is_some(), tool == "momo_ptc");
            assert!(frame.get("caller").is_none() && frame.get("read_only").is_none());
        }
    }

    #[test]
    fn ptc_transport_id_tracks_typed_rpc_id_and_stays_out_of_the_plan() {
        let plan = json!({"steps":[],"request_id":"business"});
        let request = |id: Value| {
            json!({"id":id,"params":{
                "name":"momo_ptc","arguments":plan,"mcpInvocation":"forged"
            }})
        };
        let frame = tool_frame(&request(json!(1))).unwrap();
        assert_eq!(frame["args"], plan);
        assert_ne!(frame["mcpInvocation"], "forged");
        assert_eq!(frame, tool_frame(&request(json!(1))).unwrap());
        for id in [json!(2), json!("1")] {
            assert_ne!(
                frame["mcpInvocation"],
                tool_frame(&request(id)).unwrap()["mcpInvocation"]
            );
        }
        assert!(tool_frame(&request(Value::Null)).is_err());
        let plain = tool_frame(&json!({"id":1,"params":{"name":"momo_sessions"}})).unwrap();
        assert_eq!(
            plain,
            json!({"method":"tool","tool":"momo_sessions","args":{}})
        );
    }
}
