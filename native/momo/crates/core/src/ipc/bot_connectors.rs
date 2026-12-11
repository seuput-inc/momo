//! `bot-connectors:command`: bots' Slack apps and Google sign-ins, kept by the core (`routines::accounts::bot_connectors`,
//! #408). Here only because a Google sign-in opens its page in the person's browser through the shell's port
//! (`shell.openExternal`, `tauri-shell/src/core_shell.rs`), which only `momo-core` reaches.

use serde_json::{Value, json};

use super::{Handled, IpcContext, shell_request};
use crate::routines::accounts::bot_connectors::Opened;

fn open_external(url: String) -> Opened {
    Box::pin(async move {
        shell_request::<Value>("shell.openExternal", &json!({ "url": url })).await?;
        Ok(())
    })
}

pub(super) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    crate::routines::ipc::ipc_bot_connectors_command_with(ctx, args, open_external)
}
