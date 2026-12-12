//! Exercise the installed stock RPC process and real extension without provider credentials.
//! The only configured model is a loopback OpenAI-compatible streaming fixture.
use super::*;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use std::convert::Infallible;
use tokio::net::TcpListener;

pub(super) fn configure(cmd: &mut Command, home: &Path) {
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../resources");
    for dir in ["gui-bridge", "momo-builtin"] {
        std::os::unix::fs::symlink(resources.join(dir), home.join(dir)).unwrap();
    }
    cmd.env("PATH", std::env::var_os("PATH").unwrap())
        .env("MOMO_TEST_STOCK", "1")
        .env("PI_CODING_AGENT_DIR", home.join(".omp/agent"));
}

pub(super) const LAUNCH: &str = r#"#!/bin/sh
if [ "$1" = "--version" ]; then exec omp --version; fi
exec omp "$@" --model fake/m1 --no-rules --no-skills
"#;

pub(super) async fn serve(home: &Path) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let folder = home.join(".omp/agent");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("models.yml"),
        format!(
            "providers:
  fake:
    baseUrl: http://{}/v1
    apiKey: x
    api: openai-completions
    models:
      - id: m1
        name: m1
        reasoning: false
        cost: {{ input: 1, output: 1, cacheRead: 0, cacheWrite: 0 }}
",
            listener.local_addr().unwrap()
        ),
    )
    .unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(
                http1::Builder::new().serve_connection(TokioIo::new(stream), service_fn(complete)),
            );
        }
    });
}

async fn complete(
    req: Request<Incoming>,
) -> Result<Response<Full<hyper::body::Bytes>>, Infallible> {
    let body = req.into_body().collect().await.unwrap().to_bytes();
    let request: Value = serde_json::from_slice(&body).unwrap();
    // Stock can describe dynamically mounted host tools in the prompt instead of
    // listing them in the static function table. Skip any helper model requests.
    let main = request["tools"]
        .as_array()
        .is_some_and(|tools| !tools.is_empty())
        && String::from_utf8_lossy(&body).contains("momo_sessions");
    let returned = request["messages"].as_array().map_or(0, |messages| {
        messages.iter().filter(|m| m["role"] == "tool").count()
    });
    let chunk = |delta: Value, reason: Option<&str>| {
        format!(
            "data: {}\n\n",
            json!({"id":"chat","object":"chat.completion.chunk","created":1,"model":"m1","choices":[{"index":0,"delta":delta,"finish_reason":reason}]})
        )
    };
    let tool = |name: &str, args: Value| {
        (
            json!({"tool_calls":[{"index":0,"type":"function","id":format!("call_{returned}"),"function":{"name":name,"arguments":args.to_string()}}]}),
            "tool_calls",
        )
    };
    let (next, stop) = match (main, returned) {
        (true, 0) => tool("momo_sessions", json!({"scope":"app"})),
        (true, 1) => tool(
            "ask",
            json!({"questions":[{"id":"choice","question":"Continue?","options":[{"label":"Yes"},{"label":"No"}]}]}),
        ),
        _ => (json!({"content":"Done"}), "stop"),
    };
    let data = chunk(json!({"role":"assistant","content":""}), None)
        + &chunk(next, None)
        + &chunk(json!({}), Some(stop))
        + "data: [DONE]\n\n";
    Ok(Response::builder()
        .header("content-type", "text/event-stream")
        .body(Full::new(data.into()))
        .unwrap())
}
