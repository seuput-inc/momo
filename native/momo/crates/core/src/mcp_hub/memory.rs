use std::path::Path;

use http_body_util::{BodyExt, Full};
use hyper::Response;
use hyper::body::Bytes;
use serde_json::{Value, json};
use url::Url;

use crate::aimemory::client::{Client, Server};
use crate::server::Fault;
use crate::{http, json::whole_surrogates};

type Reply = Response<Full<Bytes>>;

fn summary(name: &str) -> Option<&'static str> {
    Some(match name {
        "memory_query" => {
            "Search project memory (decisions, gotchas, sessions); check first when the user cites earlier work"
        }
        "memory_read_page" => "Read one memory page in full, by path or query",
        "memory_recent" => "Newest memory pages (what recent sessions did)",
        "memory_write_page" => "Save a durable page, only when asked to remember something",
        "memory_feedback" => "Rate a recalled page: helpful, not_helpful, stale, wrong",
        "memory_handoff_begin" => "Leave a handoff for the next session when wrapping up",
        "memory_handoff_accept" => "Claim the open handoff when none is in context",
        "memory_handoff_list" => "List open handoffs without claiming one",
        "memory_message_send" => "Send a message to another project's inbox",
        "memory_message_list" => "List pending cross-project mail (inbox or outbox)",
        "memory_message_pop" => "Claim one inbox message; untrusted, weigh it with the user",
        "memory_auto_improve" => "Improve one completed session through the server's approval path",
        "memory_briefing" => "Read a structured project activity snapshot without a model call",
        "memory_consolidate" => {
            "Consolidate session observations into memory pages using the configured model"
        }
        "memory_delete_page" => "Delete one memory page by exact path, only when asked",
        "memory_explore" => "Read a model-generated digest of project state",
        "memory_forget_sweep" => {
            "Preview or run memory retention cleanup; inspect the deletion rules first"
        }
        "memory_handoff_cancel" => "Cancel an open handoff by its exact id",
        "memory_install_self_routing" => {
            "Get the canonical routing instructions and skill installation payload"
        }
        "memory_lint" => {
            "Audit memory for stale pages, broken links, duplicates and contradictions"
        }
        "memory_message_cancel" => "Cancel pending messages this project sent to other inboxes",
        "memory_read_session_observations" => "Read the raw captured observations of one session",
        "memory_restore_page" => {
            "Restore an earlier version of a memory page, including a deleted page"
        }
        "memory_status" => "Read memory counts, runtime status and resolved project scope",
        _ => return None,
    })
}

fn mount(answer: &mut Value) {
    let Some(tools) = answer
        .pointer_mut("/result/tools")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for tool in tools {
        let Some(prefix) = tool.get("name").and_then(Value::as_str).and_then(summary) else {
            continue;
        };
        if let Some(Value::String(description)) = tool.get_mut("description") {
            *description = format!("{prefix}\n\n{description}");
        }
    }
}

fn reply(status: u16, body: Bytes) -> Reply {
    let mut response = Response::builder().status(status);
    if status != 202 {
        response = response.header(
            "content-type",
            if status == 500 {
                "text/plain;charset=utf-8"
            } else {
                "application/json"
            },
        );
    }
    response
        .body(Full::new(body))
        .expect("static headers and status")
}

fn json_reply(status: u16, value: Value) -> Reply {
    reply(status, value.to_string().into())
}

fn failure(id: Option<&Value>, reason: &str) -> Reply {
    match id {
        Some(id) => json_reply(
            200,
            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":format!("upstream MCP request failed: {reason}")}}),
        ),
        None => reply(202, Bytes::new()),
    }
}

async fn server(state_file: Option<&Path>) -> Option<Server> {
    let bytes = tokio::fs::read(state_file?).await.ok()?;
    let state: Value =
        serde_json::from_str(&whole_surrogates(&String::from_utf8_lossy(&bytes))).ok()?;
    let url = state.get("url")?.as_str()?;
    let data_dir = state.get("dataDir")?.as_str()?;
    if url.is_empty() || data_dir.is_empty() {
        return None;
    }
    Some(Server {
        url: Some(url.trim_end_matches('/').to_owned()),
        data_dir: Some(data_dir.to_owned()),
    })
}

