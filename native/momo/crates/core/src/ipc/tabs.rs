//! Direct core IPC handlers for all 10 `tab:*` session-tab channels (H(c), routed `tauri-shell -> momo-core`).
//!
//! `tab:seen-since-run`, `tab:reorder` (axis 1, #190) and `tab:get-all` (#198) read and change only what the core's
//! pool owns, so the core answers them itself. `tab:set-view`, `tab:set-active` and `tab:get-session-owner` (#204)
//! are the pool's too: main is asked only what it alone knows, after the pool answered (`lookedAt`: whether the window
//! is looked at, then its banners and summaries; `hostedHolds`: whether a paired device's tab here runs the file).
//! `tab:set-backend` and `tab:close` (#208) are judged by the pool too; main is asked only for its sidecar's part (the
//! switch itself: `switchSidecar`; before a release, the `worktree.onExit` re-read and a paired host's close:
//! `prepareClose`; after it, the tab's terminals: `closed`). Main's close of a tab for an agent (`tabs.agentClose`, #216)
//! is the same close, with a paired page's unsaved Files edits guarding the release. The rest still ask main over
//! `tabs.ipcPort`: each needs a handle only main holds (a sidecar, a bot chat, a window's answer to an agent's close).

use serde_json::{Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Caller, Handled, IpcContext};
use crate::server::{Answer, Call, Registry, Reply};

static PORT: IpcPort = IpcPort::new("tabs_unavailable", "Tab IPC service is not connected");

pub(super) fn register(registry: &mut Registry) {
    registry.add("tabs.ipcPort", |call| PORT.open_call(call));
    registry.add("tabs.agentClose", agent_close);
}

pub(super) fn ipc_agent_close_answer(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_void("agentCloseAnswer", ctx, args)
}

/// `{tabId, expectedTurn?, rejectIfBusy?}`: false without a window or a tab id, else the window's close (`close`).
pub(super) fn ipc_close(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().cloned().unwrap_or(Value::Null);
        let (Some(win), Some(tab)) = (
            ctx.caller.window,
            payload
                .get("tabId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ) else {
            return Ok(Some(Value::Bool(false)));
        };
        let close = Close {
            expected: payload.get("expectedTurn").cloned(),
            reject_if_busy: payload.get("rejectIfBusy") == Some(&Value::Bool(true)),
            agent: None,
        };
        Ok(Some(Value::Bool(close.run(ctx, win, tab).await?)))
    })
}

/// `tabs.agentClose` `{win, tab, unlessDirty?, expectedTurn?, check?}`: main closes window `win`'s tab for an agent
/// (`AgentControlHostDeps.releaseTab`), the window's own close made for it, which the window then hears (`close`).
fn agent_close(call: Call) -> Answer {
    Box::pin(async move {
        let params: Value = call.params()?;
        let (Some(win), Some(tab)) = (
            params.get("win").and_then(Value::as_i64),
            params.get("tab").and_then(Value::as_str).map(str::to_owned),
        ) else {
            return Reply::json(&false);
        };
        let ctx = IpcContext {
            caller: Caller {
                key: format!("w{win}"),
                window: Some(win),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };
        let close = Close {
            expected: params.get("expectedTurn").cloned(),
            reject_if_busy: false,
            agent: Some(AgentClose {
                unless_dirty: params.get("unlessDirty").cloned(),
                check: params.get("check").cloned(),
            }),
        };
        Reply::json(&close.run(ctx, win, tab).await?)
    })
}

/// One close of a window's tab: the window's own (`tab:close`) or an agent's made for it (`tabs.agentClose`).
struct Close {
    /// An automatic close's turn: the owner's alone, released only on that same idle turn.
    expected: Option<Value>,
    /// The person's guarded close: refused atomically while a turn or compaction runs.
    reject_if_busy: bool,
    agent: Option<AgentClose>,
}

/// What an agent's close adds: the window did not ask, so it hears the close (`announceClosed`).
struct AgentClose {
    /// The paired page whose live connections must not name the tab dirty (`FileEditTarget`): main's host close skips
    /// a dirty tab, and the pool checks it again in the step that removes the tab.
    unless_dirty: Option<Value>,
    /// Main's handle on its own "still wanted" test after the exit-policy read (`prepareClose`), echoed back.
    check: Option<Value>,
}

impl Close {
    /// A viewer window only leaves another window's tab (never on `expected`, which is the owner's alone). The owner's
    /// close asks main to prepare it (`prepareClose`: false refuses; `"hostClosed"` when a paired host already closed its
    /// idle tab, so the mirror's busy state no longer refuses), then the pool releases it, and main closes its
    /// terminals (`closed`).
    async fn run(
        self,
        ctx: IpcContext,
        win: i64,
        tab: String,
    ) -> Result<bool, crate::server::Fault> {
        let Close {
            expected,
            reject_if_busy,
            agent,
        } = self;
        match crate::pool::ipc_close_plan(None, win, tab.clone(), expected.clone()).await? {
            crate::pool::TabClose::Refused => return Ok(false),
            crate::pool::TabClose::Left => {
                if agent.is_some() {
                    crate::pool::ipc_announce_closed(None, win, tab).await?;
                }
                return Ok(true);
            }
            crate::pool::TabClose::Release => {}
        }
        let mut ask = json!({"tabId": tab});
        if let Some(expected) = &expected {
            ask["expectedTurn"] = expected.clone();
        }
        if reject_if_busy {
            ask["rejectIfBusy"] = Value::Bool(true);
        }
        let unless_dirty = agent.as_ref().and_then(|agent| agent.unless_dirty.clone());
        if let Some(unless_dirty) = &unless_dirty {
            ask["unlessDirty"] = unless_dirty.clone();
        }
        if let Some(check) = agent.as_ref().and_then(|agent| agent.check.clone()) {
            ask["check"] = check;
        }
        let prepared = PORT
            .ask_value("prepareClose", ctx.clone(), vec![ask])
            .await?;
        let reject_if_busy = match prepared.as_ref() {
            Some(Value::Bool(true)) => reject_if_busy,
            Some(Value::String(answer)) if answer == "hostClosed" => false,
            _ => return Ok(false),
        };
        let released =
            crate::pool::ipc_release_tab(None, tab.clone(), expected, unless_dirty, reject_if_busy)
                .await?;
        if !released {
            return Ok(false);
        }
        if let Err(fault) = PORT
            .ask_void("closed", ctx, vec![json!({"tabId": tab})])
            .await
        {
            eprintln!(
                "momo-core: tab released but main did not close its terminals: {} {}",
                fault.code, fault.message
            );
        }
        if agent.is_some() {
            crate::pool::ipc_announce_closed(None, win, tab).await?;
        }
        Ok(true)
    }
}

/// The caller window's tabs in acquisition order (boot reconciliation), each row with its `botChatId`: none without a
/// window.
pub(super) fn ipc_get_all(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(win) = ctx.caller.window else {
            return Ok(Some(Value::Array(Vec::new())));
        };
        Ok(Some(crate::pool::ipc_tabs_for_window(None, win).await?))
    })
}

