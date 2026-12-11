//! Direct core IPC handlers for schedules, bots, bot items v2, bot connectors, mail accounts, trackers, and sidebar
//! projects (10 channels, H(c), routed `tauri-shell -> momo-core`). Only `schedules:log` for this computer is answered
//! here; every other channel asks main over `routines.ipcPort`, because what it answers is main's: the picked file's
//! native dialog, the items feeds main pushes per window and page, the bot actions that read main's tabs, the
//! keystore-sealed mail, tracker and connector secrets (`secret-files.ts`), the Slack mirror token, and the paired
//! hosts main is connected to (`docs/rust-node-removal.md` › B3-11).

use serde_json::Value;

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new(
    "routines_unavailable",
    "Routines, bots, trackers and projects service is not connected",
);

pub fn register(registry: &mut Registry) {
    registry.add("routines.ipcPort", |call| PORT.open_call(call));
}

pub fn ipc_schedules_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("schedulesCommand", ctx, args)
}

/// `schedules:log(runId, device?)`: this computer's run log is read by the core (`schedules::local_log`); a paired
/// host's still goes through main, which holds the paired connection (`machineFor` › `host.schedules.log`).
pub fn ipc_schedules_log(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let paired = args
        .get(1)
        .and_then(Value::as_str)
        .is_some_and(|device| !device.is_empty());
    let Some(user_data) = ctx.user_data.clone().filter(|_| !paired) else {
        return PORT.ask_value("schedulesLog", ctx, args);
    };
    Box::pin(async move {
        let Some(run) = args.first().and_then(Value::as_str) else {
            return Err(Fault::new("invalid_params", "Invalid run id"));
        };
        Ok(Some(Value::String(crate::schedules::local_log(
            &user_data, run,
        )?)))
    })
}

pub fn ipc_bots_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("botsCommand", ctx, args)
}

pub fn ipc_bots_items_change(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("botsItemsChange", ctx, args)
}

pub fn ipc_bots_items_v2(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("botsItemsV2", ctx, args)
}

pub fn ipc_bot_connectors_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("botConnectorsCommand", ctx, args)
}

pub fn ipc_mail_accounts_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("mailAccountsCommand", ctx, args)
}

pub fn ipc_trackers_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("trackersCommand", ctx, args)
}

pub fn ipc_trackers_accounts(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("trackersAccounts", ctx, args)
}

pub fn ipc_sidebar_projects_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("sidebarProjectsCommand", ctx, args)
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

    #[tokio::test]
    async fn forwards_routines_bots_mail_trackers_and_projects_over_port() {
        let _guard = crate::TEST_LOCK.lock().await;
        PORT.replace(None);

        let fault = ipc_schedules_command(ctx(Some(1), None), vec![])
            .await
            .err()
            .unwrap();
        assert_eq!(fault.code, "routines_unavailable");

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 92_003, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let sched = tokio::spawn(ipc_schedules_command(
            ctx(Some(2), None),
            vec![json!({"action": "list"}), json!("host-a")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "schedulesCommand");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!([{"action": "list"}, "host-a"])
        );
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"schedules":[]}"#),
        );
        assert_eq!(
            sched.await.unwrap().unwrap(),
            Some(json!({"schedules": []}))
        );

        // A paired host's run log still goes through main, also when the shell gave the core `<userData>`.
        let mut local = ctx(Some(2), None);
        local.user_data = Some(std::env::temp_dir().join("momo-routines-ipc-no-schedules"));
        let paired_log = tokio::spawn(ipc_schedules_log(
            local.clone(),
            vec![json!("run-1"), json!("host-a")],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "schedulesLog");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#""tail""#),
        );
        assert_eq!(paired_log.await.unwrap().unwrap(), Some(json!("tail")));
        // This computer's is the core's: with no schedules open over that folder, none is asked of main.
        for args in [vec![json!("run-1")], vec![json!("run-1"), Value::Null]] {
            let fault = ipc_schedules_log(local.clone(), args).await.unwrap_err();
            assert_eq!(fault.code, "schedules_closed");
        }
        let fault = ipc_schedules_log(local, vec![json!(7)]).await.unwrap_err();
        assert_eq!(fault.code, "invalid_params");

        let bots = tokio::spawn(ipc_bots_command(
            ctx(Some(-1), Some("web-9")),
            vec![json!({"action": "get"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "botsCommand");
        assert_eq!(parsed["data"]["args"]["caller"]["connId"], "web-9");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"bots":[]}"#),
        );
        assert_eq!(bots.await.unwrap().unwrap(), Some(json!({"bots": []})));

        let mail = tokio::spawn(ipc_mail_accounts_command(
            ctx(Some(2), None),
            vec![json!({"action": "list"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "mailAccountsCommand");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"accounts":[]}"#),
        );
        assert_eq!(mail.await.unwrap().unwrap(), Some(json!({"accounts": []})));

        let trackers = tokio::spawn(ipc_trackers_accounts(
            ctx(Some(2), None),
            vec![json!({"action": "list"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "trackersAccounts");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"accounts":[]}"#),
        );
        assert_eq!(
            trackers.await.unwrap().unwrap(),
            Some(json!({"accounts": []}))
        );

        let projects = tokio::spawn(ipc_sidebar_projects_command(
            ctx(Some(2), None),
            vec![json!({"action": "get"}), Value::Null],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "sidebarProjectsCommand");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"projects":[]}"#),
        );
        assert_eq!(
            projects.await.unwrap().unwrap(),
            Some(json!({"projects": []}))
        );

        let items_query = tokio::spawn(ipc_bots_items_v2(
            ctx(Some(2), None),
            vec![Value::Null, json!({"protocol": 2, "action": "itemsFeed"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "botsItemsV2");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"items":[]}"#),
        );
        assert_eq!(
            items_query.await.unwrap().unwrap(),
            Some(json!({"items": []}))
        );

        let items_change = tokio::spawn(ipc_bots_items_change(
            ctx(Some(2), None),
            vec![Value::Null, json!({"action": "ack"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "botsItemsChange");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"ok":true}"#),
        );
        assert_eq!(
            items_change.await.unwrap().unwrap(),
            Some(json!({"ok": true}))
        );

        PORT.replace(None);
    }
}
