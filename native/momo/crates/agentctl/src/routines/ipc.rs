//! Schedules, bots, connectors, accounts and sidebar projects. Local calls wait for the
//! profile journals. Paired schedules use the host link. The shell handles file selection
//! and browser sign-in, and the pool supplies the active tab.

use std::future::Future;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use serde_json::{Value, json};

use super::{accounts, item_feeds, room_feeds};
use crate::ipc::{Handled, IpcContext};
use crate::server::Fault;
use momo_remote::remote::devices::client::FeedAccess;
use momo_remote::web::uploads;

pub fn ipc_schedules_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let request = args
            .first()
            .filter(|r| r.is_object())
            .ok_or_else(|| Fault::new("invalid_params", "Invalid schedules request"))?;
        let reservation = ctx
            .caller
            .schedule_reservation_id
            .as_ref()
            .filter(|id| !id.is_empty());
        let person = ctx.caller.desktop_window().is_some() || ctx.caller.conn_id.is_some();
        if let Some(device) = crate::remote::devices::machine::device(args.get(1)) {
            let mut params = json!({"request": request});
            if request["action"] == "setEnabled" {
                // Agents never reach this channel. The host turns a template routine on first for a person only.
                params["request"]["person"] = json!(person);
            }
            if let Some(id) = reservation {
                params["requestId"] = json!(id);
            }
            return crate::remote::devices::host_call::page_request(
                device,
                "host.schedules.command",
                params,
                None,
            )
            .await
            .map(Some);
        }
        let dir = profile_dir(&ctx, "Scheduled runs")?;
        crate::schedules::local_command(dir, request.clone(), person, reservation.cloned())
            .await
            .map(Some)
            .map_err(|f| {
                if f.code == "remote_limit_reached" {
                    f.marked()
                } else {
                    f
                }
            })
    })
}

/// The open local journal or the target computer's own authenticated link.
pub fn ipc_schedules_log(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let run = args
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| Fault::new("invalid_params", "Invalid run id"))?;
        if let Some(device) = crate::remote::devices::machine::device(args.get(1)) {
            return crate::remote::devices::host_call::page_request(
                device,
                "host.schedules.log",
                json!({"runId":run}),
                None,
            )
            .await
            .map(Some);
        }
        let dir = profile_dir(&ctx, "Scheduled runs")?;
        Ok(Some(Value::String(crate::schedules::local_log(dir, run)?)))
    })
}

/// How long a bot call waits for main to open the profile's agent control (a launch, a core restart).
const OPENING_WAIT: Duration = Duration::from_secs(35);
const OPENING_POLL: Duration = Duration::from_millis(50);

/// A bot service is scoped to this profile's journals. Main opens it at launch and after core replacement; a call
/// that comes first waits for it (was `routines.ipcPort.openingBotService`, main's opening promise).
async fn bot_service(ctx: &IpcContext) -> Result<crate::agentctl::service::AgentControl, Fault> {
    let journal = profile_dir(ctx, "Bots")?.join("items.json");
    let deadline = tokio::time::Instant::now() + OPENING_WAIT;
    loop {
        if let Some(control) = crate::agentctl::service::for_items_file(&journal) {
            return Ok(control);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Fault::new(
                "routines_unavailable",
                "The bot service is not open",
            ));
        }
        tokio::time::sleep(OPENING_POLL).await;
    }
}

/// What a bot command asks of the layer above: the shell's file sheet over the caller's window for a bot package
/// (`botConnectors.pickFile` with the JSON filter) and the pool's active tab of a window (`createModels`'s catalog).
#[derive(Clone, Copy)]
pub struct BotsShell {
    pub pick: fn(i64, bool) -> accounts::bot_connectors::Picked,
    pub active_tab: fn(i64) -> ActiveTab,
}

/// The tab window `win` shows as its active one, if any.
pub type ActiveTab = Pin<Box<dyn Future<Output = Result<Option<String>, Fault>> + Send>>;

