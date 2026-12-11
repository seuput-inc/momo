//! A desktop window is created on the shell's UI thread. Use the shell connection's port so its loss
//! ends every outstanding create. Main still supplies the window and contents ids its shim reserved.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::sync::watch;

use crate::ports::Port;
use crate::server::{Answer, Call, Events, Fault, Reply, Scope};

// Main's CorePort ids start at 1. The shell owns port zero for the life of its connection.
pub(super) static SHELL: LazyLock<watch::Sender<Option<Arc<Port<()>>>>> =
    LazyLock::new(|| watch::channel(None).0);

pub(super) fn attach(events: &Events) -> Result<(), Fault> {
    SHELL.send_replace(Some(Port::open(events, 0, ())?));
    Ok(())
}

/// Page IPC runs after the shell has handed over its routes. Ask on that connection so a
/// disconnected shell fails the request and a new generation cannot answer for the old one.
pub(crate) async fn shell_request<T: serde::de::DeserializeOwned>(
    method: &str,
    args: &serde_json::Value,
) -> Result<T, Fault> {
    let port = SHELL
        .borrow()
        .clone()
        .ok_or_else(|| Fault::new("shell_unavailable", "the shell is not connected"))?;
    Ok(port.ask(method, args).await?)
}

/// This generation's shell port. The main and shell connections start independently: an ask just after a core
/// restart may arrive before the shell hands over its routes, so it waits (30 s at most) for this generation's first
/// shell. A cancelled `scope` gives up.
pub(super) async fn attached_shell(scope: &Scope) -> Result<Arc<Port<()>>, Fault> {
    let mut shell = SHELL.subscribe();
    let ready = shell.wait_for(Option::is_some);
    tokio::select! {
        biased;
        () = scope.on_cancel() => Err(Fault::cancelled()),
        result = tokio::time::timeout(Duration::from_secs(30), ready) => {
            result.ok().and_then(Result::ok).and_then(|port| port.clone())
                .ok_or_else(|| Fault::new("shell_unavailable", "the shell did not attach to momo-core"))
        }
    }
}

pub(super) fn create(call: Call) -> Answer {
    Box::pin(async move {
        let port = attached_shell(&call.scope).await?;
        let made: bool = port.ask("win.create", &call.params).await?;
        Reply::json(&made)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::value::to_raw_value;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn creates_on_the_shell_and_propagates_its_refusal_and_connection_loss() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (shell, _shell_out, mut frames) = Events::capture();
        let (main, _main_out, mut main_frames) = Events::capture();
        let ask = || Call {
            params: to_raw_value(&json!({"winId": 7, "wcId": 11, "options": {}})).unwrap(),
            bin: None,
            scope: Scope::detached(),
            events: main.clone(),
        };
        SHELL.send_replace(None);
        let first = tokio::spawn(create(ask()));
        tokio::task::yield_now().await;
        assert!(!first.is_finished());
        attach(&shell).unwrap();
        let port = SHELL.borrow().clone().unwrap();
        let frame = frames.recv().await.unwrap();
        let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(request["event"], "port");
        assert_eq!(request["data"]["method"], "win.create");
        assert_eq!(request["data"]["args"]["wcId"], 11);
        assert!(main_frames.try_recv().is_err());
        crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok("false"));
        assert_eq!(first.await.unwrap().unwrap().result.get(), "false");
        let second = tokio::spawn(create(ask()));
        frames.recv().await.unwrap();
        port.close();
        assert_eq!(second.await.unwrap().err().unwrap().code, "port_closed");
        SHELL.send_replace(None);
    }
}
