//! Direct core IPC handlers for `rpc:command`, `rpc:command-for-tab`, `extension-ui:respond`,
//! `extension-ui:open`, `extension-ui:state`, and `extension-ui:submit-work-question`
//! The pool owns request routing, replay and plain stock commands of a ready local lane. Main handles commands that need its
//! dispatcher (including startup waits, GUI-side handlers and session bookkeeping).

use std::time::Duration;

use serde_json::{Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};
use crate::sidecar::LocalCommand;

static PORT: IpcPort = IpcPort::new(
    "rpc_unavailable",
    "RPC and extension-UI IPC service is not connected",
);

pub(super) fn register(registry: &mut Registry) {
    registry.add("rpc.ipcPort", |call| PORT.open_call(call));
}

pub(super) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    command(ctx, args, false)
}

pub(super) fn ipc_command_for_tab(ctx: IpcContext, args: Vec<Value>) -> Handled {
    command(ctx, args, true)
}

fn command(ctx: IpcContext, args: Vec<Value>, for_tab: bool) -> Handled {
    // Only the channel selects the explicit-tab dispatcher, regardless of extra page arguments.
    let payload = args.into_iter().next().unwrap_or(Value::Null);
    Box::pin(async move {
        if let Some((win, tab, timeout)) = local_target(&ctx, &payload, for_tab) {
            let tab = tab.map(str::to_owned);
            let requested = &payload["command"];
            let result = if let Some(command) = LocalCommand::page_abort(requested) {
                let stop = json!({
                    "command":"abort", "origin": requested["origin"], "window":win,
                    "webDevice": ctx.caller.device_id,
                    "channel": if for_tab { "rpc:command-for-tab" } else { "rpc:command" }
                });
                crate::pool::ipc_abort(win, tab, stop, command, timeout).await
            } else if let Some(command) = LocalCommand::from_page(requested)
                && let Some(lane) = crate::pool::ipc_local_lane(None, win, tab).await?
            {
                lane.command(command, timeout).await
            } else {
                Ok(None)
            };
            match result {
                Ok(Some(response)) => return Ok(Some(response)),
                Err(fault) => return Ok(Some(delivery_failure(requested, fault))),
                Ok(None) => {}
            }
        }
        PORT.ask_value("command", ctx, vec![payload, Value::Bool(for_tab)])
            .await
    })
}

/// A window may address its active or an explicitly shown tab. Unusual timers keep the JS dispatcher's semantics.
fn local_target<'a>(
    ctx: &IpcContext,
    payload: &'a Value,
    for_tab: bool,
) -> Option<(i64, Option<&'a str>, Duration)> {
    let win = super::local_read_window(ctx)?;
    let tab = if for_tab {
        Some(payload["tabId"].as_str().filter(|tab| !tab.is_empty())?)
    } else {
        None
    };
    let timeout = match payload.get("timeoutMs") {
        None | Some(Value::Null) => crate::sidecar::COMMAND_TIMEOUT,
        Some(value) => {
            let ms = value
                .as_u64()
                .filter(|ms| (1..=i32::MAX as u64).contains(ms))?;
            Duration::from_millis(ms)
        }
    };
    Some((win, tab, timeout))
}

/// The dispatched command gets the same failure frame as dispatchRpcCommand, with its original optional page id.
fn delivery_failure(command: &Value, fault: Fault) -> Value {
    let mut frame = json!({
        "type": "response", "command": command["type"], "success": false,
        "code": "rpc_delivery_unknown", "error": fault.message,
    });
    if let Some(id) = command.get("id") {
        frame["id"] = id.clone();
    }
    frame
}

pub(super) fn ipc_extension_ui_respond(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let response = &payload["response"];
        if response["type"] != "extension_ui_response" {
            return Err(Fault::new(
                "invalid_content",
                "Only an answer to the tab's request can be sent here.",
            ));
        }
        let tab = payload["tabId"].as_str().map(str::to_owned);
        crate::pool::ipc_answer(None, ctx.caller.window, tab, response.clone(), false).await?;
        Ok(None)
    })
}

fn extension_ui(ctx: IpcContext, open_requests: bool) -> Handled {
    Box::pin(async move {
        let Some(win) = ctx.caller.window else {
            return Ok(Some(Value::Array(vec![])));
        };
        Ok(Some(
            crate::pool::ipc_extension_ui(None, win, open_requests).await?,
        ))
    })
}

pub(super) fn ipc_extension_ui_open(ctx: IpcContext, _: Vec<Value>) -> Handled {
    extension_ui(ctx, true)
}

pub(super) fn ipc_extension_ui_state(ctx: IpcContext, _: Vec<Value>) -> Handled {
    extension_ui(ctx, false)
}

