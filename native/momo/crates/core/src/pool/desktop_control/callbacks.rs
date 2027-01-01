//! The desktop host boundary. Resolve the target on the pool's thread for every call.
//! Work that waits on omp or on another thread must never hold a borrow of the pool.
use super::{
    Ctx, DESKTOP, IPC, PORT, R, ToolOutcome, desktop, no_desktop, on_pool, refresh, runtime,
    service, stored,
};
use crate::ipc::tabs::opening::settle;
use crate::pool::{self, PageTarget, windows::Acquire};
use crate::remote::devices::{host_call, tab::is_item_tab};
use crate::server::{Call, Fault, Scope};
use crate::sessions::deleted::Opening;
use crate::sidecar::LocalCommand;
use momo_services::home_repo::{AgentDenial, Error as HomeError};
use serde_json::{Value, json};
use std::time::Duration;

mod attachment;
mod bot_delete;
mod bot_move;

pub(super) fn home_window(
    profile: std::path::PathBuf,
) -> impl Fn(i64, bool) -> Result<String, HomeError> {
    move |win, write| {
        if win > 0 {
            return Ok(win.to_string());
        }
        // No blanket window grant. Only explicit Home tools can check
        // the live host bot and its item assignment on this route.
        if win == super::super::peer::HOST {
            return Err(AgentDenial::PeerWindow.into());
        }
        crate::web::router::home_repo_window(&profile, win, write).ok_or(HomeError::Forbidden)
    }
}

fn gone() -> Fault {
    Fault::new("tab_closed", service::TAB_GONE)
}

fn window(ctx: &Ctx, tab: &str) -> R<i64> {
    if runtime::is_outside(tab) {
        return service::instance(PORT)?
            .host
            .state()
            .outside_window
            .as_deref()
            .and_then(|w| w.parse().ok())
            .ok_or_else(gone);
    }
    ctx.window_of_tab(tab).as_i64().ok_or_else(gone)
}

fn app_windows(ctx: &Ctx, tab: &str, event: &Value) -> R<Vec<i64>> {
    // Browser completion updates a shared chat card. Other actions control only the owner's window.
    if event["kind"] == "mcp-sign-in" && event["tabId"] == tab {
        return ctx.with(|p| p.entry(tab).map(pool::Pool::windows_of).ok_or_else(gone));
    }
    Ok(vec![window(ctx, tab)?])
}

fn unsupported(method: &str) -> Fault {
    Fault::new(
        "unsupported",
        format!("This desktop cannot handle {method}."),
    )
}

pub(super) fn claim_bot_folders(from: String, to: Option<String>) -> service::host::ClaimResponse {
    Box::pin(async move {
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                bot_delete::claim(&ctx.ok_or_else(no_desktop)?, &from, to.as_deref()).await
            })
        })
        .await?
    })
}

pub(crate) fn invoke(method: &str, args: Value) -> desktop::Response {
    let method = method.to_string();
    Box::pin(async move {
        on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let ctx = ctx.ok_or_else(no_desktop)?;
                let value = dispatch(&ctx, &method, &args).await?;
                if matches!(method.as_str(), "setOpener" | "rebindOpener") {
                    pool::session_prefs::groups_changed(&ctx);
                }
                if matches!(
                    method.as_str(),
                    "state"
                        | "start"
                        | "reach"
                        | "setTask"
                        | "setOpener"
                        | "rebindOpener"
                        | "spawn"
                        | "selectModel"
                        | "answer"
                        | "release"
                        | "appPorts.setPref"
                        | "recordClosed"
                        | "closedChildren"
                        | "bots.cleanupSession"
                        | "bots.closeHosted"
                        | "bots.closeNative"
                        | "bots.release"
                        | "bots.relocate"
                        | "bots.restartTabs"
                ) {
                    refresh(&ctx).await?;
                }
                Ok(value)
            })
        })
        .await?
    })
}

