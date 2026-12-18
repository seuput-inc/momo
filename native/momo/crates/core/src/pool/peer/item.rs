//! Managed tabs share the host pool and its per-rtab lock. The item owner
//! approves one live worker, and its durable receipt fences retries.
use super::{
    Ctx, DESKTOP, HOST, Key, LinkError, PeerReply, R, TABS, blocked, check_deleted, close, invalid,
    lookup, missing, open, reports,
};
use crate::hub::desktop::{bots, check_peer_item, item_receipt, require_item_peer};
use crate::ipc::IpcContext;
use crate::remote::devices::{routes::WireRequest, tab::is_item_tab};
use crate::server::Fault;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

tokio::task_local! {
    // The pool allocates a private hosted-* id inside open(). Only that
    // invocation of the local spawn hook inherits the authenticated key.
    static OPENING: Key;
}

tokio::task_local! {
    static LEASE: Lease;
}

pub(in crate::pool) fn bind_lane(tab: &str, params: &mut Value) {
    let key = OPENING.try_with(Clone::clone).ok().or_else(|| {
        TABS.with_borrow(|book| {
            book.views
                .iter()
                .find(|((_, rtab), v)| v.tab == tab && v.owner && is_item_tab(rtab))
                .map(|(key, _)| key.clone())
        })
    });
    if let Some((peer, rtab)) = key {
        params["itemWorkerPeer"] = peer.into();
        params["itemWorkerTab"] = rtab.into();
    }
}

fn visible(ctx: &Ctx, session: &str) -> R<()> {
    check_deleted(Some(session))?;
    let prefs = ctx
        .with(|pool| {
            pool.desktop.as_ref()?.inputs["prefs"]
                .as_str()
                .map(str::to_owned)
        })
        .ok_or_else(blocked)?;
    if crate::sessions::ipc::peer::hidden_paths(&prefs)?
        .iter()
        .any(|s| s == session)
    {
        return Err(blocked());
    }
    Ok(())
}

#[derive(Clone)]
struct Live {
    link: u64,
    view: u64,
    lane: crate::sidecar::LocalLane,
    pid: u32,
    spawn: u64,
}

impl PartialEq for Live {
    fn eq(&self, other: &Self) -> bool {
        self.link == other.link
            && self.view == other.view
            && self.lane.same_lane(&other.lane)
            && self.pid == other.pid
            && self.spawn == other.spawn
    }
}

async fn runner(ctx: &Ctx, key: &Key, session: &str) -> R<Live> {
    let (tab, id, link) = TABS
        .with_borrow(|book| {
            let view = book.views.get(key).filter(|v| v.owner)?;
            Some((view.tab.clone(), view.id, view.link?))
        })
        .ok_or_else(missing)?;
    let lane = ctx
        .with(|p| p.entry(&tab)?.local_lane.clone())
        .ok_or_else(missing)?;
    let (pid, spawn) = lane
        .item_process(&key.0, &key.1, session)
        .await
        .ok_or_else(missing)?;
    require_item_peer(&key.0, link)?;
    visible(ctx, session)?;
    if !lookup(key, link).is_ok_and(|(_, held, owner)| held == id && owner)
        || !ctx.with(|p| {
            p.entry(&tab).is_some_and(|e| {
                e.win_id == HOST
                    && e.status == "ready"
                    && e.session_file.as_deref() == Some(session)
                    && e.local_lane.as_ref().is_some_and(|l| l.same_lane(&lane))
            })
        })
    {
        return Err(missing());
    }
    Ok(Live {
        link,
        view: id,
        lane,
        pid,
        spawn,
    })
}

pub(crate) async fn item_link(peer: &str, tab: &str, pid: u32, session: &str) -> Option<u64> {
    let ctx = crate::pool::ctx_of(DESKTOP)?;
    let live = runner(&ctx, &(peer.into(), tab.into()), session)
        .await
        .ok()?;
    (pid == live.pid).then_some(live.link)
}