/// `{sessionPath, device?}`: the pool's tab and window holding the file; on this computer, a paired device's tab here
/// running it reads `{tabId: "", winId: 0, hosted: true}` (main's `hostedHolds`). Null otherwise.
pub(super) fn ipc_get_session_owner(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().cloned().unwrap_or(Value::Null);
        let Some(path) = payload.get("sessionPath").and_then(Value::as_str) else {
            return Ok(Some(Value::Null));
        };
        let device = payload
            .get("device")
            .and_then(Value::as_str)
            .filter(|device| !device.is_empty())
            .map(str::to_owned);
        let local = device.is_none();
        let owner = crate::pool::ipc_session_owner(None, path.to_owned(), device).await?;
        if !owner.is_null() || !local {
            return Ok(Some(owner));
        }
        let held = PORT
            .ask_value("hostedHolds", ctx, vec![json!({"sessionPath": path})])
            .await?;
        Ok(Some(if held == Some(Value::Bool(true)) {
            json!({"tabId": "", "winId": 0, "hosted": true})
        } else {
            Value::Null
        }))
    })
}

pub(super) fn ipc_open_bot_chat(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("openBotChat", ctx, args)
}

/// `{tabIds}` from a window: false without a window or with anything but strings, else the pool's answer.
pub(super) fn ipc_reorder(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let order = args
            .first()
            .and_then(|payload| payload.get("tabIds"))
            .and_then(Value::as_array)
            .and_then(|ids| {
                ids.iter()
                    .map(|id| id.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            });
        let (Some(win), Some(order)) = (ctx.caller.window, order) else {
            return Ok(Some(Value::Bool(false)));
        };
        let reordered = crate::pool::ipc_reorder_window_tabs(None, win, order).await?;
        Ok(Some(Value::Bool(reordered)))
    })
}

pub(super) fn ipc_seen_since_run(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move { Ok(Some(crate::pool::ipc_seen_since_run(None).await?)) })
}

/// `{tabId}`: the window shows only that tab, focused (`tab:set-view` with it alone).
pub(super) fn ipc_set_active(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let Some(tab) = args
            .first()
            .and_then(|payload| payload.get("tabId"))
            .and_then(Value::as_str)
        else {
            return Ok(Some(Value::Bool(false)));
        };
        let tab = tab.to_owned();
        set_view(ctx, tab.clone(), vec![tab], Value::Null, None).await
    })
}