pub(super) async fn dispatch(ctx: &Ctx, method: &str, args: &Value) -> R<Value> {
    let tab = args["tabId"].as_str().unwrap_or_default();
    let caller = args["callerTabId"].as_str().unwrap_or_default();
    match method {
        "state" => {}
        "checkPeerItem" => {
            return Ok(json!(
                crate::hub::desktop::check_peer_item(
                    args["peer"].as_str().unwrap_or_default(),
                    args["tab"].as_str().unwrap_or_default(),
                    args["pid"]
                        .as_u64()
                        .and_then(|pid| u32::try_from(pid).ok())
                        .unwrap_or_default(),
                    &args["check"]
                )
                .await
            ));
        }
        "wakeDone" => crate::hub::desktop::wake_done(args),
        "reach" => {
            let session = args["sessionPath"].as_str().ok_or_else(gone)?;
            return reach(ctx, session, &args["resumeHandle"]).await;
        }
        "bots.restartSelf" => {
            // The tool resolved the authenticated chat. Recheck the exact local binding on the
            // pool thread before reserving its ordered restart. Never follow a replacement tab.
            let file = args["sessionPath"].as_str().ok_or_else(gone)?;
            let lane = args["laneTab"].as_str().ok_or_else(gone)?;
            let bot = args["botId"].as_str().ok_or_else(gone)?;
            if !ctx.with(|pool| {
                pool.entry(tab).is_some_and(|e| {
                    e.device.is_none()
                        && !e.hosted_view
                        && !e.agent_opened
                        && e.local_lane.is_some()
                        && e.status == "ready"
                        && e.page.lane.as_deref() == Some(lane)
                        && e.session_file.as_deref() == Some(file)
                        && e.bot_chat_id.as_deref().is_none_or(|id| id == bot)
                })
            }) {
                return Err(gone());
            }
            ctx.start_or_restart(tab, "restart", Some(file.into()))
                .await?;
        }
        "bots.hostedTabs"
        | "bots.folderIdle"
        | "bots.closeHosted"
        | "bots.closeNative"
        | "bots.cleanupSession"
        | "bots.forgetProject" => return Box::pin(bot_delete::dispatch(ctx, method, args)).await,
        "bots.release" | "bots.relocate" | "bots.restoreSession" | "bots.restartTabs" => {
            return Box::pin(bot_move::dispatch(ctx, method, args)).await;
        }
        "groupChatsChanged" => pool::session_prefs::groups_changed(ctx),
        "botsShared" | "botsRoomPostTo" | "botsChanged" | "itemsV2Changed" => {
            if method == "itemsV2Changed" && args["botHomes"] == true {
                pool::session_prefs::groups_changed(ctx);
                if let Ok(control) = service::instance(PORT) {
                    crate::routines::room_feeds::refresh(&control);
                }
            }
            return Ok(crate::hub::desktop::bots::notify(method, args));
        }
        "botsReviewCharge" => return crate::hub::desktop::bots::charge_review(args),
        "sessionFatesChanged" => {
            crate::hub::desktop::sessions_changed();
            let wins = ctx.with(|p| {
                p.windows
                    .keys()
                    .copied()
                    .filter(|w| *w > 0)
                    .collect::<Vec<_>>()
            });
            crate::pages::send(&wins, "sessions:changed", &json!({}));
        }
        "nextPromptChildren" => {
            if backend(ctx, tab)? == crate::agent::BackendId::Omp {
                command(
                    ctx,
                    tab,
                    json!({"type":"set_next_prompt_children","children":args["children"]}),
                    Duration::from_secs(30),
                )
                .await?;
            }
        }
        "land" => {
            use base64::Engine;
            // Resolve the destination on the pool thread. backend() only accepts local
            // lanes, so even a live paired tab used to report tab_closed here.
            ctx.expect_session(tab, &args["expected"]).await?;
            let peer =
                if runtime::is_outside(tab) {
                    None
                } else {
                    ctx.with(|p| {
                        let entry = p.entry(tab).filter(|e| !e.hosted_view)?;
                        Some(entry.device.as_ref().map(|device| {
                            (device.clone(), entry.win_id, entry.session_scope.clone())
                        }))
                    })
                    .ok_or_else(gone)?
                };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(args["dataBase64"].as_str().ok_or_else(gone)?)
                .map_err(Fault::invalid_params)?;
            if let Some((device, window, scope)) = peer {
                if args["expected"]["device"].as_str() != Some(&device) {
                    return Err(gone());
                }
                let target = json!({"device":device,"window":window,"tab":tab,"name":args["name"]});
                return tokio::select! {
                    biased;
                    _ = scope.on_cancel() => Err(gone()),
                    result = local_call(ctx, "fs.uploadPeer", target, Some(bytes)) => result,
                };
            }
            let profile = stored::profile(ctx)?;
            return local_call(
                ctx,
                "web.uploads.attachHere",
                json!({"userData":profile.user_data,"name":args["name"]}),
                Some(bytes),
            )
            .await;
        }
        "folderCheck" => return pool::attachments::check(ctx, args).await,
        "folders" => return pool::attachments::hand_over(ctx, args).await,
        "folderKeep" => return pool::attachments::keep(ctx, args).await,
        "folderHeld" => return pool::attachments::held(ctx, args).await,
        "roomMedia" => {
            let profile = stored::profile(ctx)?.user_data.ok_or_else(no_desktop)?;
            let files = args["files"].as_array().into_iter().flatten();
            let files = files
                .filter_map(|f| f.as_str().map(str::to_owned))
                .collect();
            // A chat that is not open yet: its model may read text only, so a video's moments go as a file.
            let backend = backend(ctx, tab).unwrap_or(crate::agent::BackendId::DirectApi(
                crate::agent::DirectApiProvider::OpenAiCompatible,
            ));
            return Ok(pool::turn_media::of_files(files, &profile, backend).await);
        }
        "memory.journal" => {
            // This reader enforces the agent-hidden list, including aliases before CLI promotion.
            return crate::sessions::ipc::peer::request(
                stored::profile(ctx)?,
                "sessions.messages",
                args.clone(),
            )
            .await;
        }
        "memory.query" => {
            let profile = stored::profile(ctx)?.user_data.ok_or_else(no_desktop)?;
            return crate::mcp_hub::recall(&profile.join("ai-memory/recall.json"), args).await;
        }
        "stored" => return stored::list(ctx, args).await,
        "storedMessages" => return stored::messages(ctx, &args["session"]).await,
        "recordClosed" | "closedChildren" => stored::record(ctx, args)?,
        "exited" => {
            if let Some(path) = args["session"].as_str() {
                pool::windows_lifecycle::exited(DESKTOP, path, None).await?;
            }
        }
        "guiTool" => {
            return Ok(json!(
                gui(
                    tab,
                    args["tool"].as_str().ok_or_else(gone)?,
                    args["args"].clone()
                )
                .await?
            ));
        }
        "endWorkerProcesses" => {
            // The control side ends the processes themselves (`procs::finish_closed_worker`). Only the pool knows
            // whether the tab still is the worker they were started for.
            let same = |value: &Option<String>, name: &str| {
                value.is_some() && value.as_deref() == args[name].as_str()
            };
            return Ok(json!(ctx.with(|pool| {
                pool.entry(args["tab"].as_str().unwrap_or_default())
                    .is_some_and(|e| {
                        e.device.is_none()
                            && !e.hosted_view
                            && same(&e.page.lane, "lane")
                            && same(&e.process_tag, "tag")
                            && (args["session"].is_null() || same(&e.session_file, "session"))
                    })
            })));
        }
        "escalateAsk" => {
            let chat = args["chatTabId"].as_str().map(str::to_owned);
            let escalate = chat.is_some();
            return Ok(json!(
                ctx.route_ask(
                    tab,
                    args["requestId"].as_str().ok_or_else(gone)?,
                    chat,
                    escalate
                )
                .await?
            ));
        }
        "start" => {
            ctx.start_tab(tab).await?;
        }
        "setTask" => {
            ctx.set_tab_task(tab, args["task"].as_str().unwrap_or_default())
                .await?
        }
        "setOpener" => {
            ctx.set_tab_opener(tab, args["openerTabId"].as_str())
                .await?
        }
        "rebindOpener" => {
            ctx.rebind_tab_opener(tab, args["openerTabId"].as_str().ok_or_else(gone)?)
                .await?
        }
        "view" => {
            let event = &args["event"];
            let id = event["tabId"].as_str().ok_or_else(gone)?;
            ctx.expect_session(id, &args["expected"]).await?;
            crate::pages::send(
                &[window(ctx, id).or_else(|_| window(ctx, caller))?],
                "agent-control:view",
                event,
            );
        }
        "release" => {
            let session = ctx.expect_session(tab, &args["expected"]).await?;
            let win = window(ctx, tab)?;
            // The host pool has no page of its own: a tab there (a paired device's, a hosted chat's worker) closes
            // here once no window and no device views it. The pool checks that in the step that removes it, since a
            // viewer can join while the close waits on the worktree settings or the device's host.
            let hosted = win == pool::peer::HOST;
            let only = if hosted {
                pool::Only::Unviewed
            } else {
                pool::Only::Any
            };
            // A paired page's tab goes unless its page names unsaved Files edits, checked in the step that removes it.
            let page = (win < 0 && !hosted)
                .then(|| crate::web::router::window_of(win))
                .flatten();
            let how = pool::close_tab::CloseHow {
                expected: args.get("expectedTurn").cloned(),
                unless_dirty: page.map(|(host, device)| json!({"host":host,"device":device})),
                reject_if_busy: false,
                only,
                session,
            };
            let closed = Box::pin(ctx.close_tab(win, tab, how)).await?;
            let released = closed == pool::TabClose::Released;
            // The window did not ask for this close, so it is told to drop the tab.
            if released && !hosted {
                ctx.send_tab_list(win, Some(&[tab.to_owned()]), None)
                    .await?;
            }
            return Ok(json!(released));
        }
        // An agent's sign-in (`accounts.provider_sign_in`) is the tab's as a page's is (`ipc/rpc.rs::sign_in`): its
        // questions go to the sign-in panel, not to the chat as cards.
        "appPorts.rpc" if args["command"]["type"] == "login" => {
            let request = args["command"].clone();
            let provider = request["providerId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Fault::invalid_params("Expected a provider"))?
                .to_owned();
            if ctx.sign_in_active(tab) {
                return Err(pool::sign_in_busy());
            }
            let ms = args["timeoutMs"]
                .as_u64()
                .or_else(|| crate::agentctl::service::work::command_timeout("login"))
                .unwrap_or(660_000);
            ctx.note_sign_in(tab, true, Some((provider.clone(), None)));
            let wait = Duration::from_millis(ms);
            let answer = command_for(ctx, tab, &args["expected"], request, wait).await;
            let error = pool::sign_in_error(answer.as_ref());
            let connected = error.is_none();
            ctx.note_sign_in(tab, false, Some((provider, error)));
            if connected {
                pool::credentials_changed().await?;
            }
            return answer;
        }
        "command" | "appPorts.rpc" => {
            let ms = args["timeoutMs"]
                .as_u64()
                .unwrap_or(if args["noDeadline"] == true {
                    86_400_000
                } else {
                    30_000
                });
            let request = &args["command"];
            // AppControl checked the tier and schema. Raw settings (including the
            // schema) must never become available to a general command callback.
            if method == "appPorts.rpc"
                && matches!(
                    request["type"].as_str(),
                    Some("get_settings_schema" | "get_settings" | "set_setting")
                )
            {
                if ctx.with(|p| {
                    p.entry(tab)
                        .is_some_and(|e| e.device.is_some() && !e.hosted_view)
                }) {
                    return pool::desktop_paired::ask(ctx, tab, "rpc", args).await;
                }
                if request["type"] == "get_settings_schema" {
                    let lane = ctx
                        .with(|pool| {
                            pool.entry(tab)
                                .filter(|e| e.device.is_none() && !e.hosted_view)?
                                .local_lane
                                .clone()
                        })
                        .ok_or_else(gone)?;
                    let read = LocalCommand::from_page(request)
                        .ok_or_else(|| Fault::invalid_params("Invalid settings schema read"))?;
                    return lane
                        .command(read, Duration::from_millis(ms))
                        .await?
                        .ok_or_else(gone);
                }
                return pool::desktop_gui::page(
                    ctx,
                    tab,
                    &json!({"command":request,"timeoutMs":ms,"win":window(ctx,tab)?}),
                )
                .await;
            }
            let wait = Duration::from_millis(ms);
            return command_for(ctx, tab, &args["expected"], request.clone(), wait).await;
        }
        // A bot's room chat takes the model its owner picked for the group (`service/work/room_model.rs`).
        "selectModel" => {
            let request = serde_json::from_value(args.clone()).map_err(Fault::invalid_params)?;
            pool::selection::apply_selection(ctx, window(ctx, tab)?, &request, None).await?;
        }
        "confirm" => {
            if runtime::is_outside(caller) {
                return Ok(json!(false));
            }
            // The mark says the card is Momo's own: no agent may answer it, no bot is asked it first.
            let title = format!(
                "{}{}",
                crate::agentctl::service::wrap::AGENT_CARD_PREFIX,
                args["title"].as_str().unwrap_or_default()
            );
            let answer = command(
                ctx,
                caller,
                json!({"type":"agent_control_confirm","title":title,"message":args["message"]}),
                Duration::from_secs(86_400),
            )
            .await?;
            return Ok(json!(
                answer["success"] == true && answer["data"]["approved"] == true
            ));
        }
        "answer" => {
            let frame = &args["response"];
            let id = args["requestId"].as_str().ok_or_else(gone)?;
            if frame["id"] != id
                || frame["type"] != "extension_ui_response"
                || !ctx.is_request_open(tab, id)
            {
                return Err(gone());
            }
            // Agent answers have no responding window. Every viewer, including the
            // owner's window, must receive the notification that the card closed.
            let (send, recv) = tokio::sync::oneshot::channel();
            ctx.route_side_channel(
                move |_, result| {
                    let _ = send.send(result);
                },
                id,
                frame,
                Some(tab),
                None,
                None,
                Some(pool::question_log::agent_actor(args["answerBot"].as_str())),
                false,
            );
            if !recv.await.map_err(|_| gone())?? {
                return Err(gone());
            }
        }
        "deleteSession" | "deleteStored" => {
            let target = if method == "deleteSession" {
                // Read in the same step: the file named below is the approved session's.
                ctx.expect_session(tab, &args["expected"]).await?;
                ctx.with(|pool| {
                    let e = pool.entry(tab).ok_or_else(gone)?;
                    let file = e.session_file.as_ref().ok_or_else(|| {
                        Fault::new(
                            "session_unsaved",
                            "That session has no saved file yet; closing it is enough.",
                        )
                    })?;
                    Ok::<_, Fault>(json!({"sessionPath":file,"device":e.device,
                        "backend":e.backend,"resumeHandle":e.resume_handle}))
                })?
            } else {
                let session = &args["session"];
                let mut target = json!({"sessionPath":session["path"],"device":session["device"],
                    "onlyIfClosed":args["onlyIfClosed"]});
                // A logical catalog ref has no native handle. An explicit null
                // handle would prevent the current holder from proving ownership.
                if let Some(handle) = session.get("nativeHandle") {
                    target["backend"] = handle["backend"].clone();
                    target["resumeHandle"] = handle.clone();
                }
                target
            };
            crate::sessions::ipc::ipc_sessions_delete(stored::profile(ctx)?, vec![target]).await?;
        }
        "reviewChanged" => {
            runtime::runtime_of(PORT)?.push_review(args["parentTabId"].as_str().ok_or_else(gone)?)
        }
        "reviewSent" => {
            let mut review = args["review"].clone();
            review["tabId"] = json!(tab);
            let wins = serde_json::from_value::<Vec<i64>>(ctx.windows_showing_tab(tab))
                .map_err(Fault::internal)?;
            crate::pages::send(&wins, "agent-control:review", &review);
        }
        "appPorts.send" => {
            let event = &args["event"];
            crate::pages::send(&app_windows(ctx, tab, event)?, "agent-control:app", event)
        }
        "appPorts.note" | "markAnswered" => {
            let text = if method == "markAnswered" {
                json!(service::instance(PORT)?.host.state().text(
                    "answeredBy",
                    &[("by", args["byTitle"].as_str().unwrap_or_default())]
                ))
            } else {
                args["text"].clone()
            };
            let value = command(
                ctx,
                tab,
                json!({"type":"agent_control_note","text":text}),
                Duration::from_secs(30),
            )
            .await?;
            success(value)?;
        }
        "appPorts.setPref" | "appPorts.invoke" | "appPorts.fire" => {
            let win = window(ctx, tab)?;
            let (channel, params) = if method == "appPorts.setPref" {
                (
                    "prefs:set",
                    json!([{"key":args["key"],"value":args["value"]}]),
                )
            } else {
                (
                    args["channel"].as_str().ok_or_else(gone)?,
                    args["args"].clone(),
                )
            };
            let dir = if method == "appPorts.fire" {
                "send"
            } else {
                "invoke"
            };
            let value=ipc(ctx,"ipc.call",json!({"caller":{"key":format!("agent-{win}"),"window":win,"nativeWindow":false},"dir":dir,"channel":channel,"args":params})).await?;
            return Ok(value["value"].clone());
        }
        "appPorts.openPrivacyPane" => {
            if !cfg!(target_os = "macos") {
                return Err(Fault::new(
                    "unsupported",
                    "Privacy & Security panes exist only on macOS.",
                ));
            }
            return crate::ipc::shell_request("macPermissions.openPane", args).await;
        }
        "sessionPace" => {
            let path = args["path"].as_str().unwrap_or_default();
            return crate::sessions::ipc::session_pace(path).await;
        }
        "connectorCredential" => {
            let service = args["service"].as_str().unwrap_or_default();
            let runner = match service {
                "github" => crate::gh::auth::natives::default_runner().await,
                _ => None,
            };
            return connector_credential(service, runner);
        }
        "workerReport" => return pool::peer::report(tab, &args["args"]).await,
        "mail" => {
            if runtime::is_outside(tab) {
                crate::control::desktop::mail(
                    tab.into(),
                    args["content"].as_str().ok_or_else(gone)?.into(),
                );
                return Ok(json!({}));
            }
            let mut mail = json!({"type":"agent_control_mail","content":args["content"],"details":args["details"]});
            if let Some(delivery) = args["delivery"].as_object() {
                mail.as_object_mut().unwrap().extend(delivery.clone());
            }
            // An account switch for this mail's own turn keeps the conversation, so its generation still names it.
            let session = ctx.expect_session(tab, &args["expected"]).await?;
            if let Some(held) = ctx.mail_turn_start(tab, &mail).await {
                return Ok(held);
            }
            let pass = match ctx.mail_admit(tab, &mail).await? {
                pool::turn::MailAdmit::Held(held) => return Ok(held),
                pool::turn::MailAdmit::Pass(pass) => pass,
            };
            // Admitted: a session change from here on waits until it arrived.
            if let Some(session) = session
                && !ctx.with(|p| {
                    p.entry(tab)
                        .is_some_and(|e| e.session_generation == session)
                })
            {
                return Err(pool::routes::target_changed());
            }
            let answer = success(command(ctx, tab, mail.clone(), Duration::from_secs(30)).await?)?;
            pass.delivered(&mail);
            return Ok(answer);
        }
        "sentMarks" => {
            return success(
                command_for(
                    ctx,
                    tab,
                    &args["expected"],
                    json!({"type":"agent_control_sent","marks":args["marks"]}),
                    Duration::from_secs(30),
                )
                .await?,
            );
        }
        "mergeBranch" | "removeSafeWorktree" => {
            return match args["device"].as_str() {
                Some(device) => worktree_there(device, method, args).await,
                None => worker_worktree(ctx, method, args).await,
            };
        }
        "reclaimWorktree" => {
            return pool::desktop_gui::repository::reclaim(ctx, args).await;
        }
        "discardWorktree" => {
            return match args["device"].as_str() {
                Some(device) => worktree_there(device, method, args).await,
                None => discard(ctx, &args["worktree"]).await,
            };
        }
        "spawnBackend" => {
            return Ok(json!(pool::selection::local_worker_backend(
                &crate::accounts::shared_registry(),
                backend(ctx, caller)?,
                args
            )?));
        }
        "spawn" => return spawn(ctx, caller, &args["request"]).await,
        _ => return Err(unsupported(method)),
    }
    Ok(Value::Null)
}

/// One reply through a bot's GitHub connector runs this computer's own `gh`, for that post only. A Slack app's token
/// and a Linear account never get here (`routines::accounts::connector_credential`).
fn connector_credential(service: &str, runner: Option<crate::run::Runner>) -> R<Value> {
    if service != "github" {
        return Err(Fault::new("unsupported", format!("No connector {service}")));
    }
    let runner =
        runner.ok_or_else(|| Fault::new("gh_missing", "the GitHub CLI (gh) is not installed"))?;
    Ok(json!({"home":crate::gh::auth::natives::home(),"runner":runner}))
}

/// Like the hosted wake, an existing holder keeps its window. Let the ordinary
/// tab opener check the catalog, the folder and concurrent opens of the file.
/// `fresh`: the resume handle of a chat made just now, whose provisional id no journal names yet.
async fn reach(ctx: &Ctx, session: &str, fresh: &Value) -> R<Value> {
    if let Some((tab, asleep)) = ctx.with(|pool| {
        let entry = pool.owner_entry(None, session)?;
        Some((entry.tab_id.clone(), entry.status == "asleep"))
    }) {
        if asleep && !ctx.start_tab(&tab).await? {
            return Err(gone());
        }
        return Ok(json!(tab));
    }
    let (win, profile, bots) = ctx
        .with(|pool| {
            let desktop = pool.desktop.as_ref()?;
            let win = pool.windows.keys().copied().find(|w| *w > 0)?;
            Some((win, desktop.profile.clone(), desktop.inputs["bots"].clone()))
        })
        .ok_or_else(no_desktop)?;
    let handle = if crate::schedules::rules::native_session_id(session) {
        let handle = if fresh.is_object() {
            fresh.clone()
        } else {
            crate::hub::call_desktop(
                "sessions.wakeResume",
                json!({"profile":profile,"bots":bots,"sessionRef":session}),
            )
            .await?
        };
        Some(handle)
    } else {
        None
    };
    let payload = crate::ipc::tabs::opening::wake_payload(session, handle).ok_or_else(gone)?;
    let opened = ipc(
        ctx,
        "ipc.call",
        json!({
            "caller":{"key":format!("schedule-{win}"),"window":win,"nativeWindow":false},
            "dir":"invoke","channel":"tab:spawn","args":[payload]
        }),
    )
    .await?;
    if !opened["value"]["tabId"].is_string() && !opened["value"]["ownerTabId"].is_string() {
        return Err(gone());
    }
    // A restored tab can already be ready (or win the open) before the wake
    // enters the outbox. Use the live local owner, never a stale spawn id.
    Ok(ctx.with(|pool| {
        json!(
            pool.owner_entry(None, session)
                .filter(|entry| matches!(entry.status.as_str(), "ready" | "running"))
                .map(|entry| &entry.tab_id)
        )
    }))
}

fn success(mut reply: Value) -> R<Value> {
    if reply["success"] != true {
        return Err(Fault::new(
            "command_failed",
            reply["error"]
                .as_str()
                .unwrap_or("The command was refused."),
        ));
    }
    Ok(reply["data"].take())
}

/// A worktree of the project at `base` on the paired computer `host`, for a session this computer opens there.
async fn tree_there(host: &str, base: &str, tree: &Value, slug: &str) -> R<Value> {
    let (prefix, name) = split_branch(tree["branch"].as_str(), slug);
    let input = json!({"baseCwd":base,"name":name,"branchPrefix":prefix,"baseRef":tree["base"]});
    let made = git_there(host, "host.git.create", input).await?;
    let binding: crate::git::branches::WorktreeRef =
        serde_json::from_value(made).map_err(Fault::invalid_params)?;
    Ok(json!({"name":name,"path":binding.path,"branch":binding.branch,"baseCwd":binding.base_cwd}))
}

fn backend(ctx: &Ctx, caller: &str) -> R<crate::agent::BackendId> {
    if runtime::is_outside(caller) {
        return Ok(crate::agent::BackendId::Omp);
    }
    ctx.with(|p| {
        p.entry(caller)
            .filter(|e| e.device.is_none() && !e.hosted_view)
            .map(|e| e.backend.unwrap_or(crate::agent::BackendId::Omp))
    })
    .ok_or_else(gone)
}

async fn spawn(ctx: &Ctx, caller: &str, request: &Value) -> R<Value> {
    let win = window(ctx, caller)?;
    let effect = request.get("itemOpen");
    // Recheck the actual owner here too: a queued open can outlive the call.
    // Never give a mirror the local-only backend or item-assignment privileges.
    let mirror = ctx.with(|p| {
        p.entry(caller)
            .filter(|_| effect.is_none() && !is_item_tab(caller))
            .and_then(pool::peer::away::owned_mirror)
    });
    let origin = mirror.as_ref().map(|peer| peer.device());
    // An absent destination inherits the caller's computer. Explicit null is local.
    let device = request
        .get("device")
        .map_or(origin.as_deref(), Value::as_str);
    let paired = device.zip(effect);
    // Local admission belongs to the open until setup returns. Give it the
    // tab ID before any pool snapshot can also count that worker.
    let slot = request["workerSlot"].as_u64().filter(|_| device.is_none());
    // An agent's message or reopen wants a closed session as a person's click does: an automatic retirement leaves it
    // alone from here on, and after a refusal.
    let opening = request["sessionPath"]
        .as_str()
        .filter(|path| device.is_none() && !path.is_empty())
        .map(|path| Opening::begin(path, None));
    // Only the destination can resolve a worker's account and orchestration role.
    let current = match &mirror {
        Some(_) => crate::agent::BackendId::Omp,
        None => backend(ctx, caller)?,
    };
    let start = if device.is_some() || opening.is_some() {
        let backend = paired
            .map(|_| {
                serde_json::from_value(request["backend"].clone()).map_err(Fault::invalid_params)
            })
            .transpose()?;
        Acquire {
            backend,
            ..Default::default()
        }
    } else {
        let selected =
            pool::selection::worker_start(&crate::accounts::shared_registry(), current, request)?;
        if !request["backend"].is_null() && request["backend"] != json!(selected.backend) {
            return Ok(json!({"backendChanged":"The session backend changed."}));
        }
        selected
    };
    let backend = start.backend;
    let cwd = mirror
        .as_ref()
        .map(|peer| peer.cwd())
        .or_else(|| ctx.with(|p| p.entry(caller)?.cwd.clone()))
        .or_else(|| {
            crate::control::desktop::outside()[caller]["cwd"]
                .as_str()
                .map(str::to_owned)
        })
        .ok_or_else(gone)?;
    let folder =
        crate::agentctl::spawn_folder::desktop(cwd, origin.as_deref(), device, request).await?;
    if let Some(peer) = &mirror
        && !ctx.with(|p| {
            p.entry(caller)
                .and_then(pool::peer::away::owned_mirror)
                .is_some_and(|current| std::sync::Arc::ptr_eq(&current, peer))
        })
    {
        return Err(gone());
    }
    let role = request
        .get("workerRoute")
        .map(|r| r["role"].as_str().unwrap_or("worker").to_owned());
    let opener =
        (!runtime::is_outside(caller) && request["join"] != true).then(|| caller.to_owned());
    if request["sessionPath"].is_string() || device.is_some() && effect.is_none() {
        let path = request["sessionPath"].as_str();
        if request["itemOpen"].is_object() || path.is_some() && request["worktree"].is_object() {
            return Err(unsupported("a worktree for a saved session"));
        }
        // Its computer makes the checkout, seeds it and runs its setup before the session starts in it.
        let made = match (device, request.get("worktree").filter(|t| t.is_object())) {
            (Some(host), Some(tree)) => {
                let base = folder.as_deref().ok_or_else(gone)?;
                Some(tree_there(host, base, tree, &ctx.with(|p| p.mint_tab_id())).await?)
            }
            _ => None,
        };
        // A paired bot's Home can be absent from the general catalog. Use the
        // same account-bound resume path as opening it from the Bots page.
        let resume_handle = if device.is_some() && request["join"] == true {
            let backend = request["resumeHandle"]
                .get("backend")
                .map(|value| serde_json::from_value(value.clone()).map_err(Fault::invalid_params))
                .transpose()?;
            crate::ipc::tabs::opening::resume(request, path, backend)?
        } else {
            None
        };
        let mut descriptor = pool::PageTab {
            backend: resume_handle.as_ref().map(|h| h.backend),
            resume_handle,
            // A stored chat is opened by control even before its parent is bound.
            // Only fresh tabs inherit this as a worker flag on the entry.
            agent_opened: opener.is_some() || path.is_some(),
            cwd: made
                .as_ref()
                .and_then(|tree| tree["path"].as_str())
                .map(str::to_owned)
                .or(folder),
            worktree: made.clone(),
            session_path: path.map(str::to_owned),
            device: device.map(str::to_owned),
            restore_saved: request["restoreSaved"] == true,
            worker_route: request.get("workerRoute").cloned(),
            role,
            ..Default::default()
        };
        if let Some(path) = path
            && device.is_none()
        {
            let mut row = stored::visible(ctx, path).await?;
            if let Some(tab) = row["tabId"].as_str() {
                let held = json!({"tabId":tab,"attached":true});
                settle(opening, &held);
                return Ok(held);
            }
            let profile = stored::profile(ctx)?;
            let native = path.starts_with("momo-journal:");
            if native {
                let saved = crate::sessions::ipc::opening_row(profile.clone(), path).await?;
                // A stable reference can lead to a different lane after a model switch.
                // The original journal's visibility does not grant access to that lane.
                let file = saved["path"].as_str().ok_or_else(gone)?;
                if file != path {
                    row = stored::visible(ctx, file).await?;
                }
                if let Some(held) =
                    crate::ipc::tabs::opening::attach_live(win, &saved, None, true).await?
                {
                    settle(opening, &held);
                    // A background lookup returns the holder without showing another view.
                    if let Some(tab) = held["ownerTabId"].as_str() {
                        return Ok(json!({"tabId":tab,"attached":true}));
                    }
                    return Ok(held);
                }
                let handle = crate::ipc::tabs::opening::owner_resume(&profile, file, None)
                    .await?
                    .ok_or_else(gone)?;
                descriptor.session_path = Some(handle.native_id.clone());
                descriptor.backend = Some(handle.backend);
                descriptor.resume_handle = Some(handle);
            } else if !path.ends_with(".jsonl") {
                return Err(unsupported("reopening this backend"));
            }
            let cwd = match &descriptor.resume_handle {
                Some(handle) => handle.cwd.as_deref().and_then(std::path::Path::to_str),
                None => row["cwd"].as_str(),
            }
            .ok_or_else(gone)?;
            if !tokio::fs::metadata(cwd).await.is_ok_and(|m| m.is_dir()) {
                // Only the visible catalog row can name the folder. The disk-care
                // lookup offers its saved record even when restoration was not requested.
                let mut info = json!({"folder":cwd,"missing":true});
                crate::sessions::ipc::restore_folder(
                    &profile,
                    row["path"].as_str().ok_or_else(gone)?,
                    &mut info,
                    descriptor.restore_saved && row["kind"] != "chat",
                )
                .await?;
                if info["missing"] == true {
                    return Ok(json!({"folderMissing":info}));
                }
            }
            descriptor.cwd = Some(cwd.into());
            descriptor.chat = row["kind"] == "chat";
            if native && descriptor.chat {
                descriptor.chat_home.clone_from(&descriptor.cwd);
            }
        }
        if let Some(slot) = slot {
            let tab = ctx.with(|pool| pool.mint_tab_id());
            service::sessions::queue::bind_slot(slot, &tab);
            descriptor.tab = Some(tab);
        }
        let opened = pool::spawn_page_tab(Some(DESKTOP), win, descriptor)
            .await
            .and_then(|reply| reply.ok_or_else(gone));
        let reply = match (opened, made) {
            (Ok(mut reply), Some(tree)) if reply["tabId"].is_string() => {
                reply["worktree"] = tree;
                reply
            }
            (Ok(reply), None) => reply,
            // No tab works in it: its computer takes it back.
            (opened, made) => {
                if let (Some(host), Some(tree)) = (device, made) {
                    let _ = git_there(host, "host.git.discard", json!({"worktree":tree})).await;
                }
                opened?
            }
        };
        settle(opening, &reply);
        if reply["refusal"] == "folder-missing" {
            return Ok(json!({"folderMissing":reply}));
        }
        if let Some(owner) = reply["ownerTabId"].as_str() {
            return Err(Fault::new(
                "session_open_in_tab",
                format!("This session is already open in tab {owner}."),
            ));
        }
        let id = reply["tabId"].as_str().ok_or_else(|| {
            Fault::new("spawn_failed", "The desktop could not open this session.")
        })?;
        if let Some(parent) = opener.filter(|_| reply["attached"] != true) {
            ctx.set_tab_opener(id, Some(&parent)).await?;
        }
        return Ok(reply);
    }
    let mut cwd = match (folder, paired) {
        (Some(folder), _) => folder,
        (None, None) if mirror.is_some() && device.is_none() => crate::hub::desktop::call_desktop(
            "fs.defaultWorkspace",
            json!({"home":momo_base::paths::momo_home(),"create":true}),
        )
        .await?
        .as_str()
        .ok_or_else(gone)?
        .to_owned(),
        (None, Some((host, _))) => host_call::request(host, "workspace.default", json!({}), None)
            .await?
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Fault::new("remote_path_unavailable", "No workspace on the host"))?
            .to_owned(),
        _ => return Err(gone()),
    };
    let tab = if let Some((host, effect)) = paired {
        if runtime::is_outside(caller) || opener.is_none() {
            return Err(Fault::new(
                "remote_blocked",
                "Only a local board chat can assign this item.",
            ));
        }
        let key = effect["effectKey"].as_str().ok_or_else(gone)?;
        let tab = format!("item-{key}");
        let params =
            json!({"effect":effect,"backend":backend,"workerRoute":request["workerRoute"]});
        let accepted = host_call::page_request(host, "host.item.accept", params, None).await?;
        if accepted["backendChanged"] == true {
            return Ok(json!({"backendChanged":"The worker host's backend changed."}));
        }
        if accepted != true {
            return Err(Fault::new(
                "remote_blocked",
                "The worker host refused the item reservation.",
            ));
        }
        tab
    } else {
        ctx.with(|p| p.mint_tab_id())
    };
    if let Some(slot) = slot {
        service::sessions::queue::bind_slot(slot, &tab);
    }
    if let Some(effect) = effect
        && let Err(error) = desktop::accept_item(caller, effect.clone(), &tab)
    {
        if paired.is_some() && error.code != "already_open" {
            return Err(Fault::new(
                "item_registration_failed",
                "The paired assignment changed before the worker could start.",
            ));
        }
        return Err(error);
    }
    let mut reply = json!({"tabId":tab});
    if let Some(route) = &start.worker_route {
        reply["selectedModel"] = route["requestedModel"].clone();
    }
    if let Some(tree) = request.get("worktree") {
        let slug = paired
            .and_then(|(_, effect)| effect["effectKey"].as_str()?.get(..8))
            .unwrap_or(&tab);
        let (prefix, name) = split_branch(tree["branch"].as_str(), slug);
        let mut input =
            json!({"name":name,"baseCwd":cwd,"branchPrefix":prefix,"baseRef":tree["base"]});
        let made = if let Some((host, _)) = paired {
            input["itemTab"] = json!(tab);
            host_call::page_request(
                host,
                "host.item.worktree",
                input,
                service::work::command_timeout("worktree_create"),
            )
            .await?
        } else {
            pool::create_agent(&input).await?
        };
        let binding: crate::git::branches::WorktreeRef =
            serde_json::from_value(made.clone()).map_err(Fault::invalid_params)?;
        cwd = binding.path;
        reply["worktree"] =
            json!({"name":name,"path":cwd,"branch":binding.branch,"baseCwd":binding.base_cwd});
        if paired.is_none() && made["setupPending"] == true {
            reply["worktree"]["setupPending"] = true.into();
        }
    }
    let acquire = Acquire {
        win,
        tab: tab.clone(),
        device: device.map(str::to_owned),
        cwd,
        kind: "agent".into(),
        fresh: true,
        agent_opened: true,
        opener,
        worktree: reply.get("worktree").cloned(),
        role,
        backend_preflight: true,
        worker_route: start
            .worker_route
            .or_else(|| request.get("workerRoute").filter(|r| !r.is_null()).cloned()),
        task: request["task"].as_str().map(str::to_owned),
        ..start
    };
    match ctx.acquire(acquire, None).await {
        Ok((true, _)) => Ok(reply),
        result => {
            // The owner service asks the execution host to roll back its own receipt.
            // Never interpret that host's checkout path as a folder on this computer.
            if paired.is_some() {
                if ctx.with(|pool| {
                    pool.entry(&tab).is_some_and(|entry| {
                        entry.device.as_deref() == device && entry.agent_opened
                    })
                }) {
                    ctx.release(&tab).await?;
                }
            } else if reply["worktree"].is_object() {
                let _ = discard(ctx, &reply["worktree"]).await;
            }
            Err(result.err().unwrap_or_else(|| {
                if !runtime::is_outside(caller) && ctx.with(|p| p.entry(caller).is_none()) {
                    gone()
                } else {
                    Fault::new(
                        "spawn_failed",
                        "The desktop could not reserve a tab for the worker.",
                    )
                }
            }))
        }
    }
}