/// A rollback must not race a managed open, a bind or a first prompt.
/// A detached view still owns its session until it actually closes.
pub(crate) async fn abort_item(peer: &str, link: u64, tab: &str) -> R<Value> {
    if !is_item_tab(tab) {
        return Err(blocked());
    }
    let key = (peer.to_owned(), tab.to_owned());
    super::on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let gate = super::gate(&key);
            let _guard = gate.lock().await;
            if ctx.is_none() || TABS.with_borrow(|book| book.views.contains_key(&key)) {
                return Err(blocked());
            }
            item_receipt(&key.0, link, &key.1, json!({"op":"abort","closed":true})).await
        })
    })
    .await?
}

#[derive(Clone)]
pub(in crate::pool) struct Lease {
    key: Key,
    session: String,
    live: Live,
    started: Instant,
}

pub(in crate::pool) fn current_lease() -> Option<Lease> {
    LEASE.try_with(Clone::clone).ok()
}

impl Lease {
    pub(in crate::pool) async fn verify(&self, ctx: &Ctx) -> R<()> {
        if runner(ctx, &self.key, &self.session).await? != self.live
            || self.started.elapsed() >= Duration::from_millis(1500)
        {
            return Err(Fault::new(
                "remote_blocked",
                "The managed worker lease expired.",
            ));
        }
        Ok(())
    }
}

pub(super) enum Route {
    Forward(&'static str),
    Answer(Value),
    Send(Box<Submission>),
}

pub(super) struct Target<'a> {
    pub(super) ctx: &'a Ctx,
    pub(super) key: &'a Key,
    pub(super) wire: &'a WireRequest,
    pub(super) caller: &'a IpcContext,
}

// Wait outside the rtab lock: tab.close must be able to cancel a stalled hook.
// route() checks the live binding again under the lock before taking a lease.
pub(super) async fn wait_setup(ctx: &Ctx, key: &Key, link: u64, command: &Value) -> R<()> {
    if is_item_tab(&key.1)
        && matches!(
            command["type"].as_str(),
            Some(
                "prompt"
                    | "set_goal"
                    | "steer"
                    | "follow_up"
                    | "agent_control_aside"
                    | "agent_control_item_mail"
            )
        )
    {
        require_item_peer(&key.0, link)?;
        let (tab, _, _) = lookup(key, link)?;
        ctx.wait_worker_setup(&tab).await?;
    }
    Ok(())
}

