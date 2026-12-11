//! The desktop effect of `ai-memory:open-web`, `ai-memory:copy-web-password` and `ai-memory:reveal-data`: the service
//! decides what to open or copy, or refuses (`momo_services::aimemory::ipc`), and the shell's UI thread does it on its
//! port (`tauri-shell/src/core_shell.rs`): the console in the browser (`shell.openExternal`), the password in the
//! clipboard's password slot, cleared after its timeout (`clipboard.writePassword`), the data folder in the file
//! manager's handler (`shell.openPath`, whose failure text the page reads). No Node is asked (was main's
//! `aimemory.osIpcPort`).

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Handled, IpcContext, shell_request};
use crate::aimemory::ipc::{os_data_dir, os_refused, os_web_password, os_web_url};
use crate::server::Fault;

pub(super) fn ipc_open_web(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move { open_external(&os_web_url()?).await })
}

pub(super) fn ipc_copy_web_password(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move { copy_password(&os_web_password().await?).await })
}

pub(super) fn ipc_reveal_data(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move { open_folder(&os_data_dir()?).await })
}

async fn open_external(url: &str) -> Result<Option<Value>, Fault> {
    shell_request::<Value>("shell.openExternal", &json!({ "url": url })).await?;
    Ok(None)
}

async fn copy_password(text: &str) -> Result<Option<Value>, Fault> {
    shell_request::<Value>("clipboard.writePassword", &json!({ "text": text })).await?;
    Ok(None)
}

/// The shell's refusal (`{error}`, empty when the folder opened) is the page's error.
async fn open_folder(path: &str) -> Result<Option<Value>, Fault> {
    #[derive(Deserialize)]
    struct Opened {
        error: String,
    }
    let Opened { error } = shell_request("shell.openPath", &json!({ "path": path })).await?;
    if error.is_empty() {
        Ok(None)
    } else {
        Err(os_refused(&error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Events;

    #[tokio::test]
    async fn each_effect_is_one_ask_of_the_shells_ui() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (shell, _out, mut frames) = Events::capture();
        crate::ipc::windows::SHELL.send_replace(None);
        // No shell attached: the page hears it, nothing waits.
        assert_eq!(
            copy_password("tok").await.unwrap_err().code,
            "shell_unavailable"
        );
        crate::ipc::windows::attach(&shell).unwrap();
        let port = crate::ipc::windows::SHELL.borrow().clone().unwrap();
        let mut answer = async |method: &str, args: Value, answer: Result<&str, ()>| {
            let frame = frames.recv().await.unwrap();
            let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(request["event"], "port");
            assert_eq!(request["data"]["method"], method);
            assert_eq!(request["data"]["args"], args);
            let ask = request["data"]["ask"].as_u64().unwrap();
            let answer = answer.map_err(|()| ("no handler", Some("failed")));
            crate::ports::apply_answer(&port, ask, answer);
        };

        let opened = tokio::spawn(open_external("http://127.0.0.1:7/web"));
        answer(
            "shell.openExternal",
            json!({"url": "http://127.0.0.1:7/web"}),
            Ok("{}"),
        )
        .await;
        assert_eq!(opened.await.unwrap().unwrap(), None);

        let copied = tokio::spawn(copy_password("tok"));
        answer("clipboard.writePassword", json!({"text": "tok"}), Err(())).await;
        assert_eq!(copied.await.unwrap().unwrap_err().code, "failed");

        let revealed = tokio::spawn(open_folder("/data"));
        answer(
            "shell.openPath",
            json!({"path": "/data"}),
            Ok(r#"{"error":""}"#),
        )
        .await;
        assert_eq!(revealed.await.unwrap().unwrap(), None);
        let refused = tokio::spawn(open_folder("/gone"));
        answer(
            "shell.openPath",
            json!({"path": "/gone"}),
            Ok(r#"{"error":"no such folder"}"#),
        )
        .await;
        let refused = refused.await.unwrap().unwrap_err();
        assert_eq!(
            (&*refused.code, refused.message.as_str()),
            ("ai_memory_os_refused", "no such folder")
        );
        crate::ipc::windows::SHELL.send_replace(None);
    }
}