fn split_branch(branch: Option<&str>, id: &str) -> (String, String) {
    match branch.filter(|s| !s.is_empty()) {
        Some(branch) => {
            let (prefix, name) = branch.split_at(branch.rfind('/').map_or(0, |i| i + 1));
            (prefix.into(), name.into())
        }
        None => ("momo/agent/".into(), format!("agent-{id}")),
    }
}

pub(in crate::pool) async fn worker_worktree(ctx: &Ctx, method: &str, args: &Value) -> R<Value> {
    if let Some(path) = args["session"].as_str() {
        pool::windows_lifecycle::exited(DESKTOP, path, None).await?;
    }
    let result = pool::desktop_gui::repository::worker_worktree(ctx, method, args).await?;
    // Both local and paired calls arrive here on the checkout owner.
    // The merge and hooks have already released the repository lock.
    if method == "mergeBranch" && result["merged"] == true {
        pool::desktop_gui::repository::merged::changed();
    }
    Ok(result)
}

/// The same change on the paired computer that owns the checkout: its git, its hooks and its open tabs decide.
async fn worktree_there(device: &str, method: &str, args: &Value) -> R<Value> {
    let route = match method {
        "mergeBranch" => "host.git.merge",
        "removeSafeWorktree" => "host.git.retire",
        "discardWorktree" => "host.git.discard",
        _ => return Err(unsupported(method)),
    };
    let mut params =
        json!({"worktree":args["worktree"],"label":args["label"],"session":args["session"]});
    if let Some(tab) = args.get("finishedItemTab") {
        params["finishedItemTab"] = tab.clone();
    }
    git_there(device, route, params).await
}

/// Its project hooks may run for minutes, as for a worktree of a paired item.
pub(in crate::pool) async fn git_there(device: &str, route: &str, params: Value) -> R<Value> {
    host_call::page_request(
        device,
        route,
        params,
        service::work::command_timeout("worktree_create"),
    )
    .await
    .map_err(|error| {
        if error.code == "unsupported" {
            Fault::new(
                "unsupported",
                "That computer's Momo cannot do this yet. Update Momo on it, then try again.",
            )
        } else {
            error
        }
    })
}

pub(in crate::pool) async fn discard(ctx: &Ctx, worktree: &Value) -> R<Value> {
    pool::desktop_gui::repository::discard(ctx, worktree).await
}

pub(in crate::pool) async fn command(
    ctx: &Ctx,
    tab: &str,
    request: Value,
    timeout: Duration,
) -> R<Value> {
    command_for(ctx, tab, &Value::Null, request, timeout).await
}