/// `{tabId, backend}`: false without a window, a tab id or a backend the core knows. The pool refuses a tab the window
/// does not show (false), finds nothing to change (true) or a turn or switch in flight (`busy`); only a real switch asks
/// main (`switchSidecar`), which snapshots the history, has the pool reopen the tab's sidecar and waits for it to settle.
pub(super) fn ipc_set_backend(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().cloned().unwrap_or(Value::Null);
        let tab = payload
            .get("tabId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let backend = payload
            .get("backend")
            .cloned()
            .and_then(|value| serde_json::from_value::<crate::agent::BackendId>(value).ok());
        let (Some(win), Some(tab), Some(backend)) = (ctx.caller.window, tab, backend) else {
            return Ok(Some(Value::Bool(false)));
        };
        if let Some(answer) = crate::pool::ipc_backend_plan(None, win, tab.clone(), backend).await?
        {
            return Ok(Some(Value::Bool(answer)));
        }
        PORT.ask_value(
            "switchSidecar",
            ctx,
            vec![json!({"tabId": tab, "backend": backend})],
        )
        .await
    })
}

/// `{focusedTabId, visibleTabIds, split?, rememberedSplits?}`: false without a window or a focused id and a visible list,
/// else the pool's answer.
pub(super) fn ipc_set_view(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().cloned().unwrap_or(Value::Null);
        let (Some(focused), Some(visible)) = (
            payload.get("focusedTabId").and_then(Value::as_str),
            payload.get("visibleTabIds").and_then(Value::as_array),
        ) else {
            return Ok(Some(Value::Bool(false)));
        };
        let visible = visible
            .iter()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect();
        let split = payload.get("split").cloned().unwrap_or(Value::Null);
        let remembered = payload
            .get("rememberedSplits")
            .filter(|value| !value.is_null())
            .cloned();
        set_view(ctx, focused.to_owned(), visible, split, remembered).await
    })
}

/// The pool shows `visible` in the caller's window with `focused` focused; when it did, main hears which tabs the window
/// shows now (`lookedAt`: a window the person looks at has seen them). Main's answer never undoes the view.
async fn set_view(
    ctx: IpcContext,
    focused: String,
    visible: Vec<String>,
    split: Value,
    remembered: Option<Value>,
) -> Result<Option<Value>, crate::server::Fault> {
    let Some(win) = ctx.caller.window else {
        return Ok(Some(Value::Bool(false)));
    };
    let shown =
        crate::pool::ipc_set_tab_view(None, win, focused, visible.clone(), split, remembered)
            .await?;
    if shown
        && let Err(fault) = PORT
            .ask_void("lookedAt", ctx, vec![json!({"tabIds": visible})])
            .await
    {
        eprintln!(
            "momo-core: tab view shown but main did not hear it was looked at: {} {}",
            fault.code, fault.message
        );
    }
    Ok(Some(Value::Bool(shown)))
}

pub(super) fn ipc_spawn(ctx: IpcContext, args: Vec<Value>) -> Handled {
    PORT.ask_value("spawn", ctx, args)
}

pub(crate) fn is_connected() -> bool {
    PORT.is_connected()
}