pub fn ipc_bots_command_with(ctx: IpcContext, args: Vec<Value>, shell: BotsShell) -> Handled {
    Box::pin(async move {
        let mut request = args
            .into_iter()
            .next()
            .filter(Value::is_object)
            .ok_or_else(|| Fault::invalid_params("Invalid bots request"))?;
        let native = ctx.caller.desktop_window().is_some();
        match request["action"].as_str() {
            // Do not expose the source side through the general bots service (also used by CLI).
            Some("roomTransfer") if native => {
                return bot_service(&ctx)
                    .await?
                    .room_transfer_at(&ctx, request)
                    .await
                    .map(Some)
                    .map_err(|e| crate::agentctl::service::fault_of(&e));
            }
            Some("roomTransfer" | "roomTransferPeer") => {
                return Err(Fault::invalid_params(
                    "Move a group from its owning computer's window.",
                ));
            }
            // A peer's bot permissions do not grant access to this home
            // repository. Only the owning page can bind a Hub read to its
            // live workspace grant. Remote targets stay on the bot route.
            Some("learning")
                if request["device"].is_null()
                    && request["request"]["op"] == "skillHub"
                    && matches!(
                        request["request"]["params"]["action"].as_str(),
                        Some("list" | "preview")
                    ) =>
            {
                let control = bot_service(&ctx).await?;
                return control
                    .skill_hub_for_page(request["request"]["params"].take(), || {
                        native
                            || momo_remote::web::router::allows_home_repo(
                                &ctx,
                                "home-repo:read",
                                Some("document"),
                            )
                    })
                    .await
                    .map(Some)
                    .map_err(|e| crate::agentctl::service::fault_of(&e));
            }
            // Never expose device-wide diagnostics through the peer or agent command routes.
            Some(action @ ("decisionTrace" | "startDecisionTrace")) => {
                if !native || request.get("device").is_some() || request.get("id").is_some() {
                    return Err(Fault::invalid_params("Use the owning computer’s window."));
                }
                let after = match request.get("after") {
                    None => 0,
                    Some(value) if action == "decisionTrace" => value
                        .as_u64()
                        .ok_or_else(|| Fault::invalid_params("Invalid sequence."))?,
                    Some(_) => return Err(Fault::invalid_params("Invalid sequence.")),
                };
                let control = bot_service(&ctx).await?;
                if action == "startDecisionTrace" {
                    control.enable_decision_trace();
                }
                return Ok(Some(control.decision_trace_snapshot(after)));
            }
            Some("pickPackage") => {
                let wc = ctx.caller.window.filter(|_| native).ok_or_else(|| {
                    Fault::invalid_params("Choose from this computer's package list.")
                })?;
                // The picked file is held for this window's next import (`fs::bot_package_pick`); only its id leaves.
                let Some(file) = (shell.pick)(wc, true).await? else {
                    return Ok(Some(Value::Null));
                };
                let id = crate::fs::bot_package_pick::offer(&format!("w{wc}"), Path::new(&file))?;
                return Ok(Some(Value::String(id)));
            }
            Some("importPackage") => {
                let owner = if native {
                    ctx.caller.window.map(|wc| format!("w{wc}"))
                } else {
                    ctx.caller.conn_id.clone().filter(|id| !id.is_empty())
                };
                let again = || Fault::invalid_params("Choose the bot package again.");
                let selection = request["selectionId"]
                    .as_str()
                    .filter(|_| request.get("file").is_none())
                    .ok_or_else(again)?;
                let mut import = json!({"action": "importPackage", "selectionId": selection, "caller": owner.ok_or_else(again)?});
                // The paired computer the bot is made on; absent, this one.
                if let Some(device) = request.get("device") {
                    import["device"] = device.clone();
                }
                request = import;
            }
            Some("create") if !native && request.get("folder").is_some() => {
                return Err(Fault::invalid_params(
                    "This computer chooses the folder for a bot created from a paired device.",
                ));
            }
            Some("artifactShare") if !native => {
                return Err(Fault::invalid_params(
                    "Share an artifact from the owning computer's window.",
                ));
            }
            Some("allowLegacyPeers") if !native => {
                return Err(Fault::invalid_params(
                    "Set up legacy bot access on the owning computer.",
                ));
            }
            Some("createModels") => {
                let tab = match ctx.caller.window {
                    Some(win) => (shell.active_tab)(win).await?,
                    None => None,
                }
                .ok_or_else(|| Fault::new("failed", "No session for the model catalog."))?;
                let mut params = json!({"action":"createModels","callerTabId":tab});
                if let Some(device) = request.get("device") {
                    if !device.is_string() {
                        return Err(Fault::invalid_params("Invalid computer"));
                    }
                    params["device"] = device.clone();
                }
                request = params;
            }
            // The reader hears every later whole state until its window reloads or its page goes.
            Some("get") => {
                if let Some(viewer) = item_feeds::viewer_of(&ctx) {
                    item_feeds::legacy_read(viewer)?;
                }
            }
            // Whose uploads a post may name is the caller's connection to say, never the page.
            Some("roomPost") => {
                request["uploader"] = match (&ctx.caller.device_id, &ctx.caller.conn_id) {
                    (Some(device), _) => json!(device),
                    (None, None) => json!(uploads::LOCAL_DEVICE),
                    (None, Some(_)) => Value::Null,
                };
            }
            // Which group's room the caller shows (none: it left): what its members do is pushed there.
            Some("roomWatch") => {
                if let Some(viewer) = item_feeds::viewer_of(&ctx) {
                    let text = |key: &str| request[key].as_str().filter(|id| !id.is_empty());
                    let (device, room) = (text("device"), text("id"));
                    room_feeds::watch(viewer, device, room);
                    if device.is_none() && room.is_some() {
                        room_feeds::refresh(&bot_service(&ctx).await?);
                    }
                    if let (Some(device), Some(room)) = (device, room) {
                        // Its host tells what its members do. Asked again as its link comes back, so a failure is no
                        // answer to the page.
                        let ask = room_feeds::watch_request(room, true);
                        let (control, device) = (bot_service(&ctx).await?, device.to_owned());
                        tokio::spawn(async move {
                            let _ = control.host.bots_on(&device, &ask).await;
                        });
                    }
                }
                return Ok(Some(Value::Null));
            }
            Some("update") if !native && request.get("reach").is_some() => {
                request["pairedWeb"] = Value::Bool(true);
            }
            _ => {}
        }
        bot_service(&ctx)
            .await?
            .bots_command(request)
            .await
            .map(Some)
            .map_err(|e| crate::agentctl::service::fault_of(&e))
    })
}

