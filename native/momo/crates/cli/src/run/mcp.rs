//! The stdio reader stays responsive while independent, cancellable control connections wait for tools.
use super::*;
use std::io::{self, BufRead};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

// Match the host control server's default per-client in-flight limit.
const MAX_PENDING: usize = 16;

const HOME_TOOLS: [&str; 3] = ["momo_home_search", "momo_home_read", "momo_home_links"];

pub(super) fn serve(io: &mut Io, home: bool) -> Result<(), String> {
    let proof = io.env.get("MOMO_SESSION_LEASE");
    if !home && proof.is_none() {
        return Err("Momo MCP requires a running Momo session.".into());
    }
    // Never downgrade a stale or restricted session to an outside caller.
    let (endpoint, mut hello) = session_hello(None, None, proof, io).map_err(|why| why.message)?;
    if home && proof.is_none() {
        if !local_socket(&endpoint.path, io.platform) {
            return Err("Home MCP requires a local control socket.".into());
        }
        hello.insert("homeMcp".into(), true.into());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    // Authenticate before advertising any MCP capabilities. Each tool connection authenticates again.
    let mut stream = runtime.block_on(session(&endpoint.path, &hello))?;
    // Outside references belong to this exact socket. Keep it through EOF.
    let home = if home {
        let tools = runtime.block_on(exchange(&mut stream, 2, json!({"method":"hostTools"})))?;
        Some((stream, home_tools(tools)?))
    } else {
        drop(stream);
        None
    };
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
        runtime.block_on(dispatch(input, io.stdout, &endpoint.path, &hello, home))?;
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

// Match the local executor's unbounded read/search previews. The CLI has no
// agent dependency and only works on the returned data, never on the files.
const PREVIEW_THRESHOLD: usize = 16 * 1024;
const PREVIEW_BYTES: usize = 1792;

// A single oversized first line is re-read from its start.
fn preview_text(content: &mut Value) -> Option<usize> {
    let text = content.as_str()?;
    if text.len() <= PREVIEW_THRESHOLD || text.contains('\0') {
        return None;
    }
    let prefix = &text[..text.floor_char_boundary(PREVIEW_BYTES)];
    let end = prefix.rfind('\n').map_or(prefix.len(), |i| i + 1);
    let shown = prefix.matches('\n').count();
    *content = json!(&prefix[..end]);
    Some(shown)
}

fn grep_preview(response: &mut Value, input: &Value) -> Option<String> {
    let (shown, summary) =
        if let Some(text) = response["content"].as_str().filter(|s| !s.is_empty()) {
            let summary = if let Some(matches) = response["numMatches"].as_u64() {
                format!("{matches} matches")
            } else {
                let lines = response["totalLines"]
                    .as_u64()
                    .or_else(|| response["numLines"].as_u64())
                    .unwrap_or_else(|| text.lines().count() as u64);
                format!("{lines} result lines")
            };
            (preview_text(&mut response["content"])?, summary)
        } else {
            let files = response["filenames"].as_array()?;
            let count = response["totalFiles"]
                .as_u64()
                .or_else(|| response["numFiles"].as_u64())
                .unwrap_or(files.len() as u64);
            let mut bytes = 0;
            let mut shown = 0;
            for (i, file) in files.iter().enumerate() {
                bytes += file.as_str()?.len() + usize::from(i > 0);
                if bytes <= PREVIEW_BYTES {
                    shown += 1;
                }
            }
            if bytes <= PREVIEW_THRESHOLD {
                return None;
            }
            response["filenames"].as_array_mut()?.truncate(shown);
            (shown, format!("{count} files"))
        };
    let offset = response["appliedOffset"]
        .as_u64()
        .or_else(|| input["offset"].as_u64())
        .unwrap_or(0);
    let next = offset.saturating_add(shown as u64);
    Some(format!(
        "Grep preview ({summary}). Narrow path or glob, or repeat Grep with offset={next} and head_limit=1 or higher."
    ))
}

fn hook_output(response: Value) -> Value {
    json!({"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":response}})
}

fn preview_result(mut event: Value) -> Option<Value> {
    let response = &event["tool_response"];
    if event["hook_event_name"] != "PostToolUse"
        || [&event, response]
            .iter()
            .any(|v| v["is_error"] == true || v["isError"] == true || !v["error"].is_null())
    {
        return None;
    }
    let mut response = event.get_mut("tool_response")?.take();
    let input = event.get("tool_input")?.as_object()?;
    // Keep guidance outside the data so it cannot become a source line or a filename.
    let hint = match event["tool_name"].as_str()? {
        "Read" if !input.contains_key("limit") && response["type"] == "text" => {
            let file = &mut response["file"];
            if !file["notText"].is_null() {
                return None;
            }
            let total = file["totalLines"].as_u64()?;
            let start = file["startLine"].as_u64()?;
            let shown = preview_text(&mut file["content"])?;
            let next = start.saturating_add(shown as u64);
            format!(
                "Read preview ({total} lines in file). Repeat Read with offset={next} and limit=1 or higher."
            )
        }
        "Grep" if !input.contains_key("head_limit") => {
            grep_preview(&mut response, &event["tool_input"])?
        }
        _ => return None,
    };
    let mut hook = hook_output(response);
    hook["hookSpecificOutput"]["additionalContext"] = hint.into();
    Some(hook)
}

pub(super) fn output_hook(io: &mut Io) -> Option<Value> {
    let mut event: Value = serde_json::from_reader(io.stdin.take(MAX_FRAME_BYTES as u64)).ok()?;
    let query = bash_result(&event);
    let mut hook = if query.is_some() {
        hook_output(event["tool_response"].take())
    } else {
        preview_result(event)?
    };
    let (endpoint, hello) =
        session_hello(None, None, Some(io.env.get("MOMO_SESSION_LEASE")?), io).ok()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?
        .block_on(async {
            let mut stream = session(&endpoint.path, &hello).await.ok()?;
            // Authenticate all replacements. Only Bash sends output to momo_output.
            if let Some(query) = query {
                let mut result = exchange(&mut stream, 2, query).await.ok()?;
                if result["isError"] != false || result["text"].as_str()?.is_empty() {
                    return None;
                }
                hook["hookSpecificOutput"]["updatedToolOutput"]["stdout"] = result["text"].take();
            }
            Some(hook)
        })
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

async fn dispatch<S: AsyncRead + AsyncWrite + Unpin>(
    mut input: mpsc::Receiver<Vec<u8>>,
    output: &mut dyn Write,
    path: &str,
    hello: &Frame,
    mut home: Option<(BufReader<S>, Value)>,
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
        let result = match (method, &mut home) {
            ("initialize", _) => {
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
            ("ping", _) => Ok(json!({})),
            ("tools/list", Some((_, tools))) => Ok(tools.clone()),
            ("tools/call", Some((stream, _))) => {
                if !req["params"]["name"]
                    .as_str()
                    .is_some_and(|name| HOME_TOOLS.contains(&name))
                {
                    Err((-32602, "Unknown Home tool".into()))
                } else {
                    call(stream, &req).await.map_err(|why| (-32000, why))
                }
            }
            ("tools/list" | "tools/call", None) => {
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

async fn session(
    path: &str,
    hello: &Frame,
) -> Result<BufReader<impl AsyncRead + AsyncWrite + Unpin>, String> {
    let mut stream = BufReader::new(
        crate::conn::connect(path)
            .await
            .map_err(|e| e.to_string())?,
    );
    let result = exchange(&mut stream, 1, Value::Object(hello.clone())).await?;
    if result["caller"].as_str().is_none_or(|id| {
        if hello.contains_key("homeMcp") {
            !id.starts_with("outside:home.mcp#")
        } else {
            id.starts_with("outside:")
        }
    }) {
        return Err(if hello.contains_key("homeMcp") {
            "Momo did not authenticate the Home MCP connection"
        } else {
            "Momo did not authenticate the session lease"
        }
        .into());
    }
    Ok(stream)
}

// Keep the authenticated host's tool policy intact. Older hosts may omit
// annotations. A missing or malformed hint never implies read-only access.
fn listed_tools(mut tools: Value) -> Result<Value, String> {
    for tool in tools.as_array_mut().ok_or("Invalid Momo tool list")? {
        if !tool["name"].is_string() || !tool["inputSchema"].is_object() {
            return Err("Invalid Momo tool definition".into());
        }
        if !tool["annotations"].is_object() {
            tool["annotations"] = json!({});
        }
        if !tool["annotations"]["readOnlyHint"].is_boolean() {
            tool["annotations"]["readOnlyHint"] = json!(false);
        }
    }
    Ok(json!({"tools":tools}))
}

fn home_tools(tools: Value) -> Result<Value, String> {
    let catalog = tools.as_array().ok_or("Invalid Momo tool list")?;
    let mut reads = Vec::new();
    for name in HOME_TOOLS {
        let mut matches = catalog.iter().filter(|tool| tool["name"] == name);
        let tool = matches.next().ok_or("Home tools unavailable")?;
        if matches.next().is_some() || tool["annotations"]["readOnlyHint"] != true {
            return Err("Invalid read-only Home tool".into());
        }
        reads.push(tool.clone());
    }
    listed_tools(Value::Array(reads))
}

async fn tool(path: &str, hello: Frame, req: &Value) -> Result<Value, String> {
    let mut stream = session(path, &hello).await?;
    if req["method"] == "tools/list" {
        let tools = exchange(&mut stream, 2, json!({"method":"hostTools"})).await?;
        return listed_tools(tools);
    }
    call(&mut stream, req).await
}

async fn call<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut BufReader<S>,
    req: &Value,
) -> Result<Value, String> {
    let result = exchange(stream, 2, tool_frame(req)?).await?;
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
    frame: Value,
) -> Result<Value, String> {
    let limit = frame.as_object().and_then(crate::conn::response_limit);
    let request = exchange_once(stream, id, frame);
    match limit {
        Some(limit) => tokio::time::timeout(limit, request)
            .await
            .map_err(|_| crate::conn::unanswered(limit))?,
        None => request.await,
    }
}

async fn exchange_once<S: AsyncRead + AsyncWrite + Unpin>(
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

    #[tokio::test(start_paused = true)]
    async fn a_silent_host_cannot_hold_authentication_or_listings() {
        for frame in [
            json!({"method":"hello"}),
            json!({"method":"hostTools"}),
            json!({"method":"tool","tool":"momo_item","args":{"action":"list"}}),
            json!({"method":"tool","tool":"momo_bot","args":{"action":"workers"}}),
        ] {
            let (client, mut host) = tokio::io::duplex(1024);
            let mut client = BufReader::new(client);
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(61),
                exchange(&mut client, 1, frame),
            )
            .await
            .expect("no host response deadline");
            assert!(result.unwrap_err().contains("did not answer"));
            drop(client);
            let mut sent = String::new();
            host.read_to_string(&mut sent).await.unwrap();
            assert_eq!(sent.lines().count(), 1);
        }
    }

    #[test]
    fn home_discovery_rejects_ambiguous_or_unconfirmed_reads() {
        let mut tools = HOME_TOOLS
            .map(|name| json!({"name":name,"inputSchema":{},"annotations":{"readOnlyHint":true}}))
            .to_vec();
        assert!(home_tools(json!(&tools[..2])).is_err());
        tools.push(tools[0].clone());
        assert!(home_tools(json!(tools)).is_err());
        tools.pop();
        for hint in [Value::Null, json!("true"), json!(false)] {
            tools[0]["annotations"]["readOnlyHint"] = hint;
            assert!(home_tools(json!(tools)).is_err());
        }
    }

    #[test]
    fn tools_list_keeps_host_annotations_and_defaults_unknown_hints_to_false() {
        let host = json!([
            {"name":"momo_home_read","inputSchema":{},"annotations":{"readOnlyHint":true}},
            {"name":"momo_home_propose","inputSchema":{},"annotations":{"readOnlyHint":false}},
            {"name":"legacy","inputSchema":{}},
            {"name":"invalid","inputSchema":{},"annotations":{"readOnlyHint":"true","title":"Invalid"}},
        ]);
        let list = listed_tools(host.clone()).unwrap();
        assert_eq!(list["tools"][0], host[0]);
        assert_eq!(list["tools"][1], host[1]);
        assert_eq!(list["tools"][2]["annotations"]["readOnlyHint"], false);
        assert_eq!(
            list["tools"][3]["annotations"],
            json!({"readOnlyHint":false,"title":"Invalid"})
        );
        assert!(listed_tools(json!([{}])).is_err());
    }

    fn read_event(content: &str) -> Value {
        json!({"hook_event_name":"PostToolUse","tool_name":"Read","tool_input":{"file_path":"a","offset":7},
            "tool_response":{"type":"text","file":{"filePath":"a","content":content,
                "numLines":content.lines().count(),"startLine":7,"totalLines":50000}}})
    }

    fn grep_event(content: &str) -> Value {
        json!({"hook_event_name":"PostToolUse","tool_name":"Grep","tool_input":{"pattern":"a","offset":3},
            "tool_response":{"mode":"content","filenames":[],"numFiles":1,"content":content,
                "numLines":content.lines().count(),"numMatches":40000,"appliedOffset":3}})
    }

    #[test]
    fn tool_output_hook_previews_read_and_grep_without_changing_metadata() {
        let content = "a:1:한\n".repeat(32768);
        assert_eq!(content.len(), 256 * 1024);
        for (event, field, summary, retry) in [
            (
                read_event(&content),
                "/file/content",
                "50000 lines",
                "offset=231 and limit=1",
            ),
            (
                grep_event(&content),
                "/content",
                "40000 matches",
                "offset=227 and head_limit=1",
            ),
        ] {
            let result = preview_result(event.clone()).unwrap();
            let hook = &result["hookSpecificOutput"];
            let response = &hook["updatedToolOutput"];
            let excerpt = response.pointer(field).unwrap().as_str().unwrap();
            assert_eq!(hook["hookEventName"], "PostToolUse");
            assert!(
                content.starts_with(excerpt) && excerpt.ends_with('\n') && excerpt.len() <= 1792
            );
            let mut expected = event["tool_response"].clone();
            *expected.pointer_mut(field).unwrap() = json!(excerpt);
            assert_eq!(*response, expected);
            let hint = hook["additionalContext"].as_str().unwrap();
            assert!(hint.contains(summary) && hint.contains(retry));
            if field == "/content" {
                assert!(hint.contains("path") && hint.contains("glob"));
            }
            println!(
                "{} content {} -> {}, response {} -> {}, hook {} bytes",
                event["tool_name"],
                content.len(),
                excerpt.len(),
                event["tool_response"].to_string().len(),
                response.to_string().len(),
                result.to_string().len()
            );
        }
    }

    #[test]
    fn tool_output_hook_preserves_explicit_limits_errors_and_non_text() {
        let small = "x".repeat(16384);
        let large = format!("{small}한");
        for (make, limit) in [
            (read_event as fn(&str) -> Value, "limit"),
            (grep_event, "head_limit"),
        ] {
            assert!(preview_result(make(&small)).is_none());
            for value in [0, 10] {
                let mut event = make(&large);
                event["tool_input"][limit] = json!(value);
                assert!(preview_result(event).is_none());
            }
            for key in [
                "/is_error",
                "/tool_response/is_error",
                "/tool_response/isError",
            ] {
                let mut event = make(&large);
                let (parent, name) = key.rsplit_once('/').unwrap();
                event.pointer_mut(parent).unwrap()[name] = json!(true);
                assert!(preview_result(event).is_none());
            }
            let mut event = make(&large);
            event["hook_event_name"] = json!("PostToolUseFailure");
            assert!(preview_result(event).is_none());
        }
        for kind in ["image", "pdf", "binary", "notebook"] {
            let mut event = read_event(&large);
            event["tool_response"]["type"] = json!(kind);
            assert!(preview_result(event).is_none());
        }
        let mut event = read_event(&large);
        event["tool_response"]["file"]["notText"] = json!("not_utf8");
        assert!(preview_result(event).is_none());
        assert!(preview_result(read_event(&format!("{large}\0"))).is_none());
    }

    #[test]
    fn tool_output_hook_keeps_whole_lines_and_utf8() {
        let long = "한".repeat(5462);
        for (content, expected) in [
            (format!("abc\r\n{long}"), "abc\r\n"),
            (long.clone(), &long[..1791]),
        ] {
            let result = preview_result(read_event(&content)).unwrap();
            assert_eq!(
                result["hookSpecificOutput"]["updatedToolOutput"]["file"]["content"],
                expected
            );
        }
    }

    #[test]
    fn tool_output_hook_previews_grep_filenames_as_whole_paths() {
        let files: Vec<_> = (0..4096).map(|i| format!("dir/{i}.rs")).collect();
        let mut event = grep_event("");
        event["tool_response"] =
            json!({"mode":"files_with_matches","numFiles":4096,"filenames":files});
        let result = preview_result(event).unwrap();
        let hook = &result["hookSpecificOutput"];
        let shown = hook["updatedToolOutput"]["filenames"].as_array().unwrap();
        assert!(!shown.is_empty() && shown.len() < files.len());
        assert_eq!(json!(shown), json!(files[..shown.len()]));
        assert!(files[..shown.len()].join("\n").len() <= 1792);
        assert!(
            hook["additionalContext"]
                .as_str()
                .unwrap()
                .contains("4096 files")
        );
    }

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
