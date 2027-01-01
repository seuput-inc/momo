//! Page turns stay on the pool and the selected lane, including the startup
//! wait and the preparation interval before the first agent event.
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::state::{Ctx, Entry};
use crate::server::Fault;
use crate::usage::rotation::{self, Request, RotationPhase, TriedRoute};

#[cfg(test)]
tokio::task_local! {
    /// Hold a completed account lookup before it can reserve the switch.
    pub(super) static ROTATION_GATE: std::sync::Arc<tokio::sync::Notify>;
}

/// Native boot has no SidecarPool to supply IPC_EVENTS and FRAME_TABLES.
/// Extension requests still go through the pool's ownership and answer routing.
pub(super) fn desktop_options(profile: &std::path::Path) -> Value {
    json!({
        "accountsDir": profile,
        "channels": {
            "TAB_STATUS": "tab:status",
            "WORKTREE_WAIT": "worktree:wait",
            "SIDECAR_STATUS": "sidecar:status",
            "TAB_LIST_CHANGED": "tab:list-changed",
            "EVENTS_BATCH": "rpc:events",
            "EXTENSION_UI": "extension-ui:request",
            "SIGN_IN_ENDED": "sign-in:ended",
            "SIGN_IN_RELAY": "sign-in:relay",
            "SUBAGENT_FRAMES": "subagent:frames",
            "COMMANDS_UPDATE": "commands:update",
            "CONFIG_UPDATE": "config:update",
            "PROMPT_RESULT": "prompt:result",
            "COMMAND_OUTPUT": "command:output",
            "SESSION_INFO_UPDATE": "session-info:update",
            "EXTENSION_ERROR": "extension:error",
            "LIVE_FRAME": "live:frame",
            "BTW_FRAME": "btw:frame",
            "MODEL_CATALOG_UPDATE": "model-catalog:update",
            "MODEL_WAIT_TOGETHER": "model-wait:together"
        },
        "frames": {
            "subagent": ["subagent_lifecycle", "subagent_progress", "subagent_event"],
            "forward": {
                "available_commands_update": "COMMANDS_UPDATE",
                "config_update": "CONFIG_UPDATE",
                "prompt_result": "PROMPT_RESULT",
                "command_output": "COMMAND_OUTPUT",
                "session_info_update": "SESSION_INFO_UPDATE",
                "extension_error": "EXTENSION_ERROR",
                "live_phase": "LIVE_FRAME",
                "live_levels": "LIVE_FRAME",
                "live_transcript": "LIVE_FRAME",
                "live_end": "LIVE_FRAME",
                "btw_delta": "BTW_FRAME",
                "btw_record": "BTW_FRAME",
                "model_catalog_update": "MODEL_CATALOG_UPDATE"
            }
        }
    })
}

#[test]
fn desktop_routes_agent_batches_and_stock_results_to_the_page_channels() {
    let options = desktop_options(std::path::Path::new("profile"));
    let channels = &options["channels"];
    let frames: super::page::FrameTables =
        serde_json::from_value(options["frames"].clone()).unwrap();
    let ipc = include_str!("../../../../../../src/shared/ipc-types.ts");
    for (key, name) in channels.as_object().unwrap() {
        assert!(ipc.contains(&format!("{key}: {name},")), "{key} = {name}");
    }
    for key in frames.forward.values() {
        assert!(channels[key].is_string(), "missing channel for {key}");
    }
    assert_eq!(channels["EVENTS_BATCH"], "rpc:events");
    assert_eq!(channels["EXTENSION_UI"], "extension-ui:request");
    assert_eq!(channels["SUBAGENT_FRAMES"], "subagent:frames");
    assert_eq!(channels["MODEL_WAIT_TOGETHER"], "model-wait:together");
    assert!(frames.subagent.contains("subagent_event"));
    assert_eq!(frames.forward["prompt_result"], "PROMPT_RESULT");
    assert_eq!(frames.forward["command_output"], "COMMAND_OUTPUT");
    assert!(!frames.forward.contains_key("extension_ui_request"));
}

/// A local page's turn is protected from close and delete before the core starts its async
/// quota, attachment and typed-message checks. The ticket never travels through the page.
#[derive(Clone)]
pub(crate) struct TurnTicket {
    pool: u64,
    win: i64,
    pub tab: String,
    token: u64,
    page_input: bool,
    /// The conversation the tab held when the turn was asked for (`Entry::session_generation`).
    session: u64,
}

pub(crate) enum PageTarget {
    Local(String),
    Hosted(String),
    Peer(String),
    Turn(TurnTicket),
}

/// Resolve the active or explicitly visible tab and protect a local submission
/// together, before any wait. No second lookup can redirect a turn to another tab.
pub(crate) async fn page_target(
    id: Option<u64>,
    win: i64,
    tab: Option<String>,
    turn: Option<Value>,
) -> Result<Option<PageTarget>, Fault> {
    super::on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(None) };
            let mut superseded = None;
            let selected = ctx.with(|pool| {
                let entry = Ctx::entry_for_window(pool, win, tab.as_deref())?;
                let tab = entry.tab_id.clone();
                if entry.hosted_view {
                    return Some((PageTarget::Hosted(tab), None));
                }
                if entry.device.is_some() {
                    return Some((PageTarget::Peer(tab), None));
                }
                if turn.is_none() {
                    return Some((PageTarget::Local(tab), None));
                }
                if !entry.is_starting() && (entry.local_lane.is_none() || entry.status != "ready") {
                    return None;
                }
                let entry = pool.entry_mut(&tab)?;
                let (ticket, cancelled) = TurnTicket::reserve(entry, ctx.out.id(), win);
                superseded = cancelled;
                Some((PageTarget::Turn(ticket), entry.command_start()))
            });
            let Some((target, startup)) = selected else {
                return Ok(None);
            };
            if let (PageTarget::Turn(ticket), Some(queue)) = (&target, superseded)
                && let Err(error) = ctx.finish_superseded(&ticket.tab, queue).await
            {
                ticket.clear(&ctx, true);
                return Err(error);
            }
            if let (PageTarget::Turn(ticket), Some(startup)) = (&target, startup)
                && let Err(error) = startup.settle(&ctx, win).await
            {
                ticket.clear(&ctx, true);
                return Err(error);
            }
            if let (PageTarget::Peer(tab), Some(command)) = (&target, turn.as_ref()) {
                // A remote tab still belongs to the person typing here. Its
                // host performs the local quota and bridge checks.
                let typed = ctx.with(|pool| {
                    let entry = pool.entry_mut(tab)?;
                    let peer = entry.remote_tab()?;
                    if peer.offline() || !peer.takes_commands() {
                        return None;
                    }
                    let typed = !crate::sidecar::typed_note(command, entry.busy()).is_null();
                    if typed {
                        entry.prompted += 1;
                    }
                    Some(typed)
                });
                if let Some(typed) = typed {
                    ctx.push(&json!({"k":"pageTurn","tab":tab,"command":command,"typed":typed}));
                    ctx.note_unstarted(tab, false).await?;
                }
            }
            Ok(Some(target))
        })
    })
    .await?
}

#[cfg(test)]
pub(crate) async fn reserve_turn(
    id: Option<u64>,
    win: i64,
    tab: Option<String>,
) -> Result<Option<TurnTicket>, Fault> {
    Ok(
        match page_target(id, win, tab, Some(json!({"type":"prompt"}))).await? {
            Some(PageTarget::Turn(ticket)) => Some(ticket),
            _ => None,
        },
    )
}

/// A cancelled caller must not clear a turn that already reached the lane. A known
/// refusal (including a slash command handled without an agent) releases its own token.
impl TurnTicket {
    pub async fn finish(&self, refused: bool) -> Result<(), Fault> {
        let ticket = self.clone();
        super::on_pool(Some(self.pool), move |ctx| {
            Box::pin(async move {
                if let Some(ctx) = ctx {
                    ticket.clear(&ctx, refused);
                }
            })
        })
        .await
    }

    fn clear(&self, ctx: &Ctx, refused: bool) {
        ctx.with(|pool| {
            if let Some(entry) = pool.entry_mut(&self.tab) {
                let run = &mut entry.tracking.run;
                if run
                    .pending_starts
                    .get(&self.token)
                    .is_some_and(|start| refused || !start.dispatched)
                {
                    run.cancel_pending_start(self.token);
                }
            }
        });
    }
}

fn disconnected() -> Fault {
    Fault::new("sidecar_not_connected", "Sidecar not connected")
}

type SelectionQueue = std::sync::Arc<tokio::sync::Mutex<()>>;

impl Entry {
    pub(super) fn supersede_quota(&mut self) -> Option<SelectionQueue> {
        self.cancel_quota_retry()
            .then(|| self.selection_queue.clone())
    }

    fn rotation_request(&self, error: Option<Value>) -> Option<Request> {
        Some(Request {
            account_id: self.account_id.clone()?,
            provider: self.sub_provider.clone(),
            model: self.model_id.clone(),
            phase: Some(if error.is_some() {
                RotationPhase::Error
            } else {
                RotationPhase::TurnStart
            }),
            error,
            ..Request::default()
        })
    }

    /// A provider can send the only usable code/reset in a notice before the
    /// final message. A successful retry, Stop or remote run never cools a local account.
    pub(super) fn terminal_rejection(&mut self, event: &Value, ended: bool) -> Option<Request> {
        if self.device.is_some() || self.hosted_view {
            return None;
        }
        let backend = self.backend.unwrap_or(crate::agent::BackendId::Omp);
        match event["type"].as_str() {
            Some("agent_start") => {
                self.quota_notice = None;
                if self.quota_retry.is_none() {
                    self.turn_ran_tool = false;
                }
            }
            Some("tool_execution_start" | "tool_execution_end") => self.turn_ran_tool = true,
            Some("message_end") if event["message"]["role"] == "toolResult" => {
                self.turn_ran_tool = true
            }
            Some("notice")
                if rotation::explicit(event, backend) || rotation::unavailable(event) =>
            {
                self.quota_notice = Some(event.clone());
            }
            _ => {}
        }
        if !ended || event["isTerminal"] == false {
            return None;
        }
        let notice = self.quota_notice.take();
        let outcome = self.tracking.last_outcome()?;
        if self.tracking.stopped || outcome["stopReason"] != "error" {
            self.pending_report_session = None;
            return None;
        }
        let terminal = json!({"message":outcome["errorMessage"]});
        let error = if rotation::auth_error(&terminal) {
            terminal
        } else {
            notice.unwrap_or(terminal)
        };
        if rotation::unavailable(&error) {
            if self.turn_ran_tool || event["ranTool"] == true {
                self.pending_report_session = None;
                return None;
            }
            // A replacement account only has the report in its handoff. A
            // further refusal there cannot repeat the original receipt.
            if event["pendingWorkerReport"] == true {
                self.pending_report_session = Some(self.session_generation);
            }
            let mut request = self.rotation_request(None)?;
            request.phase = Some(RotationPhase::Unavailable);
            return Some(request);
        }
        self.pending_report_session = None;
        if !rotation::explicit(&error, backend) {
            return None;
        }
        self.rotation_request(Some(error))
    }
}

impl TurnTicket {
    fn reserve(entry: &mut Entry, pool: u64, win: i64) -> (Self, Option<SelectionQueue>) {
        let cancelled = entry.supersede_quota();
        entry.stopped_continuation = false;
        let ticket = Self {
            pool,
            win,
            tab: entry.tab_id.clone(),
            token: entry.tracking.run.begin_pending_start(),
            page_input: false,
            session: entry.session_generation,
        };
        (ticket, cancelled)
    }

    pub(super) fn is_for(&self, session: u64) -> bool {
        self.session == session
    }

    /// Asked for in one conversation, a turn never starts in another: not while the tab is going on in one, and not
    /// after. Quota moves keep the conversation.
    fn same_session(&self, pool: &super::state::Pool) -> Result<(), Fault> {
        match pool.entry(&self.tab) {
            Some(e) if e.session_change.is_some() || e.session_generation != self.session => {
                Err(super::routes::session_changed())
            }
            _ => Ok(()),
        }
    }

    fn owns(&self, entry: &Entry) -> bool {
        entry.shown_in(self.win)
            && entry.device.is_none()
            && !entry.hosted_view
            && entry
                .tracking
                .run
                .pending_starts
                .get(&self.token)
                .is_some_and(|start| !start.dispatched)
    }