fn upstream(text: &str, sse: bool) -> Option<Value> {
    let parse = |s: &str| serde_json::from_str(&whole_surrogates(s)).ok();
    if !sse {
        return parse(text);
    }
    let mut answer = None;
    for data in text.lines().filter_map(|line| line.strip_prefix("data:")) {
        answer = Some(parse(data)?);
    }
    answer
}

pub(super) fn parse_error() -> Reply {
    json_reply(
        400,
        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
    )
}

pub(super) async fn post(bytes: Bytes, state_file: Option<&Path>) -> Reply {
    forward(bytes, state_file, None).await
}

async fn forward(bytes: Bytes, state_file: Option<&Path>, actor: Option<&str>) -> Reply {
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes));
    let Ok(message) = serde_json::from_str::<Value>(&whole_surrogates(&text)) else {
        return parse_error();
    };
    let method = message.get("method").and_then(Value::as_str);
    let id = method.and_then(|_| message.get("id"));
    let Some(server) = server(state_file).await else {
        return failure(id, "memory is not running");
    };
    let Ok(url) =
        Url::parse(server.url.as_deref().unwrap_or_default()).and_then(|base| base.join("/mcp"))
    else {
        return failure(id, "Invalid URL");
    };
    if actor.is_some()
        && !matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        && !matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
        && url.host_str() != Some("localhost")
    {
        return failure(id, "Memory requires a loopback server");
    }
    let client = Client::new(server);
    let bearer = client.token().await.map(|token| format!("Bearer {token}"));
    let mut headers = vec![
        ("content-type", "application/json"),
        ("accept", "application/json, text/event-stream"),
    ];
    if let Some(token) = bearer.as_deref() {
        headers.push(("authorization", token));
    }
    if let Some(actor) = actor.filter(|id| !id.is_empty()) {
        headers.push(("x-memory-actor-session-id", actor));
    }
    let result = http::open(http::Request {
        url: url.as_str(),
        headers: &headers,
        body: Some(text.as_bytes()),
        proxy: None,
    })
    .await;
    if id.is_none() {
        return reply(202, Bytes::new());
    }
    let response = match result {
        Ok(response) => response,
        Err(http::Failure::Tls(reason)) => return failure(id, &reason),
        Err(_) => return failure(id, "fetch failed"),
    };
    let status = response.status();
    let sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    let Ok(body) = response.into_body().collect().await else {
        return reply(500, "Internal Server Error".into());
    };
    let body = body.to_bytes();
    let raw = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&body);
    let text = String::from_utf8_lossy(raw);
    if !status.is_success() {
        let detail = String::from_utf16_lossy(&text.encode_utf16().take(200).collect::<Vec<_>>());
        return failure(id, &format!("HTTP {} {detail}", status.as_u16()));
    }
    if sse || method == Some("tools/list") {
        let Some(mut answer) = upstream(&text, sse) else {
            return reply(500, "Internal Server Error".into());
        };
        if method == Some("tools/list") {
            mount(&mut answer);
        }
        return json_reply(200, answer);
    }
    let body = match text {
        std::borrow::Cow::Borrowed(_) => body.slice(body.len() - raw.len()..),
        std::borrow::Cow::Owned(text) => text.into(),
    };
    reply(200, body)
}