/// `command` for the session `expected` names (`Ctx::expect_session`), whatever the tab goes on in meanwhile.
async fn command_for(
    ctx: &Ctx,
    tab: &str,
    expected: &Value,
    mut request: Value,
    timeout: Duration,
) -> R<Value> {
    let kind = request["type"].as_str().ok_or_else(gone)?.to_owned();
    // Paired tabs have a device handle instead of a local lane, including
    // temporary joins made by a hosted bot. Keep internal-only RPCs local.
    if ctx.with(|p| {
        p.entry(tab)
            .is_some_and(|e| e.device.is_some() && !e.hosted_view)
    }) {
        if !(kind == "agent_control_item_mail" && is_item_tab(tab)
            || matches!(
                kind.as_str(),
                "get_state"
                    | "get_last_assistant_text"
                    | "get_transcript_page"
                    | "get_session_stats"
                    | "agent_control_sent"
                    | "prompt"
                    | "agent_control_aside"
                    | "agent_control_worker"
                    | "agent_control_attachment"
                    | "get_available_models"
                    | "get_providers"
                    | "get_usage"
                    | "get_model_roles"
                    | "set_model"
                    | "set_goal"
                    | "abort"
            ))
        {
            return Err(unsupported(&kind));
        }
        if kind == "agent_control_worker"
            && let Some(parent) = ctx.with(|p| {
                let worker = p.entry(tab).filter(|e| e.agent_opened)?;
                super::opener(p, worker).map(str::to_owned)
            })
        {
            request["reportOpener"] = parent.into();
        }
        ctx.expect_session(tab, expected).await?;
        return pool::desktop_paired::ask(
            ctx,
            tab,
            "rpc",
            &json!({"command":request,"timeoutMs":timeout.as_millis()}),
        )
        .await;
    }
    if matches!(kind.as_str(), "set_goal" | "agent_control_aside") {
        ctx.wait_worker_setup(tab).await?;
    }
    let turn = matches!(kind.as_str(), "prompt" | "steer" | "follow_up");
    // A turn has its own fence, up to the step that hands it to the lane (`TurnTicket`).
    let session = ctx.expect_session(tab, expected).await?;
    let _delivery = session.filter(|_| !turn).map(|_| ctx.admit_delivery(tab));
    let (win, lane, profile, stock) = ctx
        .with(|p| {
            let e = p
                .entry(tab)
                .filter(|e| e.device.is_none() && !e.hosted_view)?;
            Some((
                e.win_id,
                e.local_lane.clone()?,
                p.desktop.as_ref()?.profile.clone(),
                e.backend.unwrap_or(crate::agent::BackendId::Omp) == crate::agent::BackendId::Omp,
            ))
        })
        .ok_or_else(gone)?;
    if turn {
        let Some(PageTarget::Turn(ticket)) =
            pool::page_target(Some(DESKTOP), win, Some(tab.into()), Some(request.clone())).await?
        else {
            return Err(gone());
        };
        if session.is_some_and(|session| !ticket.is_for(session)) {
            ticket.finish(true).await?;
            return Err(pool::routes::target_changed());
        }
        let opening = opening_message(&kind, &request);
        let sent = ticket.send(request, timeout, Some(profile), None);
        let result = delegated(ctx, tab, opening, sent).await;
        ticket.finish(refused(&result)).await?;
        return result;
    }
    // These are desktop operations even for a tab with a live stock process.
    // Keep the app action allowlist as narrow as agentctl/app/guard.rs.
    // Resolve the effective lane setting through the same bridge or native
    // adapter as the desktop. Only the approval path belongs to this request.
    // The desktop adapts these for stock. A paired item's first goal has
    // its own admission and submission fence below.
    let desktop_command = stock
        && match kind.as_str() {
            "set_goal" => pool::peer::item::current_lease().is_none(),
            // Stock's own stats leave out what the session spent before a resume (`history`).
            "get_session_stats"
            | "get_usage"
            | "get_providers"
            | "project_ask_form"
            | "get_subagent_transcript" => true,
            _ => false,
        };
    if (kind == "get_settings" && request["paths"] == json!(["tools.approvalMode"]))
        || kind == "get_model_roles"
        || desktop_command
        || pool::desktop_gui::repository_command(&kind)
        || matches!(kind.as_str(), "get_mcp_servers" | "mcp_add" | "mcp_reauth")
        || (kind == "mcp_action"
            && matches!(
                request["action"].as_str(),
                Some("adopt" | "enable" | "disable" | "remove")
            ))
        || (kind == "mcp_test" && request["name"].is_string() && request.get("config").is_none())
    {
        let timeout = match kind.as_str() {
            "mcp_reauth" => Duration::from_secs(360),
            "mcp_add" | "mcp_action" | "mcp_test" => Duration::from_secs(60),
            _ => timeout,
        };
        let opening = opening_message(&kind, &request);
        let args = json!({"command":request,"timeoutMs":timeout.as_millis(),"win":win});
        return delegated(ctx, tab, opening, pool::desktop_gui::page(ctx, tab, &args)).await;
    }
    if !stock && kind == "agent_control_attachment" {
        return attachment::read(ctx, tab, &lane, &request, timeout).await;
    }
    if stock
        && (kind.starts_with("agent_control_")
            || matches!(
                kind.as_str(),
                "agent_turn_scope" | "set_next_prompt_children"
            ))
    {
        request.as_object_mut().unwrap().remove("type");
        let method = match kind.as_str() {
            "agent_control_mail" if request["details"].get("itemSession").is_some() => {
                "agent_control.item_notice".to_owned()
            }
            "agent_control_bot" => {
                let mut bot = request["context"].clone();
                if let Some(kickoff) = request.get("kickoff") {
                    bot["kickoff"] = kickoff.clone();
                }
                request = bot;
                "agent_control.bot".to_string()
            }
            "set_next_prompt_children" => "next_prompt_children".into(),
            "agent_turn_scope" => {
                let action = request
                    .as_object_mut()
                    .unwrap()
                    .remove("action")
                    .ok_or_else(gone)?;
                format!("turn_scope.{}", action.as_str().ok_or_else(gone)?)
            }
            _ => kind.replacen("agent_control_", "agent_control.", 1),
        };
        let raw = lane.bridge(&method, &request, timeout).await?;
        let data = raw
            .map(|r| serde_json::from_str::<Value>(r.get()))
            .transpose()
            .map_err(Fault::internal)?;
        return Ok(json!({"type":"response","command":kind,"success":true,"data":data}));
    }
    // Queue operations, transcript reads and the spend per provider belong to the lane's GUI dispatcher: stock's RPC has
    // none of them.
    let answer = if kind == "abort" && request["origin"]["surface"] == "bot-worker-stop" {
        // The owner stopped this worker from Home. As with Stop in the tab, clear its
        // resume marker before delivering the abort to the current process.
        let command = LocalCommand::page_abort(&request)
            .ok_or_else(|| Fault::invalid_params("Invalid worker stop"))?;
        let stop = json!({"command":kind,"origin":request["origin"],"window":win});
        pool::ipc_abort_in(ctx, win, Some(tab.into()), stop, command, timeout).await?
    } else if stock
        && matches!(
            kind.as_str(),
            "get_transcript_page" | "queue_clear" | "get_session_spend"
        )
    {
        let local = LocalCommand::from_page(&request)
            .ok_or_else(|| Fault::invalid_params(format!("Invalid {kind} request")))?;
        lane.command(local, timeout).await?
    } else if !stock && LocalCommand::is_page_abort(&kind) {
        // A Stop the desktop sends itself (a routine's stop, `momo_session_stop`, a bot's) reaches another runtime's
        // turn as a page's Stop does: through its adapter, pinned to the process running now.
        lane.stop(&request, timeout).await?
    } else {
        if kind == "set_goal"
            && let Some(lease) = pool::peer::item::current_lease()
        {
            lease.verify(ctx).await?;
            lease.submitting();
        }
        let opening = opening_message(&kind, &request);
        let sent = async {
            let answer = lane
                .command(LocalCommand::internal(request), timeout)
                .await?;
            Ok(answer.unwrap_or(Value::Null))
        };
        Some(delegated(ctx, tab, opening, sent).await?).filter(|answer| !answer.is_null())
    };
    // A lane can decline a command while its session is changing. Only the
    // absence of the tab itself means that the session was closed.
    match answer {
        Some(response) => Ok(response),
        None if ctx.with(|p| p.entry(tab).is_none()) => Err(gone()),
        None => Ok(json!({"type":"response","command":kind,"success":false,
            "code":"sidecar_not_ready","error":"The session is not ready for this command."})),
    }
}

/// The message a command opens a run with: a prompt's own, or the first turn's of a goal another session sets (an item
/// worker's brief, `service/sessions/open.rs`).
fn opening_message(kind: &str, request: &Value) -> Option<String> {
    matches!(kind, "prompt" | "set_goal")
        .then(|| request["message"].as_str().map(str::to_owned))
        .flatten()
}

/// The message never opened a run: the command was refused, or a busy tab skipped its goal's first turn.
fn refused(result: &R<Value>) -> bool {
    match result {
        Ok(response) => {
            response["success"] != true
                || response["data"]["agentInvoked"] == false
                || response["data"]["promptSkipped"] == true
        }
        Err(error) => error.code != "timeout",
    }
}

/// Sends a command whose `opening` message another session wrote: the run it opens serves that session, so its
/// questions go there (`note_run_message`). A refused one leaves no claim behind for a later run to take.
async fn delegated(
    ctx: &Ctx,
    tab: &str,
    opening: Option<String>,
    send: impl Future<Output = R<Value>>,
) -> R<Value> {
    if let Some(text) = &opening {
        ctx.delegated_prompt(tab, text.clone(), false);
    }
    let result = send.await;
    if refused(&result)
        && let Some(text) = opening
    {
        ctx.delegated_prompt(tab, text, true);
    }
    result
}

async fn ipc(ctx: &Ctx, key: &str, args: Value) -> R<Value> {
    local_call(ctx, key, args, None).await
}

async fn local_call(ctx: &Ctx, key: &str, args: Value, bin: Option<Vec<u8>>) -> R<Value> {
    let events = ctx
        .with(|p| p.desktop.as_ref().map(|d| d.events.clone()))
        .ok_or_else(no_desktop)?;
    let result = IPC.get(key).ok_or_else(|| unsupported(key))?(Call {
        events,
        params: serde_json::value::to_raw_value(&args).map_err(Fault::internal)?,
        bin,
        scope: Scope::detached(),
    })
    .await?;
    serde_json::from_str(result.result.get()).map_err(Fault::internal)
}

/// The Preview check's judge of a tab that runs omp: its own bridge.
fn preview_judge(lane: crate::sidecar::LocalLane) -> crate::ipc::preview::TabJudge {
    Box::new(move |method, params, limit| {
        let lane = lane.clone();
        Box::pin(async move {
            let raw = lane.bridge(method, &params, limit).await?;
            raw.map_or(Ok(Value::Null), |raw| {
                serde_json::from_str(raw.get()).map_err(Fault::internal)
            })
        })
    })
}

pub(super) async fn gui(tab: &str, tool: &str, args: Value) -> R<ToolOutcome> {
    let ctx = pool::ctx_of(DESKTOP).ok_or_else(no_desktop)?;
    let (win, views, cwd, profile, lane) = ctx
        .with(|pool| {
            let e = pool
                .entry(tab)
                .filter(|e| !e.hosted_view && e.device.is_none())?;
            Some((
                e.win_id,
                e.device_views.clone(),
                e.cwd.clone()?,
                pool.desktop.as_ref()?.profile.clone(),
                e.local_lane.clone().filter(|_| {
                    e.backend.unwrap_or(crate::agent::BackendId::Omp)
                        == crate::agent::BackendId::Omp
                }),
            ))
        })
        .ok_or_else(gone)?;
    if tool == "gui_preview" {
        crate::browsing::relay::preview_args(&args, false).map_err(Fault::invalid_params)?;
        // Never send vault IDs or requests through a paired viewer's tunnel.
        let vault = matches!(args["action"].as_str(), Some("vaultList" | "vaultFill"));
        let views = if vault { &[][..] } else { &views[..] };
        let result = crate::remotebytes::preview_control(tab, views, args).await?;
        return Ok(ToolOutcome {
            text: result.to_string(),
            is_error: vault && result.get("code").is_some(),
        });
    }
    if tool == "gui_terminal_read" {
        let empty = "The user has no terminal open in this tab's Terminal panel.";
        let open = crate::terminal::local().owners();
        let text = if let Some(owner) = shown_terminals(win, tab, &views, &open) {
            let (host, events) = crate::stock::desktop().ok_or_else(no_desktop)?;
            let value=crate::stock::request_in_process(&events,host,"terminal.request",&json!({"owner":owner,"cwd":cwd,"operation":{"action":"list"},"read":{"pick":args["terminal"].as_i64().unwrap_or(1).to_string(),"lines":args["lines"].as_i64().unwrap_or(200).clamp(1,2000)}}),Duration::from_secs(30)).await?;
            value.as_str().unwrap_or(empty).to_string()
        } else {
            empty.to_string()
        };
        return Ok(ToolOutcome {
            text,
            is_error: false,
        });
    }
    let prefs = profile.join("prefs.json");
    let judging = crate::prefs::get(&prefs.to_string_lossy(), "judgeAssist")? != Some(json!(false));
    let data = crate::ipc::preview::Visualize {
        dir: profile.join("visuals"),
        tab: tab.to_owned(),
        win,
        cwd,
        args,
        judge: lane.filter(|_| judging).map(preview_judge),
    }
    .run()
    .await;
    Ok(ToolOutcome {
        text: data["text"].as_str().ok_or_else(gone)?.into(),
        is_error: data["isError"] == true,
    })
}

/// The terminals of this computer's window on the tab, else of a paired computer showing it, whose terminals run here.
fn shown_terminals(win: i64, tab: &str, views: &[u64], open: &[String]) -> Option<String> {
    std::iter::once(format!("{win}:{tab}"))
        .chain(views.iter().map(|view| format!("peer:{view}")))
        .find(|owner| open.contains(owner))
}

#[test]
fn a_terminal_read_finds_the_one_a_paired_computer_opened_on_the_tab() {
    let open = |owners: &[&str]| owners.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let read = |owners: &[&str]| shown_terminals(3, "t1", &[7, 9], &open(owners));
    assert_eq!(read(&["peer:9", "3:t1"]).as_deref(), Some("3:t1"));
    assert_eq!(read(&["peer:9", "3:t2"]).as_deref(), Some("peer:9"));
    // A device that does not show this tab has terminals of its own.
    assert_eq!(read(&["peer:8", "3:t2"]), None);
}

#[test]
fn worker_branch_preserves_the_last_component_and_custom_prefix() {
    assert_eq!(
        split_branch(Some("fix/desk/chat"), "id"),
        ("fix/desk/".into(), "chat".into())
    );
    assert_eq!(
        split_branch(Some("launch"), "id"),
        ("".into(), "launch".into())
    );
    assert_eq!(
        split_branch(None, "x"),
        ("momo/agent/".into(), "agent-x".into())
    );
}

#[tokio::test]
async fn bot_restart_self_rechecks_the_binding_and_reserves_one_ordered_restart() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-restart-self";
    let _commands = crate::sidecar::register_test_command_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    ctx.with(|p| {
        p.desktop.as_mut().unwrap().next.insert("held".into(), 1);
        let tab = p.entry_mut("held").unwrap();
        tab.session_file = Some("chat".into());
        tab.bot_chat_id = Some("ada".into());
        tab.tracking.run.running = true;
    });
    let args = json!({"tabId":"held","laneTab":lane,"sessionPath":"chat","botId":"ada"});
    for field in ["tabId", "laneTab", "sessionPath", "botId"] {
        let mut stale = args.clone();
        stale[field] = json!("other");
        assert!(dispatch(&ctx, "bots.restartSelf", &stale).await.is_err());
    }
    dispatch(&ctx, "bots.restartSelf", &args).await.unwrap();
    assert!(dispatch(&ctx, "bots.restartSelf", &args).await.is_err());
    ctx.with(|p| {
        assert_eq!(p.desktop.as_ref().unwrap().next["held"], 2);
        assert_eq!(p.entry("held").unwrap().status, "starting");
    });
    ctx.name_lane("held", None);
    crate::sidecar::unregister_test_lane(lane);
}

#[test]
fn only_the_github_connector_answers_with_this_computers_own_gh() {
    use crate::run::Runner;
    let missing = connector_credential("github", None).unwrap_err();
    assert_eq!(missing.code, "gh_missing");
    let slack = connector_credential("slack", None).unwrap_err();
    assert_eq!(slack.code, "unsupported");
    let runner: Runner = serde_json::from_value(
        json!({"bin":"/opt/gh","args":[],"env":{},"timeoutMs":1000,"maxBytes":1024}),
    )
    .unwrap();
    let answer = connector_credential("github", Some(runner)).unwrap();
    assert!(answer["home"].is_string());
    let back: Runner = serde_json::from_value(answer["runner"].clone()).unwrap();
    assert_eq!(serde_json::to_value(back).unwrap(), answer["runner"]);
}

