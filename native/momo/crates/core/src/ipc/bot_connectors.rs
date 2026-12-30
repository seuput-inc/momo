//! Shell calls for the bot connectors the profile keeps in `routines::accounts` and for `bots:command`. The picker
//! returns its choice to the core (a connector's file, a bot package), Google sign-in opens the system browser, and a
//! bot's model catalog reads the caller window's active tab from the pool.

use serde_json::{Value, json};

use super::{Handled, IpcContext, shell_request};
use crate::routines::accounts::bot_connectors::{Opened, Picked};
use crate::routines::ipc::{ActiveTab, BotsShell};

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

fn active_tab(win: i64) -> ActiveTab {
    Box::pin(crate::pool::ipc_active_tab_for_window(win))
}

pub(super) fn ipc_bots_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    // Handle desktop attachment actions here, before any bot or device forwarding.
    if args.first().is_some_and(super::bot_folders::handles) {
        return super::bot_folders::command(ctx, args);
    }
    forward(ctx, args)
}

pub(super) fn forward(ctx: IpcContext, args: Vec<Value>) -> Handled {
    crate::routines::ipc::ipc_bots_command_with(
        ctx,
        args,
        BotsShell {
            pick: pick_file,
            active_tab,
        },
    )
}