    /// A typed prompt that every route refuses is refused before it reaches the lane.
    async fn quota(&self, ctx: &Ctx) -> Result<(), Fault> {
        let Some(reset) = self.preflight(ctx).await? else {
            return Ok(());
        };
        let localized = ctx.ask("quotaStopped", json!({"reset":reset})).await.ok();
        Err(Fault::new(
            "preflight_rejected",
            localized
                .as_ref()
                .and_then(Value::as_str)
                .unwrap_or("This account has reached its usage limit.")
                .to_owned(),
        ))
    }

    /// The turn-start rotation: pick from the same account registry and usage book as an error failover and move the
    /// tab when it says so. `Some(reset)` when every route is spent. A concurrent manual selection wins, even when it
    /// switched away and back.
    async fn preflight(&self, ctx: &Ctx) -> Result<Option<Value>, Fault> {
        let mut refused = Vec::new();
        loop {
            let Some((registry, mut request, version, worker)) = ctx.with(|pool| {
                let entry = pool
                    .entry(&self.tab)
                    .filter(|entry| self.owns(entry) && !entry.busy())?;
                let request = entry.rotation_request(None)?;
                let mut worker = entry.worker_pool.clone();
                if let Some(worker) = &mut worker {
                    pool.worker_load(worker);
                }
                Some((
                    pool.accounts_override.clone(),
                    request,
                    entry.switch_gen,
                    worker,
                ))
            }) else {
                return Ok(None);
            };
            request.exclude_routes.clone_from(&refused);
            let routed = worker.is_some();
            let (decision, request, registry) = tokio::task::spawn_blocking(move || {
                let registry = registry.unwrap_or_else(crate::accounts::shared_registry);
                rotation::registered_for_worker(&registry, &request, worker.as_ref())
                    .map(|decision| (decision, request, registry))
            })
            .await
            .map_err(Fault::internal)??;
            #[cfg(test)]
            if let Ok(gate) = ROTATION_GATE.try_with(Clone::clone) {
                gate.notified().await;
            }
            if !ctx.with(|pool| {
                pool.entry(&self.tab).is_some_and(|e| {
                    self.owns(e)
                        && !e.switching_backend
                        && e.switch_gen == version
                        && e.account_id.as_ref() == Some(&request.account_id)
                })
            }) {
                return Err(disconnected());
            }
            // An account is chosen for one conversation. Nothing awaits between here and the switch's own reservation.
            ctx.with(|pool| self.same_session(pool))?;
            if decision["action"] == "stay" {
                return Ok(None);
            }
            if decision["action"] == "switch"
                && let Some(account) = decision["accountId"].as_str()
                && let Some((model, provider)) = request.selected_model(&decision)
            {
                if routed || ctx.with(|pool| pool.desktop.is_some()) {
                    let selection = crate::accounts::SetTabSelectionRequest {
                        tab_id: self.tab.clone(),
                        account_id: account.into(),
                        model_id: model.into(),
                        sub_provider: provider.map(str::to_owned),
                    };
                    if let Err(error) = super::selection::apply_selection(
                        ctx,
                        self.win,
                        &selection,
                        Some(self.token),
                    )
                    .await
                    {
                        if !Self::record_refused_target(&registry, &selection, &error)? {
                            return Err(error.into());
                        }
                        refused.push(TriedRoute {
                            account_id: selection.account_id,
                            provider: selection.sub_provider,
                            model: None,
                        });
                        continue;
                    }
                    super::rotation::say_switched(ctx, &self.tab, &decision).await;
                    return Ok(None);
                }
                if ctx
                    .set_tab_selection(self.win, &self.tab, account, model, provider)
                    .await?
                {
                    super::rotation::say_switched(ctx, &self.tab, &decision).await;
                    return Ok(None);
                }
            }
            if decision["authExpired"] == true || !refused.is_empty() {
                return Err(Fault::new(
                    "preflight_rejected",
                    super::rotation::sign_in_again(ctx).await,
                ));
            }
            return Ok(Some(decision["resetAtMs"].clone()));
        }
    }

    /// The replacement can reject its credentials before the lane becomes ready.
    /// A failure to read the old conversation says nothing about the replacement.
    fn record_refused_target(
        registry: &crate::accounts::AccountRegistry,
        selection: &crate::accounts::SetTabSelectionRequest,
        error: &super::selection::SelectionError,
    ) -> Result<bool, Fault> {
        let super::selection::SelectionError::Other(fault) = error else {
            return Ok(false);
        };
        if !rotation::auth_required(&fault.code, &fault.message) {
            return Ok(false);
        }
        rotation::record_rejection(
            registry,
            &Request {
                account_id: selection.account_id.clone(),
                provider: selection.sub_provider.clone(),
                model: Some(selection.model_id.clone()),
                error: Some(json!({"code":"authentication_error"})),
                ..Default::default()
            },
        )?;
        Ok(true)
    }

    /// Only the desktop, web and authenticated peer RPC paths opt in. Control tools,
    /// schedules also use tickets, without the person's provenance.
    pub(crate) fn with_page_input(mut self) -> Self {
        self.page_input = true;
        self
    }

    fn typed_note(&self, command: &Value, running: bool) -> Value {
        if !self.page_input
            || matches!(
                command["origin"]["surface"].as_str(),
                Some("retry" | "restore" | "continuation")
            )
        {
            return Value::Null;
        }
        crate::sidecar::typed_note(command, running)
    }

    pub async fn send(
        &self,
        command: Value,
        timeout: Duration,
        user_data: Option<PathBuf>,
        device: Option<String>,
    ) -> Result<Value, Fault> {
        let ticket = self.clone();
        let lease = super::peer::item::current_lease();
        super::on_pool(Some(self.pool), move |ctx| {
            Box::pin(async move {
                let ctx = ctx.ok_or_else(disconnected)?;
                ticket
                    .prepare(&ctx, command, timeout, user_data, device, lease)
                    .await
            })
        })
        .await?
    }

    async fn prepare(
        &self,
        ctx: &Ctx,
        mut command: Value,
        timeout: Duration,
        user_data: Option<PathBuf>,
        device: Option<String>,
        lease: Option<super::peer::item::Lease>,
    ) -> Result<Value, Fault> {
        let kind = command["type"].as_str().unwrap_or_default();
        if !crate::sidecar::LocalCommand::is_page_turn(kind) {
            return Err(Fault::invalid_params("Expected a turn submission"));
        }
        // Kept until the lane has a turn whose pictures or videos are made ready here, so the next cannot overtake it.
        let has_media = super::turn_media::wanted(&command);
        let order = super::turn_media::order(&self.tab)
            .await
            .filter(|_| has_media);
        ctx.wait_worker_setup(&self.tab).await?;
        if matches!(kind, "prompt" | "abort_and_prompt") {
            ctx.apply_bot_model(self.win, &self.tab, self.session, self.token)
                .await?;
            self.quota(ctx).await?;
        }
        let (lane, cwd, backend, upload_session) = ctx
            .with(|pool| {
                let entry = pool
                    .entry(&self.tab)
                    .filter(|e| self.owns(e) && e.status == "ready")?;
                Some((
                    entry.local_lane.clone()?,
                    entry.cwd.clone().unwrap_or_default(),
                    entry.backend.unwrap_or(crate::agent::BackendId::Omp),
                    entry.session_file.clone(),
                ))
            })
            .ok_or_else(disconnected)?;
        let stock = backend == crate::agent::BackendId::Omp;
        let target = lane.turn_target().await?;
        let text = command["message"].as_str().unwrap_or_default();
        if let Some(dir) = user_data.as_deref() {
            let gone =
                super::turn_uploads::for_turn(dir, &cwd, &command, backend, upload_session).await?;
            if !gone.is_empty() {
                return Err(Fault::new("attachment_gone", gone.join(", ")));
            }
        }
        let media = if has_media {
            Some(super::turn_media::prepare(&command, &cwd, user_data.as_deref(), backend).await)
        } else {
            None
        };
        let same_lane = |e: &Entry| e.local_lane.as_ref().is_some_and(|l| l.same_lane(&lane));
        let valid = |e: &&mut Entry| self.owns(e) && e.status == "ready" && same_lane(e);
        ctx.session_settled(&self.tab).await?;
        ctx.with(|pool| self.same_session(pool))?;
        let (note, session) = ctx
            .with(|pool| {
                let entry = pool.entry_mut(&self.tab).filter(valid)?;
                let note = self.typed_note(&command, entry.busy());
                if !note.is_null() {
                    entry.prompted += 1;
                }
                Some((note, entry.session_file.clone()))
            })
            .ok_or_else(disconnected)?;
        // The mirror's failover snapshot, control tools and bot thread observe
        // this turn. They never acknowledge or submit it.
        ctx.push(&json!({"k":"pageTurn","tab":self.tab,"session":session,"command":command,"typed":!note.is_null()}));
        ctx.note_unstarted(&self.tab, false).await?;
        if let Some(bridge) = target.bridge.as_ref().filter(|b| b.connected()) {
            let origin = match (device, user_data.as_deref()) {
                (Some(id), Some(dir)) => {
                    crate::hub::desktop::paired_origin(dir, &id).or_else(|| {
                        crate::web::store::stores(dir)
                            .devices
                            .get(&id)
                            .map(|d| json!({"deviceId":d.device_id,"name":d.name}))
                    })
                }
                (None, _) if std::env::var("MOMO_TEST_VIEWER_WINDOWS").as_deref() == Ok("1") => {
                    Some(
                        json!({"deviceId":format!("window-{}",self.win),"name":format!("Window {}",self.win)}),
                    )
                }
                _ => None,
            };
            if let Some(origin) = origin {
                let params = serde_json::value::to_raw_value(&json!({"origin":origin,"text":text}))
                    .map_err(Fault::internal)?;
                let _ = bridge
                    .request(
                        "prompt_origin_set",
                        Some(params),
                        Some(crate::sidecar::COMMAND_TIMEOUT),
                    )
                    .await;
            }
            if !note.is_null() {
                let params = serde_json::value::to_raw_value(&note).map_err(Fault::internal)?;
                let _ = bridge
                    .request(
                        "typed_prompt",
                        Some(params),
                        Some(Duration::from_millis(500)),
                    )
                    .await;
            }
        }
        // Stock owns its system skill list. Send only the matched procedures
        // with this prompt, after the original typed text has been observed.
        if stock
            && self.pool == super::DESKTOP
            && kind == "prompt"
            && let Ok(control) = crate::agentctl::service::instance(super::desktop_control::PORT)
            && let Some(enriched) = control
                .stock_skill_note(&self.tab, &cwd, session.as_deref(), text)
                .await
        {
            command["message"] = Value::String(enriched);
        }
        if let Some(media) = media {
            media.add(&mut command);
        }
        let id = format!("gui-m-page-{}", self.token);
        command["id"] = json!(id);
        command.as_object_mut().unwrap().remove("deliveryId");
        // Quota checks or the bridge can outlive the owner's short grant.
        if let Some(lease) = &lease {
            lease.verify(ctx).await?;
        }
        // The last wait: what follows reaches the lane before any later command that leaves the session.
        ctx.session_settled(&self.tab).await?;
        ctx.with(|pool| {
            self.same_session(pool)?;
            let entry = pool
                .entry_mut(&self.tab)
                .filter(valid)
                .ok_or_else(disconnected)?;
            entry
                .tracking
                .run
                .dispatch_pending_start(self.token, Some(id));
            Ok::<_, Fault>(())
        })?;
        let target = if !note.is_null() && command["type"] == "prompt" {
            target.with_person_prompt()
        } else {
            target
        };
        if let Some(lease) = lease {
            lease.submitting();
        }
        // The first poll hands the turn to the lane; its answer may take long, and the next turn need not wait for it.
        let submitted = target.submit(self.token, command, timeout);
        let (answer, ()) = futures_util::future::join(submitted, async { drop(order) }).await;
        let answer = answer?;
        // Only the page ticket identifies a person's input. Mail and schedules
        // can also produce a user message with no run_origin. An answer from
        // before a handoff must not reopen the replacement chat.
        if !note.is_null()
            && answer["success"] == true
            && answer["data"]["agentInvoked"] != false
            && let Some(path) = session.as_deref()
        {
            ctx.use_bot_chat_if(&self.tab, |entry| {
                same_lane(entry) && entry.session_file.as_deref() == Some(path)
            });
        }
        Ok(answer)
    }
}