#[tokio::test]
async fn ptc_reads_live_approval_through_the_desktop_settings_bridge() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-ptc-settings";
    let (task, mut bridge) = crate::sidecar::register_test_bridge_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let args =
        json!({"tabId":"held","command":{"type":"get_settings","paths":["tools.approvalMode"]}});
    let reply = dispatch(&ctx, "command", &args).await.unwrap();
    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(
        bridge.try_recv().unwrap(),
        (
            "settings_get".into(),
            json!({"paths":["tools.approvalMode"]})
        )
    );
    ctx.name_lane("held", None);
    task.await.unwrap();
}

#[tokio::test]
async fn live_omp_transcript_pages_use_the_gui_route_only_for_stock() {
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-transcript";
    let page = json!({"messages":[{"role":"assistant","content":"hello"}],"totalMessages":2,
        "startIndex":1,"prevCursor":"older"});
    let mut seen = crate::sidecar::register_test_command_lane_with_state(lane, Some(page.clone()));
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let read = |request| command(&ctx, "held", request, Duration::from_secs(5));
    let last = json!({"type":"get_transcript_page","fromEnd":true,"limit":1});
    let answer = read(last.clone()).await.unwrap();
    assert_eq!(seen.try_recv().unwrap(), json!({"gui":true,"command":last}));
    assert_eq!(answer["data"], page);
    let clear = json!({"type":"queue_clear"});
    assert_eq!(read(clear.clone()).await.unwrap()["success"], true);
    assert_eq!(
        seen.try_recv().unwrap(),
        json!({"gui":true,"command":clear})
    );
    // #1040: a review's cost split. Sent as stock's own command it was refused, and no child's row showed its price.
    let spend = json!({"type":"get_session_spend"});
    assert_eq!(read(spend.clone()).await.unwrap()["success"], true);
    assert_eq!(
        seen.try_recv().unwrap(),
        json!({"gui":true,"command":spend})
    );
    let older =
        json!({"type":"get_transcript_page","cursor":answer["data"]["prevCursor"],"limit":1});
    read(older.clone()).await.unwrap();
    assert_eq!(
        seen.try_recv().unwrap(),
        json!({"gui":true,"command":older})
    );
    for bad in [
        json!({"type":"get_transcript_page","spawnId":1}),
        json!({"type":"get_transcript_page","id":"gui-m-1"}),
    ] {
        assert_eq!(read(bad).await.unwrap_err().code, "invalid_params");
    }
    assert_eq!(
        read(json!({"type":"queue_clear","spawnId":1}))
            .await
            .unwrap_err()
            .code,
        "invalid_params"
    );
    assert!(seen.try_recv().is_err());
    for backend in [
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::Anthropic),
    ] {
        ctx.with(|p| p.entry_mut("held").unwrap().backend = Some(backend));
        read(last.clone()).await.unwrap();
        assert_eq!(
            seen.try_recv().unwrap(),
            json!({"gui":false,"command":last})
        );
    }
    ctx.name_lane("held", None);
}

#[tokio::test]
async fn owner_stop_drops_the_worker_marker_before_the_turn_ends() {
    use pool::desktop_resume;
    let (_profile, ctx) = desktop_resume::test_desktop_without_omp();
    desktop_resume::launch().await.unwrap();
    let lane = "control-stop-marker";
    let backend = json!({"backend":{"kind":"provider_cli","provider":"codex"}});
    let mut seen =
        crate::sidecar::register_test_command_lane_with_state(lane, Some(backend.clone()));
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.with(|p| {
        p.entries[0].backend = Some(serde_json::from_value(backend["backend"].clone()).unwrap());
        p.entries[0].tracking.run.running = true;
    });
    ctx.register_session_file("held", "/work/worker.jsonl")
        .await
        .unwrap();
    assert_eq!(desktop_resume::test_markers()[0]["reason"], "running");
    let stop =
        json!({"tabId":"held","command":{"type":"abort","origin":{"surface":"bot-worker-stop"}}});
    assert_eq!(
        dispatch(&ctx, "command", &stop).await.unwrap()["success"],
        true
    );
    assert!(seen.try_recv().is_ok());
    assert_eq!(desktop_resume::test_markers(), json!([]));
    ctx.name_lane("held", None);
}

/// #781 review: a Stop the desktop sends itself (a routine's `wake_stop` through the hub, `momo_session_stop`, a bot's)
/// reaches every runtime's turn. Another runtime's lane takes it through its own dispatcher, pinned to the process
/// running now as a page's Stop is, with the Stop's provenance kept on this side; before, such a lane declined it as a
/// command only stock omp takes, and the turn went on.
#[tokio::test]
async fn a_stop_the_desktop_sends_itself_reaches_another_runtimes_turn() {
    use crate::agent::{BackendId, DirectApiProvider, ProviderCliKind};
    let (_profile, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-stop-adapter";
    let backend = json!({"backend":{"kind":"provider_cli","provider":"antigravity"}});
    let mut seen = crate::sidecar::register_test_command_lane_with_state(lane, Some(backend));
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    for backend in [
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::DirectApi(DirectApiProvider::Anthropic),
    ] {
        ctx.with(|p| p.entry_mut("held").unwrap().backend = Some(backend));
        let stop =
            json!({"tabId":"held","command":{"type":"abort","origin":{"schedule":"routine-stop"}}});
        let answer = dispatch(&ctx, "command", &stop).await.unwrap();
        assert_eq!(answer["success"], true, "{backend:?}: {answer}");
        assert_eq!(
            seen.try_recv().unwrap(),
            json!({"type":"abort"}),
            "{backend:?}"
        );
        assert!(seen.try_recv().is_err());
    }
    ctx.name_lane("held", None);
}

/// A room has a chat of its own. Both it and Home must remain addressable while neither has a visible tab.
#[tokio::test]
async fn background_home_and_room_receive_each_wake_in_their_own_lane() {
    let (_profile, ctx) = pool::desktop_resume::test_desktop_without_omp();
    let backend = json!({"kind":"provider_cli","provider":"codex"});
    let lane = |name| {
        crate::sidecar::register_test_command_lane_with_state(
            name,
            Some(json!({"backend":backend})),
        )
    };
    let mut home = lane("mail-home-1145");
    let mut room = lane("mail-room-1145");
    ctx.seed(&[
        json!({"tab":"home","win":6,"lane":"mail-home-1145","status":"running",
            "sessionFile":"home-thread","background":true,"backend":backend}),
        json!({"tab":"room","win":6,"lane":"mail-room-1145","status":"ready",
            "sessionFile":"room-thread","background":true,"backend":backend}),
    ]);
    crate::sidecar::unregister_test_lane("mail-home-1145");
    crate::sidecar::unregister_test_lane("mail-room-1145");
    for (tab, from, kind, id) in [
        ("home", "bot:peer", "question", "message"),
        ("home", "schedule", "question", "wake"),
        ("home", "worker", "done", "report"),
        ("room", "momo", "question", "post-1"),
        ("room", "momo", "question", "post-2"),
    ] {
        let target = json!({"sessionPath":format!("{tab}-thread")});
        let reached = dispatch(&ctx, "reach", &target).await.unwrap();
        assert_eq!(reached, tab);
        let mail = json!({"tabId":reached,"expected":target,"content":id,
            "details":{"from":from,"kind":kind,"id":id},"delivery":{"triggerTurn":true}});
        dispatch(&ctx, "mail", &mail).await.unwrap();
        let lane = if tab == "home" { &mut home } else { &mut room };
        let sent = lane.try_recv().unwrap();
        assert_eq!(sent["type"], "agent_control_mail");
        assert_eq!(sent["details"], mail["details"]);
        assert_eq!(sent["triggerTurn"], true);
        assert!(home.try_recv().is_err() && room.try_recv().is_err());
    }
    for tab in ["home", "room"] {
        ctx.name_lane(tab, None);
        ctx.with(|p| {
            let entry = p.entry(tab).unwrap();
            assert!(!entry.agent_opened);
            assert_eq!(
                p.tab_status(entry, "/work").get("background"),
                Some(&json!(true))
            );
            assert!(!p.pane_streams(6, tab));
        });
    }
}

/// #781: a report or a schedule's wake-up that starts an idle chat's turn asks the account rotation first, as a typed
/// prompt does at turn start. A chat in a turn, a mail that wakes nothing and a mail bound to one session never ask.
/// Whatever the check does, here a move to the sibling that cannot complete (the old conversation cannot be read for
/// the handoff), the chat keeps its route and every mail reaches its lane once.
#[tokio::test]
async fn a_waking_mail_asks_the_rotation_and_every_mail_still_reaches_its_lane_once() {
    let (profile, ctx) = pool::desktop_resume::test_desktop();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let [first, second] = pool::turn::quota_accounts(&registry);
    let lane = "control-mail-turn";
    let backend = json!({"backend":{"kind":"direct_api","provider":"google"}});
    let mut seen = crate::sidecar::register_test_command_lane_with_state(lane, Some(backend));
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.with(|p| {
        p.accounts_override = Some(registry.clone());
        let e = p.entry_mut("held").unwrap();
        e.backend = Some(first.backend);
        e.account_id = Some(first.id.clone());
        e.model_id = Some(first.cached_models[0].id.clone());
    });
    let book = crate::usage::book_for_dir(profile.path());
    book.cool_down(&first.id, "google", momo_base::clock::now_ms() + 600_000);
    let generation = ctx.with(|p| p.entry("held").unwrap().switch_gen);
    for (id, running, wakes, bound, asked) in [
        ("in-a-turn", true, true, false, false),
        ("note", false, false, false, false),
        ("item", false, true, true, false),
        ("wakes", false, true, false, true),
    ] {
        ctx.with(|p| p.entry_mut("held").unwrap().tracking.run.running = running);
        let mut details = json!({"id":id,"from":"worker","kind":"done"});
        if bound {
            details["itemSession"] = json!("item-chat");
        }
        let args = json!({"tabId":"held","content":"report","details":details,
            "delivery":{"triggerTurn":wakes}});
        dispatch(&ctx, "mail", &args).await.unwrap();
        let delivered = seen.try_recv().unwrap();
        assert_eq!(delivered["type"], "agent_control_mail", "{id}");
        assert_eq!(delivered["details"]["id"], id);
        assert_eq!(delivered["triggerTurn"], wakes);
        assert!(seen.try_recv().is_err(), "{id}: delivered once");
        assert_eq!(
            book.assignments_snapshot().contains_key(&second.id),
            asked,
            "{id}: rotation asked"
        );
        ctx.with(|p| {
            let e = p.entry("held").unwrap();
            assert_eq!(e.account_id.as_ref(), Some(&first.id), "{id}");
            assert!(e.tracking.run.pending_starts.is_empty(), "{id}");
            assert!(!e.switching_backend, "{id}");
            assert_eq!(e.switch_gen != generation, asked, "{id}: a switch began");
        });
    }
    ctx.name_lane("held", None);
}

/// #781: with no sibling left (the one account is spent), a typed prompt is refused at turn start, but a waking mail
/// is never refused: it reaches the lane the chat already has, once.
#[tokio::test]
async fn a_waking_mail_with_no_route_left_still_reaches_its_lane_once() {
    let (profile, ctx) = pool::desktop_resume::test_desktop();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let [only, other] = pool::turn::quota_accounts(&registry);
    let lane = "control-mail-spent";
    let backend = json!({"backend":{"kind":"direct_api","provider":"google"}});
    let mut seen = crate::sidecar::register_test_command_lane_with_state(lane, Some(backend));
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.with(|p| {
        p.accounts_override = Some(registry.clone());
        let e = p.entry_mut("held").unwrap();
        e.backend = Some(only.backend);
        e.account_id = Some(only.id.clone());
        e.model_id = Some(only.cached_models[0].id.clone());
    });
    let book = crate::usage::book_for_dir(profile.path());
    let until = momo_base::clock::now_ms() + 600_000;
    book.cool_down(&only.id, "google", until);
    book.cool_down(&other.id, "google", until);
    let args = json!({"tabId":"held","content":"wake up","details":{"id":"spent","from":"schedule","kind":"question"},
        "delivery":{"triggerTurn":true}});
    dispatch(&ctx, "mail", &args).await.unwrap();
    assert_eq!(seen.try_recv().unwrap()["details"]["id"], "spent");
    assert!(seen.try_recv().is_err());
    ctx.with(|p| {
        let e = p.entry("held").unwrap();
        assert_eq!(e.account_id.as_ref(), Some(&only.id));
        assert!(e.tracking.run.pending_starts.is_empty());
    });
    ctx.name_lane("held", None);
}

/// #781 review: the outbox sends a report again until the receiver's journal answers for it, so the same id comes back
/// after its turn, often with the account that turn spent. A report this chat already took never moves it: the rotation
/// is not asked, and it goes to the lane that took it, whose journal answers it as a duplicate.
#[tokio::test]
async fn a_report_sent_again_never_moves_the_chat_that_already_took_it() {
    let (profile, ctx) = pool::desktop_resume::test_desktop();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let [first, _second] = pool::turn::quota_accounts(&registry);
    let lane = "control-mail-again";
    let backend = json!({"backend":{"kind":"direct_api","provider":"google"}});
    let mut seen = crate::sidecar::register_test_command_lane_with_state(lane, Some(backend));
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.with(|p| {
        p.accounts_override = Some(registry.clone());
        let e = p.entry_mut("held").unwrap();
        e.backend = Some(first.backend);
        e.account_id = Some(first.id.clone());
        e.model_id = Some(first.cached_models[0].id.clone());
    });
    let args = json!({"tabId":"held","content":"report","details":{"id":"again","from":"worker","kind":"done"},
        "delivery":{"triggerTurn":true}});
    dispatch(&ctx, "mail", &args).await.unwrap();
    assert_eq!(seen.try_recv().unwrap()["details"]["id"], "again");
    // Its turn spent the account; the outbox's next pass sends the same report.
    let book = crate::usage::book_for_dir(profile.path());
    book.cool_down(&first.id, "google", momo_base::clock::now_ms() + 600_000);
    let (asked, generation) = (
        book.assignments_snapshot(),
        ctx.with(|p| p.entry("held").unwrap().switch_gen),
    );
    dispatch(&ctx, "mail", &args).await.unwrap();
    assert_eq!(seen.try_recv().unwrap()["details"]["id"], "again");
    assert!(seen.try_recv().is_err());
    assert_eq!(
        book.assignments_snapshot(),
        asked,
        "the rotation is not asked"
    );
    ctx.with(|p| {
        let e = p.entry("held").unwrap();
        assert_eq!(e.switch_gen, generation, "no switch began");
        assert_eq!(e.account_id.as_ref(), Some(&first.id));
        assert!(e.tracking.run.pending_starts.is_empty());
    });
    ctx.name_lane("held", None);
}

/// #781: `momo_app` `usage.read` and `models.list` on an omp tab: stock's RPC has no `get_usage` or `get_providers`,
/// so they go to the bridge's readers (`usage`, `providers`) as a page's reads do, with the refresh asked for.
#[tokio::test]
async fn app_usage_and_catalog_reads_of_an_omp_tab_reach_its_bridge() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-app-reads";
    let (task, mut bridge) = crate::sidecar::register_test_bridge_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    for (command, method, params) in [
        (
            json!({"type":"get_usage","refresh":true}),
            "usage",
            json!({"refresh":true}),
        ),
        (json!({"type":"get_providers"}), "providers", json!({})),
        (
            json!({"type":"agent_control_judge","system":"rate","user":"evidence"}),
            "agent_control.judge",
            json!({"system":"rate","user":"evidence"}),
        ),
        (
            json!({"type":"project_ask_form","html":"form"}),
            "project_ask_form",
            json!({"html":"form"}),
        ),
        (
            json!({"type":"get_subagent_transcript","subagentId":"child"}),
            "get_subagent_transcript",
            json!({"subagentId":"child"}),
        ),
    ] {
        let args = json!({"tabId":"held","command":command});
        let reply = dispatch(&ctx, "appPorts.rpc", &args).await.unwrap();
        assert_eq!(reply["success"], true, "{reply}");
        assert_eq!(reply["command"], command["type"]);
        assert_eq!(bridge.try_recv().unwrap(), (method.to_owned(), params));
    }
    ctx.name_lane("held", None);
    task.await.unwrap();
}