impl Target<'_> {
    async fn receipt(&self, step: Value) -> R<Value> {
        item_receipt(&self.key.0, self.wire.link, &self.key.1, step).await
    }

    pub(super) async fn route(
        &self,
        host: &str,
        method: &str,
        params: &Value,
    ) -> Result<Route, LinkError> {
        if !is_item_tab(&self.key.1) {
            return Err(blocked().into());
        }
        require_item_peer(&self.key.0, self.wire.link)?;
        // A retired generation must still be closable by its owner.
        match method {
            "tab.close" => return Ok(Route::Forward("tab.close")),
            "tab.closeIfIdle" => return Ok(Route::Forward("tab.closeIfIdle")),
            "tab.open" | "tab.start" | "tab.restart" | "tab.command" => {
                return Err(blocked().into());
            }
            _ => {}
        }
        let effect = self.receipt(json!({"op":"read"})).await?;
        if method == "host.item.open" {
            return self.open(host, params, &effect).await.map(Route::Answer);
        }
        let (tab, id, owner) = lookup(self.key, self.wire.link)?;
        if !owner || effect["opened"] != true {
            return Err(blocked().into());
        }
        let (session, cwd) = self
            .ctx
            .with(|p| {
                let entry = p
                    .entry(&tab)
                    .filter(|e| e.win_id == HOST && e.device_views.contains(&id))?;
                Some((entry.session_file.clone(), entry.cwd.clone()))
            })
            .ok_or_else(missing)?;
        if effect["session"].is_string() && effect["session"].as_str() != session.as_deref() {
            return Err(blocked().into());
        }
        if let Some(s) = &session {
            visible(self.ctx, s)?;
        }
        match method {
            "host.item.start" => Ok(Route::Forward("tab.start")),
            "host.item.restart" => {
                let session = session.ok_or_else(blocked)?;
                if params["sessionPath"] != session
                    || params
                        .get("cwd")
                        .is_some_and(|v| v.as_str() != cwd.as_deref())
                {
                    return Err(blocked().into());
                }
                self.receipt(json!({"op":"open","session":session})).await?;
                visible(self.ctx, &session)?;
                if lookup(self.key, self.wire.link)?.1 != id
                    || !self.ctx.with(|p| {
                        p.entry(&tab)
                            .is_some_and(|e| e.session_file.as_ref() == Some(&session))
                    })
                {
                    return Err(missing().into());
                }
                self.ctx
                    .start_or_restart(&tab, "restart", Some(session))
                    .await?;
                Ok(Route::Answer(Value::Null))
            }
            "host.item.command" => self
                .command(&tab, session, params, effect)
                .await
                .map_err(Into::into),
            "tab.sideChannel" if params["frame"]["type"] == "workerReportResult" => {
                Ok(Route::Forward("tab.sideChannel"))
            }
            "tab.shown" => Ok(Route::Forward("tab.shown")),
            _ => Err(blocked().into()),
        }
    }

    async fn open(&self, host: &str, params: &Value, effect: &Value) -> PeerReply {
        let path = super::session_path(params, host)?;
        let existing =
            TABS.with_borrow(|b| b.views.get(self.key).map(|v| (v.tab.clone(), v.owner)));
        let fresh = path.is_none() && existing.is_none();
        if (fresh || params.get("backend").is_some())
            && (!effect["backend"].is_object() || params["backend"] != effect["backend"])
            || params.get("sessionRef").is_some()
            || params.get("kind").is_some_and(|k| k != "agent")
            || effect["worktree"]["path"].is_string() && params["cwd"] != effect["worktree"]["path"]
            || existing.as_ref().is_some_and(|(_, owner)| !owner)
            || fresh && (effect["opened"] == true || params["fresh"] != true)
        {
            return Err(blocked().into());
        }
        // A reconnect may carry just the rtab. Validate the session behind
        // that handle before open() can replay its snapshot or any reports.
        if let Some((tab, _)) = &existing {
            let held = self.ctx.with(|p| p.entry(tab)?.session_file.clone());
            if effect["session"].is_string() && effect["session"].as_str() != held.as_deref() {
                return Err(blocked().into());
            }
            if let Some(session) = held.as_deref() {
                visible(self.ctx, session)?;
            }
        }
        if let Some(path) = path {
            visible(self.ctx, path)?;
            if effect["session"] != path
                || ["momo-live:", "momo-journal:", "momo-wsl:"]
                    .iter()
                    .any(|p| path.starts_with(p))
                || self
                    .ctx
                    .view_target(path)
                    .as_str()
                    .is_some_and(|tab| existing.as_ref().is_none_or(|(held, _)| held != tab))
            {
                return Err(blocked().into());
            }
        }
        let result = async {
            let opened = OPENING
                .scope(
                    self.key.clone(),
                    open(
                        self.ctx,
                        host,
                        self.key,
                        self.wire.link,
                        params,
                        self.caller,
                    ),
                )
                .await?;
            let (tab, _, owner) = lookup(self.key, self.wire.link)?;
            if !owner {
                return Err(blocked().into());
            }
            require_item_peer(&self.key.0, self.wire.link)?;
            if existing.is_none() {
                self.receipt(json!({"op":"open","session":path})).await?;
                // Only the execution host can run the checkout's setup hook.
                if path.is_none()
                    && let Some(cwd) = effect["worktree"]["path"].as_str()
                {
                    self.ctx.with(|p| {
                        if let Some(entry) = p.entry_mut(&tab) {
                            entry.worktree = Some(effect["worktree"].clone());
                        }
                    });
                    self.ctx.begin_worker_setup(&tab, cwd);
                }
            }
            Ok(opened)
        }
        .await;
        if result.is_err() && existing.is_none() {
            close(self.ctx, self.key).await?;
        }
        if !crate::remote::has_link(self.wire.link) {
            super::disconnected(self.wire.link, false);
        }
        result
    }

    async fn command(
        &self,
        tab: &str,
        session: Option<String>,
        params: &Value,
        effect: Value,
    ) -> R<Route> {
        let cmd = &params["command"];
        let kind = cmd["type"].as_str().ok_or_else(invalid)?;
        let fields = cmd.as_object().ok_or_else(invalid)?;
        let has_only = |keys: &[&str]| {
            fields
                .keys()
                .all(|k| k == "type" || keys.contains(&k.as_str()))
        };
        let nonempty = |k: &str| cmd[k].as_str().is_some_and(|s| !s.trim().is_empty());
        let mut check =
            json!({"item":effect["item"],"generation":effect["generation"],"session":session});
        let first = fields.contains_key("itemFirst");
        let bind = fields.contains_key("itemTab");
        let mut marker = None;
        if bind {
            if cmd["itemTab"] != self.key.1
                || kind != "agent_control_worker"
                || cmd["managed"] != true
                || !has_only(&["itemTab", "from", "managed", "worktree"])
                || !nonempty("from")
                || cmd.get("worktree").is_some_and(|v| v != false)
            {
                return Err(blocked());
            }
            marker = reports::opener(self.key, params)?.map(str::to_owned);
        } else if first {
            if cmd["itemFirst"] != self.key.1
                || !match kind {
                    "prompt" => {
                        has_only(&["itemFirst", "message", "streamingBehavior", "deliveryId"])
                            && nonempty("message")
                            && cmd.get("deliveryId").is_none_or(Value::is_string)
                            && cmd.get("streamingBehavior").is_none_or(|v| v == "followUp")
                    }
                    "set_goal" => {
                        has_only(&["itemFirst", "objective", "message"])
                            && nonempty("objective")
                            && cmd.get("message").is_none_or(Value::is_string)
                    }
                    _ => false,
                }
            {
                return Err(blocked());
            }
        } else {
            match kind {
                "get_state"
                | "get_last_assistant_text"
                | "get_transcript_page"
                | "get_available_models"
                | "get_session_stats"
                | "get_model_roles"
                | "get_settings_schema"
                | "get_settings"
                | "set_setting"
                | "agent_control_review"
                | "read_image_blob"
                | "agent_control_sent"
                | "agent_control_attachment"
                | "abort"
                | "abort_and_restore_queue"
                | "set_model" => return Ok(Route::Forward("tab.command")),
                "agent_control_item_mail"
                    if effect["confirmed"] == true
                        && has_only(&["key", "session", "item", "generation", "message"])
                        && nonempty("key")
                        && nonempty("message")
                        && cmd["session"] == check["session"]
                        && cmd["item"] == check["item"]
                        && cmd["generation"] == check["generation"] =>
                {
                    check["mail"] = json!({"key":cmd["key"],"fingerprint":crate::sha256_hex(cmd["message"].as_str().unwrap().as_bytes())});
                }
                "agent_control_aside"
                    if effect["confirmed"] == true
                        && has_only(&["message", "images"])
                        && nonempty("message")
                        && cmd.get("images").is_none_or(Value::is_array) => {}
                "prompt" | "steer" | "follow_up"
                    if effect["confirmed"] == true
                        && has_only(&["message", "images", "streamingBehavior"])
                        && nonempty("message") => {}
                _ => return Err(blocked()),
            }
        }
        let session = session.ok_or_else(missing)?;
        let started = Instant::now();
        let live = runner(self.ctx, self.key, &session).await?;
        if live.link != self.wire.link
            || !check_peer_item(&self.key.0, &self.key.1, live.pid, &check).await
        {
            return Err(Fault::new(
                "remote_blocked",
                "The item owner did not grant this session a lease.",
            ));
        }
        let lease = Lease {
            key: self.key.clone(),
            session,
            live,
            started,
        };
        lease.verify(self.ctx).await?;
        let mut command = cmd.clone();
        if crate::hub::desktop::uses_model(&command) && !(first && effect["confirmed"] == true) {
            bots::reserve(
                self.caller.user_data.as_deref().ok_or_else(blocked)?,
                &self.key.0,
                &format!("tab:{}", self.wire.key),
                false,
            )?;
        }
        let mut fingerprint = None;
        if bind {
            command.as_object_mut().unwrap().remove("itemTab");
            self.receipt(json!({"op":"bind","session":lease.session}))
                .await?;
        } else if first {
            command.as_object_mut().unwrap().remove("itemFirst");
            command.as_object_mut().unwrap().remove("deliveryId");
            let hash = crate::sha256_hex(
                json!([kind, cmd["message"], cmd["objective"]])
                    .to_string()
                    .as_bytes(),
            );
            let taken = self
                .receipt(json!({"op":"first","session":lease.session,"fingerprint":hash}))
                .await?;
            if taken == false {
                return Ok(Route::Answer(
                    json!({"type":"response","command":kind,"success":true}),
                ));
            }
            if taken != true {
                return Err(blocked());
            }
            fingerprint = Some(hash);
        }
        let submission = Submission {
            lease,
            tab: tab.to_owned(),
            command,
            fingerprint,
        };
        if bind {
            let (_, id, _) = lookup(self.key, self.wire.link)?;
            let response = submission.send(self.ctx).await?;
            if response["success"] == true {
                if response["data"]["itemFence"] != 1 {
                    return Err(Fault::new(
                        "unsupported",
                        "The worker did not confirm item fencing.",
                    ));
                }
                if let Some(opener) = marker {
                    reports::bind(self.key, id, &opener)?;
                }
            }
            return Ok(Route::Answer(response));
        }
        Ok(Route::Send(Box::new(submission)))
    }
}