pub(crate) async fn forward_set_selection(
    ctx: IpcContext,
    payload: Value,
) -> Result<Option<Value>, crate::server::Fault> {
    PORT.ask_value("setSelection", ctx, vec![payload]).await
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
    async fn forwards_tab_channels_over_port() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);

        assert_eq!(
            ipc_spawn(ctx(Some(1), None), vec![json!({"cwd": "/repo"})])
                .await
                .err()
                .unwrap()
                .code,
            "tabs_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_201, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        let spawn = tokio::spawn(ipc_spawn(ctx(Some(2), None), vec![json!({"cwd": "/repo"})]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "spawn");
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 2);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"tabId":"tab-1"}"#),
        );
        assert_eq!(
            spawn.await.unwrap().unwrap(),
            Some(json!({"tabId": "tab-1"}))
        );

        let close_answer = tokio::spawn(ipc_agent_close_answer(
            ctx(Some(2), None),
            vec![json!({"closeId": "c1", "allow": true})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "agentCloseAnswer");
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("null"));
        assert_eq!(close_answer.await.unwrap().unwrap(), None);

        let bot_chat = tokio::spawn(ipc_open_bot_chat(
            ctx(Some(2), None),
            vec![json!({"botId": "bot-1", "sessionPath": null})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "openBotChat");
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"{"tabId":"tab-bot"}"#),
        );
        assert_eq!(
            bot_chat.await.unwrap().unwrap(),
            Some(json!({"tabId": "tab-bot"}))
        );

        PORT.replace(None);
    }

    #[tokio::test]
    async fn session_owner_asks_main_only_whether_a_hosted_tab_runs_a_file_no_tab_owns() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);
        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_202, Value::Null).unwrap();
        PORT.replace(Some(Arc::clone(&port)));

        // No sessionPath: null, main never asked.
        assert_eq!(
            ipc_get_session_owner(ctx(Some(2), None), vec![json!({})])
                .await
                .unwrap(),
            Some(Value::Null)
        );
        // A paired host's file no tab here owns: null, main never asked (hosted tabs are this computer's only).
        assert_eq!(
            ipc_get_session_owner(
                ctx(Some(2), None),
                vec![json!({"sessionPath": "/s/tabs-rs-none.jsonl", "device": "dev-1"})]
            )
            .await
            .unwrap(),
            Some(Value::Null)
        );
        for (held, expected) in [
            ("true", json!({"tabId": "", "winId": 0, "hosted": true})),
            ("false", Value::Null),
        ] {
            let call = tokio::spawn(ipc_get_session_owner(
                ctx(Some(2), None),
                vec![json!({"sessionPath": "/s/tabs-rs-none.jsonl", "device": ""})],
            ));
            let frame = frames.recv().await.unwrap();
            let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(parsed["data"]["method"], "hostedHolds");
            assert_eq!(
                parsed["data"]["args"]["args"][0]["sessionPath"],
                "/s/tabs-rs-none.jsonl"
            );
            apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok(held));
            assert_eq!(call.await.unwrap().unwrap(), Some(expected));
        }

        PORT.replace(None);
    }

    #[tokio::test]
    async fn a_view_the_pool_refuses_or_a_caller_without_a_window_is_false_and_main_never_hears() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        PORT.replace(None);
        for (caller, call) in [
            (ctx(None, Some("conn-v")), json!({"tabId": "tabs-rs-a"})),
            (ctx(Some(2), None), json!({})),
            (ctx(Some(2), None), json!({"tabId": "tabs-rs-unknown"})),
        ] {
            assert_eq!(
                ipc_set_active(caller, vec![call]).await.unwrap(),
                Some(Value::Bool(false))
            );
        }
        for (caller, call) in [
            (
                ctx(None, Some("conn-v")),
                json!({"focusedTabId": "tabs-rs-a", "visibleTabIds": ["tabs-rs-a"]}),
            ),
            (ctx(Some(2), None), json!({"focusedTabId": "tabs-rs-a"})),
            (
                ctx(Some(2), None),
                json!({"focusedTabId": "tabs-rs-unknown", "visibleTabIds": ["tabs-rs-unknown"]}),
            ),
        ] {
            // No port: a `lookedAt` ask would fault, and a refused view never makes one.
            assert_eq!(
                ipc_set_view(caller, vec![call]).await.unwrap(),
                Some(Value::Bool(false))
            );
        }
    }

    #[tokio::test]
    async fn a_backend_switch_or_close_the_pool_refuses_is_false_and_main_never_hears() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        // No port: any ask of main would fault, and none of these makes one.
        PORT.replace(None);
        let omp = json!({"kind": "omp"});
        for (caller, call) in [
            (
                ctx(None, Some("conn-b")),
                json!({"tabId": "tabs-rs-a", "backend": omp}),
            ),
            (ctx(Some(2), None), json!({"backend": omp})),
            (
                ctx(Some(2), None),
                json!({"tabId": "tabs-rs-a", "backend": {"kind": "nope"}}),
            ),
            (
                ctx(Some(2), None),
                json!({"tabId": "tabs-rs-unknown", "backend": omp}),
            ),
        ] {
            assert_eq!(
                ipc_set_backend(caller, vec![call]).await.unwrap(),
                Some(Value::Bool(false))
            );
        }
        for call in [
            json!({"tab": "tabs-rs-a"}),
            json!({"win": 2}),
            json!({"win": 2, "tab": "tabs-rs-unknown", "unlessDirty": {"host": 1, "device": "phone"}}),
            json!({"win": 2, "tab": "tabs-rs-unknown", "expectedTurn": {"pool": 0, "entry": 0, "turn": 0}, "check": 1}),
        ] {
            let call = Call {
                params: serde_json::value::to_raw_value(&call).unwrap(),
                bin: None,
                scope: crate::server::Scope::detached(),
                events: Events::capture().0,
            };
            assert_eq!(agent_close(call).await.unwrap().result.get(), "false");
        }
        for (caller, call) in [
            (ctx(None, Some("conn-c")), json!({"tabId": "tabs-rs-a"})),
            (ctx(Some(2), None), json!({})),
            (ctx(Some(2), None), json!({"tabId": "tabs-rs-unknown"})),
            (
                ctx(Some(2), None),
                json!({"tabId": "tabs-rs-unknown", "expectedTurn": null, "rejectIfBusy": true}),
            ),
        ] {
            assert_eq!(
                ipc_close(caller, vec![call]).await.unwrap(),
                Some(Value::Bool(false))
            );
        }
    }
}