/// #1040: a review's cost counts the whole journal (`history`, the bridge's), as the page's own read does. Stock's
/// stats alone start over at a resume, so the row and the merge card showed no price.
#[tokio::test(start_paused = true)]
async fn an_agents_read_of_a_sessions_stats_carries_its_whole_history() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-stats-history";
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let args = json!({"tabId":"held","command":{"type":"get_session_stats"},"timeoutMs":5_000});
    let read = async {
        let call = dispatch(&ctx, "command", &args);
        tokio::pin!(call);
        loop {
            tokio::select! {
                answer = &mut call => break answer.unwrap(),
                Some(asked) = seen.recv() => match asked.kind.as_str() {
                    "get_session_stats" => asked.answer(json!({"cost":0})),
                    "sessions.usage_history" => asked.answer(json!({"cost":0.25})),
                    other => panic!("unexpected {other}"),
                },
            }
        }
    };
    let answer = tokio::time::timeout(Duration::from_secs(60), read)
        .await
        .expect("the read hung");
    assert_eq!(answer["data"]["history"]["cost"], 0.25, "{answer}");
    ctx.name_lane("held", None);
}

/// #1040: an item's worker opens with a goal, not a prompt. Its first message names the session that opened it all the
/// same, so a form the worker raises goes to that bot (`note_run_message`). A tab already at work skips the message, and
/// then no later run may take the claim.
#[tokio::test(start_paused = true)]
async fn a_goals_first_message_names_the_session_its_run_serves() {
    use crate::agent::{BackendId, ProviderCliKind};
    let brief = crate::agentctl::service::wrap::wrap_agent_message("Build it", "Ada", Some("chat"));
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-goal-origin";
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let claimed = || ctx.with(|p| p.entry("held").unwrap().delegated_prompts.contains(&brief));
    let args = json!({"tabId":"held","timeoutMs":5_000,"command":{"type":"set_goal",
        "objective":"Build it","message":brief,"reportSkip":true}});
    let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    for (backend, busy) in [
        (BackendId::Omp, false),
        (BackendId::Omp, true),
        (claude, false),
    ] {
        ctx.with(|p| {
            let entry = p.entry_mut("held").unwrap();
            entry.backend = Some(backend);
            entry.delegated_prompts.clear();
        });
        let mut opened = false;
        let sets = async {
            let call = dispatch(&ctx, "command", &args);
            tokio::pin!(call);
            loop {
                tokio::select! {
                    answer = &mut call => break answer.unwrap(),
                    Some(asked) = seen.recv() => match asked.kind.as_str() {
                        "get_state" => asked.answer(json!({"isStreaming":busy})),
                        // Stock's goal has a prompt of its own; another runtime's adapter opens the turn itself.
                        "prompt" | "set_goal" => {
                            assert_eq!(asked.body["message"], brief.as_str());
                            assert!(claimed(), "the run may start before the answer");
                            opened = true;
                            asked.answer(json!({}));
                        }
                        _ => asked.answer(json!({"goal":null})),
                    },
                }
            }
        };
        let answer = tokio::time::timeout(Duration::from_secs(60), sets)
            .await
            .expect("the goal hung");
        assert_eq!(answer["success"], true, "{answer}");
        assert_eq!(opened, !busy, "{answer}");
        assert_eq!(claimed(), !busy, "{answer}");
    }
    ctx.name_lane("held", None);
}

#[tokio::test]
async fn desktop_control_reopens_codex_with_its_original_account_and_folder() {
    // The desktop, catalog and account registry live for the lifetime of the process.
    const CHILD: &str = "MOMO_TEST_CONTROL_CODEX_REOPEN";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("MOMO_TEST_MOMO_HOME", home.path())
            .env("PI_CODING_AGENT_DIR", home.path().join("agent"))
            .current_dir(home.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && out.contains("1 passed"),
            "{out}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    crate::server::registry();
    on_pool(Some(DESKTOP), |_| {
        Box::pin(async {
            use crate::agent::{
                BackendId, ConversationMessage, JournalEntry, JournalHeader, JournalStore,
                ProviderCliKind, ResumeHandle,
            };
            use crate::sessions::{deleted, ipc, journal_ref};
            let (dir, ctx) = pool::desktop_resume::test_desktop_without_omp();
            let profile = dir.path();
            let project = profile.join("project");
            std::fs::create_dir(&project).unwrap();
            let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
            let accounts = ["first", "owner"].map(|id| json!({
                "id":id,"kind":"provider_cli","backend":backend,"label":id,"enabled":true,
                "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
                "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":format!("codex/{id}"),
                    "env_var":"CODEX_HOME","secret_ref":id}
            }));
            std::fs::write(
                profile.join("accounts.json"),
                json!({"version":2,"revision":1,"accounts":accounts}).to_string(),
            ).unwrap();
            crate::accounts::configure_profile_dir(profile);
            let journals = JournalStore::new(profile.join("agent-journals"));
            let save = |native: &str, cwd: &std::path::Path, account: &str| {
                let id = ResumeHandle::new(backend, native).journal_id().unwrap();
                let mut header = JournalHeader::new(&id, backend);
                header.cwd = Some(cwd.to_owned());
                header.metadata.insert("catalogNativeId".into(), native.into());
                header.metadata.insert("accountId".into(), account.into());
                journals.create_new(&header).unwrap();
                journals.append_entry(&id, &JournalEntry::Message {
                    seq: 1, timestamp_ms: 1, message: ConversationMessage::user("fixture"),
                }).unwrap();
                journal_ref(backend, &id)
            };
            let native = "thread-owned-by-second-account";
            let path = save(native, &project, "owner");
            let archive = save("thread-missing-owner", &project, "unavailable");
            let bot = profile.join("bots").join("Ada");
            std::fs::create_dir_all(&bot).unwrap();
            let handle = ResumeHandle::new(backend, "home-thread");
            std::fs::write(
                profile.join("bots.json"),
                json!([{"id":"ada","name":"Ada","folder":bot,
                    "home":handle.native_id,"homeHandle":handle}]).to_string(),
            ).unwrap();
            let home = save(&handle.native_id, &bot, "owner");
            std::fs::write(journals.path_for("broken").unwrap(), b"{}\n").unwrap();
            let events = ctx.with(|p| {
                p.windows.entry(6).or_default();
                p.active_by_window.insert(6, "held".into());
                p.entry_mut("held").unwrap().cwd = Some(profile.to_string_lossy().into_owned());
                p.desktop.as_ref().unwrap().events.clone()
            });
            ipc::start_desktop(events, profile, profile.to_str().unwrap(),
                json!({"file":profile.join("bots.json"),"root":profile.join("bots")}));
            let args = json!({"callerTabId":"held","request":{"sessionPath":path,"device":null}});
            let catalog = dispatch(&ctx, "stored", &json!({"includeSources":true})).await.unwrap();
            assert_eq!(catalog["sources"]["native"], false, "{catalog}");
            assert!(catalog["sessions"].as_array().unwrap().iter().any(|r| r["path"] == path));
            let listed = dispatch(&ctx, "stored", &json!({"forAgents":true})).await.unwrap();
            assert!(listed.as_array().unwrap().iter().any(|r| r["path"] == home && r["botChatId"] == "ada"));
            for (denied, code) in [(home, "session_not_found"), (archive, "session_not_open")] {
                let mut request = args.clone();
                request["request"]["sessionPath"] = json!(denied);
                assert_eq!(dispatch(&ctx, "spawn", &request).await.unwrap_err().code, code);
                assert_eq!(ctx.with(|p| p.entries.len()), 1);
            }
            let row = stored::visible(&ctx, &path).await.unwrap();
            assert_eq!(row["historyOnly"], false, "{row}");
            let opened = dispatch(&ctx, "spawn", &args).await.unwrap();
            let tab = opened["tabId"].as_str().unwrap();
            ctx.with(|p| {
                let entry = p.entry(tab).unwrap();
                assert_eq!(entry.backend, Some(backend));
                assert_eq!(entry.account_id.as_deref(), Some("owner"));
                assert_eq!(entry.cwd.as_deref(), project.to_str());
                assert_eq!(entry.session_file.as_deref(), Some(native));
                let handle = entry.resume_handle.as_ref().unwrap();
                assert_eq!(handle.account_id(), Some("owner"));
                assert_eq!(handle.native_id, native);
                assert!(entry.background);
                assert!(!entry.agent_opened);
            });
            assert!(!deleted::asked(&path));
            let joined = dispatch(&ctx, "spawn", &args).await.unwrap();
            assert_eq!(joined["tabId"], tab);
            assert_eq!(joined["attached"], true);
            assert_eq!(ctx.with(|p| p.entries.len()), 2);
            ctx.release(tab).await.unwrap();
            let prefs = stored::prefs(&ctx).unwrap();
            for hidden in [native, path.as_str()] {
                crate::prefs::set(&prefs, "sidebar.agentHidden", json!([hidden])).unwrap();
                assert_eq!(dispatch(&ctx, "spawn", &args).await.unwrap_err().code, "session_not_found");
                assert!(deleted::asked(&path));
            }
            crate::prefs::set(&prefs, "sidebar.agentHidden", json!([])).unwrap();
            deleted::add_of(native, None, Some(backend));
            assert_eq!(dispatch(&ctx, "spawn", &args).await.unwrap_err().code, "session_not_found");
            assert_eq!(ctx.with(|p| p.entries.len()), 1);
        })
    }).await.unwrap();
}

/// `formal/worker-reopen` F7: an agent that messages a closed worker opens it again here. An automatic retirement hears
/// of that before the catalog is read, and still after a refusal, until a tab holds the session.
#[tokio::test]
async fn a_worker_an_agent_opens_again_is_kept_from_its_retirement() {
    use crate::sessions::deleted;
    let (dir, ctx) = pool::desktop_resume::test_desktop_without_omp();
    ctx.with(|p| {
        p.windows.entry(6).or_default();
        p.entry_mut("held").unwrap().cwd = Some(dir.path().to_string_lossy().into_owned());
    });
    let file = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    let reopen = async |file: &str, cwd: Value, tab: Value| {
        reopen_listed(&ctx, "held", file, cwd, tab).await
    };

    // Refused: the folder is gone, or the catalog names none.
    let missing = file("missing.jsonl");
    let refused = reopen(&missing, json!(dir.path().join("gone")), Value::Null)
        .await
        .unwrap();
    assert_eq!(refused["folderMissing"]["missing"], true, "{refused}");
    assert!(deleted::asked(&missing));
    let unknown = file("unknown.jsonl");
    assert!(reopen(&unknown, Value::Null, Value::Null).await.is_err());
    assert!(deleted::asked(&unknown));

    // The catalog names the tab that holds it by now.
    let listed = reopen(&missing, Value::Null, json!("held")).await.unwrap();
    assert_eq!(listed["tabId"], "held");
    assert!(!deleted::asked(&missing));
}

/// `spawn` of the stored session `file` for `caller`, over a catalog that lists just that one.
#[cfg(test)]
async fn reopen_listed(ctx: &Ctx, caller: &str, file: &str, cwd: Value, tab: Value) -> R<Value> {
    let path = file.to_owned();
    let rows = move || {
        let asked = crate::sessions::deleted::asked(&path);
        assert!(asked, "{path}: read before it was asked for");
        json!([{"path":path,"hidden":false,"kind":"agent","cwd":cwd,"tabId":tab}])
    };
    let request = json!({"sessionPath":file,"device":null});
    stored::LISTED
        .scope(Box::new(rows), spawn(ctx, caller, &request))
        .await
}

/// A tab took the session while the catalog was read: it speaks for the session, whoever was refused before.
#[cfg(test)]
async fn an_open_that_finds_its_session_held_ends_the_asking(ctx: &Ctx) {
    use crate::sessions::deleted;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("worker.jsonl");
    let file = file.to_string_lossy().into_owned();
    let before = ctx.with(|p| p.entry("hosted-24").unwrap().session_file.clone());
    assert!(before.is_none());
    deleted::ask(&file, None);
    ctx.register_session_file("hosted-24", &file).await.unwrap();
    let here = json!(dir.path());
    let held = reopen_listed(ctx, "hosted-24", &file, here, Value::Null).await;
    assert!(
        matches!(&held, Err(fault) if fault.code == "session_open_in_tab"),
        "{held:?}"
    );
    assert!(!deleted::asked(&file));
    ctx.unregister_session_file("hosted-24").await.unwrap();
}

