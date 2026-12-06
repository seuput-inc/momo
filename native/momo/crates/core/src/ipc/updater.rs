//! The shell and paired pages invoke the same appUpdate owner as the scheduler and tray.
use crate::ipc::{Handled, IpcContext};
use serde_json::{Value, json};

fn value(method: &'static str, params: Value) -> Handled {
    Box::pin(async move { crate::app_update::page_call(method, params).await.map(Some) })
}
fn action(method: &'static str, params: Value) -> Handled {
    Box::pin(async move {
        crate::app_update::page_call(method, params)
            .await
            .map(|_| None)
    })
}

pub(super) fn ipc_apply(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    action("apply", json!({"device":ctx.caller.conn_id.is_some()}))
}

pub(super) fn ipc_auth_clear(_: IpcContext, _: Vec<Value>) -> Handled {
    value("authClear", Value::Null)
}
pub(super) fn ipc_auth_info(_: IpcContext, _: Vec<Value>) -> Handled {
    value("authInfo", Value::Null)
}
pub(super) fn ipc_auth_save(_: IpcContext, args: Vec<Value>) -> Handled {
    value("authSave", json!({"token":args.first()}))
}
pub(super) fn ipc_auth_test(_: IpcContext, args: Vec<Value>) -> Handled {
    value("authTest", json!({"token":args.first()}))
}
pub(super) fn ipc_check(_: IpcContext, _: Vec<Value>) -> Handled {
    value("check", Value::Null)
}
pub(super) fn ipc_download(_: IpcContext, _: Vec<Value>) -> Handled {
    value("download", Value::Null)
}
pub(super) fn ipc_get_status(_: IpcContext, _: Vec<Value>) -> Handled {
    value("status", Value::Null)
}
pub(super) fn ipc_install_mode(_: IpcContext, _: Vec<Value>) -> Handled {
    value("installMode", Value::Null)
}
pub(super) fn ipc_postpone(_: IpcContext, _: Vec<Value>) -> Handled {
    action("postpone", Value::Null)
}
pub(super) fn ipc_local_build(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let request = args.first();
    value(
        "localBuild",
        json!({"action":request.and_then(|r|r.get("action")),"path":request.and_then(|r|r.get("path")),"device":ctx.caller.conn_id.is_some()}),
    )
}