pub(super) struct Submission {
    lease: Lease,
    tab: String,
    command: Value,
    fingerprint: Option<String>,
}

impl Submission {
    pub(super) async fn send(self, ctx: &Ctx) -> R<Value> {
        let lease = self.lease;
        lease.verify(ctx).await?;
        let result = LEASE
            .scope(
                lease.clone(),
                crate::pool::desktop_control::command(
                    ctx,
                    &self.tab,
                    self.command,
                    crate::sidecar::COMMAND_TIMEOUT,
                ),
            )
            .await?;
        if result["success"] == true
            && let Some(fingerprint) = self.fingerprint
        {
            if runner(ctx, &lease.key, &lease.session).await? != lease.live {
                return Err(missing());
            }
            item_receipt(
                &lease.key.0,
                lease.live.link,
                &lease.key.1,
                json!({"op":"confirm","fingerprint":fingerprint}),
            )
            .await?;
        }
        Ok(result)
    }
}

#[cfg(test)]
pub(crate) async fn test_item_lane(
    peer: String,
    rtab: String,
    session: String,
) -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    crate::pool::on_pool(Some(DESKTOP), move |ctx| {
        Box::pin(async move {
            let ctx = ctx.unwrap();
            let key = (peer, rtab);
            let tab = TABS.with_borrow(|b| b.views[&key].tab.clone());
            let lane = ctx.with(|p| p.entry(&tab).unwrap().local_lane.clone().unwrap());
            // lane_ended posts its cleanup to the hub. Detach the original
            // route before shutdown so it cannot clear the replacement.
            crate::pool::page::forget_lane(DESKTOP, &tab, &tab);
            assert!(lane.shutdown_confirmed(&tab).await);
            let state = json!({
                "sessionFile": session,
                "backend": {"kind":"omp"},
                "itemWorkerPeer": key.0,
                "itemWorkerTab": key.1
            });
            let seen = crate::sidecar::register_test_command_lane_with_state(&tab, Some(state));
            ctx.with(|p| {
                p.desktop.as_mut().unwrap().next.insert(tab.clone(), 1);
                let entry = p.entry_mut(&tab).unwrap();
                entry.local_lane = crate::sidecar::local_lane(&tab);
                // The fake omp must never try to rotate the preflight account.
                entry.account_id = None;
                entry.backend = Some(crate::agent::BackendId::Omp);
                entry.status = "ready".to_owned();
                entry.local_status = Some(json!({"status":"ready"}));
            });
            ctx.register_session_file(&tab, &session).await.unwrap();
            crate::pool::desktop_control::refresh(&ctx).await.unwrap();
            (tab, seen)
        })
    })
    .await
    .unwrap()
}
