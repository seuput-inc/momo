//! Each notebook belongs to the page and tab that opened it. The pool ends every matching
//! kernel on a release, including a start still waiting for the workspace or Python's PATH.
use super::{Handled, IpcContext, Workspace, workspace};
use crate::notebook::{PageRequest, release};
use crate::server::Fault;
use serde_json::{Value, json};

pub(super) fn tab_released(tab: &str) {
    release(|owner| owner.split_once(':').is_some_and(|(_, id)| id == tab));
}

pub(super) fn window_closed(win: i64) {
    let prefix = format!("{win}:");
    release(|owner| owner.starts_with(&prefix));
}

fn failure(fault: Fault) -> Value {
    let code = match fault.code.as_ref() {
        "no_workspace" => "no_workspace",
        "notebook_no_python" => "no_python",
        "notebook_limit" => "limit",
        "notebook_not_found" => "not_found",
        "notebook_not_ready" => "not_ready",
        "notebook_code_too_large" => "too_large",
        _ => "failed",
    };
    json!({"ok":false,"code":code,"error":fault.message})
}

pub(crate) fn request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let mut args = args.into_iter();
    let win = ctx.caller.window.unwrap_or_default();
    let parsed = match (args.next(), args.next()) {
        (Some(Value::String(tab)), Some(op)) if !tab.is_empty() => {
            PageRequest::parse(format!("{win}:{tab}"), op).map(|op| (tab, op))
        }
        _ => None,
    };
    Box::pin(async move {
        let Some((tab, op)) = parsed else {
            return Ok(Some(
                json!({"ok":false,"code":"invalid","error":"Invalid notebook request"}),
            ));
        };
        let Workspace::Local(root) = workspace(&ctx, Some(&tab)).await? else {
            return Ok(Some(
                json!({"ok":false,"code":"remote","error":"Notebooks run only on this computer"}),
            ));
        };
        Ok(Some(match op.run(root).await {
            Ok(mut answer) => {
                answer["ok"] = true.into();
                answer
            }
            Err(fault) => failure(fault),
        }))
    })
}
