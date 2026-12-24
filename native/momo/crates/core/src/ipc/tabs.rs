//! IPC for the window pool: tab commands, the held session files and the children opened on paired hosts.
//!
//! `tab:seen-since-run`, `tab:reorder` (axis 1, #190) and `tab:get-all` (#198) read and change only what the core's
//! pool owns, so the core answers them itself. `tab:set-view`, `tab:set-active` and `tab:get-session-owner` (#204)
//! are the pool's too. It records the tabs seen in an accepted foreground view and tells main to retract banners.
//! Page and agent opens use the same native pool as restore and close.

pub(crate) mod opening;
use opening::spawn;

use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::{Answer, Call, Registry, Reply};

/// A delegated command may act on its selected window, but never owns a desktop sheet.
/// Paired pages must still have a live window in the router.
pub(super) fn pool_window(ctx: &IpcContext) -> Option<i64> {
    let caller = &ctx.caller;
    if caller.native_window == Some(false) && caller.conn_id.is_none() {
        return caller.window.filter(|win| {
            (*win > 0 && caller.device_id.is_none())
                || (*win < 0 && crate::web::router::names(*win))
        });
    }
    super::local_read_window(ctx)
}

pub(super) fn register(registry: &mut Registry) {
    crate::sessions::ipc::install_pool(
        |ctx, device| {
            Box::pin(async move {
                let Some(win) = pool_window(&ctx) else {
                    return Ok(None);
                };
                match device {
                    Some(device) => crate::pool::ipc_peer_cwd(win, device).await,
                    None => crate::pool::ipc_session_cwd(win).await,
                }
            })
        },
        |path, device| {
            Box::pin(async move {
                crate::pool::ipc_session_owner(None, path, device)
                    .await
                    .map(Some)
            })
        },
        |path, device, name| {
            Box::pin(async move {
                crate::pool::rename_peer(path, device, name).await?;
                Ok(None)
            })
        },
        |ctx, action| {
            Box::pin(async move {
                let win = pool_window(&ctx);
                let value = match action["action"].as_str() {
                    Some("window") => opening::new_window(ctx, &action["target"]).await?,
                    Some("spawn") => return spawn(ctx, action["payload"].clone(), false).await,
                    Some("listingFacts") => crate::pool::listing_facts().await?,
                    _ => crate::pool::session_action(win, action).await?,
                };
                Ok(Some(value))
            })
        },
    );
    registry.add("tabs.agentClose", agent_close);
}

pub(super) fn ipc_agent_close_answer(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(win) = pool_window(&ctx)
            && let Some(payload) = args.into_iter().next()
            && let Some(tab) = payload["tabId"].as_str().map(str::to_owned)
            && let Ok(answer) =
                serde_json::from_value::<crate::agentctl::service::types::CloseAnswer>(payload)
            && answer.close_id <= 9_007_199_254_740_991
        {
            crate::pool::ipc_answer_close(win, tab, answer).await?;
        }
        Ok(None)
    })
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
        Ok(Some(Value::Bool(close.run(win, tab).await?)))
    })
}

/// `tabs.agentClose` `{win, tab, unlessDirty?, expectedTurn?, requireUnsaved?}`: main closes window `win`'s tab for an agent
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
        let close = Close {
            expected: params.get("expectedTurn").cloned(),
            reject_if_busy: false,
            agent: Some(AgentClose {
                unless_dirty: params.get("unlessDirty").cloned(),
                require_unsaved: params["requireUnsaved"] == true,
            }),
        };
        Reply::json(&close.run(win, tab).await?)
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
    /// The paired page whose live connections must not name the tab dirty (`FileEditTarget`): the host close skips
    /// a dirty tab, and the pool checks it again in the step that removes the tab.
    unless_dirty: Option<Value>,
    /// Cleanup of a worker without a saved session: keep it if a file or run arrived during the read.
    require_unsaved: bool,
}