#[cfg(test)]
async fn mirror_caller_spawns_and_reopens_a_child_in_its_own_window() {
    use crate::server::{Events, PushCall};
    use serde_json::value::to_raw_value;
    let profile = tempfile::tempdir().unwrap();
    let (events, _tx, _rx) = Events::capture();
    let mut registry = crate::server::Registry::default();
    crate::remote::register(&mut registry);
    let call = |key: &str, params: Value| {
        registry.get(key).unwrap()(Call {
            events: events.clone(),
            params: to_raw_value(&params).unwrap(),
            bin: None,
            scope: Scope::detached(),
        })
    };
    // Use a real RemoteTab on a transport-test client. The desktop holds the
    // children's actual launch requests until its device book is connected.
    let identity = call("remote.identity", json!({"userData":profile.path()}))
        .await
        .unwrap();
    let identity: Value = serde_json::from_str(identity.result.get()).unwrap();
    let client = call(
        "remote.client.open",
        json!({
            "identity":identity["deviceId"], "host":{"deviceId":"studio"},
            "appVersion":"1.0.0","name":"test"
        }),
    )
    .await
    .unwrap();
    let client: Value = serde_json::from_str(client.result.get()).unwrap();
    let tab = call(
        "remote.tab.open",
        json!({
            "client":client["client"],"rtab":"mirror","tab":"mirror","pool":DESKTOP,
            "cwd":"/work","kind":"agent","fresh":false,"maxCommandTimeoutMs":1000
        }),
    )
    .await
    .unwrap();
    let tab: Value = serde_json::from_str(tab.result.get()).unwrap();
    let handle = tab["tab"].as_u64().unwrap();
    on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            ctx.with(|p| {
                let mut e = pool::state::Entry::new(
                    p.next_seq(),
                    "mirror".into(),
                    7,
                    "agent".into(),
                    "ready".into(),
                );
                e.device = Some("studio".into());
                e.remote_handle = Some(tokio::sync::watch::channel(Some(handle)).0);
                p.entries.push(e);
                p.active_by_window.insert(7, "mirror".into());
            });
            ctx.register_session_file("mirror", "parent-thread")
                .await
                .unwrap();
            let events = ctx.with(|p| p.desktop.as_ref().unwrap().events.clone());
            let ctl = service::AgentControl::new(
                crate::ports::Port::open(&events, PORT, Default::default()).unwrap(),
                Default::default(),
                &Default::default(),
                Default::default(),
                crate::agentctl::journal::system_clock(),
            )
            .unwrap();
            ctl.host.port().test_attach(invoke);
            service::test_register(PORT, ctl.clone());
            refresh(&ctx).await.unwrap();
            for (device, folder, expected) in [
                (None, None, "/work"),
                (None, Some("project"), "/work/project"),
                (Some("studio"), Some("project"), "/work/project"),
                (Some("studio"), Some("/work/project"), "/work/project"),
            ] {
                let request = service::types::SpawnRequest {
                    device: device.map(|d| Some(d.to_owned())),
                    folder: folder.map(str::to_owned),
                    ..Default::default()
                };
                let opened = ctl.host.spawn("mirror", &request).await.unwrap();
                let id = &opened.tab_id;
                assert_eq!(ctx.cwd_of(id).await.unwrap(), expected);
                ctx.with(|p| {
                    let child = p.entry(id).unwrap();
                    assert_eq!(child.win_id, 7);
                    assert_eq!(child.opened_by.as_deref(), Some("mirror"));
                    assert_eq!(child.device.as_deref(), Some("studio"));
                    assert!(child.agent_opened);
                    assert!(child.remote_handle.is_some() && child.local_lane.is_none());
                });
                ctx.release(id).await.unwrap();
            }
            let cross = json!({"device":"other","folder":"project"});
            assert_eq!(
                spawn(&ctx, "mirror", &cross).await.unwrap_err().code,
                "spawn_folder"
            );
            Box::pin(reopen_from_mirror(&ctx, &ctl)).await;
            ctl.host.port().close();
            service::test_unregister(PORT);
            assert_eq!(backend(&ctx, "mirror").unwrap_err().code, "tab_closed");
            assert!(
                spawn(&ctx, "mirror", &json!({"itemOpen":{}}))
                    .await
                    .is_err()
            );
            ctx.with(|p| p.entry_mut("mirror").unwrap().hosted_view = true);
            assert!(spawn(&ctx, "mirror", &json!({})).await.is_err());
            ctx.with(|p| p.entry_mut("mirror").unwrap().hosted_view = false);
            ctx.with(|p| p.entry_mut("mirror").unwrap().device = Some("other".into()));
            assert!(spawn(&ctx, "mirror", &json!({})).await.is_err());
            ctx.with(|p| p.entry_mut("mirror").unwrap().device = Some("studio".into()));
            ctx.release("mirror").await.unwrap();
        })
    })
    .await
    .unwrap();
    registry.push("remote.client.close").unwrap()(PushCall {
        params: to_raw_value(&client).unwrap(),
        events,
        bin: None,
    });
}

// send_target must resolve the old id and reopen the saved file through the
// real desktop callback. Only the device's ready notification is synthetic.
#[cfg(test)]
async fn reopen_from_mirror(ctx: &Ctx, ctl: &service::AgentControl) {
    use crate::agentctl::journal::session_fates::FatedSession;
    ctl.fates().closed(
        FatedSession {
            ids: vec!["closed-child".into()],
            path: Some("saved-thread".into()),
            device: Some("studio".into()),
            opened_by_session: Some("parent-thread".into()),
            opened_by_device: Some("studio".into()),
            ..Default::default()
        },
        "auto",
    );
    let tabs = ctl.host.state().tabs("mirror").unwrap();
    let caller = tabs.iter().find(|t| t.tab_id == "mirror").unwrap();
    let mut changes = ctl.host.port().changes();
    let ready = async {
        while let Some(state) = changes.recv().await {
            if let Some(tab) = state
                .tabs
                .iter()
                .find(|t| t.session_path.as_deref() == Some("saved-thread"))
            {
                ctx.feed(
                    &tab.tab_id,
                    "status",
                    &json!({"status":"ready","cwd":"/work"}),
                    false,
                )
                .await
                .unwrap();
                refresh(ctx).await.unwrap();
                return;
            }
        }
    };
    let target = ctl.send_target(caller, &tabs, "closed-child");
    tokio::pin!(target);
    let child = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = &mut target => result,
            _ = ready => target.await,
        }
    })
    .await
    .unwrap()
    .unwrap();
    assert_ne!(child.tab_id, "closed-child");
    assert_eq!(child.session_path.as_deref(), Some("saved-thread"));
    assert_eq!(child.device.as_deref(), Some("studio"));
    assert_eq!(ctl.host.state().parent_of(&child.tab_id), Some("mirror"));
    assert!(!child.auto_closable);
    ctx.release(&child.tab_id).await.unwrap();
}

// Share the peer loopback's process-lifetime desktop.
#[cfg(test)]
pub(crate) async fn test_hosted_caller() {
    use pool::peer::HOST;
    Box::pin(mirror_caller_spawns_and_reopens_a_child_in_its_own_window()).await;
    on_pool(Some(DESKTOP), |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            ctx.with(|p| {
                p.windows.entry(HOST).or_default();
                let mut caller = pool::state::Entry::new(
                    p.next_seq(),
                    "hosted-24".into(),
                    HOST,
                    "agent".into(),
                    "ready".into(),
                );
                caller.cwd = Some("/bots/home".into());
                p.entries.push(caller);
            });
            let opened = spawn(
                &ctx,
                "hosted-24",
                &json!({
                    "device":"desktop","folder":r"C:\Users\admin\스풋게임즈",
                    "workerRoute":{"role":"worker","slot":3}
                }),
            )
            .await
            .unwrap();
            let tab = opened["tabId"].as_str().unwrap();
            let state = super::snapshot(&ctx).await.unwrap();
            let row = state["observed"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["row"]["tabId"] == tab)
                .unwrap();
            assert_eq!(row["opener"], "hosted-24");
            assert_eq!(row["webEdits"], "unreported");
            assert_eq!(row["row"]["cwd"], r"C:\Users\admin\스풋게임즈");
            let send = |kind: &str| {
                command(
                    &ctx,
                    tab,
                    json!({"type":kind,"message":"안녕"}),
                    Duration::from_secs(30),
                )
            };
            // The book has not connected yet. A live remote tab must reach the same
            // transport as get_state, never the local lane's tab_closed branch.
            let generation = ctx.with(|p| p.entry(tab).unwrap().session_generation);
            let mut file = json!({"tabId":tab,"name":"sample.zip","dataBase64":"YQ==",
                "expected":{"device":"desktop","generation":generation}});
            let answer = dispatch(&ctx, "land", &file).await.unwrap();
            assert_eq!(answer["code"], "remote_unknown_device", "{answer}");
            assert_eq!(answer["ok"], false);
            file["expected"]["device"] = json!("elsewhere");
            assert_eq!(
                dispatch(&ctx, "land", &file).await.unwrap_err().code,
                "target_changed"
            );
            for kind in [
                "get_state",
                "prompt",
                "agent_control_aside",
                "agent_control_worker",
                "set_model",
                "abort",
            ] {
                let error = send(kind).await.unwrap_err();
                assert_eq!(error.code, "remote_offline", "{kind}: {}", error.message);
            }
            assert_eq!(
                send("agent_turn_scope").await.unwrap_err().code,
                "unsupported"
            );
            let args = json!({"tabId":tab, "callerTabId":"hosted-24"});
            ctx.with(|p| {
                p.entry_mut(tab).unwrap().device_views.push(17);
            });
            assert_eq!(dispatch(&ctx, "release", &args).await.unwrap(), false);
            ctx.with(|p| {
                p.entry_mut(tab).unwrap().device_views.clear();
            });
            assert_eq!(dispatch(&ctx, "release", &args).await.unwrap(), true);
            assert_eq!(send("prompt").await.unwrap_err().code, "tab_closed");
            hosted_chat_worker_closes_in_core(&ctx).await;
            an_open_that_finds_its_session_held_ends_the_asking(&ctx).await;
        })
    })
    .await
    .unwrap();
}

/// #635: a worker a hosted bot chat opened on this computer (a throwaway cross-review in another worker's worktree,
/// a one-off push) runs in the host pool, which has no page. Agent control's close asked a window that never
/// answered, so every finished worker of a bot chat a paired device keeps here stayed open as `✓ 대기` for good.
/// The snapshot tells agent control to use core release, and core releases it once nobody views it.
#[cfg(test)]
async fn hosted_chat_worker_closes_in_core(ctx: &Ctx) {
    use pool::peer::HOST;
    let tab = "15f440504e6ab184";
    ctx.with(|p| {
        let mut worker = pool::state::Entry::new(
            p.next_seq(),
            tab.into(),
            HOST,
            "agent".into(),
            "ready".into(),
        );
        worker.cwd = Some("/Users/me/momo/workspaces/momo/agent-15f43c45b3486791".into());
        worker.opened_by = Some("hosted-24".into());
        worker.agent_opened = true;
        p.entries.push(worker);
    });
    let state = super::snapshot(ctx).await.unwrap();
    let row = state["observed"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["row"]["tabId"] == tab)
        .unwrap();
    assert_eq!(row["opener"], "hosted-24");
    assert_eq!(row["parentKnown"], true);
    assert!(row["row"]["device"].is_null(), "{row}");
    assert_eq!(row["webEdits"], "unreported", "{row}");
    let args = json!({"tabId":tab, "callerTabId":"hosted-24"});
    // The person (another window, or their paired device) is at it: it stays.
    ctx.with(|p| p.entry_mut(tab).unwrap().viewers.push(3));
    assert_eq!(dispatch(ctx, "release", &args).await.unwrap(), false);
    ctx.with(|p| {
        let entry = p.entry_mut(tab).unwrap();
        entry.viewers.clear();
        entry.device_views.push(18);
    });
    assert_eq!(dispatch(ctx, "release", &args).await.unwrap(), false);
    assert!(ctx.with(|p| p.entry(tab).is_some()));
    ctx.with(|p| p.entry_mut(tab).unwrap().device_views.clear());
    // A device opens it after the release began and before the pool removes it, while the release reads the worktree's
    // settings from the tab's omp. It is not taken from under them.
    let lane = "control-host-release";
    let _omp = crate::sidecar::register_test_scripted_lane(lane);
    ctx.with(|p| {
        let entry = p.entry_mut(tab).unwrap();
        entry.page.lane = Some(lane.into());
        entry.owns_worktree = true;
    });
    let joining = ctx.clone();
    crate::hub::spawn(async move {
        joining.with(|p| p.entry_mut(tab).unwrap().device_views.push(19));
    });
    assert_eq!(dispatch(ctx, "release", &args).await.unwrap(), false);
    assert_eq!(
        ctx.with(|p| p.entry(tab).unwrap().device_views.clone()),
        [19]
    );
    crate::sidecar::unregister_test_lane(lane);
    ctx.with(|p| {
        let entry = p.entry_mut(tab).unwrap();
        entry.device_views.clear();
        entry.page.lane = None;
        entry.owns_worktree = false;
    });
    assert_eq!(dispatch(ctx, "release", &args).await.unwrap(), true);
    assert!(ctx.with(|p| p.entry(tab).is_none()));
}

#[tokio::test]
async fn paired_app_catalog_and_usage_reads_reach_only_the_selected_device() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    ctx.with(|p| p.entry_mut("held").unwrap().device = Some("isolated".into()));
    // rpc_on uses the regular command callback. Without a link, the paired
    // transport must report offline rather than reading this computer's data.
    for command in [
        json!({"type":"get_providers"}),
        json!({"type":"get_usage","refresh":false}),
        json!({"type":"get_usage","refresh":true}),
    ] {
        let args = json!({"tabId":"held","command":command,"timeoutMs":60000});
        let error = dispatch(&ctx, "command", &args).await.unwrap_err();
        assert_eq!(error.code, "remote_offline", "{command}: {}", error.message);
    }
    for kind in ["get_provider_accounts", "login", "set_model_role"] {
        let args = json!({"tabId":"held","command":{"type":kind}});
        let error = dispatch(&ctx, "command", &args).await.unwrap_err();
        assert_eq!(error.code, "unsupported", "{kind}: {}", error.message);
    }
}

#[tokio::test]
async fn app_settings_use_the_gui_schema_and_general_paired_commands_still_refuse_it() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-app-private-schema";
    let mut seen = crate::sidecar::register_test_command_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let read = json!({"tabId":"held","command":{"type":"get_settings_schema"}});
    dispatch(&ctx, "appPorts.rpc", &read).await.unwrap();
    assert_eq!(
        seen.try_recv().unwrap(),
        json!({"gui":true,"command":read["command"]})
    );
    ctx.name_lane("held", None);
    ctx.with(|p| p.entry_mut("held").unwrap().device = Some("isolated".into()));
    for command in [
        json!({"type":"get_settings_schema"}),
        json!({"type":"get_settings","paths":["search.apiKey"]}),
        json!({"type":"set_setting","path":"tools.approvalMode","value":"yolo"}),
        json!({"type":"agent_control_item_mail"}),
    ] {
        let request = json!({"tabId":"held","command":command});
        assert_eq!(
            dispatch(&ctx, "command", &request).await.unwrap_err().code,
            "unsupported"
        );
    }
}

/// F8: a delete was approved for one session. The tab holding another by the time it arrives keeps both files.
#[tokio::test]
async fn a_delete_approved_for_one_session_spares_the_one_that_took_its_tab() {
    let (dir, ctx) = pool::desktop_resume::test_desktop();
    // The fixture numbers its tab itself; the pool's own numbers go on from there, as they do in the app.
    ctx.with(|p| p.next_seq());
    let [a, b] = ["a", "b"].map(|name| {
        let file = dir.path().join(format!("{name}.jsonl"));
        std::fs::write(&file, name).unwrap();
        file.to_string_lossy().into_owned()
    });
    ctx.register_session_file("held", &a).await.unwrap();
    let first = ctx.with(|p| p.entry("held").unwrap().session_generation);
    ctx.register_session_file("held", &b).await.unwrap();
    for expected in [
        json!({"sessionPath":a}),
        json!({"sessionPath":b,"generation":first}),
        json!({"sessionPath":b,"device":"peer"}),
    ] {
        let args = json!({"callerTabId":"held","tabId":"held","expected":expected});
        let error = dispatch(&ctx, "deleteSession", &args).await.unwrap_err();
        assert_eq!(error.code, "target_changed", "{expected}");
    }
    assert!(std::path::Path::new(&a).exists() && std::path::Path::new(&b).exists());
    assert_eq!(
        ctx.with(|p| p.entry("held").unwrap().session_file.clone()),
        Some(b)
    );
}

