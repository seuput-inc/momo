//! What only the OS's shell does, asked of the shell's UI thread on its port (`windows.rs`), as `win.create` is: open a
//! path with its registered handler, show an item in the file manager, hand a URL to the system. The shell answers
//! with the same OS calls main's `shell.*` requests use (`tauri-shell/src/core_shell.rs`), so neither the core nor its
//! clients need Node for them. A shell that disconnects fails the ask (`port_closed`); one not attached yet is waited
//! for as `win.create` waits.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{Answer, Call, Fault, Registry, Reply, Scope};

pub(super) fn register(registry: &mut Registry) {
    registry.add("shell.openPath", |call| {
        Box::pin(async move {
            let PathParams { path } = call.params()?;
            Reply::json(&json!({ "error": open_path(&call.scope, &path).await? }))
        })
    });
    registry.add("shell.revealPath", |call| {
        Box::pin(async move {
            let PathParams { path } = call.params()?;
            reveal_path(&call.scope, &path).await?;
            Reply::json(&json!({}))
        })
    });
    registry.add("shell.openExternal", open_external_call);
}

#[derive(Deserialize)]
struct PathParams {
    path: PathBuf,
}

#[derive(Deserialize)]
struct UrlParams {
    url: String,
}

fn open_external_call(call: Call) -> Answer {
    Box::pin(async move {
        let UrlParams { url } = call.params()?;
        open_external(&call.scope, &url).await?;
        Reply::json(&json!({}))
    })
}

async fn ask(scope: &Scope, method: &str, args: &Value) -> Result<Value, Fault> {
    let port = super::windows::attached_shell(scope).await?;
    Ok(port.ask(method, args).await?)
}

/// Opens `path` with the system's handler, as Electron's `shell.openPath`: `""` when a handler took it, the system's
/// reason otherwise (an answer, not a fault). A fault is the shell's: gone, not attached, or a malformed ask.
pub(crate) async fn open_path(scope: &Scope, path: &Path) -> Result<String, Fault> {
    #[derive(Deserialize)]
    struct Opened {
        error: String,
    }
    let answer = ask(scope, "shell.openPath", &json!({ "path": path })).await?;
    let Opened { error } = serde_json::from_value(answer)
        .map_err(|error| Fault::new("shell_answer", error.to_string()))?;
    Ok(error)
}

/// Shows `path` in the file manager (its folder when the item is gone, as the OS's call does).
pub(crate) async fn reveal_path(scope: &Scope, path: &Path) -> Result<(), Fault> {
    ask(scope, "shell.revealPath", &json!({ "path": path }))
        .await
        .map(drop)
}

/// Hands `url` to the system's handler (the default browser, the mail app, a settings pane).
pub(crate) async fn open_external(scope: &Scope, url: &str) -> Result<(), Fault> {
    ask(scope, "shell.openExternal", &json!({ "url": url }))
        .await
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Events;
    use serde_json::value::to_raw_value;

    fn call(events: &Events, params: Value) -> Call {
        Call {
            params: to_raw_value(&params).unwrap(),
            bin: None,
            scope: Scope::detached(),
            events: events.clone(),
        }
    }

    #[tokio::test]
    async fn asks_the_shells_ui_and_returns_its_answer_or_its_loss() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let mut registry = Registry::default();
        register(&mut registry);
        let (shell, _shell_out, mut frames) = Events::capture();
        let (client, _client_out, mut client_frames) = Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);

        // Asked before the shell attaches: the ask waits for it.
        let open = registry.get("shell.openPath").unwrap();
        let first = tokio::spawn(open(call(&client, json!({"path": "/w/a.txt"}))));
        tokio::task::yield_now().await;
        assert!(!first.is_finished());
        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();

        let mut answer = async |method: &str, args: Value, answer: Result<&str, ()>| {
            let frame = frames.recv().await.unwrap();
            let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(request["event"], "port");
            assert_eq!(request["data"]["method"], method);
            assert_eq!(request["data"]["args"], args);
            let ask = request["data"]["ask"].as_u64().unwrap();
            match answer {
                Ok(value) => crate::ports::apply_answer(&port, ask, Ok(value)),
                Err(()) => {
                    crate::ports::apply_answer(&port, ask, Err(("no application", Some("failed"))));
                }
            }
        };
        answer(
            "shell.openPath",
            json!({"path": "/w/a.txt"}),
            Ok(r#"{"error":""}"#),
        )
        .await;
        assert_eq!(
            first.await.unwrap().unwrap().result.get(),
            r#"{"error":""}"#
        );
        // Only the shell's connection hears the ask.
        assert!(client_frames.try_recv().is_err());

        let refused = tokio::spawn(open(call(&client, json!({"path": "/w/b"}))));
        answer(
            "shell.openPath",
            json!({"path": "/w/b"}),
            Ok(r#"{"error":"no application could open '/w/b'"}"#),
        )
        .await;
        assert_eq!(
            refused.await.unwrap().unwrap().result.get(),
            r#"{"error":"no application could open '/w/b'"}"#
        );

        let reveal = registry.get("shell.revealPath").unwrap();
        let revealed = tokio::spawn(reveal(call(&client, json!({"path": "/w"}))));
        answer("shell.revealPath", json!({"path": "/w"}), Ok("{}")).await;
        assert_eq!(revealed.await.unwrap().unwrap().result.get(), "{}");

        let external = registry.get("shell.openExternal").unwrap();
        let failed = tokio::spawn(external(call(&client, json!({"url": "https://x.test"}))));
        answer(
            "shell.openExternal",
            json!({"url": "https://x.test"}),
            Err(()),
        )
        .await;
        assert_eq!(failed.await.unwrap().err().unwrap().code, "failed");

        let lost = tokio::spawn(reveal(call(&client, json!({"path": "/w"}))));
        frames.recv().await.unwrap();
        port.close();
        assert_eq!(lost.await.unwrap().err().unwrap().code, "port_closed");
        crate::ipc::windows::SHELL.send_replace(None);
    }

    #[tokio::test]
    async fn a_malformed_ask_never_reaches_the_shell() {
        let mut registry = Registry::default();
        register(&mut registry);
        let (client, _out, _frames) = Events::capture();
        for (method, params) in [
            ("shell.openPath", json!({})),
            ("shell.revealPath", json!({"path": 3})),
            ("shell.openExternal", json!({"path": "/w"})),
        ] {
            let handler = registry.get(method).unwrap();
            let fault = handler(call(&client, params)).await.err().unwrap();
            assert_eq!(fault.code, "invalid_params", "{method}");
        }
    }
}