pub(super) fn ipc_work_question_submit(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let unopened = || Fault::new("port_error", "That work question is not open.");
        let Some(win) = ctx.caller.window else {
            return Err(unopened());
        };
        let page = ctx
            .caller
            .conn_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
            || (win > 0 && ctx.caller.native_window != Some(false));
        let tab = payload["tabId"].as_str().ok_or_else(unopened)?;
        if !page
            || !crate::pool::ipc_answer(
                None,
                Some(win),
                Some(tab.to_owned()),
                payload["response"].clone(),
                true,
            )
            .await?
        {
            return Err(unopened());
        }
        Ok(None)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
    use crate::ports::{Port, apply_answer};
    use crate::server::Events;

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[test]
    fn local_target_takes_its_target_from_the_channel_and_its_window_from_the_shell() {
        let page = ctx(Some(3), None);
        let payload = json!({"command":{"type":"get_messages","id":"same-in-two-windows"}, "tabId":"background"});
        assert_eq!(
            local_target(&page, &payload, false),
            Some((3, None, crate::sidecar::COMMAND_TIMEOUT))
        );
        assert_eq!(
            local_target(&page, &payload, true),
            Some((3, Some("background"), crate::sidecar::COMMAND_TIMEOUT))
        );
        for tab in [Value::Null, json!(false), json!("")] {
            let mut invalid = payload.clone();
            invalid["tabId"] = tab;
            assert!(local_target(&page, &invalid, true).is_none());
        }
        let mut synthetic = page.clone();
        synthetic.caller.native_window = Some(false);
        let mut expired = ctx(Some(-93_202), Some("closed"));
        expired.caller.device_id = Some("former-device".into());
        for caller in [
            synthetic,
            expired,
            ctx(Some(3), Some("conn")),
            ctx(None, None),
        ] {
            assert!(local_target(&caller, &payload, false).is_none());
        }
    }

    #[test]
    fn local_target_preserves_the_dispatcher_for_nonstandard_timers() {
        let page = ctx(Some(4), None);
        let mut payload = json!({"command":{"type":"get_messages"}, "timeoutMs":123});
        assert_eq!(
            local_target(&page, &payload, false),
            Some((4, None, Duration::from_millis(123)))
        );
        for ms in [
            json!(-1),
            json!(0),
            json!(1.5),
            json!(2_147_483_648u64),
            json!("123"),
        ] {
            payload["timeoutMs"] = ms;
            assert!(local_target(&page, &payload, false).is_none());
        }
    }

    #[test]
    fn a_dispatched_delivery_failure_keeps_its_page_id_and_reports_the_deadline() {
        let expected = json!({"id":"request","type":"response","command":"cycle_thinking_level",
            "success":false,"code":"rpc_delivery_unknown","error":"RPC timeout (123ms): cycle_thinking_level"});
        assert_eq!(
            delivery_failure(
                &json!({"type":"cycle_thinking_level", "id":"request"}),
                Fault::new("timeout", "RPC timeout (123ms): cycle_thinking_level"),
            ),
            expected,
        );
        let disconnected = delivery_failure(
            &json!({"type":"abort_retry"}),
            Fault::new("sidecar_disconnected", "Sidecar disconnected"),
        );
        assert!(disconnected.get("id").is_none());
        assert_eq!(disconnected["error"], "Sidecar disconnected");
    }

    #[tokio::test]
    async fn forwards_rpc_and_extension_ui_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_command(ctx(Some(1), None), vec![])
                .await
                .err()
                .unwrap()
                .code,
            "rpc_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_202, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let cmd = tokio::spawn(ipc_command(
            ctx(Some(3), None),
            vec![json!({"command": {"id": "1", "type": "get_state"}})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "command");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 3);
        assert_eq!(parsed["data"]["args"]["args"][1], false);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"id":"1","type":"response","success":true}"#),
        );
        assert_eq!(
            cmd.await.unwrap().unwrap(),
            Some(json!({"id": "1", "type": "response", "success": true}))
        );

        let tab_cmd = tokio::spawn(ipc_command_for_tab(
            ctx(Some(-1), Some("conn-r")),
            vec![json!({"tabId": "tab-9", "command": {"id": "2", "type": "get_state"}})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "command");
        assert_eq!(parsed["data"]["args"]["args"][1], true);
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "conn-r");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"id":"2","type":"response","success":true}"#),
        );
        assert_eq!(
            tab_cmd.await.unwrap().unwrap(),
            Some(json!({"id": "2", "type": "response", "success": true}))
        );

        let invalid = ipc_extension_ui_respond(
            ctx(Some(3), None),
            vec![json!({"response": {"id": "untracked-ipc-test"}})],
        );
        assert_eq!(invalid.await.unwrap_err().code, "invalid_content");
        let response =
            json!({"type": "extension_ui_response", "id": "untracked-ipc-test", "confirmed": true});
        assert_eq!(
            ipc_extension_ui_respond(ctx(None, None), vec![json!({"response":response})])
                .await
                .unwrap(),
            None
        );

        for read in [ipc_extension_ui_open, ipc_extension_ui_state] {
            assert_eq!(
                read(ctx(None, None), vec![]).await.unwrap(),
                Some(json!([]))
            );
        }
        let answer = json!({"response": response, "tabId": "missing-tab"});
        assert_eq!(
            ipc_extension_ui_respond(ctx(Some(3), None), vec![answer.clone()])
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            ipc_work_question_submit(ctx(Some(3), None), vec![answer])
                .await
                .unwrap_err()
                .message,
            "That work question is not open."
        );
        assert!(frames.try_recv().is_err());

        PORT.replace(None);
    }
}