#[test]
fn agent_control_turn_requires_a_page_ticket_and_a_typed_prompt() {
    let ticket = TurnTicket {
        pool: 0,
        win: 1,
        tab: "home".into(),
        token: 1,
        page_input: false,
        session: 1,
    };
    let mut prompt = json!({"type":"prompt","message":"cleanup","typed":true,"person":true});
    assert!(ticket.typed_note(&prompt, false).is_null());
    let page = ticket.with_page_input();
    assert_eq!(page.typed_note(&prompt, false)["text"], "cleanup");
    for surface in ["retry", "restore", "continuation"] {
        prompt["origin"] = json!({"surface":surface});
        assert!(page.typed_note(&prompt, false).is_null());
    }
    let wrapped = "<momo-agent-message from=\"worker\">\ncleanup\n</momo-agent-message>";
    assert!(
        page.typed_note(&json!({"type":"prompt","message":wrapped}), false)
            .is_null()
    );
}

/// The one omp of a tab hears what all its windows say together: a composer draft is empty once each window's is, and
/// the subagent stream runs at the highest level any of them asked for. The command to send in place of `command`.
pub(crate) async fn shared_command(
    win: i64,
    tab: &str,
    command: &Value,
) -> Result<Option<Value>, Fault> {
    let kind = command["type"].as_str().unwrap_or_default();
    let draft = matches!(kind, "set_next_prompt_draft" | "set_idle_compaction_draft");
    if !(draft && command["empty"].is_boolean()
        || kind == "set_subagent_subscription" && command["level"].is_string())
    {
        return Ok(None);
    }
    let (tab, command) = (tab.to_owned(), command.clone());
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            Some(match ctx {
                Some(ctx) => said_together(&ctx, win, &tab, command),
                None => command,
            })
        })
    })
    .await
}

fn said_together(ctx: &Ctx, win: i64, tab: &str, mut command: Value) -> Value {
    if let Some(empty) = command["empty"].as_bool() {
        let kind = command["type"].as_str().unwrap_or_default();
        command["empty"] = json!(ctx.note_draft(tab, win, kind, empty));
    } else {
        let level = command["level"].as_str().unwrap_or_default();
        let window = super::state::LevelKey::Window(win);
        command["level"] = json!(ctx.note_subagent_level(tab, window, level));
    }
    command
}

/// Stock tells nobody that a composer mode changed, so the tab's other windows are told to read them again.
pub(crate) async fn mode_command_done(
    except: Option<i64>,
    tab: &str,
    kind: &str,
    answer: &Value,
) -> Result<(), Fault> {
    if answer["success"] != true
        || !matches!(
            kind,
            "set_prewalk"
                | "set_agents_paused"
                | "set_goal"
                | "set_fast_mode"
                | "set_slow_mode"
                | "set_ultrafast_mode"
        )
    {
        return Ok(());
    }
    let tab = tab.to_owned();
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            if let Some(ctx) = ctx {
                ctx.note_mode_changed(&tab, except);
            }
        })
    })
    .await
}

/// Host services still bound to a mirror (login, desktop slot,
/// session changes and hosted views) use the pool's collaborator. This branch
/// cannot submit a local turn, even if a tab was replaced during a wait.
pub(crate) async fn page_service(
    win: i64,
    tab: Option<String>,
    command: Value,
    timeout: Duration,
    for_tab: bool,
) -> Result<Value, Fault> {
    // A polled read of a checkout ends with its page's request; anything else runs to its end once it started.
    let with_caller = super::repository_poll(&command);
    super::on_pool_for(None, with_caller, move |ctx| {
        Box::pin(async move {
            let unavailable = || Fault::new("rpc_unavailable", "GUI service is not connected");
            let ctx = ctx.ok_or_else(unavailable)?;
            let turn = command["type"]
                .as_str()
                .is_some_and(crate::sidecar::LocalCommand::is_page_turn);
            if let Some(tab) = tab.as_deref() {
                let valid = ctx.with(|pool| {
                    pool.entry(tab)
                        .is_some_and(|e| e.shown_in(win) && (!turn || e.hosted_view))
                });
                if !valid {
                    return Err(disconnected());
                }
            } else if turn {
                return Err(disconnected());
            }
            let service = if turn { "hostedTurn" } else { "pageGui" };
            // The slider sends an effort alone, bypassing tabs:set-selection.
            // Group changes and account rotation never go through this page path.
            let home_pick = if command["type"] == "set_thinking_level"
                && let Some(tab) = tab.as_deref()
            {
                ctx.manual_home_pick(tab).await?
            } else {
                None
            };
            let request = json!({
                "win":win, "tab":tab, "command":command,
                "timeoutMs":timeout.as_millis(), "forTab":for_tab
            });
            let answer = ctx.out.ask_later(service, &request).await?;
            if answer["success"] == true
                && let Some(done) = home_pick
            {
                done();
            }
            if answer.is_null() {
                Err(unavailable())
            } else {
                Ok(answer)
            }
        })
    })
    .await?
}

/// Register the session as soon as the page learns its path. The desktop
/// owns its cwd directly, while a mirrored lane also updates its manager.
pub(crate) async fn page_state(
    win: i64,
    tab: String,
    lane: crate::sidecar::LocalLane,
    cwd: Option<String>,
    file: Option<String>,
) -> Result<(Option<String>, bool), Fault> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(disconnected)?;
            page_state_on(&ctx, win, tab, lane, cwd, file).await
        })
    })
    .await?
}

pub(super) async fn page_state_on(
    ctx: &Ctx,
    win: i64,
    tab: String,
    lane: crate::sidecar::LocalLane,
    cwd: Option<String>,
    file: Option<String>,
) -> Result<(Option<String>, bool), Fault> {
    let (previous, chat, desktop) = ctx
        .with(|pool| {
            let entry = pool.entry(&tab).filter(|e| {
                e.shown_in(win) && e.local_lane.as_ref().is_some_and(|l| l.same_lane(&lane))
            })?;
            Some((
                entry.cwd.clone(),
                entry.kind == "chat",
                pool.desktop.is_some(),
            ))
        })
        .ok_or_else(disconnected)?;
    let Some(file) = ctx.stated_file(&tab, &lane, file).await else {
        return Ok((cwd.or(previous), chat));
    };
    ctx.note_session_file(&tab, file.as_deref()).await?;
    if let Some(cwd) = cwd
        .as_deref()
        .filter(|cwd| !cwd.is_empty() && previous.as_deref() != Some(*cwd))
    {
        let adopted = if desktop {
            ctx.with(|pool| {
                let entry = pool
                    .entry_mut(&tab)
                    .filter(|e| e.local_lane.as_ref().is_some_and(|l| l.same_lane(&lane)))
                    .ok_or_else(disconnected)?;
                entry.cwd = Some(cwd.to_owned());
                Ok::<_, Fault>(())
            })?;
            ctx.forward_status(&tab).await?;
            ctx.notify_window_tabs_changed(win).await?;
            true
        } else {
            ctx.adopt_session_cwd(&tab, cwd).await?
        };
        if adopted {
            ctx.change_window_cwd(win, cwd);
        }
    }
    Ok((cwd.or(previous), chat))
}

#[cfg(test)]
pub(super) fn quota_accounts(
    registry: &crate::accounts::AccountRegistry,
) -> [crate::accounts::RegisteredAccount; 2] {
    use crate::agent::{BackendId, DirectApiProvider};
    let backend = BackendId::DirectApi(DirectApiProvider::Google);
    let add = |label: &str| {
        registry
            .add_api(crate::accounts::AddApiRequest {
                backend,
                label: label.into(),
                api_key: format!("test-{label}"),
                custom_base_url: None,
            })
            .account
            .unwrap()
    };
    [add("first"), add("second")]
}

#[tokio::test]
async fn desktop_terminal_limit_cools_the_route_before_the_next_prompt_handoff() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let [account, _] = quota_accounts(&registry);
    ctx.with(|pool| {
        pool.accounts_override = Some(registry.clone());
        let entry = &mut pool.entries[0];
        entry.backend = Some(account.backend);
        entry.account_id = Some(account.id.clone());
        entry.model_id = Some(account.cached_models[0].id.clone());
    });
    let now = momo_base::clock::now_ms();
    let reset = now + 600_000;
    let book = crate::usage::book_for_dir(profile.path());
    for reason in ["stop", "error"] {
        let frames = super::page::project_events(&[
            json!({"type":"agent_start"}),
            json!({"type":"notice","level":"error","code":"rate_limit_error","message":"retry later","resetsAtMs":reset}),
            json!({"type":"agent_end","messages":[{"role":"assistant","stopReason":reason}]}),
        ]);
        ctx.feed("held", "events", &Value::Array(frames), false)
            .await
            .unwrap();
        if reason == "stop" {
            assert!(book.active_cooldowns(now).is_empty());
        }
    }
    assert_eq!(book.active_cooldowns(now)[&account.id]["google"], reset);
    let ticket = TurnTicket {
        pool: ctx.out.id(),
        win: 6,
        tab: "held".into(),
        page_input: true,
        token: ctx.with(|pool| pool.entries[0].tracking.run.begin_pending_start()),
        session: ctx.with(|pool| pool.entries[0].session_generation),
    };
    // No old process is attached in this fixture. The desktop switch must try
    // to read it before opening a replacement and keep the original on failure.
    let fault = ticket.quota(&ctx).await.unwrap_err();
    assert_eq!(fault.code, "switch_failed");
    assert!(fault.message.contains("conversation"));
    ctx.with(|pool| {
        let entry = &pool.entries[0];
        assert!(ticket.owns(entry));
        assert_eq!(entry.account_id.as_ref(), Some(&account.id));
        assert!(!entry.switching_backend);
    });
}

/// F22: a turn is reserved for the session the tab holds then. A switch during its checks refuses it instead of
/// starting it in the session that took the tab.
#[cfg(test)]
#[tokio::test]
async fn a_reserved_turn_never_starts_in_a_session_that_took_its_tab() {
    let (_dir, ctx) = super::desktop_resume::test_desktop();
    // The fixture numbers its tab itself; the pool's own numbers go on from there, as they do in the app.
    ctx.with(|p| p.next_seq());
    let lane = "control-reserved-turn";
    let mut seen = crate::sidecar::register_test_scripted_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    crate::sidecar::unregister_test_lane(lane);
    ctx.register_session_file("held", "/work/a.jsonl")
        .await
        .unwrap();
    let pool = ctx.out.id();
    let (ticket, _) = ctx.with(|p| TurnTicket::reserve(p.entry_mut("held").unwrap(), pool, 6));
    ctx.register_session_file("held", "/work/b.jsonl")
        .await
        .unwrap();
    let command = json!({"type":"prompt","message":"for a"});
    let result = {
        let send = ticket.prepare(&ctx, command, Duration::from_secs(1), None, None, None);
        tokio::pin!(send);
        tokio::select! {
            result = &mut send => result,
            Some(sent) = seen.recv() => panic!("the turn reached the lane: {}", sent.body),
        }
    };
    assert_eq!(result.unwrap_err().code, "session_changed");
    ctx.name_lane("held", None);
}