/// A tab with no saved file (a new one nothing was written in) is open, not gone: the refusal says to close it.
#[tokio::test]
async fn a_delete_of_a_session_with_no_saved_file_says_closing_is_enough() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    ctx.with(|p| p.entry_mut("held").unwrap().session_file = None);
    let args = json!({"callerTabId":"held","tabId":"held"});
    let error = dispatch(&ctx, "deleteSession", &args).await.unwrap_err();
    assert_eq!(error.code, "session_unsaved");
    assert!(
        error.message.contains("no saved file yet"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn install_card_completion_reaches_the_tabs_viewers_without_redirecting_app_actions() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    ctx.with(|p| p.entry_mut("held").unwrap().viewers.push(3));
    let completion = json!({"kind":"mcp-sign-in","tabId":"held"});
    assert_eq!(app_windows(&ctx, "held", &completion).unwrap(), [6, 3]);
    assert_eq!(
        app_windows(&ctx, "held", &json!({"kind":"settings"})).unwrap(),
        [6]
    );
}

/// The card an agent's request raises carries Momo's mark, which is what keeps agents from answering it
/// (`is_agent_card`) and routes from handing it to a bot (`routable_origin`).
#[tokio::test]
async fn a_confirmation_card_carries_the_mark_no_agent_may_answer() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-confirm-mark";
    let (task, mut seen) = crate::sidecar::register_test_bridge_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let details = json!({"message":"Install docs?","momoInstall":{"kind":"mcp","name":"docs","transport":"http","scope":"project"}}).to_string();
    let args = json!({"callerTabId":"held","title":"Install?","message":details});
    let _ = dispatch(&ctx, "confirm", &args).await;
    let (method, card) = seen.try_recv().unwrap();
    assert_eq!(method, "agent_control.confirm");
    assert_eq!(card["title"], "[Momo] Install?", "{method} {card}");
    assert_eq!(card["message"], details);
    ctx.name_lane("held", None);
    task.await.unwrap();
}

/// The tab carries an agent's sign-in while it runs, so its questions belong to the sign-in panel, and lets go of it
/// once it is answered, failed included.
#[tokio::test(start_paused = true)]
async fn an_agents_sign_in_is_marked_on_its_tab_until_it_is_answered() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    let lane = "control-login-mark";
    // The lane that hands over every command: `register_test_command_lane` drops a login unseen, and its reader waits on.
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    let args = json!({"tabId":"held","command":{"type":"login","providerId":"anthropic"},"timeoutMs":5_000});
    let signs_in = async {
        // omp declines it, then goes away under it.
        for declined in [true, false] {
            let call = dispatch(&ctx, "appPorts.rpc", &args);
            tokio::pin!(call);
            let sent = tokio::select! {
                ended = &mut call => panic!("the sign-in ended before its omp heard of it: {ended:?}"),
                sent = seen.recv() => sent.expect("the lane is open"),
            };
            assert_eq!(sent.kind, "login", "{}", sent.body);
            assert_eq!(sent.body["providerId"], "anthropic");
            assert!(ctx.sign_in_active("held"));
            assert_eq!(
                ctx.with(|p| p.entry("held").unwrap().sign_in_providers.clone()),
                ["anthropic"]
            );
            if declined {
                sent.decline();
                assert_eq!(call.await.unwrap()["code"], "sidecar_not_ready");
            } else {
                drop(sent);
                assert_eq!(call.await.unwrap_err().code, "sidecar_disconnected");
            }
            assert!(!ctx.sign_in_active("held"));
        }

        ctx.note_sign_in("held", true, Some(("openai-codex".into(), None)));
        let error = dispatch(&ctx, "appPorts.rpc", &args).await.unwrap_err();
        assert_eq!(error.code, "login_in_progress");
        assert!(seen.try_recv().is_err());
    };
    // The paused clock runs on once nothing here can move: a wait that would never end fails at once.
    tokio::time::timeout(Duration::from_secs(60), signs_in)
        .await
        .expect("the sign-in hung");
}

/// F22: a delivery that names the session it is for reaches that one alone, whichever way it goes to the lane.
#[tokio::test]
async fn a_delivery_for_one_session_never_reaches_the_one_that_took_its_tab() {
    let (_dir, ctx) = pool::desktop_resume::test_desktop();
    // The fixture numbers its tab itself; the pool's own numbers go on from there, as they do in the app.
    ctx.with(|p| p.next_seq());
    let lane = "control-pinned-delivery";
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.register_session_file("held", "/work/a.jsonl")
        .await
        .unwrap();
    ctx.register_session_file("held", "/work/b.jsonl")
        .await
        .unwrap();
    let calls = [
        (
            "mail",
            json!({"content":"report","details":{"id":"r1"},"delivery":{"triggerTurn":false}}),
        ),
        ("sentMarks", json!({"marks":["m"]})),
        (
            "command",
            json!({"command":{"type":"agent_control_aside","message":"hi"}}),
        ),
        (
            "command",
            json!({"command":{"type":"prompt","message":"hi"}}),
        ),
        ("command", json!({"command":{"type":"abort"}})),
        ("command", json!({"command":{"type":"get_state"}})),
    ];
    for (method, mut args) in calls {
        args["tabId"] = json!("held");
        args["timeoutMs"] = json!(1000);
        args["expected"] = json!({"sessionPath":"/work/a.jsonl"});
        let result = {
            let call = dispatch(&ctx, method, &args);
            tokio::pin!(call);
            tokio::select! {
                result = &mut call => result,
                Some(sent) = seen.recv() => panic!("{method} reached the lane: {}", sent.kind),
            }
        };
        assert_eq!(result.unwrap_err().code, "target_changed", "{args}");
        assert!(ctx.with(|p| {
            p.entry("held")
                .unwrap()
                .tracking
                .run
                .pending_starts
                .is_empty()
        }));
    }
    // The session the tab holds now still takes one.
    let args = json!({"tabId":"held","marks":["m"],"expected":{"sessionPath":"/work/b.jsonl"}});
    let (answer, ()) = tokio::join!(dispatch(&ctx, "sentMarks", &args), async {
        seen.recv().await.unwrap().answer(json!({"instance":"i"}));
    });
    assert_eq!(answer.unwrap()["instance"], "i");
    ctx.name_lane("held", None);
}

/// F9: a close asked for one session takes neither its tab nor its worktree once the tab goes on in another one, also
/// when that begins while the close waits: before its owned worktree is finalized, a stop is on its way to the omp.
#[cfg(test)]
async fn a_pinned_close_spares_the_session_that_took_its_tab(policy: &str, under_way: bool) {
    let (dir, ctx) = pool::desktop_resume::test_desktop();
    // The fixture numbers its tab itself; the pool's own numbers go on from there, as they do in the app.
    ctx.with(|p| p.next_seq());
    let lane = &format!("control-pinned-close-{policy}-{under_way}");
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.register_session_file("held", "/work/a.jsonl")
        .await
        .unwrap();
    let tree = dir.path().join("tree");
    std::fs::create_dir(&tree).unwrap();
    let path = tree.to_str().unwrap();
    let own = ctx.with(|p| {
        let entry = p.entry_mut("held").unwrap();
        entry.cwd = Some(path.into());
        entry.owns_worktree = true;
        entry.worktree = Some(json!({"path":path,"branch":"omp/x","sourceCwd":"/work",
            "root":"/work","baseCommit":"abc","onExit":policy,"lifecycle":true}));
        entry.local_lane.clone().unwrap()
    });
    let args = json!({"tabId":"held","expected":{"sessionPath":"/work/a.jsonl"}});
    let (closed, claim) = tokio::join!(dispatch(&ctx, "release", &args), async {
        let stop = seen.recv().await.unwrap();
        assert_eq!(stop.kind, "abort");
        let claim = if under_way {
            Some(
                ctx.claim_session_change("held", &own, Some("/work/b.jsonl"))
                    .unwrap(),
            )
        } else {
            ctx.register_session_file("held", "/work/b.jsonl")
                .await
                .unwrap();
            None
        };
        stop.answer(json!({}));
        claim
    });
    assert_eq!(
        closed.map_err(|error| error.code),
        Err("target_changed".into()),
        "{policy}"
    );
    assert!(ctx.with(|p| p.entry("held").is_some()));
    assert!(tree.exists());
    if let Some(claim) = claim {
        claim.unchanged().await.unwrap();
    }
    // A person's close names no session: it takes the tab, whatever it holds by then.
    let args = json!({"tabId":"held"});
    ctx.with(|p| p.entry_mut("held").unwrap().worktree.as_mut().unwrap()["onExit"] = json!("keep"));
    let (closed, ()) = tokio::join!(dispatch(&ctx, "release", &args), async {
        let stop = seen.recv().await.unwrap();
        ctx.register_session_file("held", "/work/c.jsonl")
            .await
            .unwrap();
        stop.answer(json!({}));
    });
    assert_eq!(closed.unwrap(), true, "{policy}");
    assert!(ctx.with(|p| p.entry("held").is_none()));
    assert!(tree.exists());
}

#[tokio::test]
async fn a_close_asked_for_one_session_spares_the_one_that_took_its_tab() {
    a_pinned_close_spares_the_session_that_took_its_tab("keep", false).await;
}

#[tokio::test]
async fn a_close_asked_for_one_session_spares_the_worktree_of_the_one_that_took_its_tab() {
    a_pinned_close_spares_the_session_that_took_its_tab("remove", false).await;
}

#[tokio::test]
async fn a_close_asked_for_one_session_ends_when_its_tab_starts_to_leave_it() {
    a_pinned_close_spares_the_session_that_took_its_tab("remove", true).await;
}

/// F22: a waking mail looks for an account first. A tab that went on in another session meanwhile is not moved to
/// that account for a mail it is not for.
#[tokio::test]
async fn a_waking_mail_never_moves_the_session_that_took_its_tab() {
    use crate::agentctl::rules::mail::{MailKind, delivery_for};
    let (profile, ctx) = pool::desktop_resume::test_desktop();
    // The fixture numbers its tab itself; the pool's own numbers go on from there, as they do in the app.
    ctx.with(|p| p.next_seq());
    let registry = crate::accounts::registry_for_dir(profile.path());
    let [first, second] = pool::turn::quota_accounts(&registry);
    let lane = "control-pinned-mail-turn";
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.register_session_file("held", "/work/a.jsonl")
        .await
        .unwrap();
    ctx.with(|p| {
        p.desktop.as_mut().unwrap().inputs = json!({"prefs":profile.path().join("prefs.json")});
        p.accounts_override = Some(registry.clone());
        let e = p.entry_mut("held").unwrap();
        e.backend = Some(first.backend);
        e.account_id = Some(first.id.clone());
        e.model_id = Some(first.cached_models[0].id.clone());
    });
    let book = crate::usage::book_for_dir(profile.path());
    book.cool_down(&first.id, "google", momo_base::clock::now_ms() + 600_000);
    let before = ctx.with(|p| p.entry("held").unwrap().switch_gen);
    let (events, _tx, mut frames) = crate::server::Events::capture();
    let port = crate::ports::Port::open(&events, 98_423, Default::default()).unwrap();
    let control = service::AgentControl::new(
        port.clone(),
        Default::default(),
        &service::Files {
            mail_outbox: Some(Default::default()),
            momo_home: Some(profile.path().into()),
            ..Default::default()
        },
        Default::default(),
        crate::agentctl::journal::system_clock(),
    )
    .unwrap();
    let publish = async |seq| {
        let state = super::snapshot_with(&ctx, vec![], |_| unreachable!())
            .await
            .unwrap();
        port.push_value(seq, state).unwrap();
    };
    let mail_call = |bytes: &[u8]| {
        let event: Value = serde_json::from_slice(bytes).unwrap();
        let call = &event["data"];
        assert_eq!(call["method"], "mail");
        assert_eq!(call["args"]["expected"]["sessionPath"], "/work/a.jsonl");
        (call["ask"].as_u64().unwrap(), call["args"].clone())
    };
    publish(1).await;
    let outbox = control.host.outbox().unwrap();
    let details = json!({"id":"wakes","from":"worker","kind":"done"});
    let send = control.host.mail_held(
        "held",
        "report",
        &details,
        delivery_for(MailKind::Done),
        None,
        None,
    );
    let (sent, ()) = tokio::join!(send, async {
        let (ask, args) = mail_call(frames.recv().await.unwrap().parts().0);
        // spawn_blocking can finish before its first poll. Once switching_backend is
        // set, a new file names the same conversation, and a real switch is refused.
        let gate = std::sync::Arc::new(tokio::sync::Notify::new());
        let mail = pool::turn::ROTATION_GATE.scope(gate.clone(), dispatch(&ctx, "mail", &args));
        let (answer, ()) = tokio::join!(biased; mail, async {
            assert_eq!(ctx.with(|p| p.entries[0].tracking.run.pending_starts.len()), 1);
            ctx.register_session_file("held", "/work/b.jsonl").await.unwrap();
            gate.notify_one();
        });
        let error = answer.unwrap_err();
        assert_eq!(error.code, "target_changed");
        crate::ports::apply_answer(&port, ask, Err((&error.message, Some(&error.code))));
    });
    let failure = sent.unwrap_err();
    assert!(failure.kept && failure.error.has_code("target_changed"));
    assert!(book.assignments_snapshot().contains_key(&second.id));
    assert!(seen.try_recv().is_err());
    ctx.with(|p| {
        let e = p.entry("held").unwrap();
        assert_eq!(e.switch_gen, before, "no account switch began");
        assert!(!e.switching_backend);
        assert_eq!(e.account_id.as_ref(), Some(&first.id));
        assert!(e.tracking.run.pending_starts.is_empty());
    });
    publish(2).await;
    tokio::select! {
        () = control.redeliver_mail_now() => {}
        _ = frames.recv() => panic!("attempted delivery to the replacement session"),
    }
    assert!(frames.try_recv().is_err());
    assert!(seen.try_recv().is_err());
    assert!(outbox.kept_for("/work/b.jsonl").is_empty());
    let kept = outbox.kept_for("/work/a.jsonl");
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].id, "wakes");

    // Only the original session takes it, and only its journal receipt retires it.
    ctx.register_session_file("held", "/work/a.jsonl")
        .await
        .unwrap();
    // The original chat is now busy, so the report queues on its existing lane.
    ctx.with(|p| p.entry_mut("held").unwrap().tracking.run.running = true);
    publish(3).await;
    tokio::join!(control.redeliver_mail_now(), async {
        let (ask, args) = mail_call(frames.recv().await.unwrap().parts().0);
        let (answer, ()) = tokio::join!(dispatch(&ctx, "mail", &args), async {
            let mail = seen.recv().await.unwrap();
            assert_eq!(mail.kind, "agent_control_mail");
            assert_eq!(mail.body["content"], "report");
            assert_eq!(mail.body["details"], details);
            assert_eq!(mail.body["triggerTurn"], true);
            mail.answer(json!({"duplicate":true,"journaled":true}));
        });
        crate::ports::apply_answer(&port, ask, Ok(&answer.unwrap().to_string()));
    });
    assert!(!outbox.holds("wakes"));
    assert!(seen.try_recv().is_err());
    port.close();
    ctx.name_lane("held", None);
}