pub fn ipc_bots_items_change(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut args = args.into_iter();
        let device = args.next().ok_or_else(|| {
            Fault::invalid_params("Select the computer whose items you are changing.")
        })?;
        let request = args.next().unwrap_or(Value::Null);
        bot_service(&ctx)
            .await?
            .items_change(device, request)
            .await
            .map(Some)
            .map_err(|e| crate::agentctl::service::fault_of(&e))
    })
}

pub fn ipc_bots_items_v2(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut args = args.into_iter();
        let invalid = || Fault::invalid_params("Invalid protocol 2 item query.");
        let device = args.next().ok_or_else(invalid)?;
        let mut request = args.next().filter(Value::is_object).ok_or_else(invalid)?;
        if request.get("device").is_some() || !(device.is_null() || device.is_string()) {
            return Err(invalid());
        }
        let source = device.as_str().map(str::to_owned);
        request["device"] = device;
        let feed = request["action"] == "itemsFeed";
        let query = |refresh| async {
            bot_service(&ctx)
                .await?
                .items_query_for(request, refresh)
                .await
                .map_err(|e| crate::agentctl::service::fault_of(&e))
        };
        if !feed {
            return query(None).await.map(Some);
        }
        // The first successful read subscribes this specific window or page (`item_feeds`).
        let viewer = item_feeds::viewer_of(&ctx)
            .ok_or_else(|| Fault::new("failed", "The requesting window closed"))?;
        let access = match &viewer {
            item_feeds::Viewer::Window(_) => Some(FeedAccess::Owner),
            item_feeds::Viewer::Page(_) => ctx.caller.device_id.clone().map(FeedAccess::Web),
        };
        let notice = args.next();
        item_feeds::read_notified(
            viewer,
            source,
            notice.as_ref().and_then(Value::as_str),
            |stamp| query(stamp.zip(access)),
        )
        .await
        .map(Some)
    })
}

