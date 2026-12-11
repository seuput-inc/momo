//! `omp-visual:` served by the core with no Node: the shell asks the core's `visual.file` (`crates/base/src/visuals`)
//! for the address and answers its status, headers and `bin` body as they are. The scheme stays registered per partition
//! by main's `session.op handleScheme` (`protocol.handleNative`), so `can_handle` still decides which pages get it.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{Body, Chunk, Response, credit};

pub(super) const SCHEME: &str = "omp-visual";

/// How long a page waits for the core's answer, as long as a Node head was waited for.
const ANSWER: Duration = Duration::from_secs(30);

/// The core's answer for `url`; without a core (or `<userData>`), or when it refuses, an empty 404 as main answered.
pub(super) async fn open(url: String) -> Response {
    let Some(user_data) = crate::core_ipc::user_data() else {
        return not_found();
    };
    let params = json!({"dir": user_data.join("visuals"), "url": url});
    let Ok((pending, tail)) = crate::core_ipc::call_method_bin("visual.file", params) else {
        return not_found();
    };
    let answered = tokio::task::spawn_blocking(move || pending.wait_for(ANSWER)).await;
    match answered {
        Ok(Ok(Some(result))) => {
            let body = tail.lock().unwrap_or_else(|e| e.into_inner()).take();
            response(&result, body.unwrap_or_default()).unwrap_or_else(not_found)
        }
        _ => not_found(),
    }
}

fn not_found() -> Response {
    Response {
        status: 404,
        status_text: String::new(),
        headers: Vec::new(),
        body: filled(Vec::new()),
    }
}

/// `visual.file`'s `{status, headers: {name: value}}` with its body.
fn response(result: &Value, body: Vec<u8>) -> Option<Response> {
    let status = result["status"]
        .as_u64()
        .and_then(|v| u16::try_from(v).ok())
        .filter(|status| (100..=599).contains(status))?;
    let headers = result["headers"]
        .as_object()?
        .iter()
        .map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect::<Option<Vec<_>>>()?;
    Some(Response {
        status,
        status_text: String::new(),
        headers,
        body: filled(body),
    })
}

/// A body whose bytes are all here: one chunk (none when empty), then its end. No Node stream stands behind it, so it
/// has no stream id (0, which no request id is), sends no credit and cancels nothing.
fn filled(bytes: Vec<u8>) -> Body {
    let ended = Arc::new(AtomicBool::new(true));
    let (chunks, receiver) = mpsc::channel(1);
    if !bytes.is_empty() {
        chunks
            .try_send(Chunk {
                id: 0,
                bytes,
                credit: Arc::new(Mutex::new(credit::Credit::default())),
                ended: ended.clone(),
            })
            .expect("an empty channel takes one chunk");
    }
    Body {
        id: 0,
        chunks: receiver,
        ended,
        error: Arc::new(Mutex::new(None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_core_answer_is_passed_on_with_its_body_and_headers() {
        let mut served = response(
            &json!({"status": 200, "headers": {
                "Content-Security-Policy": "default-src 'none'",
                "Content-Type": "text/html; charset=utf-8",
            }}),
            b"<p>hi</p>".to_vec(),
        )
        .unwrap();
        assert_eq!(served.status, 200);
        assert!(
            served
                .headers
                .contains(&("Content-Type".into(), "text/html; charset=utf-8".into()))
        );
        assert!(
            served
                .headers
                .iter()
                .any(|(name, _)| name == "Content-Security-Policy")
        );
        assert_eq!(
            served.body.next().await.unwrap().unwrap().as_slice(),
            b"<p>hi</p>"
        );
        assert!(served.body.next().await.is_none());
    }

    #[tokio::test]
    async fn a_missing_core_or_a_malformed_answer_is_an_empty_404() {
        assert!(response(&json!({"status": 200, "headers": {"a": 1}}), Vec::new()).is_none());
        assert!(response(&json!({"status": 42, "headers": {}}), Vec::new()).is_none());
        // No running core in a unit test: nothing to ask.
        let mut missing = open("omp-visual://v1-0123456789abcdef/index.html".into()).await;
        assert_eq!(missing.status, 404);
        assert!(missing.headers.is_empty());
        assert!(missing.body.next().await.is_none());
    }
}