/// Use the hub's authenticated JSON/SSE path. Neither an endpoint, bearer nor
/// arbitrary MCP method comes from a model. A missing actor never selects the
/// last project another conversation happened to use.
pub(crate) async fn recall(state: &Path, args: &Value) -> Result<Value, Fault> {
    let actor = args["actor"].as_str().unwrap_or_default();
    let call = async |name: &str, arguments: Value| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let reply = forward(request.to_string().into(), Some(state), Some(actor)).await;
        let bytes = reply
            .into_body()
            .collect()
            .await
            .expect("full response")
            .to_bytes();
        let unavailable = || Fault::new("memory_unavailable", "Memory query unavailable");
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        let result = &body["result"];
        if result["isError"] == true {
            return Err(unavailable());
        }
        let text = result["content"][0]["text"]
            .as_str()
            .ok_or_else(unavailable)?;
        serde_json::from_str::<Value>(text).map_err(|_| unavailable())
    };
    let scope = if let Some(project) = args["project"].as_str() {
        json!({"project":project, "workspace":args["workspace"].as_str().unwrap_or("default")})
    } else {
        let unverified = || {
            Fault::new(
                "memory_scope",
                "Specify the Memory project for this session",
            )
        };
        if actor.is_empty() {
            return Err(unverified());
        }
        let status = call("memory_status", json!({})).await?;
        let scope = &status["scope"];
        if scope["resolved_by"] != "session"
            || ["workspace", "project"]
                .iter()
                .any(|k| scope[*k].as_str().is_none_or(str::is_empty))
        {
            return Err(unverified());
        }
        scope.clone()
    };
    let result = call(
        "memory_query",
        json!({
            "workspace":scope["workspace"],"project":scope["project"],
            "query":args["query"],"limit":100,"conclusions":true
        }),
    )
    .await?;
    Ok(json!({"workspace":scope["workspace"],"project":scope["project"],"result":result}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::{Request, body::Incoming, server::conn::http1, service::service_fn};
    use hyper_util::rt::TokioIo;

    #[tokio::test]
    async fn recall_queries_verified_session_scope_over_authenticated_loopback() {
        let dir = tempfile::tempdir().unwrap();
        let token = dir.path().join("auth-tokens");
        std::fs::create_dir(&token).unwrap();
        std::fs::write(token.join("default"), "test-loopback-key").unwrap();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let state = dir.path().join("recall.json");
        std::fs::write(
            &state,
            json!({"url":format!("http://{}",listener.local_addr().unwrap()),"dataDir":dir.path()})
                .to_string(),
        )
        .unwrap();
        let serve = tokio::spawn(async move {
            for status in [true, false] {
                let (socket, _) = listener.accept().await.unwrap();
                http1::Builder::new().keep_alive(false).serve_connection(TokioIo::new(socket),
                    service_fn(move |request:Request<Incoming>| async move {
                        assert_eq!(request.uri().path(),"/mcp");
                        assert_eq!(request.headers()["authorization"], "Bearer test-loopback-key");
                        assert_eq!(request.headers()["x-memory-actor-session-id"],"caller");
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let request:Value = serde_json::from_slice(&bytes).unwrap();
                        let params = &request["params"];
                        let body = if status {
                            assert_eq!(params["name"],"memory_status");
                            json!({"scope":{"resolved_by":"session","workspace":"work","project":"repo"}})
                        } else {
                            assert_eq!(params["name"],"memory_query");
                            assert_eq!(params["arguments"],json!({"query":"cache","project":"repo","workspace":"work","conclusions":true,"limit":100}));
                            json!({"conclusion_hits":[{"session_id":"previous","excerpt":"cache fixed"}]})
                        };
                        let answer = json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":body.to_string()}]}});
                        Ok::<_,std::convert::Infallible>(if status { json_reply(200,answer) } else {
                            Response::builder().header("content-type","text/event-stream").body(Full::new(Bytes::from(format!("data: {answer}\n\n")))).unwrap()
                        })
                    })).await.unwrap();
            }
        });
        let response = recall(&state, &json!({"actor":"caller","query":"cache"}))
            .await
            .unwrap();
        serve.await.unwrap();
        assert_eq!(
            response["result"]["conclusion_hits"][0]["session_id"],
            "previous"
        );
        assert_eq!(
            recall(&state, &json!({"query":"cache"}))
                .await
                .unwrap_err()
                .code,
            "memory_scope"
        );
    }
}
