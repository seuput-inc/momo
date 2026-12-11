//! Shell calls for the bot connectors the profile keeps in `routines::accounts`. The picker returns its choice to
//! the core, and Google sign-in opens the system browser.

use serde_json::{Value, json};

use super::{Handled, IpcContext, shell_request};
use crate::routines::accounts::bot_connectors::{Opened, Picked};

fn open_external(url: String) -> Opened {
    Box::pin(async move {
        shell_request::<Value>("shell.openExternal", &json!({ "url": url })).await?;
        Ok(())
    })
}

fn pick_file(wc: i64, json_file: bool) -> Picked {
    Box::pin(async move {
        shell_request(
            "botConnectors.pickFile",
            &json!({"wc": wc, "json": json_file}),
        )
        .await
    })
}

pub(super) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    crate::routines::ipc::ipc_bot_connectors_command_with(ctx, args, pick_file, open_external)
}