impl Close {
    async fn run(self, win: i64, tab: String) -> Result<bool, crate::server::Fault> {
        let Close {
            expected,
            reject_if_busy,
            agent,
        } = self;
        let unless_dirty = agent.as_ref().and_then(|a| a.unless_dirty.clone());
        let only = if agent.as_ref().is_some_and(|a| a.require_unsaved) {
            crate::pool::Only::Unsaved
        } else {
            crate::pool::Only::Any
        };
        match crate::pool::ipc_close_tab(
            None,
            win,
            tab.clone(),
            expected,
            unless_dirty,
            reject_if_busy,
            only,
        )
        .await?
        {
            crate::pool::TabClose::Refused => return Ok(false),
            crate::pool::TabClose::Left => {
                if agent.is_some() {
                    crate::pool::ipc_announce_closed(None, win, tab).await?;
                }
                return Ok(true);
            }
            crate::pool::TabClose::Released => {}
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

/// The session files this computer's windows hold, and their child tabs running on paired hosts.
pub(super) fn ipc_sessions_held(_: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async { Ok(Some(crate::pool::ipc_held_sessions(None).await?)) })
}

pub(super) fn ipc_sessions_remote_opened(_: IpcContext, _: Vec<Value>) -> Handled {
    Box::pin(async { Ok(Some(crate::pool::ipc_remote_opened(None).await?)) })
}

/// `{sessionPath, device?}`: the pool's tab and window holding the file; on this computer, a paired device's tab here
/// running it reads `{tabId: "", winId: 0, hosted: true}` (agent control's local summaries). Null otherwise.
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
        Ok(Some(
            if crate::sessions::ipc::hosted_holds(ctx, path).await? {
                json!({"tabId": "", "winId": 0, "hosted": true})
            } else {
                Value::Null
            },
        ))
    })
}

pub(super) fn ipc_open_bot_chat(ctx: IpcContext, args: Vec<Value>) -> Handled {
    if ctx.caller.window.is_none_or(|win| win <= 0)
        || ctx.caller.conn_id.is_some()
        || ctx.caller.native_window == Some(false)
    {
        return Box::pin(async { Ok(Some(Value::Null)) });
    }
    let payload = args.first().unwrap_or(&Value::Null);
    if let Some(id) = payload["botId"].as_str() {
        if let Some(home @ ("home" | "new")) = payload["home"].as_str() {
            return open_home(ctx, id, home == "new", None, true, None, payload);
        }
        if let Some(path) = payload["sessionPath"]
            .as_str()
            .filter(|path| momo_agentctl::schedules::rules::native_session_id(path))
        {
            return open_home(ctx, id, false, None, true, Some(path), payload);
        }
    }
    opening::bot(ctx, payload, false)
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
/// does not show (false), finds nothing to change (true) or a turn or switch in flight (`busy`). For a real
/// switch the pool snapshots the history and waits for the replacement lane to settle.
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
        crate::pool::switch_backend(win, tab, backend)
            .await
            .map(|ok| Some(json!(ok)))
    })
}

/// A desktop view update that leaves the user's focused tab and split layout intact.
pub(crate) struct WindowVisibility {
    pub win: i64,
    pub visible: bool,
}

/// `{focusedTabId, visibleTabIds, split?, rememberedSplits?}`: false without a window or a focused id and a visible list,
/// else the pool's answer.
pub(super) fn ipc_set_view(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().cloned().unwrap_or(Value::Null);
        if let Some(visible) = payload["windowVisible"].as_bool() {
            let Some(win) = ctx.caller.desktop_window() else {
                return Ok(Some(Value::Bool(false)));
            };
            return WindowVisibility { win, visible }
                .apply(Some(crate::pool::DESKTOP))
                .await
                .map(Some);
        }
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

/// A delegated desktop command can change the view without claiming the person saw it.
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
    let observe =
        win < 0 || (ctx.caller.native_window != Some(false) && ctx.caller.conn_id.is_none());
    let shown =
        crate::pool::ipc_set_tab_view(None, win, focused, visible, split, remembered, observe)
            .await?;
    Ok(Some(Value::Bool(shown)))
}

pub(super) fn ipc_spawn(ctx: IpcContext, args: Vec<Value>) -> Handled {
    let mut payload = args.into_iter().next().unwrap_or(Value::Null);
    if ctx.caller.window.is_none() {
        return Box::pin(async { Ok(Some(Value::Null)) });
    }
    if momo_base::json::truthy(&payload["botHome"]) {
        let home = &payload["botHome"];
        let (Some(id), Some(rotate)) = (home["id"].as_str(), home["rotate"].as_bool()) else {
            return Box::pin(async { Ok(Some(Value::Null)) });
        };
        return open_home(
            ctx,
            id,
            rotate,
            payload["device"].as_str().filter(|id| !id.is_empty()),
            false,
            payload["sessionPath"].as_str(),
            &payload,
        );
    }
    // A page opens its own tab. Agent-only background spawn flags never reach the lane factory.
    if momo_base::json::truthy(&payload["background"])
        && let Some(fields) = payload.as_object_mut()
    {
        fields.remove("background");
    }
    spawn(ctx, payload, false)
}