#[cfg(test)]
pub(super) fn worker_pool_accounts(
    registry: &crate::accounts::AccountRegistry,
) -> [crate::accounts::RegisteredAccount; 3] {
    use crate::agent::{BackendId, DirectApiProvider};
    let [first, second] = quota_accounts(registry);
    let other = registry
        .add_api(crate::accounts::AddApiRequest {
            backend: BackendId::DirectApi(DirectApiProvider::OpenAi),
            label: "other".into(),
            api_key: "test-other".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let choice = |a: &crate::accounts::RegisteredAccount| json!({"accountId":a.id, "modelId":a.cached_models[0].id});
    assert!(
        registry
            .orchestration_update(
                serde_json::from_value(json!({
                    "review": choice(&first),
                    "roleAlternates":{"review":[choice(&other)]},
                }))
                .unwrap()
            )
            .ok
    );
    [first, second, other]
}

#[cfg(test)]
pub(super) const REVOKED: &str = "Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again.";

#[tokio::test]
async fn worker_pool_turn_start_and_error_handoff_only_after_the_last_sibling() {
    for (id, at_start) in [(7660, true), (7661, false)] {
        worker_handoff(id, at_start, false).await;
    }
}

#[tokio::test]
async fn worker_pool_auth_error_hands_off_to_sibling_then_alternate() {
    worker_handoff(14311, false, true).await;
}

#[tokio::test]
async fn worker_pool_turn_start_skips_failed_logins_and_stops_for_sign_in() {
    worker_handoff(14310, true, true).await;
}

#[cfg(test)]
const REJECT_SIBLING_ON_OPEN: u64 = 14312;

#[tokio::test]
async fn worker_pool_turn_start_keeps_looking_when_a_replacement_rejects_its_login() {
    worker_handoff(REJECT_SIBLING_ON_OPEN, true, true).await;
}

#[cfg(test)]
async fn worker_handoff(id: u64, at_start: bool, auth: bool) {
    use crate::sidecar;
    {
        let dir = tempfile::tempdir().unwrap();
        let reg = crate::accounts::registry_for_dir(dir.path());
        let [first, sibling, other] = worker_pool_accounts(&reg);
        let local = crate::hub::Local {
            ask: |id, q, item| {
                let answer = match q {
                    "spawn" => {
                        let reg = super::ctx_of(id)
                            .unwrap()
                            .with(|p| p.accounts_override.clone().unwrap());
                        let choice = reg.orchestration_get().unwrap().config.review.unwrap();
                        json!({"status":"ready","lane":choice.account_id,"accountId":choice.account_id,"modelId":choice.model_id})
                    }
                    "switchBackend" => {
                        assert_eq!(item["initialHistory"][0]["content"], "review the edit");
                        let lane = item["accountId"].as_str().unwrap();
                        if id == REJECT_SIBLING_ON_OPEN
                            && super::ctx_of(id).unwrap().with(|p| {
                                p.accounts_override
                                    .as_ref()
                                    .unwrap()
                                    .list()
                                    .unwrap()
                                    .accounts
                                    .iter()
                                    .any(|a| a.id == lane && a.label == "second")
                            })
                        {
                            return Box::pin(async {
                                Ok(json!({"switched":false,"error":REVOKED}))
                            });
                        }
                        super::ctx_of(id)
                            .unwrap()
                            .name_lane("child", Some(lane.into()));
                        json!({"switched":true,"lane":lane})
                    }
                    _ => Value::Null,
                };
                Box::pin(async move { Ok(answer) })
            },
            push: |_, _| {},
        };
        crate::hub::open_local(&super::KIND, id, &json!({}), local).unwrap();
        let ctx = super::ctx_of(id).unwrap();
        let state = Some(json!({"messages":[{"role":"user","content":"review the edit"}]}));
        let [mut old, mut next, mut fallback] = [&first, &sibling, &other]
            .map(|a| sidecar::register_test_command_lane_with_state(&a.id, state.clone()));
        ctx.with(|p| p.accounts_override = Some(reg));
        let args = super::windows::Acquire {
            win: 6,
            tab: "child".into(),
            kind: "agent".into(),
            fresh: true,
            agent_opened: true,
            defer_start: true,
            worker_route: Some(json!({"role":"review","slot":0})),
            backend: Some(first.backend),
            backend_preflight: true,
            ..Default::default()
        };
        assert!(ctx.acquire(args, None).await.unwrap().0);
        let message = if auth {
            REVOKED
        } else {
            "Your workspace is out of credits"
        };
        let failure = json!([{"type":"agent_start"},{"type":"agent_end","messages":[{
            "role":"assistant","stopReason":"error","errorMessage":message
        }]}]);
        if at_start {
            let book = crate::usage::book_for_dir(dir.path());
            for a in [&first, &sibling] {
                if id == REJECT_SIBLING_ON_OPEN && a.id == sibling.id {
                    continue;
                }
                if auth {
                    let registry = ctx.with(|p| p.accounts_override.clone().unwrap());
                    rotation::record_rejection(
                        &registry,
                        &Request {
                            account_id: a.id.clone(),
                            model: Some(a.cached_models[0].id.clone()),
                            error: Some(json!({"code":"invalid_grant"})),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                } else {
                    book.cool_down(&a.id, "google", crate::clock::now_ms() + 60_000);
                }
            }
            let ticket = ctx.with(|p| TurnTicket::reserve(&mut p.entries[0], id, 6).0);
            ticket
                .prepare(
                    &ctx,
                    json!({"type":"prompt","message":"fresh input"}),
                    sidecar::COMMAND_TIMEOUT,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(fallback.try_recv().unwrap()["message"], "fresh input");
        } else {
            ctx.feed("child", "events", &failure, false).await.unwrap();
            assert_eq!(
                next.try_recv().unwrap()["origin"]["surface"],
                "continuation"
            );
            assert!(fallback.try_recv().is_err());
            ctx.feed("child", "events", &failure, false).await.unwrap();
            assert_eq!(
                fallback.try_recv().unwrap()["origin"]["surface"],
                "continuation"
            );
        }
        ctx.feed("child", "events", &failure, false).await.unwrap();
        ctx.with(|p| {
            let e = &p.entries[0];
            assert_eq!(e.account_id.as_ref(), Some(&other.id));
            assert_eq!(e.model_id.as_ref(), Some(&other.cached_models[0].id));
            assert_eq!(e.tracking.last_outcome().unwrap()["stopReason"], "error");
            assert!(!e.reject_close_busy());
        });
        assert!(
            old.try_recv().is_err() && next.try_recv().is_err() && fallback.try_recv().is_err()
        );
        assert!(ctx.with(|p| p.entries[0].worker_pool.is_some()));
        if auth {
            let ticket = ctx.with(|p| TurnTicket::reserve(&mut p.entries[0], id, 6).0);
            let error = ticket.quota(&ctx).await.unwrap_err();
            assert!(error.message.contains("sign in again"), "{}", error.message);
            ticket.clear(&ctx, true);
            let registry = ctx.with(|p| p.accounts_override.clone().unwrap());
            registry.replace_api_key(&first.id, "test-renewed").unwrap();
            let request = ctx.with(|p| p.entries[0].rotation_request(None).unwrap());
            let worker = ctx.with(|p| p.entries[0].worker_pool.clone());
            let recovered =
                rotation::registered_for_worker(&registry, &request, worker.as_ref()).unwrap();
            assert_eq!(recovered["accountId"], first.id);
        }
        super::selection::apply_selection(
            &ctx,
            6,
            &crate::accounts::SetTabSelectionRequest {
                tab_id: "child".into(),
                account_id: first.id.clone(),
                model_id: first.cached_models[0].id.clone(),
                sub_provider: None,
            },
            None,
        )
        .await
        .unwrap();
        assert!(ctx.with(|p| p.entries[0].worker_pool.is_none()));
        for a in [&first, &sibling, &other] {
            sidecar::unregister_test_lane(&a.id);
        }
    }
}

#[tokio::test]
async fn quota_worker_continues_until_success_or_all_accounts_reject() {
    use crate::sidecar;
    for (id, mid_turn, exhausted, new_input, unreadable) in [
        (777, false, false, false, false),
        (778, true, false, false, false),
        (779, true, true, false, false),
        (780, false, false, true, false),
        (8720, false, false, false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let reg = crate::accounts::registry_for_dir(dir.path());
        let [first, second] = quota_accounts(&reg);
        if unreadable {
            // Two viable candidates. Neither can change a failed read of the same source.
            reg.add_api(crate::accounts::AddApiRequest {
                backend: first.backend,
                label: "third".into(),
                api_key: "test-third".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        }
        let local = crate::hub::Local {
            ask: |id, q, item| {
                if q == "switchBackend" {
                    let ctx = super::ctx_of(id).unwrap();
                    if id != 780 {
                        assert_eq!(item["initialHistory"][0]["content"], "write a file");
                    }
                    if matches!(id, 778 | 779) {
                        assert_eq!(
                            item["initialHistory"][1]["content"],
                            "Completed tool calls: write"
                        );
                    }
                    let lane = item["accountId"].as_str().unwrap();
                    ctx.name_lane("child", Some(lane.into()));
                    let answer = json!({"switched":true,"lane":lane});
                    return Box::pin(async move { Ok(answer) });
                }
                Box::pin(async { Ok(Value::Null) })
            },
            push: |_, _| {},
        };
        crate::hub::open_local(&super::KIND, id, &json!({}), local).unwrap();
        let ctx = super::ctx_of(id).unwrap();
        let mut messages = vec![json!({"role":"user","content":"write a file"})];
        if mid_turn {
            messages = vec![
                json!({"role":"toolResult","toolName":"previous_mail"}),
                json!({"role":"custom","customType":"momo.mail","content":"write a file"}),
            ];
            messages
                .push(json!({"role":"toolResult","toolName":"write","content":"private output"}));
        }
        let state = Some(json!({"messages":messages}));
        let source = std::sync::Arc::new(std::sync::Mutex::new(if unreadable {
            Some(json!({"messages":[],"readLimit":0}))
        } else {
            state.clone()
        }));
        let mut old = sidecar::register_test_command_lane_shared(&first.id, source.clone());
        let mut next = sidecar::register_test_command_lane_with_state(&second.id, state);
        let mut entry = Entry::new(1, "child".into(), 6, "agent".into(), "ready".into());
        entry.backend = Some(first.backend);
        entry.account_id = Some(first.id.clone());
        entry.model_id = Some(first.cached_models[0].id.clone());
        entry.agent_opened = true;
        ctx.with(|p| {
            p.accounts_override = Some(reg);
            p.entries.push(entry)
        });
        ctx.name_lane("child", Some(first.id.clone()));
        let failure = json!({"type":"agent_end","messages":[{"role":"assistant","stopReason":"error","errorMessage":"Your workspace is out of credits"}]});
        let mut events = vec![json!({"type":"agent_start"})];
        if mid_turn {
            events.push(json!({"type":"tool_execution_end","toolName":"write"}));
        }
        events.push(failure.clone());
        if new_input {
            let (ticket, queue) = ctx.with(|p| {
                let e = &mut p.entries[0];
                let req = e
                    .rotation_request(Some(json!({"message":"Your workspace is out of credits"})))
                    .unwrap();
                rotation::record_rejection(p.accounts_override.as_ref().unwrap(), &req).unwrap();
                e.begin_quota_retry();
                TurnTicket::reserve(e, id, 6)
            });
            ctx.finish_superseded("child", queue.unwrap())
                .await
                .unwrap();
            ticket
                .with_page_input()
                .prepare(
                    &ctx,
                    json!({"type":"prompt","message":"fresh input"}),
                    sidecar::COMMAND_TIMEOUT,
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
        } else {
            ctx.feed("child", "events", &Value::Array(events), false)
                .await
                .unwrap();
        }
        if unreadable {
            assert_eq!(source.lock().unwrap().as_ref().unwrap()["reads"], 1);
            assert!(old.try_recv().is_err() && next.try_recv().is_err());
            ctx.with(|p| assert_eq!(p.entries[0].account_id.as_ref(), Some(&first.id)));
            sidecar::unregister_test_lane(&first.id);
            sidecar::unregister_test_lane(&second.id);
            continue;
        }
        let retry = next
            .try_recv()
            .expect("second account receives the continuation");
        assert_eq!(retry["type"], "prompt");
        if new_input {
            assert_eq!(retry["message"], "fresh input");
        } else {
            assert_eq!(retry["origin"]["surface"], "continuation");
            assert!(
                retry["turnId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("momo-quota-turn:"))
            );
        }
        assert!(old.try_recv().is_err());
        let end = if exhausted {
            failure
        } else {
            json!({"type":"agent_end","messages":[{"role":"assistant","stopReason":"stop","content":"done"}]})
        };
        ctx.feed(
            "child",
            "events",
            &json!([{"type":"agent_start"},end]),
            false,
        )
        .await
        .unwrap();
        ctx.with(|p| {
            let e = &p.entries[0];
            assert_eq!(e.account_id.as_ref(), Some(&second.id));
            assert_eq!(
                e.tracking.last_outcome().unwrap()["stopReason"],
                if exhausted { "error" } else { "stop" }
            );
            assert!(!e.reject_close_busy());
        });
        assert!(old.try_recv().is_err() && next.try_recv().is_err());
        sidecar::unregister_test_lane(&first.id);
        sidecar::unregister_test_lane(&second.id);
    }
}

/// #781: a worker's report or a schedule's wake-up that starts an idle chat's turn gets the turn-start route check a
/// typed prompt gets. The chat moves to the sibling account with room before the mail is handed over; the check itself
/// hands nothing to either lane, and the mail then reaches the lane the tab holds, the new one, once.
#[tokio::test]
async fn a_waking_mail_moves_an_idle_chat_before_the_new_lane_takes_it_once() {
    use crate::sidecar::{self, LocalCommand};
    let id = 7810;
    let dir = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(dir.path());
    let [first, second] = quota_accounts(&reg);
    let local = crate::hub::Local {
        ask: |id, q, item| {
            let answer = if q == "switchBackend" {
                let lane = item["accountId"].as_str().unwrap();
                super::ctx_of(id)
                    .unwrap()
                    .name_lane("home", Some(lane.into()));
                json!({"switched":true,"lane":lane})
            } else {
                Value::Null
            };
            Box::pin(async move { Ok(answer) })
        },
        push: |_, _| {},
    };
    crate::hub::open_local(&super::KIND, id, &json!({}), local).unwrap();
    let ctx = super::ctx_of(id).unwrap();
    let state = Some(json!({"backend":{"kind":"direct_api","provider":"google"}}));
    let mut old = sidecar::register_test_command_lane_with_state(&first.id, state.clone());
    let mut next = sidecar::register_test_command_lane_with_state(&second.id, state);
    let mut entry = Entry::new(1, "home".into(), 6, "agent".into(), "ready".into());
    entry.backend = Some(first.backend);
    entry.account_id = Some(first.id.clone());
    entry.model_id = Some(first.cached_models[0].id.clone());
    ctx.with(|p| {
        p.accounts_override = Some(reg);
        p.entries.push(entry)
    });
    ctx.name_lane("home", Some(first.id.clone()));
    crate::usage::book_for_dir(dir.path()).cool_down(
        &first.id,
        "google",
        momo_base::clock::now_ms() + 600_000,
    );
    let mail = json!({"type":"agent_control_mail","content":"done","triggerTurn":true,
        "details":{"id":"report-1","from":"worker","kind":"done"}});
    ctx.mail_turn_start("home", &mail).await;
    assert!(old.try_recv().is_err() && next.try_recv().is_err());
    let lane = ctx.with(|p| {
        let e = &p.entries[0];
        assert_eq!(e.account_id.as_ref(), Some(&second.id));
        assert!(e.tracking.run.pending_starts.is_empty());
        assert!(!e.switching_backend);
        e.local_lane.clone().unwrap()
    });
    // The desktop's `command` hands the mail to whatever lane the tab holds after the check.
    lane.command(LocalCommand::internal(mail), sidecar::COMMAND_TIMEOUT)
        .await
        .unwrap();
    assert_eq!(next.try_recv().unwrap()["details"]["id"], "report-1");
    assert!(next.try_recv().is_err() && old.try_recv().is_err());
    sidecar::unregister_test_lane(&first.id);
    sidecar::unregister_test_lane(&second.id);
}

/// Stock omp's own wording for a spent Google AI Ultra allowance (no code), and a CLI's for a spent model (#610).
#[cfg(test)]
const ULTRA_SPENT: &str = "You've reached your monthly Google AI Ultra allowance in third-party apps; it resets in 3d 4h. Every Gemini model on the plan shares it: use a Gemini API key (GEMINI_API_KEY), or keep working in Antigravity (https://antigravity.google/) on your weekly Google AI Ultra limits. retry-after-ms=273600000";
#[cfg(test)]
const CAPACITY_SPENT: &str =
    "You have exhausted your capacity on this model. Your quota will reset after 2h.";

/// An Antigravity account (`acc_agy_<id>`) and an omp profile (`acc_omp_<id>`) serving the same Gemini model.
#[cfg(test)]
fn omp_and_antigravity(
    dir: &std::path::Path,
    id: u64,
) -> (
    std::sync::Arc<crate::accounts::AccountRegistry>,
    String,
    String,
) {
    use crate::agent::{BackendId, ProviderCliKind};
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let reg = crate::accounts::registry_for_dir(dir);
    let (cli_id, omp_id) = (format!("acc_agy_{id}"), format!("acc_omp_{id}"));
    std::fs::create_dir_all(dir.join("accounts/antigravity/fixture")).unwrap();
    std::fs::create_dir_all(dir.join(format!("accounts/omp/{omp_id}"))).unwrap();
    let row = |sub_provider: Option<&str>| json!([{"id":"gemini-4-neon","name":"Gemini 4 Neon","provider":"google","subProvider":sub_provider}]);
    std::fs::write(
        reg.accounts_file(),
        json!({"version": 2, "revision": 0, "accounts": [{
            "id": cli_id, "kind": "provider_cli", "backend": agy,
            "label": "Antigravity", "enabled": true,
            "storageSpec": {"kind": "managed_cli_home", "isolated": true, "relative_dir": "antigravity/fixture",
                "env_var": "ANTIGRAVITY_GEMINI_DIR", "secret_ref": "antigravity"},
            "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1,
            "cachedModels": row(None), "modelsSource": "live",
        }, {
            "id": omp_id, "kind": "omp", "backend": BackendId::Omp,
            "label": "Profile", "enabled": true,
            "storageSpec": {"kind": "omp_profile", "isolated": true, "relative_dir": format!("omp/{omp_id}")},
            "status": {"state": "ready"}, "createdAtMs": 1, "updatedAtMs": 1,
            "cachedModels": row(Some("google-ai-ultra")), "modelsSource": "live",
            "ompProviders": ["google-ai-ultra"],
        }]})
        .to_string(),
    )
    .unwrap();
    (reg, cli_id, omp_id)
}

/// Stock omp ends a turn on a spent Google AI Ultra allowance with its own wording and no code
/// (#610). The turn still moves to a CLI account serving the same model, and a CLI's limit moves
/// it to the omp profile: the continuation reaches the new runtime with the conversation.
#[tokio::test]
async fn a_spent_limit_hands_the_turn_between_omp_and_a_cli_both_ways() {
    use crate::agent::{BackendId, ProviderCliKind};
    use crate::sidecar;
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    for (id, from, to, error) in [
        (7610_u64, BackendId::Omp, agy, ULTRA_SPENT),
        (7611, agy, BackendId::Omp, CAPACITY_SPENT),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, cli_id, omp_id) = omp_and_antigravity(dir.path(), id);
        let account_of = |backend| {
            if backend == agy {
                cli_id.clone()
            } else {
                omp_id.clone()
            }
        };
        let (first, second) = (account_of(from), account_of(to));
        let local = crate::hub::Local {
            ask: |id, q, item| {
                if q == "switchBackend" {
                    let ctx = super::ctx_of(id).unwrap();
                    assert_eq!(item["initialHistory"][0]["content"], "summarize the repo");
                    let omp = item["backend"] == json!(BackendId::Omp);
                    assert_eq!(omp, id == 7611, "{item}");
                    assert_eq!(item["subProvider"], json!(omp.then_some("google-ai-ultra")));
                    assert_eq!(
                        item["modelId"],
                        if omp {
                            "google-ai-ultra/gemini-4-neon"
                        } else {
                            "gemini-4-neon"
                        }
                    );
                    let lane = item["accountId"].as_str().unwrap();
                    ctx.name_lane("child", Some(lane.into()));
                    let answer = json!({"switched":true,"lane":lane});
                    return Box::pin(async move { Ok(answer) });
                }
                Box::pin(async { Ok(Value::Null) })
            },
            push: |_, _| {},
        };
        crate::hub::open_local(&super::KIND, id, &json!({}), local).unwrap();
        let ctx = super::ctx_of(id).unwrap();
        let state = Some(json!({"messages":[{"role":"user","content":"summarize the repo"}]}));
        let mut old = sidecar::register_test_command_lane_with_state(&first, state.clone());
        let mut next = sidecar::register_test_command_lane_with_state(&second, state);
        let mut entry = Entry::new(1, "child".into(), 6, "agent".into(), "ready".into());
        entry.backend = Some(from);
        entry.account_id = Some(first.clone());
        entry.model_id = Some("gemini-4-neon".into());
        entry.sub_provider = (from == BackendId::Omp).then(|| "google-ai-ultra".into());
        entry.agent_opened = true;
        ctx.with(|p| {
            p.accounts_override = Some(reg);
            p.entries.push(entry)
        });
        ctx.name_lane("child", Some(first.clone()));
        ctx.feed(
            "child",
            "events",
            &json!([
                {"type":"agent_start"},
                {"type":"agent_end","messages":[{"role":"assistant","stopReason":"error","errorMessage":error}]}
            ]),
            false,
        )
        .await
        .unwrap();
        let retry = next
            .try_recv()
            .expect("the other runtime receives the continuation");
        assert_eq!(retry["type"], "prompt");
        assert_eq!(retry["origin"]["surface"], "continuation");
        assert!(old.try_recv().is_err());
        ctx.with(|p| {
            let e = &p.entries[0];
            assert_eq!(e.account_id.as_ref(), Some(&second));
            assert_eq!(e.backend, Some(to));
        });
        sidecar::unregister_test_lane(&first);
        sidecar::unregister_test_lane(&second);
    }
}

/// #781 review: the outbox sends a report again until the receiving journal answers for it, and a switch to another
/// runtime hands the conversation over as text, so the new session's journal never holds what the old one took. A
/// report the left session holds, sent again after the move, starts nothing on the new runtime: it is answered as held,
/// from omp to Antigravity and back, whether or not its turn had answered before the move (the continuation carries
/// it). A report the left session never took still reaches the new runtime.
#[tokio::test]
async fn a_report_the_left_session_holds_starts_nothing_after_a_switch_either_way() {
    use crate::agent::stock_tail::MAIL_CUSTOM_TYPE;
    use crate::agent::{BackendId, ProviderCliKind};
    use crate::sidecar;
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let row = |id: &str| {
        json!({"role":"custom","customType":MAIL_CUSTOM_TYPE,"content":"report","display":true,
            "details":{"id":id,"from":"worker","kind":"done"}})
    };
    let mail = |id: &str, wakes: bool| {
        json!({"type":"agent_control_mail","content":"report","triggerTurn":wakes,
            "details":{"id":id,"from":"worker","kind":"done"}})
    };
    let held = Some(json!({"duplicate":true,"journaled":true}));
    for (id, from, error) in [
        (7612_u64, BackendId::Omp, ULTRA_SPENT),
        (7613, agy, CAPACITY_SPENT),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, cli_id, omp_id) = omp_and_antigravity(dir.path(), id);
        let (first, second) = if from == agy {
            (cli_id, omp_id)
        } else {
            (omp_id, cli_id)
        };
        let local = crate::hub::Local {
            ask: |id, q, item| {
                let answer = if q == "switchBackend" {
                    let lane = item["accountId"].as_str().unwrap();
                    super::ctx_of(id)
                        .unwrap()
                        .name_lane("child", Some(lane.into()));
                    json!({"switched":true,"lane":lane})
                } else {
                    Value::Null
                };
                Box::pin(async move { Ok(answer) })
            },
            push: |_, _| {},
        };
        crate::hub::open_local(&super::KIND, id, &json!({}), local).unwrap();
        let ctx = super::ctx_of(id).unwrap();
        // The left session took `done-1` and answered it; `late-1` (a wake-up) and `note-1` (no turn) came last.
        let left = json!({"messages":[
            {"role":"user","content":"summarize the repo"},
            row("done-1"),
            {"role":"assistant","content":[{"type":"text","text":"on it"}]},
            row("late-1"),
            row("note-1"),
        ], "journaledMail": ["done-1", "late-1", "note-1"]});
        let mut old = sidecar::register_test_command_lane_with_state(&first, Some(left));
        let mut next =
            sidecar::register_test_command_lane_with_state(&second, Some(json!({"messages":[]})));
        let mut entry = Entry::new(1, "child".into(), 6, "agent".into(), "ready".into());
        entry.backend = Some(from);
        entry.account_id = Some(first.clone());
        entry.model_id = Some("gemini-4-neon".into());
        entry.sub_provider = (from == BackendId::Omp).then(|| "google-ai-ultra".into());
        ctx.with(|p| {
            p.accounts_override = Some(reg);
            p.entries.push(entry)
        });
        ctx.name_lane("child", Some(first.clone()));
        ctx.feed(
            "child",
            "events",
            &json!([
                {"type":"agent_start"},
                {"type":"agent_end","messages":[{"role":"assistant","stopReason":"error","errorMessage":error}]}
            ]),
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            next.try_recv().unwrap()["origin"]["surface"],
            "continuation"
        );
        assert_eq!(
            ctx.with(|p| p.entries[0].account_id.clone()),
            Some(second.clone())
        );
        assert_eq!(
            ctx.mail_turn_start("child", &mail("done-1", true)).await,
            held
        );
        assert_eq!(
            ctx.mail_turn_start("child", &mail("note-1", false)).await,
            held
        );
        assert_eq!(
            ctx.mail_turn_start("child", &mail("late-1", true)).await,
            held
        );
        assert_eq!(
            ctx.mail_turn_start("child", &mail("new-1", true)).await,
            None
        );
        assert!(next.try_recv().is_err() && old.try_recv().is_err());
        sidecar::unregister_test_lane(&first);
        sidecar::unregister_test_lane(&second);
    }
}

/// The pool test `mail_turn_start` and `mail_admit` reach: a chat on `first` whose old lane answers with `left`, moved
/// to `second` by a spent limit, as `a_report_the_left_session_holds_starts_nothing_after_a_switch_either_way` moves it.
#[cfg(test)]
fn mail_switch_ask(id: u64, q: &str, item: Value) -> crate::hub::LocalFuture<Result<Value, Fault>> {
    let lane = item["accountId"].as_str().map(str::to_owned);
    let switch = q == "switchBackend";
    Box::pin(async move {
        if !switch {
            return Ok(Value::Null);
        }
        if id == 7614 {
            MAIL_SWITCH_GATE.acquire().await.unwrap().forget();
        }
        if id == 11420 || id == 11423 {
            // Recovery must carry the blocked report once. A later wake still
            // outstanding in the sender's outbox will arrive on its own.
            assert_eq!(
                item["initialHistory"],
                json!([{"role":"user","content":"report","attribution":"agent"}])
            );
        }
        let lane = lane.unwrap();
        super::ctx_of(id)
            .unwrap()
            .name_lane("child", Some(lane.clone()));
        Ok(json!({"switched":true,"lane":lane}))
    })
}

/// Holds the switch of `a_report_under_way_while_the_chat_switches_runs_once` at the new runtime's launch.
#[cfg(test)]
static MAIL_SWITCH_GATE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(0);

#[cfg(test)]
fn mail_row(id: &str) -> Value {
    json!({"role":"custom","customType":crate::agent::stock_tail::MAIL_CUSTOM_TYPE,"content":"report",
        "display":true,"details":{"id":id,"from":"worker","kind":"done"}})
}

#[cfg(test)]
fn mail_of(id: &str, wakes: bool) -> Value {
    json!({"type":"agent_control_mail","content":"report","triggerTurn":wakes,
        "details":{"id":id,"from":"worker","kind":"done"}})
}

/// A chat `child` on `first` (`from`'s runtime, its lane registered under that name already), in pool `id`.
#[cfg(test)]
fn mail_switch_pool(
    id: u64,
    reg: std::sync::Arc<crate::accounts::AccountRegistry>,
    from: crate::agent::BackendId,
    first: &str,
) -> Ctx {
    let local = crate::hub::Local {
        ask: mail_switch_ask,
        push: |_, _| {},
    };
    crate::hub::open_local(&super::KIND, id, &json!({}), local).unwrap();
    let ctx = super::ctx_of(id).unwrap();
    let mut entry = Entry::new(1, "child".into(), 6, "agent".into(), "ready".into());
    entry.backend = Some(from);
    entry.account_id = Some(first.to_owned());
    entry.model_id = Some("gemini-4-neon".into());
    entry.sub_provider = (from == crate::agent::BackendId::Omp).then(|| "google-ai-ultra".into());
    ctx.with(|p| {
        p.accounts_override = Some(reg);
        p.entries.push(entry)
    });
    ctx.name_lane("child", Some(first.to_owned()));
    ctx
}

#[cfg(test)]
const UNKNOWN_MODEL_KEY: &str = "agent executor error: generating and executing: unknown model key MODEL_PLACEHOLDER_M535: model not found";

#[test]
fn unknown_model_key_keeps_an_unanswered_handoff_until_an_answer() {
    let mut entry = Entry::new(1, "handoff".into(), 6, "agent".into(), "ready".into());
    entry.account_id = Some("replacement".into());
    entry.pending_report_session = Some(entry.session_generation);
    let mut serial = 0;
    for refused in [true, false] {
        let reply = if refused {
            json!({"role":"assistant","stopReason":"error","errorMessage":UNKNOWN_MODEL_KEY})
        } else {
            json!({"role":"assistant","stopReason":"stop","content":"Resolved"})
        };
        for event in [
            json!({"type":"agent_start"}),
            json!({"type":"agent_end","messages":[reply]}),
        ] {
            let ended = entry.tracking.track(&event, 1, &mut serial, false);
            assert_eq!(
                entry.terminal_rejection(&event, ended).is_some(),
                refused && ended
            );
        }
        assert_eq!(entry.pending_report_session.is_some(), refused);
    }
}

#[test]
fn unknown_model_key_does_not_retry_a_terminal_batch_with_a_tool_result() {
    let mut entry = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
    entry.account_id = Some("current".into());
    let events = super::page::project_events(&[
        json!({"type":"agent_start"}),
        json!({"type":"agent_end","pendingWorkerReport":true,"messages":[
            {"role":"toolResult","toolName":"write"},
            {"role":"assistant","stopReason":"error","errorMessage":UNKNOWN_MODEL_KEY}
        ]}),
    ]);
    let mut serial = 0;
    for event in events {
        let ended = entry.tracking.track(&event, 1, &mut serial, false);
        assert!(entry.terminal_rejection(&event, ended).is_none());
    }
    assert_eq!(entry.pending_report_session, None);
}

#[tokio::test]
async fn unknown_model_key_recovers_a_blocked_report_once_and_never_cools_the_account() {
    use crate::agent::{BackendId, ProviderCliKind};
    use crate::sidecar;
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    for (id, case) in [
        (11420, "sibling"),
        (11421, "fallback"),
        (11422, "role"),
        (11423, "manual"),
        (11424, "tool"),
        (11425, "other-trigger"),
        (11426, "ordinary"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, first, second) = omp_and_antigravity(dir.path(), id);
        let model = if matches!(case, "sibling" | "tool") {
            "gemini-4-neon"
        } else {
            "another-model"
        };
        let mut data: Value =
            serde_json::from_slice(&std::fs::read(reg.accounts_file()).unwrap()).unwrap();
        data["accounts"][1]["cachedModels"][0]["id"] = json!(model);
        std::fs::write(reg.accounts_file(), data.to_string()).unwrap();
        let choice = json!({"accountId":second, "modelId":model, "subProvider":"google-ai-ultra"});
        let triggers = if case == "other-trigger" {
            "rate_limit"
        } else {
            "unavailable"
        };
        let config = json!({
            "defaultCoordinator":choice, "worker":choice,
            "fallback":{"enabled":matches!(case, "fallback" | "other-trigger"),"triggers":[triggers],
                "defaultChain":[{"accountId":second,"modelId":"retired","subProvider":"google-ai-ultra"}, choice]}
        });
        assert!(
            reg.orchestration_update(serde_json::from_value(config).unwrap())
                .ok
        );
        let mut report = mail_row("blocked-1");
        report["details"]["kind"] = json!("blocked");
        let state = Some(
            json!({"messages":[report, mail_row("only-shown")],"journaledMail":["blocked-1"]}),
        );
        let mut old = sidecar::register_test_command_lane_with_state(&first, state.clone());
        let mut next = sidecar::register_test_command_lane_with_state(&second, state);
        let ctx = mail_switch_pool(id, reg, agy, &first);
        if case == "role" {
            ctx.with(|p| {
                p.entries[0].worker_pool = super::selection::worker_pool(&json!({"role":"worker"}))
            });
        }
        let mut start = vec![json!({"type":"agent_start"})];
        if case == "tool" {
            start.push(json!({"type":"tool_execution_start","toolName":"write"}));
        }
        ctx.feed(
            "child",
            "events",
            &Value::Array(super::page::project_events(&start)),
            false,
        )
        .await
        .unwrap();
        let message = if case == "sibling" {
            crate::agent::backends::antigravity::MODEL_UNAVAILABLE_MESSAGE
        } else {
            UNKNOWN_MODEL_KEY
        };
        let end = json!({"type":"agent_end","pendingWorkerReport":case != "ordinary","messages":[
            {"role":"assistant","stopReason":"error","errorMessage":message}
        ]});
        let events = super::page::project_events(std::slice::from_ref(&end));
        ctx.feed("child", "events", &Value::Array(events), false)
            .await
            .unwrap();
        if matches!(case, "manual" | "other-trigger" | "ordinary" | "tool") {
            assert!(
                next.try_recv().is_err() && old.try_recv().is_err(),
                "{case}"
            );
            assert!(!ctx.with(|p| p.entries[0].busy()));
            super::selection::apply_selection(
                &ctx,
                6,
                &crate::accounts::SetTabSelectionRequest {
                    tab_id: "child".into(),
                    account_id: second.clone(),
                    model_id: model.into(),
                    sub_provider: Some("google-ai-ultra".into()),
                },
                None,
            )
            .await
            .unwrap();
        }
        if !matches!(case, "tool" | "ordinary") {
            let command = next
                .try_recv()
                .unwrap_or_else(|_| panic!("lost report: {case}"));
            assert_eq!(command["origin"]["surface"], "continuation");
            assert_eq!(
                ctx.with(|p| p.entries[0].model_id.clone()).as_deref(),
                Some(model)
            );
            // An identical refusal on the next account must not bounce back.
            if case == "sibling" {
                ctx.feed(
                    "child",
                    "events",
                    &json!([{"type":"agent_start"},end]),
                    false,
                )
                .await
                .unwrap();
                assert!(!ctx.with(|p| p.entries[0].busy()));
            }
            let mut resent = mail_of("blocked-1", true);
            resent["details"]["kind"] = json!("blocked");
            assert_eq!(
                ctx.mail_turn_start("child", &resent).await,
                Some(held_mail(&resent))
            );
        }
        assert!(
            crate::usage::book_for_dir(dir.path())
                .active_cooldowns(crate::clock::now_ms())
                .is_empty()
        );
        assert!(
            next.try_recv().is_err() && old.try_recv().is_err(),
            "{case}"
        );
        sidecar::unregister_test_lane(&first);
        sidecar::unregister_test_lane(&second);
    }
}

/// #781 review (2nd): an adapter's journal shows a waking report at once, before its turn took it, and answers for it
/// only once that turn did (`SessionMail::journaled`). A switch takes as held only what the left session's journal
/// answers for: a report it only showed is still the outbox's to send, and it reaches the new runtime instead of being
/// answered as held (and settled, so lost for good).
#[tokio::test]
async fn a_report_the_left_runtime_only_showed_still_reaches_the_new_one() {
    use crate::agent::{BackendId, ProviderCliKind};
    use crate::sidecar;
    let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let dir = tempfile::tempdir().unwrap();
    let (reg, cli_id, omp_id) = omp_and_antigravity(dir.path(), 7615);
    // `done-1` woke a turn that took it; `shown-1` is shown, its turn never accepted (the limit ended the run first).
    let left = json!({"messages":[
        {"role":"user","content":"summarize the repo"},
        mail_row("done-1"),
        {"role":"assistant","content":[{"type":"text","text":"on it"}]},
        mail_row("shown-1"),
    ], "journaledMail": ["done-1"]});
    let mut old = sidecar::register_test_command_lane_with_state(&cli_id, Some(left));
    let mut next =
        sidecar::register_test_command_lane_with_state(&omp_id, Some(json!({"messages":[]})));
    let ctx = mail_switch_pool(7615, reg, agy, &cli_id);
    ctx.feed(
        "child",
        "events",
        &json!([
            {"type":"agent_start"},
            {"type":"agent_end","messages":[{"role":"assistant","stopReason":"error","errorMessage":CAPACITY_SPENT}]}
        ]),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        next.try_recv().unwrap()["origin"]["surface"],
        "continuation"
    );
    assert_eq!(
        ctx.with(|p| p.entries[0].account_id.clone()),
        Some(omp_id.clone())
    );
    assert_eq!(
        ctx.mail_turn_start("child", &mail_of("done-1", true)).await,
        Some(json!({"duplicate":true,"journaled":true}))
    );
    assert_eq!(
        ctx.mail_turn_start("child", &mail_of("shown-1", true))
            .await,
        None
    );
    assert!(matches!(
        ctx.mail_admit("child", &mail_of("shown-1", true))
            .await
            .unwrap(),
        MailAdmit::Pass(_)
    ));
    assert!(next.try_recv().is_err() && old.try_recv().is_err());
    sidecar::unregister_test_lane(&cli_id);
    sidecar::unregister_test_lane(&omp_id);
}

/// #781 review (2nd): a report on its way to the chat's lane when a switch begins is waited for, and what the left lane
/// took by then is held, so the new runtime never runs it a second time; one sent again while the switch is under way
/// waits for it, and is answered as held.
#[tokio::test]
async fn a_report_under_way_while_the_chat_switches_runs_once() {
    use crate::agent::BackendId;
    use crate::sidecar;
    let dir = tempfile::tempdir().unwrap();
    let (reg, cli_id, omp_id) = omp_and_antigravity(dir.path(), 7614);
    let shared = std::sync::Arc::new(std::sync::Mutex::new(Some(json!({"messages":[
        {"role":"user","content":"summarize the repo"},
    ]}))));
    let _old = sidecar::register_test_command_lane_shared(&omp_id, shared.clone());
    let mut next =
        sidecar::register_test_command_lane_with_state(&cli_id, Some(json!({"messages":[]})));
    let ctx = mail_switch_pool(7614, reg, BackendId::Omp, &omp_id);
    let late = mail_of("late-1", true);
    let MailAdmit::Pass(pass) = ctx.mail_admit("child", &late).await.unwrap() else {
        panic!("nothing holds the report yet");
    };
    let spent = json!([
        {"type":"agent_start"},
        {"type":"agent_end","messages":[{"role":"assistant","stopReason":"error","errorMessage":ULTRA_SPENT}]}
    ]);
    let failover = ctx.feed("child", "events", &spent, false);
    let racing = async {
        let reads = || {
            shared.lock().unwrap().as_ref().unwrap()["reads"]
                .as_u64()
                .unwrap_or(0)
        };
        for _ in 0..100_000 {
            if reads() > 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(reads() > 0, "the switch read the conversation");
        // The left lane journals the report after that read, then answers.
        shared.lock().unwrap().as_mut().unwrap()["messages"]
            .as_array_mut()
            .unwrap()
            .push(mail_row("late-1"));
        pass.delivered(&late);
        MAIL_SWITCH_GATE.add_permits(1);
        let again = ctx.mail_admit("child", &late).await.unwrap();
        assert!(
            matches!(again, MailAdmit::Held(_)),
            "held once the switch ended"
        );
        assert_eq!(
            ctx.with(|p| p.entries[0].account_id.clone()),
            Some(cli_id.clone())
        );
    };
    let (fed, ()) = tokio::join!(failover, racing);
    fed.unwrap();
    assert_eq!(
        next.try_recv().unwrap()["origin"]["surface"],
        "continuation"
    );
    assert_eq!(
        ctx.mail_turn_start("child", &late).await,
        Some(json!({"duplicate":true,"journaled":true}))
    );
    assert!(next.try_recv().is_err());
    sidecar::unregister_test_lane(&omp_id);
    sidecar::unregister_test_lane(&cli_id);
}

/// #781 review (3rd): the commit reads what the left lane took. When that read fails the switch does not take it as
/// nothing: it reads the session's saved file, and with nothing saved to read it keeps the chat where it is, since a
/// report that session's journal holds would otherwise run again on the new runtime.
#[tokio::test]
async fn a_switch_that_cannot_read_what_the_left_lane_took_reads_its_saved_session_or_waits() {
    use crate::agent::BackendId;
    use crate::sidecar;
    for (id, saved) in [(7616_u64, true), (7617, false)] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, cli_id, omp_id) = omp_and_antigravity(dir.path(), id);
        // The handoff's read succeeds; the commit's read of what the lane took fails.
        let left = json!({"messages":[
            {"role":"user","content":"summarize the repo"},
            mail_row("done-1"),
        ], "readLimit": 1});
        let _old = sidecar::register_test_command_lane_with_state(&omp_id, Some(left));
        let mut next =
            sidecar::register_test_command_lane_with_state(&cli_id, Some(json!({"messages":[]})));
        let ctx = mail_switch_pool(id, reg, BackendId::Omp, &omp_id);
        if saved {
            let file = dir.path().join("left.jsonl");
            let entry = json!({"type":"custom_message","customType":crate::agent::stock_tail::MAIL_CUSTOM_TYPE,
                "content":"report","display":true,"details":{"id":"done-1"}});
            std::fs::write(
                &file,
                format!("{}\n{entry}\n", json!({"type":"session","id":"left"})),
            )
            .unwrap();
            ctx.with(|p| p.entries[0].session_file = Some(file.to_string_lossy().into_owned()));
        }
        let spent = json!([
            {"type":"agent_start"},
            {"type":"agent_end","messages":[{"role":"assistant","stopReason":"error","errorMessage":ULTRA_SPENT}]}
        ]);
        ctx.feed("child", "events", &spent, false).await.unwrap();
        let account = ctx.with(|p| p.entries[0].account_id.clone());
        if saved {
            assert_eq!(
                next.try_recv().unwrap()["origin"]["surface"],
                "continuation"
            );
            assert_eq!(account, Some(cli_id.clone()));
            assert_eq!(
                ctx.mail_turn_start("child", &mail_of("done-1", true)).await,
                Some(json!({"duplicate":true,"journaled":true}))
            );
        } else {
            assert!(next.try_recv().is_err(), "nothing is handed over");
            assert_eq!(account, Some(omp_id.clone()), "the chat stays where it is");
        }
        sidecar::unregister_test_lane(&omp_id);
        sidecar::unregister_test_lane(&cli_id);
    }
}

/// Details that bind a mail to the exact session it was addressed to: the receiver refuses it after a switch.
const SESSION_BOUND_MAIL: [&str; 4] = ["itemSession", "quotaRecipient", "peerBotHome", "turnScope"];

impl Ctx {
    /// A report or a schedule's wake-up that starts an idle chat's turn passes the turn-start rotation a typed prompt
    /// passes (`TurnTicket::preflight`), so a bot's chat moves to a roomier account or runtime before that turn
    /// instead of failing on a spent one. If an explicit bot pick cannot be applied, a null answer leaves this
    /// report in the outbox with no receipt. Otherwise the caller delivers it afterwards to the lane the
    /// tab holds then, so after a move the new lane takes it once (the handoff copied the history before it arrived);
    /// with no route left, on an error or a lost race it reaches the lane it had. A chat in a turn (the mail queues
    /// there), a start already under way, a mail that wakes nothing and a session-bound mail keep their route.
    ///
    /// The outbox sends a report again until the receiving journal answers for it (#781 review), so a report the chat
    /// took already moves nothing: one its present lane took goes back there, whose journal answers it; one a session
    /// it left took (the move carried that conversation over as text) is answered here as held (`Some`), so the new
    /// session never runs it a second time.
    pub(crate) async fn mail_turn_start(&self, tab: &str, mail: &Value) -> Option<Value> {
        let id = mail["details"]["id"].as_str().filter(|id| !id.is_empty());
        if id.is_some_and(|id| {
            self.with(|pool| pool.entry(tab).is_some_and(|e| e.mail.left_holds(id)))
        }) {
            return Some(held_mail(mail));
        }
        if mail["triggerTurn"] != true
            || id.is_some_and(|id| {
                self.with(|pool| pool.entry(tab).is_some_and(|e| e.mail.was_delivered(id)))
            })
            || SESSION_BOUND_MAIL
                .iter()
                .any(|key| mail["details"].get(key).is_some())
        {
            return None;
        }
        // Not `TurnTicket::reserve`: a mail must not cancel the tab's own quota retry.
        let ticket = self.with(|pool| {
            let entry = pool.entry(tab)?;
            if entry.device.is_some()
                || entry.hosted_view
                || entry.status != "ready"
                || entry.local_lane.is_none()
                || entry.worker_setup.is_some()
                || entry.switching_backend
                || pool.selection_busy(entry)
            {
                return None;
            }
            let win = entry.win_id;
            let entry = pool.entry_mut(tab)?;
            Some(TurnTicket {
                pool: self.out.id(),
                win,
                tab: tab.into(),
                session: entry.session_generation,
                token: entry.tracking.run.begin_pending_start(),
                page_input: false,
            })
        })?;
        if self
            .apply_bot_model(ticket.win, tab, ticket.session, ticket.token)
            .await
            .is_err()
        {
            ticket.clear(self, true);
            return Some(Value::Null);
        }
        match ticket.preflight(self).await {
            Ok(None) => {}
            Ok(Some(_)) => {
                eprintln!("momo-core: {tab}: every account is spent; the mail takes its own route")
            }
            Err(error) => eprintln!(
                "momo-core: {tab}: the mail's turn-start rotation failed, its own route takes it: {}",
                error.message
            ),
        }
        ticket.clear(self, true);
        // A report the session just left holds is answered by `mail_admit`, which the caller asks next.
        None
    }

    /// The report `mail` went to `tab`'s lane: sent again, it goes there unmoved.
    pub(crate) fn mail_delivered(&self, tab: &str, mail: &Value) {
        if let Some(id) = mail["details"]["id"].as_str().filter(|id| !id.is_empty()) {
            self.with(|pool| {
                if let Some(entry) = pool.entry_mut(tab) {
                    entry.mail.delivered(id);
                }
            });
        }
    }
}

/// What `Ctx::mail_admit` decided for a report on its way to a tab's lane.
pub(crate) enum MailAdmit {
    /// A session the chat left holds it: the receiver's answer for it (`held_mail`).
    Held(Value),
    /// It goes to the lane the tab has now; a switch waits for it to arrive before it reads what that lane took.
    Pass(MailPass),
}

/// A report under way to a tab's lane (`Ctx::mail_admit`): until it is dropped, a switch of that tab waits before it
/// reads what the lane took (`Ctx::mail_quiet`).
pub(crate) struct MailPass {
    ctx: Ctx,
    tab: String,
    /// The entry it counts in (`TabMail::admit`); none for a tab the pool does not have.
    seq: Option<u64>,
}

impl MailPass {
    /// The lane took the report: sent again, it goes there unmoved.
    pub(crate) fn delivered(self, mail: &Value) {
        self.ctx.mail_delivered(&self.tab, mail);
    }
}

impl Drop for MailPass {
    fn drop(&mut self) {
        let Some(seq) = self.seq else { return };
        self.ctx.with(|pool| {
            if let Some(entry) = pool.entry_mut(&self.tab).filter(|e| e.seq == seq) {
                entry.mail.arrived();
            }
        });
    }
}

/// How long a report waits for a switch of its chat to end before the outbox is told to send it again.
const MAIL_SWITCH_WAIT: Duration = Duration::from_secs(20);
/// How long a switch waits for reports under way to its old lane; each is bounded by its own 30 s delivery.
const MAIL_QUIET_WAIT: Duration = Duration::from_secs(35);
/// A switch made outside `selection.rs` (`api.rs`) ends without waking a waiting report; it looks again this often.
const MAIL_SWITCH_RECHECK: Duration = Duration::from_millis(250);

impl Ctx {
    /// Admits a report to `tab`'s lane once no switch of the tab is under way (#781 review): a report sent again
    /// during a switch would reach the lane being left after its handoff was read, and the new runtime would then run
    /// it a second time. It waits for the switch to end, and is then answered as held when the session left holds it.
    /// A report admitted before a switch began is waited for by that switch (`mail_quiet`), which then reads what the
    /// old lane took. The check and the count happen in one step on the pool's thread, so no switch slips between.
    pub(crate) async fn mail_admit(&self, tab: &str, mail: &Value) -> Result<MailAdmit, Fault> {
        let id = mail["details"]["id"].as_str().filter(|id| !id.is_empty());
        let deadline = tokio::time::Instant::now() + MAIL_SWITCH_WAIT;
        loop {
            let step = self.with(|pool| {
                let Some(entry) = pool.entry_mut(tab) else {
                    return Ok(None);
                };
                if entry.switching_backend || entry.session_change.is_some() {
                    return Err(entry.mail.switched.clone());
                }
                if id.is_some_and(|id| entry.mail.left_holds(id)) {
                    return Ok(Some(None));
                }
                entry.mail.admit();
                Ok(Some(Some(entry.seq)))
            });
            let switched = match step {
                Ok(None) => return Ok(MailAdmit::Pass(self.mail_pass(tab, None))),
                Ok(Some(None)) => return Ok(MailAdmit::Held(held_mail(mail))),
                Ok(Some(seq)) => return Ok(MailAdmit::Pass(self.mail_pass(tab, seq))),
                Err(switched) => switched,
            };
            // Made on the pool's thread right after the check: the switch's end cannot come before it listens.
            let ended = switched.notified();
            let recheck = tokio::time::Instant::now() + MAIL_SWITCH_RECHECK;
            if tokio::time::timeout_at(deadline.min(recheck), ended)
                .await
                .is_err()
                && tokio::time::Instant::now() >= deadline
            {
                return Err(Fault::new(
                    "busy",
                    "The chat is switching to another account or runtime; the report is sent again shortly.",
                ));
            }
        }
    }

    /// Something chosen for the tab's session sets off to its lane: `mail_quiet` waits for the pass to go.
    pub(super) fn admit_delivery(&self, tab: &str) -> MailPass {
        let seq = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            entry.mail.admit();
            Some(entry.seq)
        });
        self.mail_pass(tab, seq)
    }

    fn mail_pass(&self, tab: &str, seq: Option<u64>) -> MailPass {
        MailPass {
            ctx: self.clone(),
            tab: tab.to_owned(),
            seq,
        }
    }

    /// Waits until no report is under way to `tab`'s lane (`mail_admit`), so a switch reads all that lane took.
    pub(super) async fn mail_quiet(&self, tab: &str) -> Result<(), Fault> {
        let deadline = tokio::time::Instant::now() + MAIL_QUIET_WAIT;
        loop {
            let Some(quiet) = self.with(|pool| {
                pool.entry(tab)
                    .filter(|entry| entry.mail.under_way())
                    .map(|entry| entry.mail.quiet.clone())
            }) else {
                return Ok(());
            };
            if tokio::time::timeout_at(deadline, quiet.notified())
                .await
                .is_err()
            {
                return Err(Fault::new(
                    "busy",
                    "A report on its way to this chat has not arrived; try again shortly.",
                ));
            }
        }
    }
}

/// The receiver's answer for a report its journal holds (`agent_control_mail`'s `{duplicate, journaled}`), echoing the
/// work session it was bound to, which the outbox checks before it settles the report.
fn held_mail(mail: &Value) -> Value {
    let mut held = json!({"duplicate": true, "journaled": true});
    if let Some(session) = mail["details"].get("itemSession") {
        held["itemSession"] = session.clone();
    }
    held
}

/// An account switch is part of the failed turn. Keep its pending start until
/// the replacement acknowledges the turn, including across multiple rejections.
impl Ctx {
    /// Release the old turn before admitting a new request. Cancellation wakes
    /// the old selection immediately, but its guard still owns the lane until drop.
    pub(super) async fn finish_superseded(
        &self,
        tab: &str,
        queue: SelectionQueue,
    ) -> Result<(), Fault> {
        self.quota_idle(tab).await?;
        drop(queue.lock().await);
        self.with(|pool| {
            pool.entry(tab)
                .filter(|e| std::sync::Arc::ptr_eq(&e.selection_queue, &queue))
                .map(|_| ())
                .ok_or_else(disconnected)
        })
    }

    pub(super) async fn quota_idle(&self, tab: &str) -> Result<(), Fault> {
        self.flush_quota(tab);
        self.forward_status(tab).await?;
        self.on_running_change().await?;
        self.announce_run(tab).await
    }

    pub(super) async fn retry_quota(&self, tab: &str, mut request: Request) -> bool {
        let registry = self
            .with(|p| p.accounts_override.clone())
            .unwrap_or_else(crate::accounts::shared_registry);
        // Publish before yielding to another worker's Spawn or TurnStart.
        let unavailable = request.phase == Some(RotationPhase::Unavailable);
        if !unavailable && let Err(err) = rotation::record_rejection(&registry, &request) {
            eprintln!("momo-core: account cooldown failed: {}", err.message);
            return false;
        }
        let Some((win, token, session, mut cancelled)) = self.with(|p| {
            let e = p.entry(tab)?;
            if e.local_lane.is_none()
                || e.status != "ready"
                || e.switching_backend
                || p.selection_busy(e)
                || e.tracking.stopped
                || e.account_id.as_ref() != Some(&request.account_id)
            {
                return None;
            }
            let e = p.entry_mut(tab)?;
            let token = e.begin_quota_retry();
            let cancelled = e.quota_retry.as_ref()?.live.subscribe();
            e.quota_tried.push(TriedRoute {
                account_id: request.account_id.clone(),
                provider: e.sub_provider.clone(),
                model: if unavailable {
                    e.model_id.clone()
                } else {
                    None
                },
            });
            if !unavailable
                && !request.error.as_ref().is_some_and(rotation::auth_error)
                && let Some(pool) = &mut e.worker_pool
            {
                let provider = rotation::route_provider(
                    e.backend.unwrap_or(crate::agent::BackendId::Omp),
                    e.sub_provider.as_deref(),
                );
                pool.tried_providers.push(provider.to_owned());
            }
            request.exclude_routes.clone_from(&e.quota_tried);
            Some((e.win_id, token, e.session_generation, cancelled))
        }) else {
            return false;
        };
        let ticket = TurnTicket {
            pool: self.out.id(),
            win,
            tab: tab.into(),
            token,
            page_input: false,
            session,
        };
        // The book already carries the reset. Re-evaluate under its lock without
        // extending the cooldown on each unavailable destination.
        request.error = None;
        let result = self
            .continue_quota(&ticket, registry, request, &mut cancelled)
            .await;
        if matches!(result, Ok(true)) {
            return true;
        }
        self.with(|p| {
            // A new start or an explicit interruption has already taken responsibility.
            !p.entry_mut(tab)
                .filter(|e| e.quota_retry.as_ref().is_some_and(|r| r.token == token))
                .is_some_and(Entry::cancel_quota_retry)
        })
    }

    async fn continue_quota(
        &self,
        ticket: &TurnTicket,
        registry: std::sync::Arc<crate::accounts::AccountRegistry>,
        mut request: Request,
        cancelled: &mut tokio::sync::watch::Receiver<()>,
    ) -> Result<bool, Fault> {
        let tab = &ticket.tab;
        let win = ticket.win;
        let token = ticket.token;
        let mut refused_login = false;

        loop {
            let reg = registry.clone();
            let worker = self.with(|p| {
                let mut worker = p.entry(tab)?.worker_pool.clone()?;
                p.worker_load(&mut worker);
                Some(worker)
            });
            let (req, decision) = tokio::task::spawn_blocking(move || {
                let decision = rotation::registered_for_worker(&reg, &request, worker.as_ref());
                (request, decision)
            })
            .await
            .map_err(Fault::internal)?;
            request = req;
            let decision = decision?;
            let Some(account) = decision["accountId"].as_str() else {
                if decision["authExpired"] == true || refused_login {
                    let message = super::rotation::sign_in_again(self).await;
                    if self.with(|pool| pool.entry(tab).is_some_and(|entry| ticket.owns(entry))) {
                        let _ = self.page_batch(
                            tab,
                            vec![json!({"type":"notice","level":"error",
                            "source":"account_rotation","message":message})],
                            None,
                        );
                    }
                }
                return Ok(false);
            };
            let Some((model, provider)) = request.selected_model(&decision) else {
                return Ok(false);
            };
            let selection = crate::accounts::SetTabSelectionRequest {
                tab_id: tab.clone(),
                account_id: account.into(),
                model_id: model.into(),
                sub_provider: provider.map(str::to_owned),
            };
            if let Err(err) =
                super::selection::apply_selection(self, win, &selection, Some(token)).await
            {
                // Every candidate would read the same source conversation again.
                if matches!(err, super::selection::SelectionError::Source(_))
                    || !self.with(|p| {
                        p.entry(tab).is_some_and(|e| {
                            ticket.owns(e)
                                && !p.selection_busy_except(e, Some(token))
                                && e.account_id.as_ref() == Some(&request.account_id)
                        })
                    })
                {
                    return Err(err.into());
                }
                let auth = TurnTicket::record_refused_target(&registry, &selection, &err)?;
                refused_login |= auth;
                let route = TriedRoute {
                    account_id: selection.account_id,
                    provider: selection.sub_provider,
                    model: (!auth && request.phase == Some(RotationPhase::Unavailable))
                        .then_some(selection.model_id),
                };
                self.with(|p| {
                    if let Some(e) = p.entry_mut(tab) {
                        e.quota_tried.push(route.clone());
                    }
                });
                request.exclude_routes.push(route);
                continue;
            }
            if request.phase != Some(RotationPhase::Unavailable) {
                super::rotation::say_switched(self, tab, &decision).await;
            }
            return self.submit_continuation(ticket, account, cancelled).await;
        }
    }

    /// The report is in this lane's journal or the new lane's handoff already.
    /// A manual change can wake it only while this conversation still owns it.
    pub(super) async fn resume_pending_report(&self, tab: &str, win: i64) {
        let Some((ticket, account, mut cancelled)) = self.with(|p| {
            let e = p.entry(tab)?;
            if e.pending_report_session != Some(e.session_generation)
                || e.tracking.stopped
                || e.status != "ready"
                || e.local_lane.is_none()
                || p.selection_busy(e)
            {
                return None;
            }
            let account = e.account_id.clone()?;
            let e = p.entry_mut(tab)?;
            let ticket = TurnTicket {
                pool: self.out.id(),
                win,
                tab: tab.into(),
                token: e.begin_quota_retry(),
                page_input: false,
                session: e.session_generation,
            };
            Some((ticket, account, e.quota_retry.as_ref()?.live.subscribe()))
        }) else {
            return;
        };
        if !matches!(
            self.submit_continuation(&ticket, &account, &mut cancelled)
                .await,
            Ok(true)
        ) {
            self.with(|p| {
                if let Some(e) = p.entry_mut(tab)
                    && e.quota_retry
                        .as_ref()
                        .is_some_and(|r| r.token == ticket.token)
                {
                    e.cancel_quota_retry();
                }
            });
        }
    }

    async fn submit_continuation(
        &self,
        ticket: &TurnTicket,
        account: &str,
        cancelled: &mut tokio::sync::watch::Receiver<()>,
    ) -> Result<bool, Fault> {
        let tab = &ticket.tab;
        let token = ticket.token;
        let lane = self
            .with(|p| p.entry(tab)?.local_lane.clone())
            .ok_or_else(disconnected)?;
        let target = tokio::select! {
            biased;
            _ = cancelled.changed() => return Ok(false),
            target = lane.turn_target() => target?,
        };
        let id = format!("gui-m-quota-{token}");
        self.with(|p| {
            let e = p
                .entry(tab)
                .filter(|e| {
                    ticket.owns(e)
                        && e.account_id.as_deref() == Some(account)
                        && e.local_lane.as_ref().is_some_and(|l| l.same_lane(&lane))
                })
                .ok_or_else(disconnected)?;
            if p.selection_busy_except(e, Some(token)) {
                return Err(disconnected());
            }
            p.entry_mut(tab)
                .unwrap()
                .tracking
                .run
                .dispatch_pending_start(token, Some(id.clone()))
                .then_some(())
                .ok_or_else(disconnected)
        })?;
        let command = json!({
            "type":"prompt","id":id,"origin":{"surface":"continuation"},
            "turnId":format!("momo-quota-turn:{token}"),
            "message":crate::agent::journal::QUOTA_TURN_PROMPT,
        });
        let target = target.while_live(cancelled.clone());
        let response = tokio::select! {
            biased;
            _ = cancelled.changed() => return Ok(false),
            answer = target.submit(token, command, crate::sidecar::COMMAND_TIMEOUT) => answer?,
        };
        Ok(response["success"] == true && response["data"]["agentInvoked"] != false)
    }
}

#[test]
fn quota_continuation_yields_to_stop_a_new_prompt_or_session_change() {
    let mut pool = super::state::Pool::default();
    let mut entry = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
    let token = entry.begin_quota_retry();
    pool.entries.push(entry);
    let blocked =
        |pool: &super::state::Pool| pool.selection_busy_except(&pool.entries[0], Some(token));
    assert!(!blocked(&pool));
    pool.entries[0].tracking.stopped = true;
    assert!(blocked(&pool));
    pool.entries[0].tracking.stopped = false;
    pool.entries[0].prompted = 1;
    assert!(blocked(&pool));
    pool.entries[0].prompted = 0;
    pool.entries[0].touched = 1;
    assert!(blocked(&pool));
}

#[cfg(test)]
#[tokio::test]
async fn a_tabs_omp_hears_what_all_its_windows_say_together() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let lane = "shared-commands";
    let (_task, mut seen) = crate::sidecar::register_test_bridge_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    ctx.with(|p| {
        let entry = p.entry_mut("held").unwrap();
        entry.local_lane = crate::sidecar::local_lane(lane);
        entry.viewers.push(7);
        entry.full = Some(vec![6, 7]);
    });
    let draft = |empty: bool| json!({"type":"set_next_prompt_draft","empty":empty});
    let told = |win, command: Value| said_together(&ctx, win, "held", command);
    // A draft in either window keeps the session's timers and its idle release back.
    assert_eq!(told(7, draft(false))["empty"], false);
    assert_eq!(told(6, draft(true))["empty"], false);
    assert!(ctx.has_draft("held"));
    let level = |level: &str| json!({"type":"set_subagent_subscription","level":level});
    assert_eq!(told(7, level("events"))["level"], "events");
    assert_eq!(told(6, level("off"))["level"], "events");
    for other in [
        json!({"type":"get_state"}),
        json!({"type":"set_next_prompt_draft"}),
    ] {
        assert!(shared_command(6, "held", &other).await.unwrap().is_none());
    }

    // The window with the draft leaves: nothing waits for it any more.
    ctx.forget_drafts("held", 7).await.unwrap();
    assert!(!ctx.has_draft("held"));
    crate::hub::run_here();
    let said = tokio::time::timeout(Duration::from_secs(5), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        said,
        ("next_prompt_draft".to_owned(), json!({"empty":true}))
    );
    ctx.name_lane("held", None);
    crate::sidecar::unregister_test_lane(lane);
}
