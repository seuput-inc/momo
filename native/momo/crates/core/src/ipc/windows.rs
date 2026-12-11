//! A desktop window is created on the shell's UI thread. Use the shell connection's port so its loss
//! ends every outstanding create. Main still supplies the window and contents ids its shim reserved.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde_json::{Value, json};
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

/// The shell gets only its own reservation. The pool keeps the layout until the acknowledged handle takes it.
pub(super) fn spawn(call: Call) -> Answer {
    Box::pin(async move {
        let params: Value = call.params()?;
        let shell = &params["shell"];
        let pool = params["pool"]
            .as_u64()
            .ok_or_else(|| Fault::new("invalid_params", "Missing pool"))?;
        let win = shell["wcId"]
            .as_i64()
            .ok_or_else(|| Fault::new("invalid_params", "Missing window contents"))?;
        let plan =
            crate::pool::prepare_desktop_window(pool, win, params["request"].clone()).await?;
        let retry_if_empty =
            plan.get("layout").is_some() && params["request"].get("layout").is_none();
        let made = create(&call.scope, shell).await?;
        if made {
            crate::pool::confirm_desktop_window(pool, win, plan).await?;
        }
        Reply::json(&json!({"created": made, "retryIfEmpty": retry_if_empty}))
    })
}

async fn create(scope: &Scope, shell: &Value) -> Result<bool, Fault> {
    Ok(attached_shell(scope)
        .await?
        .ask("win.create", shell)
        .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn creates_on_the_shell_and_propagates_its_refusal_and_connection_loss() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (shell, _shell_out, mut frames) = Events::capture();
        let ask = || async {
            create(
                &Scope::detached(),
                &json!({"winId": 7, "wcId": 11, "options": {}}),
            )
            .await
        };
        SHELL.send_replace(None);
        let first = tokio::spawn(ask());
        tokio::task::yield_now().await;
        assert!(!first.is_finished());
        attach(&shell).unwrap();
        let port = SHELL.borrow().clone().unwrap();
        let frame = frames.recv().await.unwrap();
        let request: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(request["event"], "port");
        assert_eq!(request["data"]["method"], "win.create");
        assert_eq!(request["data"]["args"]["wcId"], 11);
        crate::ports::apply_answer(&port, request["data"]["ask"].as_u64().unwrap(), Ok("false"));
        assert!(!first.await.unwrap().unwrap());
        let second = tokio::spawn(ask());
        frames.recv().await.unwrap();
        port.close();
        assert_eq!(second.await.unwrap().err().unwrap().code, "port_closed");
        SHELL.send_replace(None);
    }
}