/// The profile the shell authenticated for this request.
fn profile_dir<'a>(ctx: &'a IpcContext, what: &str) -> Result<&'a Path, Fault> {
    ctx.user_data.as_deref().ok_or_else(|| {
        Fault::new(
            "routines_unavailable",
            format!("{what} are not available yet"),
        )
    })
}

/// `bot-connectors:command(request, device?)`. `open` opens Google's sign-in page in the person's browser (the shell's, which
/// only `momo-core` reaches: `ipc/bot_connectors.rs`).
pub fn ipc_bot_connectors_command_with(
    ctx: IpcContext,
    args: Vec<Value>,
    pick: fn(i64, bool) -> accounts::bot_connectors::Picked,
    open: fn(String) -> accounts::bot_connectors::Opened,
) -> Handled {
    Box::pin(async move {
        let user_data = profile_dir(&ctx, "Bot connectors")?;
        let native = ctx.caller.desktop_window().is_some();
        let device = crate::remote::devices::machine::device(args.get(1)).map(str::to_owned);
        let request = args.into_iter().next().unwrap_or(Value::Null);
        // Linear imports a text key. Slack and Google import JSON.
        let json_file = request["action"] != "importLinear";
        let wc = ctx.caller.window.unwrap_or_default();
        let pick = move || pick(wc, json_file);
        if let Some(device) = device {
            let chosen = accounts::bot_connectors::for_paired(&request, native, pick, open).await?;
            // Cancelled: the page keeps what it shows.
            let Some(chosen) = chosen else {
                return Ok(Some(Value::Null));
            };
            // Slack or Linear checks the credential from that computer before it answers.
            let kept = crate::remote::devices::host_call::request(
                &device,
                "host.botConnectors.import",
                chosen,
                Some(60_000),
            );
            return kept.await.map(Some).map_err(|fault| {
                if fault.code == "unsupported" {
                    Fault::new(
                        "remote",
                        "That computer's Momo cannot do this yet. Update Momo on it, then try again.",
                    )
                } else {
                    fault
                }
            });
        }
        accounts::bot_connectors::command(user_data, &request, native, pick, open)
            .await
            .map(Some)
    })
}

/// `mail-accounts:command(request)` (Settings › Schedules › Email accounts: a password goes in and never comes back).
pub fn ipc_mail_accounts_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let user_data = profile_dir(&ctx, "Mail accounts")?;
        let request = args.into_iter().next().unwrap_or(Value::Null);
        accounts::mail::command(user_data, &request).await.map(Some)
    })
}

/// `trackers:command(request)` (Agents › GitHub's Linear and Jira sources).
pub fn ipc_trackers_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let user_data = profile_dir(&ctx, "Trackers")?;
        let request = args.into_iter().next().unwrap_or(Value::Null);
        accounts::trackers::command(user_data, &request)
            .await
            .map(Some)
    })
}

/// `trackers:accounts(request)`: connect or remove an account (a token goes in and never comes back out).
pub fn ipc_trackers_accounts(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let user_data = profile_dir(&ctx, "Trackers")?;
        let request = args.into_iter().next().unwrap_or(Value::Null);
        accounts::trackers::accounts(user_data, &request)
            .await
            .map(Some)
    })
}