/// Resolve the profile's bot home through the same service as `bots:command`, including its
/// per-bot gate and peer routing. The pool receives only the resolved launch, never a second
/// request to create a conversation.
fn open_home(
    ctx: IpcContext,
    id: &str,
    rotate: bool,
    device: Option<&str>,
    dedicated: bool,
    session: Option<&str>,
    page: &Value,
) -> Handled {
    if pool_window(&ctx).is_none() {
        return Box::pin(async { Ok(Some(Value::Null)) });
    }
    let mut request = json!({"action":"homeChat","id":id,"newChat":rotate});
    if let Some(device) = device {
        request["device"] = json!(device);
    }
    if let Some(session) = session.filter(|s| !s.is_empty()) {
        request["session"] = json!(session);
    }
    // The id the page shows the tab under goes to the opening, never to the bot service.
    let picked = page["tabId"].as_str().map(str::to_owned);
    Box::pin(async move {
        let home = super::bot_connectors::ipc_bots_command(ctx.clone(), vec![request.clone()])
            .await
            .map_err(|error| {
                // The page's exception carries only the message. Keep the account setup hint localizable.
                if error.code == "needs_account" {
                    error.marked()
                } else {
                    error
                }
            })?
            .unwrap_or(Value::Null);
        launch_home(ctx, &request, dedicated, home, picked).await
    })
}

fn launch_home(
    ctx: IpcContext,
    request: &Value,
    dedicated: bool,
    home: Value,
    picked: Option<String>,
) -> Handled {
    let Some(path) = home["path"].as_str().filter(|p| !p.is_empty()) else {
        return Box::pin(async { Ok(Some(Value::Null)) });
    };
    if home["cwd"].as_str().is_none_or(str::is_empty) {
        return Box::pin(async { Ok(Some(Value::Null)) });
    }
    // Only stock files need the dedicated local lease. If an ordinary tab won
    // that lease meanwhile, the same spawn as a page open joins it instead.
    let lease = (dedicated
        && home["resumeHandle"].is_null()
        && !crate::schedules::rules::native_session_id(path))
    .then(|| json!({"botId": request["id"], "sessionPath": path, "tabId": picked}));
    let mut payload =
        json!({"cwd": home["cwd"], "kind": "agent", "sessionPath": path, "tabId": picked});
    if let Some(device) = request.get("device") {
        payload["device"] = device.clone();
    }
    if let Some(handle) = home.get("resumeHandle").filter(|v| !v.is_null()) {
        payload["resumeHandle"] = handle.clone();
        if let Some(backend) = handle.get("backend") {
            payload["backend"] = backend.clone();
        }
    }
    Box::pin(async move {
        let mut opened = if let Some(lease) = lease {
            let result = opening::bot(ctx.clone(), &lease, true)
                .await?
                .unwrap_or_default();
            if result["refusal"] == "bot-chat-occupied" {
                return Ok(Some(result));
            }
            (result["ordinary"] != true).then_some(result)
        } else {
            None
        };
        if opened.is_none() {
            opened = spawn(ctx, payload, true).await?;
        }
        if let Some(result) = opened.as_mut().filter(|v| v.is_object()) {
            result["sessionPath"] = home["path"].clone();
        }
        Ok(opened)
    })
}