pub fn ipc_sidebar_projects_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    super::sidebar_projects::ipc_command(ctx, args)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

    fn no_pick(_: i64, _: bool) -> accounts::bot_connectors::Picked {
        panic!("unexpected picker")
    }

    fn no_tab(_: i64) -> ActiveTab {
        panic!("unexpected tab lookup")
    }

    const NO_SHELL: BotsShell = BotsShell {
        pick: no_pick,
        active_tab: no_tab,
    };

    fn ipc_bots_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
        ipc_bots_command_with(ctx, args, NO_SHELL)
    }
    use crate::ports::Port;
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
    async fn schedules_use_the_open_journal_and_the_paired_host_link() {
        let dir = tempfile::tempdir().unwrap();
        let service =
            crate::schedules::open_for_test(&dir.path().join("schedules.json"), &json!({}));
        let mut local = ctx(Some(2), None);
        local.user_data = Some(dir.path().to_owned());
        let args = vec![json!({"action":"setPaused","paused":true})];
        assert_eq!(
            ipc_schedules_command(local.clone(), args)
                .await
                .unwrap()
                .unwrap()["paused"],
            true
        );
        let state = ipc_schedules_command(local.clone(), vec![json!({"action":"get"})])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state["paused"], true);
        let bad = ipc_schedules_log(local.clone(), vec![json!("missing-run")])
            .await
            .unwrap_err();
        assert_eq!(bad.code, "schedule_error");
        let paired = json!("missing-b3-36-peer");
        for fault in [
            ipc_schedules_command(local.clone(), vec![json!({"action":"get"}), paired.clone()])
                .await
                .unwrap_err(),
            ipc_schedules_log(local, vec![json!("run"), paired])
                .await
                .unwrap_err(),
        ] {
            assert_eq!(fault.code, "remote_unknown_device");
            assert!(fault.message.contains("[remote_unknown_device]"));
        }
        crate::schedules::close_for_test(&service);
    }

    #[tokio::test]
    async fn a_schedule_command_waits_for_mains_opening_of_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        let mut local = ctx(Some(2), None);
        local.user_data = Some(dir.path().to_owned());
        let waiting = tokio::spawn(ipc_schedules_command(
            local,
            vec![json!({"action":"setPaused","paused":true})],
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished());
        let service =
            crate::schedules::open_for_test(&dir.path().join("schedules.json"), &json!({}));
        assert_eq!(waiting.await.unwrap().unwrap().unwrap()["paused"], true);
        crate::schedules::close_for_test(&service);
    }

    static PACKAGE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

    #[tokio::test]
    async fn a_bot_package_and_the_model_catalog_come_from_the_shell_and_the_pool() {
        fn pick(wc: i64, json: bool) -> accounts::bot_connectors::Picked {
            assert_eq!(wc, 37);
            assert!(json);
            let file = PACKAGE.get().map(|p| p.to_string_lossy().into_owned());
            Box::pin(async move { Ok(file) })
        }
        fn none(_: i64, _: bool) -> accounts::bot_connectors::Picked {
            Box::pin(async { Ok(None) })
        }
        fn no_active(win: i64) -> ActiveTab {
            assert_eq!(win, 37);
            Box::pin(async { Ok(None) })
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("bot.json");
        std::fs::write(&file, "{}").unwrap();
        PACKAGE.set(file).unwrap();
        let shell = BotsShell {
            pick,
            active_tab: no_active,
        };
        let native = ctx(Some(37), None);
        let id =
            ipc_bots_command_with(native.clone(), vec![json!({"action":"pickPackage"})], shell)
                .await
                .unwrap()
                .unwrap();
        // Only this window's import takes the held file.
        let id = id.as_str().unwrap();
        assert!(crate::fs::bot_package_pick::take("w38", id).is_none());
        assert!(crate::fs::bot_package_pick::take("w37", id).is_some());
        let cancelled = BotsShell {
            pick: none,
            ..shell
        };
        assert_eq!(
            ipc_bots_command_with(
                native.clone(),
                vec![json!({"action":"pickPackage"})],
                cancelled
            )
            .await
            .unwrap(),
            Some(Value::Null)
        );
        let fault = ipc_bots_command_with(native, vec![json!({"action":"createModels"})], shell)
            .await
            .unwrap_err();
        assert_eq!(fault.message, "No session for the model catalog.");
    }

    #[tokio::test]
    async fn non_native_callers_cannot_claim_window_only_bot_actions() {
        let mut delegated = ctx(Some(2), None);
        delegated.caller.native_window = Some(false);
        for caller in [ctx(Some(-1), Some("web")), delegated] {
            for request in [
                json!({"action":"create","folder":"/user-supplied"}),
                json!({"action":"pickPackage"}),
                json!({"action":"allowLegacyPeers"}),
                json!({"action":"artifactShare"}),
                json!({"action":"roomTransfer","step":"status"}),
                json!({"action":"roomTransferPeer","step":"activate"}),
                json!({"action":"decisionTrace"}),
                json!({"action":"startDecisionTrace"}),
                json!({"action":"importPackage","file":"/user-supplied","selectionId":"id"}),
            ] {
                assert_eq!(
                    ipc_bots_command(caller.clone(), vec![request])
                        .await
                        .unwrap_err()
                        .code,
                    "invalid_params"
                );
            }
        }
    }

    #[tokio::test]
    async fn bot_and_item_calls_find_only_this_profiles_open_service() {
        use crate::agentctl::service::{self, AgentControl, Files};

        let dir = tempfile::tempdir().unwrap();
        let files = Files {
            bots_root: Some(dir.path().join("bots")),
            items: Some(dir.path().join("items.json")),
            ..Default::default()
        };
        let (events, _tx, _frames) = Events::capture();
        let id = 92_004;
        let port = Port::open(&events, id, Default::default()).unwrap();
        let control = AgentControl::new(
            port,
            Default::default(),
            &files,
            Default::default(),
            crate::agentctl::journal::system_clock(),
        )
        .unwrap();
        let bot = control.create_bot("Board", None, None).unwrap();
        service::test_register(id, control);
        let mut local = ctx(Some(2), None);
        local.user_data = Some(dir.path().to_owned());
        let trace = |request| ipc_bots_command(local.clone(), vec![request]);
        for request in [
            json!({"action":"decisionTrace","after":-1}),
            json!({"action":"decisionTrace","after":"secret"}),
            json!({"action":"decisionTrace","id":"ada"}),
            json!({"action":"startDecisionTrace","device":"peer"}),
            json!({"action":"startDecisionTrace","after":0}),
        ] {
            assert_eq!(trace(request).await.unwrap_err().code, "invalid_params");
        }
        let read = json!({"action":"decisionTrace"});
        assert_eq!(
            trace(read.clone()).await.unwrap(),
            Some(json!({"enabled":false,"records":[]}))
        );
        let start = json!({"action":"startDecisionTrace"});
        assert_eq!(
            trace(start.clone()).await.unwrap(),
            Some(json!({"enabled":true,"records":[]}))
        );
        bot_service(&local)
            .await
            .unwrap()
            .trace_decision(|| crate::agentctl::trace::Decision::Memory { distilled: true });
        let snapshot = trace(read).await.unwrap();
        assert_eq!(
            snapshot,
            Some(
                json!({"enabled":true,"records":[{"sequence":1,"event":"memory","distilled":true}]})
            )
        );
        assert_eq!(trace(start).await.unwrap(), snapshot);
        assert_eq!(
            trace(json!({"action":"decisionTrace","after":1}))
                .await
                .unwrap(),
            Some(json!({"enabled":true,"records":[]}))
        );
        let state = ipc_bots_command(
            local.clone(),
            vec![json!({"action":"createFolder", "name":"New"})],
        )
        .await
        .unwrap()
        .unwrap();
        assert!(state["folder"].is_string());
        let result = ipc_bots_items_change(
            local.clone(),
            vec![
                Value::Null,
                json!({"action":"itemsOpened","id":"missing","extra":true}),
            ],
        )
        .await
        .unwrap_err();
        assert_eq!(result.code, "tool_error");
        let page = ipc_bots_items_v2(
            local.clone(),
            vec![
                Value::Null,
                json!({"protocol":2,"action":"itemsPage","id":bot.id}),
            ],
        )
        .await;
        // Reads and writes use the same live board.
        assert_eq!(page.unwrap().unwrap()["protocol"], 2);
        assert_eq!(
            ipc_bots_items_change(
                local.clone(),
                vec![Value::Null, json!({"action":"itemsOpened","id":bot.id})]
            )
            .await
            .unwrap(),
            Some(json!({}))
        );
        assert!(
            ipc_bots_items_v2(
                local,
                vec![
                    Value::Null,
                    json!({"protocol":2,"action":"itemsPage","id":"b","device":"elsewhere"})
                ]
            )
            .await
            .is_err()
        );
        service::test_unregister(id);
    }

    #[tokio::test]
    async fn a_feed_read_needs_a_viewer_and_a_project_command_checks_the_request() {
        let _guard = crate::TEST_LOCK.lock().await;
        let mut agent = ctx(Some(2), None);
        agent.caller.native_window = Some(false);
        let feed = vec![Value::Null, json!({"protocol":2,"action":"itemsFeed"})];
        assert_eq!(
            ipc_bots_items_v2(agent, feed.clone())
                .await
                .unwrap_err()
                .message,
            "The requesting window closed"
        );
        // A paired page the router does not know is gone before any read.
        assert_eq!(
            ipc_bots_items_v2(ctx(Some(-1), Some("web-9")), feed)
                .await
                .unwrap_err()
                .message,
            "The requesting page disconnected"
        );
        for bad in [
            vec![
                json!("host"),
                json!({"protocol":2,"action":"itemsFeed","device":"x"}),
            ],
            vec![json!(3), json!({"protocol":2,"action":"itemsFeed"})],
        ] {
            assert_eq!(
                ipc_bots_items_v2(ctx(Some(2), None), bad)
                    .await
                    .unwrap_err()
                    .code,
                "invalid_params"
            );
        }
        assert_eq!(
            ipc_sidebar_projects_command(ctx(Some(2), None), vec![json!({"action":"drop"})])
                .await
                .unwrap_err()
                .code,
            "invalid_params"
        );
        // A paired host's list goes over that host's link: none is paired here.
        assert_eq!(
            ipc_sidebar_projects_command(
                ctx(Some(2), None),
                vec![json!({"action":"get"}), json!("missing-b3-54-peer")]
            )
            .await
            .unwrap_err()
            .code,
            "remote_unknown_device"
        );
    }

    #[tokio::test]
    async fn connector_picker_uses_the_native_callers_window_and_the_credential_format() {
        fn json_pick(wc: i64, json: bool) -> accounts::bot_connectors::Picked {
            assert_eq!(wc, 37);
            assert!(json);
            Box::pin(async { Ok(None) })
        }
        fn text_pick(wc: i64, json: bool) -> accounts::bot_connectors::Picked {
            assert_eq!(wc, 37);
            assert!(!json);
            Box::pin(async { Ok(None) })
        }
        fn no_pick(_: i64, _: bool) -> accounts::bot_connectors::Picked {
            panic!("unexpected picker")
        }
        fn no_open(_: String) -> accounts::bot_connectors::Opened {
            panic!("unexpected sign-in")
        }
        let dir = tempfile::tempdir().unwrap();
        let mut caller = ctx(Some(37), None);
        caller.user_data = Some(dir.path().to_owned());
        let import =
            |ctx, request, pick| ipc_bot_connectors_command_with(ctx, vec![request], pick, no_open);
        for request in [
            json!({"action":"importSlack","mode":"socket"}),
            json!({"action":"signInGoogle"}),
        ] {
            assert!(
                import(caller.clone(), request, json_pick)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        let request = json!({"action":"importLinear"});
        assert!(
            import(caller.clone(), request.clone(), text_pick)
                .await
                .unwrap()
                .is_some()
        );
        caller.caller.native_window = Some(false);
        assert!(import(caller, request, no_pick).await.is_err());
    }

    #[tokio::test]
    async fn accounts_use_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let mut local = ctx(Some(2), None);
        assert_eq!(
            ipc_mail_accounts_command(local.clone(), vec![json!({"action":"list"})])
                .await
                .unwrap_err()
                .code,
            "routines_unavailable"
        );
        local.user_data = Some(dir.path().to_owned());
        assert_eq!(
            ipc_mail_accounts_command(local.clone(), vec![json!({"action":"list"})])
                .await
                .unwrap(),
            Some(json!({"accounts":[]}))
        );
        assert_eq!(
            ipc_trackers_command(local, vec![json!({"action":"state"})])
                .await
                .unwrap(),
            Some(json!({"accounts":[],"selected":{"linear":null,"jira":null}}))
        );
    }
}