pub(crate) async fn select_in_pool(
    ctx: IpcContext,
    payload: Value,
) -> Result<Option<Value>, crate::server::Fault> {
    let Some(win) = pool_window(&ctx) else {
        return Ok(Some(
            json!({"ok":false,"error":"No active window for tab selection"}),
        ));
    };
    crate::pool::set_selection(win, payload).await.map(Some)
}

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;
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
    async fn handleless_tab_and_window_require_the_owner_profile_before_opening() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        // No profile is bound. A native open must fail at the journal boundary,
        // never fall back to the stock header reader or the caller's folder.
        let bare = json!({"sessionPath":"thread-without-handle","cwd":"/untrusted"});
        let journal = json!({"sessionPath":"momo-journal:codex:example"});
        for result in [
            ipc_spawn(ctx(Some(17), None), vec![bare.clone()]).await,
            opening::new_window(ctx(Some(17), None), &bare)
                .await
                .map(Some),
            opening::new_window(ctx(Some(17), None), &journal)
                .await
                .map(Some),
        ] {
            assert_eq!(result.unwrap_err().code, "sessions_unavailable");
        }
        for path in ["../thread", "sub/thread", r"C:\thread"] {
            let result = ipc_spawn(ctx(Some(17), None), vec![json!({"sessionPath":path})]).await;
            assert_eq!(result.unwrap_err().code, "invalid_session_path");
        }
    }

    /// `formal/worker-reopen` F2 and F3: a local open refused before it reaches the pool, whatever refused it, leaves
    /// the session asked for under every name an automatic retirement knows it by.
    #[tokio::test]
    async fn a_local_open_refused_on_its_way_keeps_its_session_from_retirement() {
        use crate::sessions::{deleted, journal_ref};
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let provider = |name| json!({"kind":"provider_cli","provider":name});
        for (name, id) in [
            ("codex", "0198a1b2-1111-7000-8000-00000000f2c0"),
            ("claude_code", "0198a1b2-2222-7000-8000-00000000f2c1"),
        ] {
            let backend = provider(name);
            let refused = ipc_spawn(
                ctx(Some(17), None),
                vec![json!({"sessionPath":id,"backend":backend,
                    "resumeHandle":{"backend":backend,"nativeId":id,"cwd":gone}})],
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(refused["refusal"], "folder-missing", "{refused}");
            let backend = serde_json::from_value(backend).unwrap();
            let journal = crate::agent::registry::AdapterRegistry::journal_id(backend, id).unwrap();
            assert!(deleted::asked(id), "{name}");
            assert!(deleted::asked(&journal_ref(backend, &journal)), "{name}");
        }
        // Not even its backend is known yet.
        let id = "0198a1b2-3333-7000-8000-00000000f3c0";
        let fault = ipc_spawn(ctx(Some(17), None), vec![json!({"sessionPath":id})])
            .await
            .unwrap_err();
        assert_eq!(fault.code, "sessions_unavailable");
        assert!(deleted::asked(id));
        // A bot's link reads who launches the chat first.
        let id = "0198a1b2-4444-7000-8000-00000000f7c0";
        let link = json!({"botId":"ada","sessionPath":id});
        assert!(
            opening::bot(ctx(Some(17), None), &link, false)
                .await
                .is_err()
        );
        assert!(deleted::asked(id));
        // The page may name the id it shows the tab under, and nothing else.
        for (key, reaches_the_launch) in [("tabId", true), ("cwd", false)] {
            let mut link = link.clone();
            link[key] = json!("0a1b2c3d4e5f6071");
            let opened = opening::bot(ctx(Some(17), None), &link, false).await;
            assert_eq!(opened.is_err(), reaches_the_launch, "{key}");
        }
    }

    #[tokio::test]
    async fn fresh_tabs_reject_an_unknown_backend_before_opening_a_lane() {
        let fault = ipc_spawn(
            ctx(Some(17), None),
            vec![json!({"backend":{"kind":"provider_cli","provider":"unknown"}})],
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "invalid_agent_backend");
    }

    #[tokio::test]
    async fn bot_launch_accepts_neither_a_web_caller_nor_page_credentials() {
        for (caller, payload) in [
            (
                ctx(Some(-1), Some("phone")),
                json!({"botId":"a","sessionPath":null}),
            ),
            (
                ctx(Some(1), None),
                json!({"botId":"a","botChatPort":9,"sessionPath":null}),
            ),
            (ctx(Some(1), None), json!({"botId":"a"})),
        ] {
            assert_eq!(
                ipc_open_bot_chat(caller, vec![payload]).await.unwrap(),
                Some(Value::Null)
            );
        }
    }

    #[tokio::test]
    async fn a_foreign_or_missing_path_never_consults_local_summaries() {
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
        assert_eq!(
            ipc_get_session_owner(
                ctx(Some(2), None),
                vec![json!({"sessionPath":"tab:unwritten"})]
            )
            .await
            .unwrap(),
            Some(Value::Null)
        );
    }

    #[tokio::test]
    async fn a_view_the_pool_refuses_or_a_caller_without_a_window_is_false_and_main_never_hears() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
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
            (ctx(Some(-1), Some("phone")), json!({"windowVisible":false})),
            (ctx(None, None), json!({"windowVisible":true})),
            (
                ctx(Some(2), None),
                json!({"focusedTabId": "tabs-rs-unknown", "visibleTabIds": ["tabs-rs-unknown"]}),
            ),
        ] {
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
            json!({"win": 2, "tab": "tabs-rs-unknown", "expectedTurn": {"pool": 0, "entry": 0, "turn": 0}, "requireUnsaved": true}),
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
