//! The pool's tabs and the windows that show them: acquiring and releasing a tab, each window's view (active, visible,
//! split, remembered), the full-channel wiring that follows it, viewers, and the lists windows are told.

use serde_json::{Map, Value, json};

use super::AutoCloseTurn;
use super::peer::shows_tabs;
use super::removing::{self, Way};
use super::split::{
    SplitNode, as_split_layout, forget_split_tab, map_split_leaves, remembered_split_of,
};
use super::state::{Closer, Ctx, Entry, P, Pool, R, Window};
use crate::server::Fault;
use crate::sessions::deleted::Opening;
use crate::web::router;

/// The paired page an agent's release must not take a dirty tab from (`tabs.agentClose`'s `unlessDirty`): the router
/// (main's `WsRouter.host`) and the device whose live connections are asked.
pub(super) struct FileEditGuard {
    pub host: u64,
    pub device: String,
}

impl FileEditGuard {
    pub(super) fn parse(value: &Value) -> Option<FileEditGuard> {
        Some(FileEditGuard {
            host: value.get("host")?.as_u64()?,
            device: value.get("device")?.as_str()?.to_owned(),
        })
    }
}

/// What a tab acquired for a window needs from main's side (`acquire`'s arguments).
#[derive(Default)]
pub(super) struct Acquire {
    pub cwd: String,
    pub win: i64,
    pub tab: String,
    pub session_path: Option<String>,
    pub kind: String,
    pub worktree: Option<Value>,
    pub fresh: bool,
    pub placeholder: bool,
    pub defer_start: bool,
    pub title: Option<String>,
    pub device: Option<String>,
    pub task: Option<String>,
    pub opener: Option<String>,
    /// A worker's parent lives on the requesting peer. No local opener or setup grant.
    pub remote_parent: bool,
    /// An agent or a rule opens the tab, not the person (`Entry::agent_opened`).
    pub agent_opened: bool,
    /// Display only. A saved chat can wake without being created as a worker.
    pub background: bool,
    pub former_ids: Option<Vec<String>>,
    pub backend: Option<crate::agent::BackendId>,
    /// A host capability check pins launch only. An explicit backend stays pinned.
    pub backend_preflight: bool,
    pub account_id: Option<String>,
    pub omp_sign_in: bool,
    pub model_id: Option<String>,
    pub sub_provider: Option<String>,
    pub resume_handle: Option<crate::agent::ResumeHandle>,
    pub role: Option<String>,
    pub worker_route: Option<Value>,
    pub bot_chat: Option<Value>,
}

/// The sanitized page request after resolving any local catalog reference.
#[derive(Default)]
pub(crate) struct PageTab {
    pub omp_sign_in: Option<String>,
    /// The id the page already shows the tab under (`Pool::page_tab_id`).
    pub tab: Option<String>,
    pub agent_opened: bool,
    pub background: bool,
    pub worker_route: Option<Value>,
    pub resume_handle: Option<crate::agent::ResumeHandle>,
    pub restore_saved: bool,
    pub chat_home: Option<String>,
    pub session_path: Option<String>,
    pub explicit_kind: bool,
    /// A bot home can be viewed from another desktop window, just as from a phone.
    pub home: bool,
    pub role: Option<String>,
    pub device: Option<String>,
    pub worktree: Option<Value>,
    pub task: Option<String>,
    pub cwd: Option<String>,
    pub chat: bool,
    pub default_workspace: bool,
    pub placeholder: bool,
    pub backend: Option<crate::agent::BackendId>,
}

/// Where a paired host's stock file belongs. A restore puts its worktree back first.
async fn host_folder<F: Future<Output = R<Value>>>(
    path: &str,
    restore: bool,
    ask: impl Fn(&'static str, Value, Option<u64>) -> F,
) -> R<Value> {
    let params = json!({"sessionPath":path,"restore":restore});
    // WORKTREE_PREPARE_BUDGET_MS: three git calls and the setup hook.
    ask("sessions.folder", params, restore.then_some(300_000)).await
}

/// The kind of a paired host's stock file, and its folder asked beside it: two reads of one row cost one round trip.
/// A restore writes, so its folder is left for the caller to ask once the kind allows it.
async fn host_row<F: Future<Output = R<Value>>>(
    path: &str,
    restore: bool,
    ask: impl Fn(&'static str, Value, Option<u64>) -> F,
) -> R<(Value, Option<R<Value>>)> {
    let kind = ask("sessions.kindFor", json!({"sessionPath":path}), None);
    if restore {
        return Ok((kind.await?, None));
    }
    let (kind, folder) = tokio::join!(kind, host_folder(path, false, &ask));
    Ok((kind?, Some(folder)))
}

/// The same acquire as restore and New Window: reserve the entry before asking for its mirror.
pub(crate) async fn spawn_page_tab(
    id: Option<u64>,
    win: i64,
    mut request: PageTab,
) -> R<Option<Value>> {
    super::on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(None) };
            let registered = || ctx.with(|pool| pool.windows.contains_key(&win));
            if !registered() && (id.is_some() || !ctx.admit_window(win).await?) {
                return Ok(None);
            }
            if let (Some(path), Some(device)) = (&request.session_path, &request.device) {
                // Provider conversation ids and issued WSL references are resolved by tab.open.
                // Only a stock file has a stamped kind and a recorded folder to check first.
                if crate::sessions::ipc::stock_file(path) {
                    let ask = |method: &'static str, params, budget| {
                        crate::remote::devices::host_call::page_request(
                            device, method, params, budget,
                        )
                    };
                    let restore = request.restore_saved;
                    let (kind, asked) = host_row(path, restore, ask).await?;
                    let chat = kind == "chat";
                    if request.explicit_kind && chat != request.chat {
                        return Ok(Some(json!({"tabId":null,"refusal":"kind-mismatch"})));
                    }
                    request.chat = chat;
                    // A peer too old for the folder probe still checks its folder at tab.open.
                    if !chat {
                        let state = match asked {
                            Some(state) => state.unwrap_or_default(),
                            None => host_folder(path, restore, ask).await?,
                        };
                        if let Some(refused) = missing_folder(&state) {
                            return Ok(Some(refused));
                        }
                    }
                }
            }
            // Only the host catalog chooses the folder for an issued WSL reference.
            let guest = request
                .session_path
                .as_deref()
                .is_some_and(|path| crate::wsl_copy::reference::parse_ref(path).is_some());
            let neutral = request.chat || (request.default_workspace && !guest);
            let cwd = if let Some(device) = &request.device {
                let caller = (!neutral)
                    .then(|| {
                        request.cwd.or_else(|| {
                            ctx.with(|pool| {
                                let entry = Ctx::entry_for_window(pool, win, None)
                                    .filter(|entry| entry.device == request.device)?;
                                entry
                                    .remote_tab()
                                    .map(|tab| tab.cwd())
                                    .or_else(|| entry.cwd.clone())
                            })
                        })
                    })
                    .flatten();
                if let Some(cwd) = caller {
                    cwd
                } else {
                    crate::remote::devices::host_call::request(
                        device,
                        "workspace.default",
                        json!({}),
                        None,
                    )
                    .await?
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Fault::new("remote_path_unavailable", "No workspace on the host")
                    })?
                    .to_owned()
                }
            } else if let Some(home) = request.chat_home {
                home
            } else if neutral {
                let folder = crate::server::on_pool(
                    || {
                        let dir =
                            momo_base::fs::default_workspace(&momo_base::paths::momo_home(), true)?;
                        #[cfg(not(windows))]
                        let dir = dir.canonicalize().unwrap_or(dir);
                        Ok::<_, Fault>(dir)
                    },
                    "The workspace lookup panicked",
                )
                .await??;
                folder.to_string_lossy().into_owned()
            } else {
                let cwd = request.cwd.or_else(|| {
                    ctx.with(|pool| match Ctx::entry_for_window(pool, win, None) {
                        Some(entry) if entry.device.is_none() => entry.cwd.clone(),
                        _ => pool.windows.get(&win).and_then(|w| w.cwd.clone()),
                    })
                });
                let Some(cwd) = cwd
                    .filter(|s| !s.is_empty())
                    .or_else(crate::sessions::ipc::initial_cwd)
                else {
                    return Ok(None);
                };
                cwd
            };
            // Probes and the asynchronous mirror factory can both yield to a second window.
            // Serialize only the final owner check and acquire of this device + file.
            let gate = request
                .session_path
                .as_deref()
                .map(|path| ctx.open_gate(request.device.as_deref(), path));
            let _guard = match &gate {
                Some(gate) => Some(gate.lock().await),
                None => None,
            };
            if !registered() {
                return Ok(Some(Value::Null));
            }
            let user_open = !request.agent_opened && !request.background;
            if let Some(path) = &request.session_path
                && let Some(result) = ctx
                    .reopen_held_file(
                        win,
                        path,
                        request.device.as_deref(),
                        request.home,
                        user_open,
                    )
                    .await?
            {
                return Ok(Some(result));
            }
            let fresh = request.session_path.is_none();
            let mut acquire = Acquire {
                win,
                tab: ctx.with(|pool| pool.page_tab_id(request.tab.as_deref())),
                device: request.device,
                task: request.task,
                worktree: request.worktree,
                cwd: cwd.clone(),
                kind: if request.chat { "chat" } else { "agent" }.into(),
                session_path: request.session_path,
                fresh,
                agent_opened: fresh && request.agent_opened,
                background: request.background || (!fresh && request.agent_opened),
                placeholder: fresh && request.placeholder,
                role: request.role,
                worker_route: request.worker_route,
                backend: request.backend,
                account_id: request
                    .resume_handle
                    .as_ref()
                    .and_then(|h| h.account_id())
                    .map(str::to_owned),
                resume_handle: request.resume_handle,
                ..Default::default()
            };
            if let Some(id) = request.omp_sign_in {
                let registry = ctx
                    .with(|pool| pool.accounts_override.clone())
                    .unwrap_or_else(crate::accounts::shared_registry);
                super::selection::bind_omp_sign_in(&registry, &mut acquire, &id)?;
            }
            let id = ctx.open_window_tab(acquire).await?;
            Ok(Some(id.map_or(Value::Null, |id| {
                if user_open && !fresh {
                    ctx.use_bot_chat(&id);
                }
                let mut reply = json!({"tabId": id});
                if neutral {
                    reply["cwd"] = json!(cwd);
                }
                reply
            })))
        })
    })
    .await?
}

/// Reopening an already held file needs no session index or launch inputs. A joining window
/// must already have a mirror in main for the pool's view notifications.
pub(crate) async fn reopen_held_file(
    id: Option<u64>,
    win: i64,
    path: String,
    device: Option<String>,
    home: bool,
    user_open: bool,
) -> R<Option<Value>> {
    super::on_pool(id, move |ctx| {
        Box::pin(async move {
            let Some(ctx) = ctx else { return Ok(None) };
            ctx.reopen_held_file(win, &path, device.as_deref(), home, user_open)
                .await
        })
    })
    .await?
}

fn missing_folder(state: &Value) -> Option<Value> {
    if state["missing"] != true {
        return None;
    }
    let mut result = json!({"tabId":null,"refusal":"folder-missing"});
    if let Some(folder) = state["folder"].as_str().filter(|s| !s.is_empty()) {
        result["folder"] = json!(folder);
    }
    if state["saved"].is_object() {
        result["saved"] = state["saved"].clone();
    }
    Some(result)
}

impl Ctx {
    async fn admit_window(&self, win: i64) -> R<bool> {
        if !self.with(|pool| pool.windows.contains_key(&win)) {
            if self.window_facts(win).await?.0 {
                return Ok(false);
            }
            self.with_window(win, |_| {});
        }
        Ok(true)
    }

    pub(super) fn open_gate(
        &self,
        device: Option<&str>,
        path: &str,
    ) -> std::rc::Rc<tokio::sync::Mutex<()>> {
        self.with(|pool| {
            let key = super::state::owner_key(device, path);
            pool.opening_peer.retain(|_, gate| gate.strong_count() > 0);
            let gate = pool.opening_peer.entry(key).or_default();
            gate.upgrade().unwrap_or_else(|| {
                let lock = std::rc::Rc::new(tokio::sync::Mutex::new(()));
                *gate = std::rc::Rc::downgrade(&lock);
                lock
            })
        })
    }

    async fn reopen_held_file(
        &self,
        win: i64,
        path: &str,
        device: Option<&str>,
        home: bool,
        user_open: bool,
    ) -> R<Option<Value>> {
        let owner = self.with(|pool| {
            pool.find_owner(device, path)
                .map(|(_, owner)| (owner.tab_id.clone(), owner.win_id))
        });
        let Some((tab, owner_win)) = owner else {
            return Ok(None);
        };
        if shares_window_tab(win, owner_win, home) {
            if !self.admit_window(win).await? {
                return Ok(None);
            }
            if let Some(view) = self.join_tab(win, &tab).await? {
                if user_open {
                    self.use_bot_chat(&tab);
                }
                return Ok(Some(view));
            }
        }
        Ok(Some(
            json!({"tabId": null, "ownerTabId": tab, "ownerWinId": owner_win, "refusal": "owned"}),
        ))
    }
}

pub(super) fn shares_window_tab(win: i64, owner_win: i64, home: bool) -> bool {
    owner_win != win
        && (home
            || win < 0
            || owner_win < 0
            || std::env::var("MOMO_TEST_VIEWER_WINDOWS").as_deref() == Ok("1"))
}

/// A refusal leaves the caller with no new tab. Only Held may be resolved by joining another tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AcquireRefusal {
    BotHomeOnly,
    Deleted,
    Mutating,
    Held,
    Removing,
    Unavailable,
    Launch,
    Closed,
    Registration,
}

fn bot_chat_would_be_new(cwd: &str, session: Option<&str>) -> bool {
    crate::agentctl::service::instance(super::desktop_control::PORT)
        .is_ok_and(|control| control.bot_chat_would_be_new(cwd, session))
}

impl AcquireRefusal {
    pub(super) async fn for_bot(cwd: &str, session: Option<&str>) -> Option<Self> {
        if !bot_chat_would_be_new(cwd, session) {
            return None;
        }
        // Older stock files can predate the registry. A missing file would start a fresh chat.
        if let Some(path) = session
            && crate::sessions::ipc::stock_file(path)
            && tokio::fs::metadata(path)
                .await
                .is_ok_and(|file| file.is_file())
        {
            return None;
        }
        Some(Self::BotHomeOnly)
    }

    pub(super) fn for_file(
        path: &str,
        device: Option<&str>,
        backend: Option<crate::agent::BackendId>,
    ) -> Option<Self> {
        if crate::sessions::deleted::has_of(path, device, backend) {
            Some(Self::Deleted)
        } else if crate::sessions::deleted::mutating(path, device) {
            Some(Self::Mutating)
        } else {
            None
        }
    }

    pub(super) fn fault(self) -> Fault {
        let (code, message) = match self {
            Self::BotHomeOnly => ("bot_home_only", "Open the bot’s Home chat instead."),
            Self::Deleted => ("session_deleted", "Session was deleted"),
            Self::Mutating => (
                "session_mutating",
                "This session is being changed. Try again shortly.",
            ),
            Self::Held => (
                "session_starting",
                "The host is still opening or closing this session.",
            ),
            Self::Removing => ("worktree_removing", "The host is removing this worktree."),
            Self::Unavailable => (
                "tab_unavailable",
                "The requested tab is unavailable on the host.",
            ),
            Self::Launch => (
                "session_start_failed",
                "The host could not prepare the session to start.",
            ),
            Self::Closed => (
                "tab_closed",
                "The host closed the tab while opening this session.",
            ),
            Self::Registration => (
                "session_registration_failed",
                "The host could not register the session tab.",
            ),
        };
        Fault::new(code, message)
    }
}

enum AcquireSlot {
    New,
    Seeded(usize),
}

impl Ctx {
    // ---- the window's "closed" listeners ----------------------------------------------------------------------

    /// The first use registers the one close listener, including for a window waiting for its first tab.
    fn with_window(&self, win: i64, update: impl FnOnce(&mut Window)) {
        let first = self.with(|pool| {
            let entry = pool.windows.entry(win);
            let first = matches!(entry, std::collections::hash_map::Entry::Vacant(_));
            update(entry.or_default());
            first
        });
        if first {
            self.push(&json!({"k": "listenClosed", "win": win}));
        }
    }

    /// Only creation registers a desktop window. A later project switch cannot recreate a closed window.
    pub(super) fn set_window_cwd(&self, p: &P) -> R<Value> {
        let win = p.i("win")?;
        let cwd = p.s("cwd")?;
        if p.b("register") && (win > 0 || crate::web::router::window_of(win).is_some()) {
            self.with_window(win, |window| window.cwd = Some(cwd));
            return Ok(Value::Bool(true));
        }
        Ok(Value::Bool(self.change_window_cwd(win, &cwd)))
    }

    pub(super) fn change_window_cwd(&self, win: i64, cwd: &str) -> bool {
        self.with(|pool| {
            if let Some(existing) = pool.windows.get_mut(&win).and_then(|w| w.cwd.as_mut()) {
                cwd.clone_into(existing);
                return true;
            }
            false
        })
    }

    pub(super) async fn prepare_desktop_window(&self, win: i64, request: P) -> R<Value> {
        let plan = spawn_plan(&request).await?;
        let cwd = plan["window"]
            .as_str()
            .expect("spawn plan includes the window cwd");
        let closed = || {
            Fault::new(
                "window_closed",
                "The desktop window reservation is no longer available",
            )
        };
        if win <= 0 || self.with(|pool| pool.windows.contains_key(&win)) {
            return Err(closed());
        }
        self.with_window(win, |_| {});
        if self.window_facts(win).await?.0 {
            self.window_closed(win).await?;
            return Err(closed());
        }
        // The close listener can remove a window while its handle answers. Never recreate it here.
        self.with(|pool| {
            pool.windows.get_mut(&win).ok_or_else(closed)?.cwd = Some(cwd.to_owned());
            Ok::<_, Fault>(())
        })?;
        self.push(&json!({"k": "desktopWindowCwd", "win": win, "cwd": cwd}));
        Ok(plan)
    }

    /// The shim still owns the quit gate and provisional handle. It calls synchronously after the shell's receipt.
    pub(super) async fn attach_desktop_window(&self, win: i64, tab_id: Option<String>) -> R<bool> {
        let Some(plan) = self.with(|pool| pool.windows.get_mut(&win)?.spawn.take()) else {
            return Ok(false);
        };
        if let Some(layout) = plan.get("layout") {
            return Ok(self.restore_layout(win, layout).await? > 0);
        }
        let tab = &plan["tab"];
        let opened = self
            .open_window_tab(Acquire {
                win,
                tab: tab_id.unwrap_or_default(),
                cwd: tab["cwd"].as_str().unwrap_or_default().to_owned(),
                kind: tab["kind"].as_str().unwrap_or("agent").to_owned(),
                session_path: tab["sessionPath"].as_str().map(str::to_owned),
                device: tab["device"].as_str().map(str::to_owned),
                fresh: tab["fresh"] == true,
                placeholder: tab["placeholder"] == true,
                ..Default::default()
            })
            .await?;
        if tab["sessionPath"].is_string()
            && let Some(id) = &opened
        {
            self.use_bot_chat(id);
        }
        Ok(opened.is_some())
    }

    async fn open_window_tab(&self, mut args: Acquire) -> R<Option<String>> {
        if args.tab.is_empty() {
            args.tab = self.with(Pool::mint_tab_id);
        }
        let id = args.tab.clone();
        match self.try_acquire(args, None).await? {
            Ok(()) => Ok(Some(id)),
            Err(reason @ AcquireRefusal::BotHomeOnly) => Err(reason.fault()),
            Err(_) => Ok(None),
        }
    }

    /// Opening a chat and typing in it are separate actions. Keep the
    /// existing restrictions on opens, including tabs with an opener.
    fn use_bot_chat(&self, tab: &str) {
        self.use_bot_chat_if(tab, |e| !Pool::is_worker(e));
    }

    /// A saved chat an agent reopened can have an opener. Only the original
    /// creation flag proves that it is a worker (see host_tabs).
    pub(super) fn use_bot_chat_if(&self, tab: &str, eligible: impl FnOnce(&Entry) -> bool) {
        if self.out.id() != super::DESKTOP {
            return;
        }
        if let Some((cwd, path)) = self.with(|pool| {
            let e = pool.entry(tab)?;
            if e.device.is_some() || e.hosted_view || e.agent_opened || !eligible(e) {
                return None;
            }
            Some((e.cwd.clone()?, e.session_file.clone()?))
        }) && let Ok(control) = crate::agentctl::service::instance(super::desktop_control::PORT)
        {
            control.reopen_bot_chat(&cwd, &path);
        }
    }

    pub(super) fn window_cwd(&self, win: i64) -> Option<String> {
        self.with(|pool| pool.windows.get(&win).and_then(|w| w.cwd.clone()))
    }

    pub(super) fn when_closed(&self, win: i64, closer: Closer) {
        self.with_window(win, |window| {
            if !window.closers.contains(&closer) {
                window.closers.push(closer);
            }
        });
    }

    pub(super) fn not_when_closed(&self, win: i64, closer: Closer) {
        self.with(|pool| {
            if let Some(window) = pool.windows.get_mut(&win) {
                window.closers.retain(|candidate| *candidate != closer);
            }
        });
    }

    /// The window closed: every tab it owns is released and every tab it viewed is left, in the order they were added.
    pub(super) async fn window_closed(&self, win: i64) -> R<()> {
        crate::ipc::terminal::window_closed(win);
        crate::fs::media::release_owner(win);
        crate::stats::window_closed(win);
        let Some(window) = self.with(|pool| pool.windows.remove(&win)) else {
            return Ok(());
        };
        for closer in window.closers {
            match closer {
                Closer::Entry(seq) => {
                    let tab = self.with(|pool| pool.by_seq(seq).map(|entry| entry.tab_id.clone()));
                    if let Some(tab) = tab {
                        self.release_checked(&tab, None, None, false, super::Only::Person, None)
                            .await?;
                    }
                }
                Closer::Viewer(seq, viewer) => {
                    let tab = self.with(|pool| pool.by_seq(seq).map(|entry| entry.tab_id.clone()));
                    if let Some(tab) = tab {
                        self.leave_as_viewer(&tab, viewer).await?;
                    }
                }
            }
        }
        Ok(())
    }

    // ---- starting, persisting ---------------------------------------------------------------------------------

    /// `#ensureStarted`: spawn a tab's sidecar unless one is already under way or it has already run.
    pub(super) async fn ensure_started(&self, tab: &str) -> R<()> {
        let Some((seq, asleep)) = self.with(|pool| {
            let entry = pool.entry(tab).filter(|entry| !entry.preparing)?;
            let asleep = entry
                .local_status
                .as_ref()
                .and_then(|payload| payload["status"].as_str())
                .map(|status| status == "asleep");
            Some((entry.seq, asleep))
        }) else {
            return Ok(());
        };
        let asleep = match asleep {
            Some(asleep) => asleep,
            None => self.facts(&[tab.to_string()]).await?[tab]["status"].as_str() == Some("asleep"),
        };
        if !asleep || !self.with(|pool| pool.live(seq)) {
            return Ok(());
        }
        // Zero-auto-login guard: when the profile is configured and this local tab has no bound
        // accountId and no enabled account exists for its backend (e.g. 0 accounts on fresh
        // install), refuse to auto-spawn stock OMP against host ~/.omp.
        let needs_account = self.with(|pool| {
            let Some(entry) = pool.entry(tab) else {
                return false;
            };
            if entry.device.is_some() || entry.hosted_view || entry.account_id.is_some() {
                return false;
            }
            let target_backend = entry.backend.unwrap_or(crate::agent::BackendId::Omp);
            if let Some(reg) = &pool.accounts_override {
                !reg.has_enabled_account_for(target_backend)
            } else if crate::accounts::is_profile_configured() {
                !crate::accounts::has_enabled_account_for(target_backend)
            } else {
                false
            }
        });
        if needs_account {
            self.with(|pool| {
                if let Some(entry) = pool.entry_mut(tab) {
                    entry.status = "error".to_owned();
                    entry.failure = Some(json!({
                        "code": "needs_account",
                        "message": "No account configured. Add an account to start a session.",
                    }));
                }
            });
            self.forward_status(tab).await?;
            return Ok(());
        }
        let session_file =
            self.with(|pool| pool.entry(tab).and_then(|entry| entry.session_file.clone()));
        self.start_or_restart(tab, "start", session_file).await?;
        Ok(())
    }

    /// `#notifyWindowTabsChanged`: the persistence hook hears the window's layout, except while a restore builds it.
    pub(super) async fn notify_window_tabs_changed(&self, win: i64) -> R<()> {
        self.notify_layout(win, None).await
    }

    async fn notify_layout(&self, win: i64, acquire: Option<&str>) -> R<()> {
        let skip = self.with(|pool| !pool.window_tabs_hook || pool.restoring.contains(&win));
        if skip {
            return Ok(());
        }
        let layout = self.tab_layout_for_window(win).await?;
        self.ask(
            "onWindowTabsChanged",
            json!({"win": win, "layout": layout, "acquire": acquire}),
        )
        .await?;
        Ok(())
    }

    // ---- acquiring ----------------------------------------------------------------------------------------------

    async fn acquire_slot(
        &self,
        tab: &str,
        win: i64,
        device: Option<&str>,
        hosted: bool,
        backend: Option<crate::agent::BackendId>,
        query: Value,
    ) -> R<Result<AcquireSlot, AcquireRefusal>> {
        // A session the user deleted never comes back as a tab, whoever asks (a layout, a marker, a reopen; a hosted
        // view names the host's own file). Main answers the rest: a handle still held, a worktree being removed. A
        // backend's native session id is blocked only by that backend's tombstone: another backend's session that
        // shares the id still opens.
        let file = query["sessionPath"].as_str().map(str::to_owned);
        let check_file = || {
            file.as_deref().and_then(|path| {
                AcquireRefusal::for_file(path, if hosted { None } else { device }, backend)
            })
        };
        let mut refusal = check_file();
        // Admission checks main's held handle and may reenter the pool. Only the recovery seed present when the
        // check began can resume this acquire.
        let expected = self.with(|pool| pool.entry_any(tab).map(|entry| entry.seq));
        let cwd = query["cwd"]
            .as_str()
            .filter(|_| device.is_none() && !hosted)
            .map(str::to_owned);
        while refusal.is_none() {
            if self.ask("blocked", query.clone()).await?.as_bool() == Some(true) {
                refusal = Some(AcquireRefusal::Held);
                break;
            }
            // Check after the asynchronous admission request, just before the
            // entry is reserved. A removal may have started during that request.
            match &cwd {
                Some(cwd) => match removing::way(self, cwd).await {
                    Way::Clear => break,
                    Way::Waited => {}
                    Way::Refused => refusal = Some(AcquireRefusal::Removing),
                },
                None => break,
            }
        }
        let slot = self.with(|pool| {
            let Some(at) = pool.index(tab) else {
                // Release still addresses this id while it retires the old mirror.
                return (expected.is_none() && pool.entry_any(tab).is_none())
                    .then_some(AcquireSlot::New);
            };
            let entry = &mut pool.entries[at];
            if expected != Some(entry.seq)
                || !entry.recovering_acquire
                || entry.win_id != win
                || entry.device.as_deref() != device
                || entry.hosted_view != hosted
            {
                return None;
            }
            entry.recovering_acquire = false;
            Some(AcquireSlot::Seeded(at))
        });
        // Realpath and the admission callback may have yielded while a local window took the file.
        if refusal.is_none()
            && !hosted
            && matches!(slot, Some(AcquireSlot::New))
            && file
                .as_deref()
                .is_some_and(|path| self.with(|pool| pool.find_owner(device, path).is_some()))
        {
            refusal = Some(AcquireRefusal::Held);
        }
        if let Some(reason) = check_file().or(refusal) {
            if matches!(slot, Some(AcquireSlot::Seeded(_))) {
                self.release(tab).await?;
            }
            return Ok(Err(reason));
        }
        Ok(slot.ok_or(AcquireRefusal::Unavailable))
    }

    fn new_acquire_entry(&self, tab: String, win: i64, kind: String, status: String) -> usize {
        self.with(|pool| {
            let at = pool.entries.len();
            let seq = pool.next_seq();
            pool.entries.push(Entry::new(seq, tab, win, kind, status));
            at
        })
    }

    /// A local failure rolls back only the entry that reserved the id. A close or a replacement can run during a
    /// factory, start or window callback. A lost instance has nobody left to answer cleanup asks.
    async fn cancel_local_acquire(&self, tab: &str, seq: u64) -> R<()> {
        if self.out.open() && self.with(|pool| pool.live(seq)) {
            self.release(tab).await?;
        }
        Ok(())
    }

    /// Creates a tab on its owning window and returns whether it was acquired and whether its id is still in use.
    pub(super) async fn acquire(&self, args: Acquire, restored: Option<&Value>) -> R<(bool, bool)> {
        let tab = args.tab.clone();
        let acquired = self.try_acquire(args, restored).await?.is_ok();
        Ok((acquired, self.with(|pool| pool.has(&tab))))
    }

    /// An automatic retirement hears of the open of a local session from here on, and keeps hearing of one that was
    /// refused, until a tab holds the session.
    pub(super) async fn try_acquire(
        &self,
        args: Acquire,
        restored: Option<&Value>,
    ) -> R<Result<(), AcquireRefusal>> {
        // Desktop, web and paired tab.open converge here on the owning host. Only control and
        // the peer worker protocol can set these flags, never a tab:spawn payload.
        if args.device.is_none()
            && !args.agent_opened
            && !args.remote_parent
            && let Some(reason) =
                AcquireRefusal::for_bot(&args.cwd, args.session_path.as_deref()).await
        {
            return Ok(Err(reason));
        }
        let backend = args.backend.or_else(|| {
            restored
                .and_then(|r| r.get("backend"))
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value::<crate::agent::BackendId>(v.clone()).ok())
        });
        let session = args
            .session_path
            .clone()
            .filter(|path| args.device.is_none() && !path.is_empty());
        let opening = session.as_deref().map(|path| Opening::begin(path, backend));
        let outcome = self.acquire_as(args, restored, backend).await?;
        if let (Some(path), Some(opening)) = (&session, opening)
            && (outcome.is_ok() || self.with(|pool| pool.find_owner(None, path).is_some()))
        {
            opening.opened();
        }
        Ok(outcome)
    }

    async fn acquire_as(
        &self,
        mut args: Acquire,
        restored: Option<&Value>,
        effective_backend: Option<crate::agent::BackendId>,
    ) -> R<Result<(), AcquireRefusal>> {
        if let Some(saved) = restored {
            args.worktree = saved.get("worktree").filter(|v| v.is_object()).cloned();
            args.former_ids = saved["formerIds"].as_array().map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect()
            });
        }
        let slot = self
            .acquire_slot(
                &args.tab,
                args.win,
                args.device.as_deref(),
                false,
                effective_backend,
                json!({
                    "tab": args.tab, "sessionPath": args.session_path, "device": args.device, "cwd": args.cwd,
                }),
            )
            .await?;
        let slot = match slot {
            Ok(slot) => slot,
            Err(reason) => return Ok(Err(reason)),
        };
        let tab = args.tab;
        let effective_account_id = args.account_id.clone().or_else(|| {
            restored
                .and_then(|r| r.get("accountId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        let effective_model_id = args
            .model_id
            .as_deref()
            .and_then(crate::agent::concrete_model)
            .map(str::to_owned)
            .or_else(|| restored.and_then(super::selection::saved_model))
            .or_else(|| {
                let alias = args
                    .model_id
                    .as_deref()
                    .filter(|id| crate::accounts::models::is_default_alias(id))?;
                let account = effective_account_id
                    .as_deref()
                    .filter(|_| args.device.is_none())?;
                self.with(|pool| pool.accounts_override.clone())
                    .unwrap_or_else(crate::accounts::shared_registry)
                    .claude_alias_model(account, alias)
            });
        let effective_sub_provider = args.sub_provider.clone().or_else(|| {
            restored
                .and_then(|r| r.get("subProvider"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
        let effective_resume_handle = args.resume_handle.clone().or_else(|| {
            restored
                .and_then(|r| r.get("resumeHandle"))
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value::<crate::agent::ResumeHandle>(v.clone()).ok())
        });
        // A tab of another backend's saved title and who set it (`titleSource`): its lane starts with them, also when
        // its session has no handle yet to carry them (a name typed before the first message).
        let saved_title = restored.and_then(|r| {
            let source = r.get("titleSource")?.as_str()?;
            let text = r
                .get("title")?
                .as_str()
                .filter(|text| crate::agent::journal::usable_session_title(text))?;
            Some((text.to_owned(), source.to_owned()))
        });
        let at = match slot {
            AcquireSlot::Seeded(at) => {
                self.with(|pool| {
                    let entry = &mut pool.entries[at];
                    if entry.backend.is_none()
                        && let Some(backend) = effective_backend
                    {
                        entry.backend = Some(backend);
                    }
                    if entry.account_id.is_none()
                        && let Some(account_id) = effective_account_id
                    {
                        entry.account_id = Some(account_id);
                    }
                    if entry.model_id.is_none()
                        && let Some(model_id) = effective_model_id
                    {
                        entry.model_id = Some(model_id);
                    }
                    if entry.sub_provider.is_none()
                        && let Some(sub_provider) = effective_sub_provider
                    {
                        entry.sub_provider = Some(sub_provider);
                    }
                    if entry.resume_handle.is_none()
                        && let Some(handle) = effective_resume_handle
                    {
                        entry.resume_handle = Some(handle);
                    }
                });
                at
            }
            AcquireSlot::New => {
                let parent = args
                    .opener
                    .as_deref()
                    .and_then(|id| {
                        self.with(|pool| {
                            pool.entry(id)
                                .filter(|entry| entry.device.is_none() && !entry.hosted_view)
                                .and_then(|entry| entry.session_file.clone())
                        })
                    })
                    .or_else(|| {
                        restored
                            .filter(|r| r["openedByDevice"].is_null())
                            .and_then(|r| r["openedBy"].as_str())
                            .map(str::to_owned)
                    });
                let effective_role = args
                    .role
                    .clone()
                    .or_else(|| args.opener.as_ref().map(|_| "worker".to_owned()))
                    .filter(|role| {
                        crate::agentctl::app::orchestration::ROLES
                            .iter()
                            .any(|(key, _)| key == role)
                    });
                // Reserve the identity before the factory enters main. A reentrant open sees the reservation and a
                // close can retire it even while the factory is assembling the mirror and launch inputs.
                let reservation = args.device.is_none().then(|| {
                    let at = self.new_acquire_entry(
                        tab.clone(),
                        args.win,
                        args.kind.clone(),
                        "asleep".into(),
                    );
                    let seq = self.with(|pool| {
                        let entry = &mut pool.entries[at];
                        entry.preparing = true;
                        if args.fresh
                            && effective_resume_handle.is_none()
                            && effective_account_id.is_none()
                            && effective_model_id.is_none()
                            && let Some(mut worker) = args
                                .worker_route
                                .as_ref()
                                .and_then(super::selection::worker_pool)
                        {
                            if !args.backend_preflight {
                                worker.pinned = effective_backend;
                            }
                            entry.worker_pool = Some(worker);
                        }
                        entry.seq
                    });
                    self.when_closed(args.win, Closer::Entry(seq));
                    seq
                });
                if args.device.is_none()
                    && let Some(path) = &args.session_path
                {
                    crate::agent::ipc::keep_saved_session(path.clone());
                }
                // The factory receives the binding that this layout will actually reopen.
                let mut binding = Map::new();
                for (key, value) in [
                    ("accountId", effective_account_id.as_ref()),
                    ("model", effective_model_id.as_ref()),
                    ("subProvider", effective_sub_provider.as_ref()),
                    ("role", effective_role.as_ref()),
                ] {
                    if let Some(value) = value {
                        binding.insert(key.into(), json!(value));
                    }
                }
                if let Some((text, source)) = &saved_title {
                    binding.insert("sessionTitle".into(), json!({"text":text,"source":source}));
                }
                // A fresh worker on a peer has a route, but no local account
                // or role. The host selects its account from that route.
                if let Some(route) = args.worker_route {
                    binding.insert("workerRoute".into(), route);
                }
                if args.omp_sign_in {
                    // The provider login must never write into a quota sibling's profile.
                    binding.insert("spawnRotation".into(), json!("already_selected"));
                }
                let restored_account = (!binding.is_empty()).then_some(binding);
                let spawned = self
                    .ask(
                        "spawn",
                        json!({
                            "tab": tab, "entry": reservation, "win": args.win, "cwd": args.cwd, "kind": args.kind, "fresh": args.fresh,
                            "device": args.device, "sessionPath": args.session_path, "worktree": args.worktree,
                            "parentUnknown": parent.is_none() && (args.remote_parent || args.opener.is_some() || restored.is_some_and(|r| !r["openedBy"].is_null())), "parentSession": parent,
                            "restorePending": restored.is_some() && args.session_path.is_none(),
                            "botChat": args.bot_chat,
                            "restoredBotId": restored.and_then(|r| r.get("botChatId")),
                            "wslTabTag": restored.and_then(|r| r.get("wslTabTag")),
                            "placeholder": args.placeholder, "deferStart": args.defer_start, "agentOpened": args.agent_opened,
                            "backend": effective_backend,
                            "resumeHandle": effective_resume_handle,
                            "restoredAccount": restored_account,
                        }),
                    )
                    .await;
                let spawned = match spawned {
                    Ok(value) => value,
                    Err(error) => {
                        if let Some(seq) = reservation {
                            self.cancel_local_acquire(&tab, seq).await?;
                        }
                        // The caller's tab still exists. Return the adapter's
                        // launch failure to the opener after rollback.
                        if (args.agent_opened || args.omp_sign_in)
                            && self.with(|pool| pool.desktop.is_some())
                        {
                            return Err(error);
                        }
                        return Ok(Err(AcquireRefusal::Launch));
                    }
                };
                let status = spawned["status"].as_str().unwrap_or("asleep").to_string();
                let at = match reservation {
                    Some(seq) => {
                        self.with(|pool| pool.entries.iter().position(|entry| entry.seq == seq))
                    }
                    None => Some(self.new_acquire_entry(
                        tab.clone(),
                        args.win,
                        args.kind,
                        status.clone(),
                    )),
                };
                let Some(at) = at else {
                    return Ok(Err(AcquireRefusal::Closed));
                };
                self.with(|pool| {
                    let entry = &mut pool.entries[at];
                    entry.preparing = false;
                    entry.status = status;
                    entry.device = args.device.clone();
                    entry.sync_local_status(&spawned);
                    // Main resolved this local lane against the current account registry. The saved
                    // binding may name a removed account or a backend the user no longer has.
                    if args.device.is_none() && spawned.get("accountId").is_some() {
                        entry.backend = serde_json::from_value(spawned["backend"].clone())
                            .ok()
                            .or(effective_backend);
                        entry.account_id = spawned["accountId"].as_str().map(str::to_owned);
                        entry.model_id = super::selection::saved_model(&spawned);
                        entry.sub_provider = spawned["subProvider"].as_str().map(str::to_owned);
                    } else {
                        entry.backend = effective_backend
                            .or_else(|| serde_json::from_value(spawned["backend"].clone()).ok());
                        entry.account_id = effective_account_id;
                        entry.model_id = effective_model_id;
                        entry.sub_provider = effective_sub_provider;
                    }
                    entry.resume_handle = effective_resume_handle
                        .filter(|handle| {
                            entry
                                .backend
                                .is_none_or(|backend| handle.backend == backend)
                                && (entry.account_id.is_none()
                                    || handle.compatible_with_account(entry.account_id.as_deref()))
                        })
                        .or_else(|| serde_json::from_value(spawned["resumeHandle"].clone()).ok());
                    if spawned["openingRemote"] == true {
                        entry.remote_handle = Some(tokio::sync::watch::Sender::new(
                            spawned["remoteHandle"].as_u64(),
                        ));
                    }
                    entry.bot_chat_port = args
                        .bot_chat
                        .as_ref()
                        .and_then(|b| b["botChatPort"].as_u64());
                    entry.bot_chat_id = spawned["botChatId"].as_str().map(str::to_owned);
                });
                self.name_lane(&tab, spawned["lane"].as_str().map(str::to_owned));
                at
            }
        };
        let local = args.device.is_none();
        // Stock starts a new file for a journal it never wrote. Only a durable
        // open by this parent authorizes moving its worker to that new address.
        let unwritten = args.session_path.as_ref().filter(|path| {
            local
                && args.agent_opened
                && self.out.id() == super::DESKTOP
                && restored.and_then(Value::as_object).is_some_and(|saved| {
                    crate::agentctl::service::instance(super::desktop_control::PORT).is_ok_and(
                        |ctl| super::layout::owed_open(ctl.send_outbox.as_ref(), saved, path),
                    )
                })
                && !std::path::Path::new(path).is_file()
        });
        let (seq, needs_file, bound) = self.with(|pool| {
            let mut bound = args
                .opener
                .is_some_and(|id| pool.bind_opener(&tab, &id).is_some());
            let entry = &mut pool.entries[at];
            entry.device = args.device.clone();
            entry.placeholder = args.placeholder;
            entry.unstarted = args.session_path.is_none();
            if let Some(tree) = args.worktree {
                entry.worktree = Some(tree);
            }
            entry.title = args
                .title
                .filter(|title| crate::agent::journal::usable_session_title(title))
                .map(Some);
            entry.title_source = saved_title.map(|(_, source)| source);
            entry.task = args.task.filter(|task| !task.is_empty());
            // Never cleared by a later acquire: the person shows the tab, which no acquire of a rule undoes.
            entry.agent_opened |= args.agent_opened;
            entry.background |= args.background;
            if let Some(path) = unwritten {
                entry.previous_session = Some(path.clone());
            }
            // Publish the restored parent with the very first session observation. A
            // worker can report as soon as finish_acquire registers the session.
            if let Some(saved) = restored
                && let Some(opener) = saved["openedBy"].as_str().filter(|s| !s.is_empty())
            {
                entry.opened_by_session = Some(opener.into());
                entry.opened_by_device = saved["openedByDevice"].as_str().map(str::to_owned);
                bound = true;
            }
            if let (Some(ids), Some(path)) = (args.former_ids, &args.session_path)
                && !path.is_empty()
            {
                entry.former = Some((path.clone(), ids));
            }
            (entry.seq, entry.session_file.is_none(), bound)
        });
        // Main keeps who opened it, and that an agent did, for a new core's seed (`opener` item).
        if bound || args.agent_opened || args.background {
            self.push_opener(&tab);
        }
        if let Some(reason) = args.session_path.as_deref().and_then(|path| {
            AcquireRefusal::for_file(path, args.device.as_deref(), effective_backend)
        }) {
            self.cancel_local_acquire(&tab, seq).await?;
            return Ok(Err(reason));
        }
        if local && args.agent_opened && self.out.id() == super::DESKTOP {
            self.begin_worker_setup(&tab, &args.cwd);
        }
        let outcome = self
            .finish_acquire(
                &tab,
                args.win,
                seq,
                args.session_path
                    .as_deref()
                    .filter(|path| needs_file && !path.is_empty()),
                args.defer_start,
            )
            .await;
        if local && outcome.is_err() {
            self.cancel_local_acquire(&tab, seq).await?;
        }
        Ok(match outcome {
            Err(_) => Err(AcquireRefusal::Registration),
            Ok(()) if !self.with(|pool| pool.live(seq)) => Err(AcquireRefusal::Closed),
            Ok(()) => Ok(()),
        })
    }

    /// `acquireHostedView`: false when the session was deleted.
    pub(super) async fn acquire_hosted_view(
        &self,
        win: i64,
        tab: String,
        session_path: String,
        view: &P,
        background: bool,
    ) -> R<bool> {
        let kind = view.s("kind")?;
        let status = view.s("status")?;
        let Ok(slot) = self
            .acquire_slot(
                &tab,
                win,
                None,
                true,
                None,
                json!({"tab": tab, "sessionPath": session_path, "cwd": "", "hosted": true}),
            )
            .await?
        else {
            return Ok(false);
        };
        let at = match slot {
            AcquireSlot::New => self.new_acquire_entry(tab.clone(), win, kind, status),
            AcquireSlot::Seeded(at) => at,
        };
        let (seq, needs_file) = self.with(|pool| {
            let now = pool.clock();
            let entry = &mut pool.entries[at];
            entry.hosted_view = true;
            entry.background |= background;
            // The device's tab may be mid-turn as this window joins it: its events so far reached nobody here.
            if let Some(reading) = view.0.get("reading").filter(|value| !value.is_null()) {
                entry.tracking.run = super::run::RunState::from_reading(reading, None, now);
            }
            (entry.seq, entry.session_file.is_none())
        });
        if background {
            self.push_opener(&tab);
        }
        self.finish_acquire(
            &tab,
            win,
            seq,
            needs_file.then_some(session_path.as_str()),
            false,
        )
        .await?;
        Ok(true)
    }

    async fn finish_acquire(
        &self,
        tab: &str,
        win: i64,
        seq: u64,
        session_path: Option<&str>,
        defer_start: bool,
    ) -> R<()> {
        self.when_closed(win, Closer::Entry(seq));
        // On replay the handle can already have listeners, a newer file and a saved layout.
        let saved = self.ask("acquired", json!({"tab": tab})).await?.as_bool() == Some(true);
        if !self.with(|pool| pool.live(seq)) {
            return Ok(());
        }
        if let Some(path) = session_path {
            self.register_session_file_of(seq, path).await?;
            if !self.with(|pool| pool.live(seq)) {
                return Ok(());
            }
        }
        if !defer_start {
            // The host pool has no page that shows a tab. A worker a hosted chat opened there would otherwise become
            // its active, visible tab and read as looked at by the person, so it was never retired (#635).
            let active = shows_tabs(win)
                && self.with(|pool| {
                    if let Some(active) = pool.active_by_window.get(&win) {
                        return active == tab;
                    }
                    if pool.entry(tab).is_some_and(Entry::opens_off_strip) {
                        return false;
                    }
                    pool.active_by_window.insert(win, tab.to_string());
                    pool.visible_by_window.insert(win, vec![tab.to_string()]);
                    true
                });
            if active {
                self.sync_full_wiring(win).await?;
            }
            if self.with(|pool| pool.live(seq)) {
                self.ensure_started(tab).await?;
            }
        }
        if !saved && self.with(|pool| pool.live(seq)) {
            self.notify_layout(win, Some(tab)).await?;
        }
        Ok(())
    }

    // ---- the full channel, by window --------------------------------------------------------------------------

    pub(super) async fn sync_full_wiring(&self, win: i64) -> R<()> {
        let tabs = self.with(|pool| {
            pool.shown_in(win)
                .iter()
                .map(|entry| entry.tab_id.clone())
                .collect::<Vec<_>>()
        });
        // Starting a deferred pane can yield to another selection or a window hide.
        for tab in tabs {
            if self.with(|pool| pool.pane_streams(win, &tab)) {
                self.wire_full(&tab, win).await?;
            } else {
                self.unwire_full(&tab, win);
            }
        }
        Ok(())
    }

    /// Full-channel wiring for window `win`, attached only while the tab is visible in it. Being wired is being shown,
    /// so this is where a deferred tab's process gets spawned.
    async fn wire_full(&self, tab: &str, win: i64) -> R<()> {
        let Some(seq) = self.with(|pool| {
            pool.entry(tab)
                .filter(|entry| entry.shown_in(win) && !entry.wired_in(win))
                .map(|entry| entry.seq)
        }) else {
            return Ok(());
        };
        self.ensure_started(tab).await?;
        let first = self.with(|pool| {
            if !pool.pane_streams(win, tab) {
                return None;
            }
            let entry = pool
                .entry_mut(tab)
                .filter(|entry| entry.seq == seq && entry.shown_in(win) && !entry.wired_in(win))?;
            entry.page.wired(win);
            match &mut entry.full {
                Some(wins) => {
                    if !wins.contains(&win) {
                        wins.push(win);
                    }
                    Some(false)
                }
                None => {
                    entry.full = Some(vec![win]);
                    Some(true)
                }
            }
        });
        if let Some(first) = first {
            if win > 0 {
                self.restore_live_output(tab, win);
            }
            // The first window shows the tab: its omp may suggest again. Main keeps the windows for a new core's seed.
            self.push(&json!({"k": "shown", "tab": tab, "win": win, "first": first}));
        }
        Ok(())
    }

    /// Stop forwarding the tab's full channel to window `win`; the last window takes the listeners off.
    pub(super) fn unwire_full(&self, tab: &str, win: i64) {
        if !self.with(|pool| pool.entry(tab).is_some_and(|entry| entry.wired_in(win))) {
            return;
        }
        // Already received while shown: delivered, as when each was sent alone.
        self.page_flush_subagents(tab);
        let last = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let wins = entry.full.as_mut()?;
            if !wins.contains(&win) {
                return None;
            }
            entry.page.unwired(win);
            let wins = entry.full.as_mut()?;
            if wins.len() == 1 {
                entry.full = None;
                Some(true)
            } else {
                wins.retain(|candidate| *candidate != win);
                Some(false)
            }
        });
        if let Some(last) = last {
            self.push(&json!({"k": "unshown", "tab": tab, "win": win, "last": last}));
        }
    }

    // ---- releasing ----------------------------------------------------------------------------------------------

    pub(super) async fn release(&self, tab: &str) -> R<()> {
        self.release_entry(tab, None, None, false, false, None)
            .await
            .map(|_| ())
    }

    /// Remove the entry before notifying or disposing anything. Return its window only if it was removed.
    /// `unless_dirty`: an agent's release of a paired page's tab is refused while a live connection of that page
    /// names it dirty, checked under the router's lock in the same step that removes it (`NoLateDirtyRelease`).
    /// `reject_if_busy`: refuse release atomically under the pool lock while a turn or compaction is active.
    /// `unviewed`: refuse while another window or a paired device has the tab open, in the same step. A viewer can
    /// join while an agent's release of a host-pool tab awaits its worktree settings or the device's host.
    /// `session`: refuse unless the tab still holds the session of that generation and is not leaving it.
    pub(super) async fn release_entry(
        &self,
        tab: &str,
        expected: Option<AutoCloseTurn>,
        unless_dirty: Option<&FileEditGuard>,
        reject_if_busy: bool,
        unviewed: bool,
        session: Option<u64>,
    ) -> R<Option<i64>> {
        let only = if unviewed {
            super::Only::Unviewed
        } else {
            super::Only::Any
        };
        self.release_checked(tab, expected, unless_dirty, reject_if_busy, only, session)
            .await
    }

    pub(super) async fn release_checked(
        &self,
        tab: &str,
        expected: Option<AutoCloseTurn>,
        unless_dirty: Option<&FileEditGuard>,
        reject_if_busy: bool,
        only: super::Only,
        session: Option<u64>,
    ) -> R<Option<i64>> {
        let removed = self.with(|pool| {
            let mut remove = || {
                let at = pool.index(tab)?;
                if reject_if_busy && pool.entries[at].reject_close_busy() {
                    return None;
                }
                if only == super::Only::Unviewed && !pool.entries[at].unviewed() {
                    return None;
                }
                if session.is_some_and(|session| !pool.entries[at].in_session(session)) {
                    return None;
                }
                if let Some(expected) = &expected
                    && !pool.can_release(&pool.entries[at], expected)
                {
                    return None;
                }
                // Capture both owners before removal. The subsequent snapshot no longer lists the child.
                let opener = (only == super::Only::Person && !pool.quitting)
                    .then(|| close_opener(pool, &pool.entries[at]))
                    .flatten();
                let mut entry = pool.entries.remove(at);
                entry.worker_setup = None;
                // Nothing after the removal takes back what the close began for this session.
                entry.session_scope = crate::server::Scope::detached();
                super::windows_lifecycle::retiring(self.out.id(), &entry);
                if self.out.id() == super::DESKTOP
                    && !pool.quitting
                    && let Some(desktop) = pool.desktop.as_ref()
                {
                    super::desktop_watch::released(&entry, desktop);
                }
                let removed = (entry.seq, entry.win_id, opener);
                pool.detached.push(entry);
                Some(removed)
            };
            match unless_dirty {
                Some(guard) => router::unless_dirty(guard.host, &guard.device, tab, remove),
                None => remove(),
            }
        });
        let Some((seq, win, opener)) = removed else {
            return Ok(None);
        };
        // The tab is gone for everyone now (`byTabId.delete`): main stops handing out its sidecar.
        if self.out.id() == super::DESKTOP {
            crate::worktree_prompts::withdraw_tab(tab);
            super::desktop_checkout::changed();
        }
        self.push(&json!({"k": "gone", "tab": tab}));
        let result = self.release_detached(tab, seq, opener).await;
        self.with(|pool| pool.detached.retain(|entry| entry.seq != seq));
        result.map(|()| Some(win))
    }

    async fn release_detached(&self, tab: &str, seq: u64, opener: Option<Value>) -> R<()> {
        self.model_wait_forget(tab);
        self.settle_watch_forget(tab);
        let (win, device, hosted, session_file) = self.with(|pool| {
            let entry = pool.by_seq(seq).expect("a released entry is detached");
            super::bot_usage::detached(pool, entry);
            (
                entry.win_id,
                entry.device.clone(),
                entry.hosted_view,
                entry.session_file.clone(),
            )
        });
        let running = self.on_running_change().await;
        // While the entry still names its session: a row without one is never shared, opened or dropped with it.
        self.with(|pool| {
            self.log_questions_of(pool, seq);
            pool.request_owners.retain(|_, owner| *owner != seq);
        });
        let unregistered = self.unregister_session_file_of(seq).await;
        self.with(|pool| {
            pool.answered.retain(|_, answered| answered.seq != seq);
        });
        let announced = self
            .announce_release(tab, seq, session_file.as_deref(), opener)
            .await;
        self.not_when_closed(win, Closer::Entry(seq));
        crate::ipc::terminal::tab_released(tab);
        let stop = self.ask(
            "dispose",
            json!({
                "tab": tab, "device": device, "hosted": hosted,
                "sessionFile": session_file,
                "ownerKey": session_file.as_ref().map(|file| super::state::owner_key(device.as_deref(), file)),
            }),
        )
        .await;
        self.with(|pool| {
            if let Some(entry) = pool.by_seq_mut(seq) {
                self.dispose_lane(entry, stop.as_ref().ok());
            }
        });
        self.leave_window_view(tab, win).await?;
        let viewers = self.with(|pool| {
            pool.by_seq_mut(seq)
                .map(|entry| std::mem::take(&mut entry.viewers))
                .unwrap_or_default()
        });
        for viewer in viewers {
            self.not_when_closed(viewer, Closer::Viewer(seq, viewer));
            self.leave_window_view(tab, viewer).await?;
            self.send_tab_list(viewer, None, None).await?;
            let (destroyed, _) = self.window_facts(viewer).await?;
            if !destroyed {
                self.notify_window_tabs_changed(viewer).await?;
            }
        }
        running
            .and(unregistered)
            .and(announced)
            .and(stop.map(|_| ()))
    }

    async fn announce_release(
        &self,
        tab: &str,
        seq: u64,
        session_file: Option<&str>,
        opener: Option<Value>,
    ) -> R<()> {
        let (device, hosted, cwd, title, task, former, devices) = self.with(|pool| {
            let entry = pool.by_seq(seq).expect("a released entry is detached");
            (
                entry.device.clone(),
                entry.hosted_view,
                entry.cwd.clone(),
                entry
                    .title
                    .clone()
                    .flatten()
                    .filter(|title| !title.is_empty()),
                entry.task.clone(),
                entry.former.clone(),
                entry.device_views.clone(),
            )
        });
        let mut activity = json!({"type": "released", "tabId": tab});
        if let Some(file) = session_file.filter(|_| !hosted) {
            let cwd = match cwd {
                Some(cwd) => cwd,
                None => self.cwd_of(tab).await?,
            };
            let mut session = Map::new();
            session.insert("path".into(), Value::from(file));
            if let Some(device) = device.as_ref().filter(|device| !device.is_empty()) {
                session.insert("device".into(), Value::from(device.clone()));
            }
            session.insert(
                "title".into(),
                Value::from(
                    title
                        .or(task.filter(|task| !task.is_empty()))
                        .unwrap_or_default(),
                ),
            );
            session.insert("cwd".into(), Value::from(cwd));
            let former_ids: Vec<String> = match &former {
                Some((path, ids)) if path == file => ids.clone(),
                _ => Vec::new(),
            };
            session.insert("formerIds".into(), json!(former_ids));
            if let Some(opener) = opener.filter(|o| o["child"] == file) {
                session.insert("tellOpener".into(), true.into());
                session.insert("closeOpener".into(), opener);
            }
            activity["session"] = Value::Object(session);
        }
        self.announce(activity).await?;
        // The devices viewing it hear the tab is gone while its omp still runs.
        if !devices.is_empty() {
            self.ask("endViews", json!({"tab": tab, "views": devices}))
                .await?;
        }
        Ok(())
    }

    /// `#leaveWindowView`: `tab` is gone from window `win`'s view (released, or the window left it): its visible set,
    /// split and remembered splits forget it, and when it was the active tab the oldest other tab the window shows
    /// takes over.
    pub(super) async fn leave_window_view(&self, tab: &str, win: i64) -> R<()> {
        enum Next {
            Done,
            Sync,
            Elect,
        }
        let next = self.with(|pool| {
            if let Some(visible) = pool.visible_by_window.get_mut(&win) {
                visible.retain(|id| id != tab);
            }
            if let Some(split) = pool.split_by_window.get(&win).cloned()
                && split.contains(tab)
            {
                let node = SplitNode::Split(Box::new(split));
                let remaining = as_split_layout(map_split_leaves(&node, &mut |id| {
                    (id != tab).then(|| id.to_string())
                }));
                match remaining {
                    Some(remaining) => pool.split_by_window.insert(win, remaining),
                    None => {
                        pool.split_by_window.remove(&win);
                    }
                }
            }
            if let Some(remembered) = pool.remembered_by_window.get(&win).cloned() {
                let kept = forget_split_tab(&remembered, tab);
                if kept.is_empty() {
                    pool.remembered_by_window.remove(&win);
                } else {
                    pool.remembered_by_window.insert(win, kept);
                }
            }
            if !pool.entries.iter().any(|entry| entry.shown_in(win)) {
                pool.active_by_window.remove(&win);
                pool.visible_by_window.remove(&win);
                pool.split_by_window.remove(&win);
                pool.remembered_by_window.remove(&win);
                return Next::Done;
            }
            if pool.active_by_window.get(&win).map(String::as_str) != Some(tab) {
                return Next::Sync;
            }
            pool.active_by_window.remove(&win);
            // No page shows the host pool's tabs: none of them takes over as its active one.
            if !shows_tabs(win) {
                pool.visible_by_window.remove(&win);
                return Next::Sync;
            }
            Next::Elect
        });
        match next {
            Next::Done => Ok(()),
            Next::Sync => self.sync_full_wiring(win).await,
            Next::Elect => {
                // During window teardown every entry self-releases; activating a sibling whose window is already gone
                // would wire forwarders for nothing.
                let (destroyed, _) = self.window_facts(win).await?;
                if destroyed {
                    return Ok(());
                }
                let elected = self.with(|pool| {
                    let candidates = pool.shown_in(win);
                    let visible = pool.visible_by_window.get(&win);
                    let candidate = candidates
                        .iter()
                        .find(|entry| visible.is_some_and(|ids| ids.contains(&entry.tab_id)))
                        .or_else(|| candidates.iter().find(|entry| !entry.opens_off_strip()))
                        .map(|entry| entry.tab_id.clone());
                    let Some(candidate) = candidate else {
                        pool.visible_by_window.remove(&win);
                        return false;
                    };
                    if visible.is_none_or(Vec::is_empty) {
                        pool.visible_by_window.insert(win, vec![candidate.clone()]);
                    }
                    pool.active_by_window.insert(win, candidate);
                    true
                });
                if elected {
                    self.sync_full_wiring(win).await?;
                }
                Ok(())
            }
        }
    }

    // ---- viewers ----------------------------------------------------------------------------------------------

    /// What an open answers with tab `tab` of another window shown in `win`. `joined`: this open made the view, so a page
    /// that no longer wants the tab lets it go; a view the window had before is not the open's to end. None when the tab
    /// is unknown.
    pub(super) async fn join_tab(&self, win: i64, tab: &str) -> R<Option<Value>> {
        let had = self.with(|pool| pool.entry(tab).is_some_and(|entry| entry.shown_in(win)));
        let mut view = json!({"tabId":tab,"attached":true});
        if !had {
            view["joined"] = json!(true);
        }
        Ok(self.attach_viewer(win, tab).await?.then_some(view))
    }

    /// `attachViewer`: show another window's tab in `win` too. False when the tab is unknown.
    pub(super) async fn attach_viewer(&self, win: i64, tab: &str) -> R<bool> {
        enum Step {
            Unknown,
            Already,
            Joined(u64, bool),
        }
        let step = self.with(|pool| {
            let Some(entry) = pool.entry_mut(tab) else {
                return Step::Unknown;
            };
            if entry.shown_in(win) {
                return Step::Already;
            }
            entry.viewers.push(win);
            let seq = entry.seq;
            let claim = !pool.active_by_window.contains(&win);
            if claim {
                pool.active_by_window.insert(win, tab.to_string());
                pool.visible_by_window.insert(win, vec![tab.to_string()]);
            }
            Step::Joined(seq, claim)
        });
        match step {
            Step::Unknown => Ok(false),
            Step::Already => Ok(true),
            Step::Joined(seq, claim) => {
                self.when_closed(win, Closer::Viewer(seq, win));
                if claim {
                    self.sync_full_wiring(win).await?;
                }
                self.send_tab_lists(tab).await?;
                self.replay_viewer_questions(seq, win);
                // A paired device's saved layout names the tabs it views too.
                self.notify_window_tabs_changed(win).await?;
                Ok(true)
            }
        }
    }

    /// `detachViewer`: false when `win` is not a viewer of the tab.
    pub(super) async fn detach_viewer(&self, win: i64, tab: &str) -> R<bool> {
        let viewing = self.with(|pool| {
            pool.entry(tab)
                .is_some_and(|entry| entry.viewers.contains(&win))
        });
        if !viewing {
            return Ok(false);
        }
        self.leave_as_viewer(tab, win).await?;
        Ok(true)
    }

    /// `#leaveAsViewer`: window `win` stops viewing the tab: it closed it there, or the window itself closed.
    pub(super) async fn leave_as_viewer(&self, tab: &str, win: i64) -> R<()> {
        let seq = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let at = entry.viewers.iter().position(|viewer| *viewer == win)?;
            entry.viewers.remove(at);
            Some(entry.seq)
        });
        let Some(seq) = seq else {
            return Ok(());
        };
        self.not_when_closed(win, Closer::Viewer(seq, win));
        self.unwire_full(tab, win);
        self.leave_window_view(tab, win).await?;
        self.forget_drafts(tab, win).await?;
        self.forget_subagent_level(tab, super::state::LevelKey::Window(win))
            .await?;
        self.send_tab_lists(tab).await?;
        self.send_tab_list(win, None, None).await?;
        let (destroyed, _) = self.window_facts(win).await?;
        if !destroyed {
            self.notify_window_tabs_changed(win).await?;
        }
        Ok(())
    }

    // ---- what windows are told --------------------------------------------------------------------------------

    /// `#sendTabLists`: `TAB_LIST_CHANGED` to every window showing the tab.
    pub(super) async fn send_tab_lists(&self, tab: &str) -> R<()> {
        let wins = self.with(|pool| {
            pool.entry_any(tab)
                .map(Pool::windows_of)
                .unwrap_or_default()
        });
        for win in wins {
            self.send_tab_list(win, None, None).await?;
        }
        Ok(())
    }

    /// `#sendTabList`: a destroyed window is skipped before its tabs are listed. `closed`: tabs of this window main
    /// itself closed, which the window drops.
    pub(super) async fn send_tab_list(
        &self,
        win: i64,
        closed: Option<&[String]>,
        shown: Option<Value>,
    ) -> R<()> {
        let (destroyed, _) = self.window_facts(win).await?;
        if destroyed {
            return Ok(());
        }
        let tabs = self.tabs_for_window(win).await?;
        let mut payload = Map::new();
        payload.insert("tabs".into(), Value::Array(tabs));
        if let Some(closed) = closed {
            payload.insert("closed".into(), json!(closed));
        }
        if let Some(shown) = shown {
            payload.insert("shown".into(), shown);
        }
        self.send(vec![win], "TAB_LIST_CHANGED", Value::Object(payload));
        Ok(())
    }

    /// `tabsForWindow`: the window's tabs in acquisition order (GET_TABS boot reconciliation).
    pub(super) async fn tabs_for_window(&self, win: i64) -> R<Vec<Value>> {
        let facts = self.external_locations(|entry| entry.shown_in(win)).await?;
        Ok(self.with(|pool| {
            let active = pool.active_by_window.get(&win);
            let visible = pool.visible_by_window.get(&win);
            let split = pool.split_by_window.get(&win);
            let remembered = pool
                .remembered_by_window
                .get(&win)
                .map(Vec::as_slice)
                .unwrap_or_default();
            pool.shown_in(win)
                .into_iter()
                .map(|entry| {
                    let fact = &facts[entry.tab_id.as_str()];
                    let cwd = entry
                        .cwd
                        .as_deref()
                        .or_else(|| fact["cwd"].as_str())
                        .unwrap_or("");
                    let mut tab = pool.tab_status(entry, cwd);
                    if active == Some(&entry.tab_id) {
                        tab.insert("active".into(), Value::from(true));
                    }
                    let is_visible = visible.is_some_and(|visible| visible.contains(&entry.tab_id));
                    if is_visible {
                        tab.insert("visible".into(), Value::from(true));
                    }
                    if let Some(split) = split.filter(|_| is_visible) {
                        tab.insert("split".into(), split.to_value());
                    }
                    if let Some(home) = remembered_split_of(remembered, &entry.tab_id)
                        && home.tab_ids().first() == Some(&entry.tab_id)
                    {
                        tab.insert("rememberedSplit".into(), home.to_value());
                    }
                    let shared_sidecar = fact["shared"].as_bool() == Some(true);
                    if entry.win_id != win || entry.hosted_view || shared_sidecar {
                        tab.insert("shared".into(), Value::from(true));
                    }
                    let viewer_count = entry.viewers.len() + entry.device_views.len();
                    if viewer_count > 0 {
                        tab.insert("viewerCount".into(), Value::from(viewer_count));
                    }
                    Value::Object(tab)
                })
                .collect()
        }))
    }
}

/// New Window inherits the window's local project. A bot folder belongs to the saved
/// conversation alone, so use Work for the window and any fresh fallback tab.
pub(super) fn window_folder(cwd: Option<&str>, home: Option<&std::path::Path>) -> R<String> {
    if let Some(cwd) = cwd
        && !bot_chat_would_be_new(cwd, None)
    {
        return Ok(cwd.to_owned());
    }
    let home = home.ok_or_else(|| Fault::invalid_params("Missing Work workspace root"))?;
    let dir = momo_base::fs::default_workspace(home, true)?;
    Ok(dir.to_string_lossy().into_owned())
}

/// Keep the CLI's auto-resume from attaching an unrelated transcript.
pub(super) fn placeholder(cwd: &str) -> Value {
    json!({"cwd": cwd, "kind": "agent", "fresh": true, "placeholder": true})
}

/// `spawnPlan` (was main's `spawnWindow` and `spawnWindowWithLayout` decisions, `src/main/index.ts`): what a new
/// desktop window opens, for main to create the window at `window` (the pool's folder of the window) and attach it.
/// - A paired device's tab (`device` with `cwd`): the window keeps this computer's startup folder; its one tab runs on
///   the device at `cwd`, on `sessionPath` (a new session when none).
/// - No target at all (no `cwd`, `sessionPath`, `kind` or `page`) and no `skipLayout`: the first saved window of the
///   desktop session (`tabLayouts`, else `tabLayout`, in `prefs`, sanitized with this disk's checks), at its active
///   tab's folder (this computer's startup folder when that tab is a paired device's). Main asks again with
///   `skipLayout` when the saved window restored nothing.
/// - Otherwise a fresh Work placeholder, or the asked folder (the startup folder for an empty one).
///
/// The startup folder is `fs.initialCwd`'s rule over main's `argv`, `processCwd` and `home` and the `lastProject` pref;
/// the Work workspace is the chats folder under `momoHome`, made when this plan needs it.
pub(super) async fn spawn_plan(p: &P) -> R<Value> {
    let prefs = p.s("prefs")?;
    let home = p.0["momoHome"].as_str().map(std::path::Path::new);
    let pref = |key: &str| crate::prefs::get(&prefs, key).ok().flatten();
    let startup = || {
        let argv: Vec<String> = serde_json::from_value(p.v("argv")).unwrap_or_default();
        let last = pref("lastProject");
        momo_base::fs::startup_cwd(
            &argv,
            last.as_ref().and_then(Value::as_str),
            &p.os("processCwd").unwrap_or_default(),
            &p.os("home").unwrap_or_default(),
        )
        .0
    };
    let cwd = p.os("cwd");
    let session_path = p.os("sessionPath").filter(|path| !path.is_empty());
    let kind = p.os("kind");
    if let (Some(device), Some(cwd)) = (p.os("device"), cwd.clone()) {
        let fresh = session_path.is_none();
        let mut tab = json!({
            "cwd": cwd, "kind": kind.unwrap_or_else(|| "agent".into()), "fresh": fresh,
            "placeholder": false, "device": device,
        });
        if let Some(path) = session_path {
            tab["sessionPath"] = Value::from(path);
        }
        return Ok(json!({"window": window_folder(Some(&startup()), home)?, "tab": tab}));
    }
    let layout = if let Some(layout) = p.0.get("layout") {
        Some(layout.clone())
    } else if cwd.is_none()
        && session_path.is_none()
        && kind.is_none()
        && !p.has("page")
        && !p.b("skipLayout")
    {
        let bots = serde_json::from_value(p.v("bots")).ok();
        super::layout::saved_layouts(
            &pref("tabLayouts").unwrap_or(Value::Null),
            &pref("tabLayout").unwrap_or(Value::Null),
            bots,
        )
        .await?
        .into_iter()
        .next()
    } else {
        None
    };
    if let Some(layout) = layout {
        let tabs = layout["tabs"].as_array();
        let active = layout["activeIndex"]
            .as_u64()
            .and_then(|index| tabs.and_then(|tabs| tabs.get(usize::try_from(index).ok()?)))
            .or_else(|| tabs.and_then(|tabs| tabs.first()))
            .ok_or_else(|| Fault::new("invalid_params", "The window layout has no tabs"))?;
        let window = match active["device"]
            .as_str()
            .filter(|device| !device.is_empty())
        {
            Some(_) => startup(),
            None => active["cwd"].as_str().unwrap_or_default().to_owned(),
        };
        return Ok(json!({"window": window_folder(Some(&window), home)?, "layout": layout}));
    }
    let targeted = cwd.is_some() || session_path.is_some() || kind.is_some();
    let requested = targeted.then(|| cwd.filter(|cwd| !cwd.is_empty()).unwrap_or_else(startup));
    let window = window_folder(requested.as_deref(), home)?;
    let mut tab = if let Some(cwd) =
        requested.filter(|cwd| session_path.is_some() || cwd == &window)
    {
        json!({"cwd":cwd,"kind":kind.unwrap_or_else(|| "agent".into()),"fresh":false,"placeholder":false})
    } else {
        placeholder(&window)
    };
    if let Some(path) = session_path {
        tab["sessionPath"] = Value::from(path);
    }
    Ok(json!({"window": window, "tab": tab}))
}

/// Capture all projections on the hub thread. Nothing from a page identifies a lane.
pub(crate) async fn listing_facts() -> R<Value> {
    super::on_pool(None, |ctx| Box::pin(read_listing_facts(ctx))).await?
}

async fn read_listing_facts(ctx: Option<Ctx>) -> R<Value> {
    let Some(ctx) = ctx else { return Ok(json!({})) };
    let sources: Vec<_> = ctx
        .summary_sources()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|source| {
            Some((
                source["tabId"].as_str()?.to_owned(),
                source["ask"].as_str().map(str::to_owned),
            ))
        })
        .collect();
    let lanes = ctx.owner_lanes().await?;
    let summaries = ctx.summary_facts_all(&sources).await?;
    Ok(json!({
        "lanes":lanes,"openers":ctx.session_openers(),"held":ctx.window_session_files(),
        "summaries":summaries
    }))
}

// A restored opener without a live binding, a viewer or a duplicate is not a recipient.
fn close_opener(pool: &Pool, child: &Entry) -> Option<Value> {
    let id = child.opened_by.as_deref()?;
    let path = child.opened_by_session.as_deref()?;
    let device = child.opened_by_device.as_deref();
    let file = child.session_file.as_deref()?;
    let parent = pool.entry(id)?;
    let owns = |entry: &Entry, path: &str| {
        !entry.hosted_view
            && !path.is_empty()
            && !crate::agent::journal::is_pending_native_id(path)
            && pool
                .owner_entry(entry.device.as_deref(), path)
                .is_some_and(|e| e.seq == entry.seq)
            && pool
                .entries
                .iter()
                .filter(|e| e.device == entry.device && e.session_file.as_deref() == Some(path))
                .count()
                == 1
    };
    if !child.agent_opened
        || id == child.tab_id
        || parent.device.as_deref() != device
        || parent.session_file.as_deref() != Some(path)
        || !owns(parent, path)
        || !owns(child, file)
    {
        return None;
    }
    let prefs = pool.desktop.as_ref()?.inputs["prefs"].as_str()?;
    let hidden = crate::sessions::ipc::peer::hidden_paths(prefs).ok()?;
    if hidden
        .iter()
        .any(|s| (child.device.is_none() && s == file) || (device.is_none() && s == path))
    {
        return None;
    }
    Some(
        json!({"child":file,"tab":id,"path":path,"device":device,"generation":parent.session_generation}),
    )
}

fn ended() -> Fault {
    Fault::new("session_not_open", "This session has ended.")
}

pub(crate) async fn attach_catalog(
    win: i64,
    tab: String,
    owner: String,
    background: bool,
) -> R<Value> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(ended)?;
            if !ctx.admit_window(win).await?
                || !ctx.with(|pool| {
                    pool.entry_mut(&tab).is_some_and(|e| {
                        e.device.is_none()
                            && !e.hosted_view
                            && !e.unstarted
                            && crate::sessions::ipc::label_lane(
                                &mut e.catalog_identity,
                                e.session_file.as_deref(),
                            )
                            .0 == owner
                    })
                })
            {
                return Err(ended());
            }
            if background {
                return Ok(json!({"ownerTabId":tab}));
            }
            let view = ctx.join_tab(win, &tab).await?.ok_or_else(ended)?;
            ctx.use_bot_chat(&tab);
            Ok(view)
        })
    })
    .await?
}

/// Only a mirror of a device-owned lane is acquired. Never launch a local
/// replacement when that lane disappears between catalog lookup and acquire.
pub(crate) async fn attach_hosted(
    win: i64,
    owner: String,
    path: String,
    kind: Option<String>,
    picked: Option<String>,
    background: bool,
) -> R<Value> {
    super::on_pool(None, move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(ended)?;
            let gate = ctx.open_gate(None, &path);
            let _guard = gate.lock().await;
            if !ctx.admit_window(win).await? {
                return Ok(Value::Null);
            }
            if let Some(result) = ctx.reopen_held_file(win, &path, None, false, false).await? {
                return Ok(result);
            }
            let tab = ctx.with(|pool| pool.page_tab_id(picked.as_deref()));
            let mut view = ctx
                .ask(
                    "spawn",
                    json!({"win":win,"tab":tab,"hosted":true,"ownerRef":owner,"sessionPath":path}),
                )
                .await?;
            let actual = view["kind"].as_str().ok_or_else(ended)?;
            let mismatch = kind.as_deref().is_some_and(|k| k != actual);
            if !view["status"].is_string() {
                view["status"] = json!("asleep");
            }
            if !mismatch
                && ctx.with(|pool| pool.windows.contains_key(&win))
                && ctx
                    .acquire_hosted_view(win, tab.clone(), path, &P(view), background)
                    .await?
            {
                return Ok(json!({"tabId":tab,"attached":true,"joined":true}));
            }
            ctx.ask("dispose", json!({"tab":tab,"hosted":true})).await?;
            Ok(if mismatch {
                json!({"tabId":null,"refusal":"kind-mismatch"})
            } else {
                Value::Null
            })
        })
    })
    .await?
}

fn hosted(path: &str) -> bool {
    crate::sessions::ipc::hosted_opening(path)
        || crate::sessions::ipc::hosted_lanes()
            .iter()
            .any(|lane| lane["sessionPath"] == path)
}

fn occupied() -> Value {
    json!({"tabId":null,"refusal":"bot-chat-occupied"})
}

pub(crate) async fn open_bot(win: i64, launch: Value, home: bool) -> R<Value> {
    super::on_pool(None, move |ctx| {
        Box::pin(open_bot_in(ctx, win, launch, home))
    })
    .await?
}

/// Keep the gate through the lease probe and the actual reservation. A second
/// window cannot create another chat in the await between those two steps.
async fn open_bot_in(ctx: Option<Ctx>, win: i64, launch: Value, home: bool) -> R<Value> {
    let Some(ctx) = ctx else {
        return Ok(Value::Null);
    };
    let denied = || Fault::new("invalid_params", "Invalid bot launch");
    let bot = launch["botId"].as_str().ok_or_else(denied)?;
    let cwd = launch["cwd"].as_str().ok_or_else(denied)?;
    let path = launch["sessionPath"].as_str();
    if let Some(tab) = launch["heldTabId"].as_str() {
        let file = path.ok_or_else(denied)?;
        if !home
            || !ctx.admit_window(win).await?
            || hosted(file)
            || !ctx.with(|pool| {
                pool.owner_entry(None, file).is_some_and(|e| {
                    e.tab_id == tab
                        && e.session_file.as_deref() == Some(file)
                        && e.device.is_none()
                        && !e.hosted_view
                        && !e.agent_opened
                        && !Pool::is_worker(e)
                        && e.bot_chat_id.as_deref().is_none_or(|id| id == bot)
                        && e.bot_chat_port.is_none()
                        && e.cwd.as_deref().is_some_and(|folder| {
                            crate::agentctl::runtime::same_bot_cwd(folder, cwd)
                        })
                })
            })
        {
            return Ok(occupied());
        }
        return Ok(match ctx.join_tab(win, tab).await? {
            Some(mut view) => {
                view["cwd"] = json!(cwd);
                view
            }
            None => Value::Null,
        });
    }
    let port = launch["botChatPort"].as_u64().ok_or_else(denied)?;
    let pending = format!("bot:{port}:{bot}");
    let gate = ctx.open_gate(None, path.unwrap_or(&pending));
    let _guard = gate.lock().await;
    if !ctx.admit_window(win).await? {
        return Ok(Value::Null);
    }
    let owner = |pool: &mut Pool| {
        let entry = match path {
            Some(file) => pool.owner_entry(None, file),
            None => pool.entries.iter().find(|e| {
                e.bot_chat_id.as_deref() == Some(bot)
                    && e.bot_chat_port == Some(port)
                    && e.session_file.is_none()
            }),
        }?;
        Some((
            entry.seq,
            entry.tab_id.clone(),
            entry.win_id,
            entry.status.clone(),
            entry.page.lane.clone(),
            entry.local_lane.clone().filter(|_| {
                entry.bot_chat_id.as_deref() == Some(bot) && entry.bot_chat_port == Some(port)
            }),
        ))
    };
    let owned = ctx.with(owner);
    let mut dormant = None;
    if let Some((seq, tab, owner_win, status, lane_id, lane)) = owned {
        // A restored label cannot authorize a viewer. A lane may revoke its
        // grant or be replaced while the pool is checking the live chat.
        let current = match lane {
            Some(lane) if !matches!(status.as_str(), "asleep" | "error" | "exited") => {
                lane.current_bot().await.as_deref() == Some(bot)
            }
            _ => false,
        };
        if ctx.with(owner).is_none_or(|o| o.0 != seq || o.4 != lane_id) || path.is_some_and(hosted)
        {
            return Ok(occupied());
        }
        if current {
            return Ok(match ctx.join_tab(win, &tab).await? {
                Some(mut view) => {
                    ctx.use_bot_chat(&tab);
                    view["cwd"] = json!(cwd);
                    view
                }
                None => Value::Null,
            });
        }
        if let Some(path) = path {
            if status == "asleep"
                && owner_win == win
                && !ctx.session_owner_is_live(path, None).await?
            {
                dormant = Some((seq, tab));
            } else if home && status != "asleep" {
                return Ok(json!({"ordinary":true}));
            } else if owner_win == win {
                return Ok(
                    json!({"tabId":null,"ownerTabId":tab,"ownerWinId":win,"refusal":"owned"}),
                );
            } else {
                return Ok(occupied());
            }
        } else if status == "starting" {
            return Ok(occupied());
        }
    }
    if let Some(path) = path {
        if hosted(path) {
            return Ok(occupied());
        }
        super::windows_lifecycle::exited(ctx.out.id(), path, None).await?;
        if ctx.with(|pool| pool.desktop.is_none()) {
            ctx.out
                .ask_later(
                    "exiting",
                    &json!({"key":super::state::owner_key(None,path)}),
                )
                .await?;
        }
        if crate::sessions::ipc::stock_occupied(path).await || hosted(path) {
            return Ok(occupied());
        }
        if let Some((seq, tab)) = dormant {
            if ctx.session_owner_is_live(path, None).await?
                || !ctx
                    .with(owner)
                    .is_some_and(|o| o.0 == seq && o.2 == win && o.3 == "asleep")
                || ctx
                    .release_entry(&tab, None, None, true, false, None)
                    .await?
                    .is_none()
            {
                return Ok(occupied());
            }
            ctx.send_tab_list(win, Some(&[tab]), None).await?;
        }
        if hosted(path) || ctx.with(owner).is_some() {
            return Ok(occupied());
        }
    }
    if !ctx.with(|pool| pool.windows.contains_key(&win)) {
        return Ok(Value::Null);
    }
    let mut grant = json!({"botChatId":bot,"botChatPort":port});
    if let Some(path) = path {
        grant["botChatSessionPath"] = json!(path);
    }
    let id = ctx
        .open_window_tab(Acquire {
            win,
            tab: ctx.with(|pool| pool.page_tab_id(launch["tabId"].as_str())),
            cwd: cwd.into(),
            kind: "agent".into(),
            fresh: path.is_none(),
            session_path: path.map(str::to_owned),
            bot_chat: Some(grant),
            ..Default::default()
        })
        .await?;
    Ok(id.map_or(Value::Null, |id| {
        if path.is_some() {
            ctx.use_bot_chat(&id);
        }
        json!({"tabId":id,"cwd":cwd})
    }))
}

#[cfg(test)]
mod host_row_tests {
    use super::*;
    use std::cell::RefCell;

    #[tokio::test]
    async fn a_paired_file_s_kind_and_folder_share_one_round_trip_and_a_restore_waits_for_the_kind()
    {
        for restore in [false, true] {
            let asked = RefCell::new(vec![]);
            let ask = |method: &'static str, params: Value, budget: Option<u64>| {
                asked
                    .borrow_mut()
                    .push((method, params["restore"] == true, budget));
                let both = !restore;
                let asked = &asked;
                async move {
                    // The host answers neither read until it holds both.
                    while both && asked.borrow().len() < 2 {
                        tokio::task::yield_now().await;
                    }
                    if method == "sessions.kindFor" {
                        Ok(json!("agent"))
                    } else {
                        Err(Fault::new("unknown_method", "an older host"))
                    }
                }
            };
            let row = host_row("/s/a.jsonl", restore, ask);
            let (kind, folder) = tokio::time::timeout(std::time::Duration::from_secs(5), row)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(kind, "agent");
            // The folder's failure stays its own: the kind still answers.
            assert_eq!(folder.is_some_and(|state| state.is_err()), !restore);
            let kind = ("sessions.kindFor", false, None);
            if restore {
                assert_eq!(*asked.borrow(), [kind]);
                host_folder("/s/a.jsonl", true, ask).await.unwrap_err();
                assert_eq!(asked.borrow()[1], ("sessions.folder", true, Some(300_000)));
            } else {
                assert_eq!(*asked.borrow(), [kind, ("sessions.folder", false, None)]);
            }
        }
    }
}

#[cfg(test)]
mod switched_bot_tests {
    use super::*;
    use crate::agentctl::{
        runtime,
        service::{self, desktop::PORT},
    };
    use crate::pool::{desktop_resume::test_desktop_without_omp, selection::tests::bot_control};
    use crate::server::Events;

    #[tokio::test]
    async fn background_running_home_can_be_opened_as_the_same_held_chat() {
        let (dir, ctx) = test_desktop_without_omp();
        let file = dir.path().join("home.jsonl");
        ctx.with_window(6, |_| {});
        ctx.seed(&[
            json!({"win":6, "tab":"game", "cwd":dir.path(), "sessionFile":file,
            "status":"running", "background":true}),
        ]);
        let launch =
            json!({"heldTabId":"game","botId":"game-bot","cwd":dir.path(),"sessionPath":file});
        let opened = open_bot_in(Some(ctx.clone()), 6, launch, true)
            .await
            .unwrap();
        assert_eq!(
            opened,
            json!({"tabId":"game","attached":true,"cwd":dir.path()})
        );
        ctx.with(|pool| {
            let home = pool.owner_entry(None, file.to_str().unwrap()).unwrap();
            assert_eq!(home.tab_id, "game");
            assert_eq!(home.status, "running");
            assert!(!home.agent_opened);
            assert_eq!(
                pool.tab_status(home, "").get("background"),
                Some(&json!(true))
            );
        });
    }

    #[tokio::test]
    async fn a_bot_home_keeps_its_folder_but_new_and_recovered_windows_use_work() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (profile, ctx) = test_desktop_without_omp();
        let root = profile.path();
        let bot = root.join("ada");
        std::fs::create_dir(&bot).unwrap();
        let home = bot.join("home.jsonl");
        std::fs::write(&home, "history").unwrap();
        let (events, _tx, _rx) = Events::capture();
        let control = bot_control(&events, PORT, &bot, home.to_str().unwrap());
        service::test_register(PORT, control.clone());
        let prefs = root.join("prefs.json");
        crate::prefs::set(prefs.to_str().unwrap(), "lastProject", json!(bot)).unwrap();
        let work = momo_base::paths::chats_dir(root);
        let plan = |mut request: Value| async {
            request["prefs"] = json!(prefs);
            request["momoHome"] = json!(root);
            spawn_plan(&P(request)).await.unwrap()
        };
        let project = spawn_plan(&P(json!({"prefs":prefs,"cwd":root})))
            .await
            .unwrap();
        assert_eq!(project["window"], json!(root));
        assert!(!work.exists());
        let saved = json!({"cwd":bot,"kind":"agent","sessionPath":home});
        let layout = json!({"version":1,"tabs":[saved],"activeIndex":0});
        let restored = plan(json!({"layout":layout})).await;
        assert_eq!(restored["layout"], layout);
        assert_eq!(restored["window"], json!(work));
        assert!(work.is_dir());
        let reopened = plan(saved.clone()).await;
        assert_eq!(reopened["window"], json!(work));
        assert_eq!(reopened["tab"]["cwd"], json!(bot));
        assert_eq!(reopened["tab"]["sessionPath"], json!(home));
        // An explicit launch, a request using lastProject and an old New Window request.
        for request in [
            json!({"cwd":bot}),
            json!({"cwd":bot,"sessionPath":""}),
            json!({"cwd":""}),
            json!({"kind":"agent","argv":[bot]}),
        ] {
            let fresh = plan(request).await;
            assert_eq!(fresh["window"], json!(work));
            assert_eq!(
                fresh["tab"],
                json!({"cwd":work,"kind":"agent","placeholder":true,"fresh":true})
            );
        }
        let remote = plan(json!({"device":"peer","cwd":bot})).await;
        assert_eq!(remote["window"], json!(work));
        assert_eq!(remote["tab"]["cwd"], json!(bot));
        assert_eq!(remote["tab"]["device"], "peer");

        // A stale empty tab restores nothing. Exercise the actual fallback without starting an adapter.
        ctx.with(|pool| pool.accounts_override = Some(crate::accounts::registry_for_dir(root)));
        super::super::reattach_desktop_windows(
            &ctx,
            vec![
                json!({"win":7,"cwd":bot,"layout":{"tabs":[{"cwd":bot,"kind":"agent"}]}}),
                json!({"win":8,"cwd":bot,"layout":layout}),
            ],
            true,
            root,
        )
        .await
        .unwrap();
        assert_eq!(ctx.window_cwd(7).as_deref(), work.to_str());
        let tab = ctx.with(|pool| {
            let tabs = pool.shown_in(7);
            assert_eq!(tabs.len(), 1);
            assert_eq!(tabs[0].cwd.as_deref(), work.to_str());
            assert!(tabs[0].placeholder && tabs[0].session_file.is_none());
            tabs[0].tab_id.clone()
        });
        ctx.release(&tab).await.unwrap();
        assert_eq!(ctx.window_cwd(8).as_deref(), work.to_str());
        let reopened = ctx.with(|pool| {
            let tabs = pool.shown_in(8);
            assert_eq!(tabs.len(), 1);
            assert_eq!(tabs[0].cwd.as_deref(), bot.to_str());
            assert_eq!(tabs[0].session_file.as_deref(), home.to_str());
            tabs[0].tab_id.clone()
        });
        ctx.release(&reopened).await.unwrap();
        assert_eq!(std::fs::read_to_string(home).unwrap(), "history");
        service::test_unregister(PORT);
        control.host.port().close();
    }

    #[tokio::test]
    async fn bot_home_only_blocks_fresh_tabs_and_forks_but_allows_reopen_and_workers() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop_without_omp();
        let cwd = dir.path().to_str().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let home = dir.path().join("home.jsonl").display().to_string();
        let legacy = dir.path().join("legacy.jsonl").display().to_string();
        std::fs::write(&home, "home").unwrap();
        std::fs::write(&legacy, "history").unwrap();
        let (events, _tx, _rx) = Events::capture();
        let control = bot_control(&events, PORT, dir.path(), &home);
        service::test_register(PORT, control.clone());
        ctx.with(|pool| {
            pool.windows.entry(6).or_default();
            pool.entry_mut("held").unwrap().cwd = Some(cwd.into());
        });
        let open = |folder: &str, path: Option<&str>| Acquire {
            win: 6,
            cwd: folder.into(),
            session_path: path.map(str::to_owned),
            kind: "agent".into(),
            fresh: path.is_none(),
            defer_start: true,
            ..Default::default()
        };
        for request in [
            open(cwd, None),
            open(&format!("{cwd}/project/.."), None),
            open(cwd, Some("momo-pending-forged")),
            open(
                cwd,
                Some(&dir.path().join("missing.jsonl").display().to_string()),
            ),
        ] {
            let error = ctx.open_window_tab(request).await.unwrap_err();
            assert_eq!(error.code, "bot_home_only");
        }
        for kind in [
            "new_session",
            "fork_from",
            "fork",
            "branch",
            "handoff",
            "import_foreign_session",
        ] {
            let result = crate::pool::desktop_gui::page(
                &ctx,
                "held",
                &json!({"command":{"type":kind},"win":6}),
            )
            .await
            .unwrap();
            assert_eq!(result["code"], "bot_home_only", "{kind}");
        }
        assert_eq!(ctx.with(|pool| pool.entries.len()), 1);
        for request in [
            open(cwd, Some(&home)),
            open(cwd, Some(&legacy)),
            open(project.to_str().unwrap(), None),
            Acquire {
                agent_opened: true,
                opener: Some("held".into()),
                ..open(project.to_str().unwrap(), None)
            },
            Acquire {
                agent_opened: true,
                opener: Some("held".into()),
                ..open(cwd, None)
            },
        ] {
            let tab = ctx.open_window_tab(request).await.unwrap().unwrap();
            ctx.release(&tab).await.unwrap();
        }
        assert_eq!(std::fs::read_to_string(&legacy).unwrap(), "history");
        service::test_unregister(PORT);
        control.host.port().close();
    }

    #[tokio::test]
    async fn switched_bot_other_window_joins_unsaved_home_without_a_grant() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop_without_omp();
        let registry = crate::accounts::registry_for_dir(dir.path());
        registry
            .add_omp(crate::accounts::AddOmpRequest {
                label: "work".into(),
                mode: crate::accounts::OmpAddMode::Isolated,
            })
            .account
            .unwrap();
        ctx.with(|pool| pool.accounts_override = Some(registry));
        let cwd = dir.path().to_str().unwrap();
        let [a, b] = ["original", "unsaved"].map(|name| {
            dir.path()
                .join(format!("{name}.jsonl"))
                .display()
                .to_string()
        });
        let (events, _tx, _rx) = Events::capture();
        let ctl = bot_control(&events, 98222, dir.path(), &a);
        let _rt = runtime::start(
            ctl.clone(),
            98222,
            runtime::RuntimeConfig {
                sweep_ms: 0,
                ..Default::default()
            },
        );
        ctl.switched_home(cwd, &a, &b, None).unwrap();
        ctx.with(|p| {
            p.windows.entry(6).or_default();
            p.windows.entry(7).or_default();
            p.entry_mut("held").unwrap().cwd = Some(cwd.to_owned());
        });
        ctx.register_session_file("held", &b).await.unwrap();
        let snapshot = |file: &str| {
            json!({"tabs":[{"tabId":"held","cwd":cwd,"sessionPath":file,"status":"ready"}]})
                .to_string()
        };
        std::fs::write(&a, "").unwrap();
        service::test_register(PORT, ctl.clone());
        let launch = || runtime::bot_chat_launch(98222, "ada".into(), Some(b.clone()));
        let mut revision = 0;
        let mut publish = |file: &str| {
            revision += 1;
            crate::ports::apply_state(ctl.host.port(), revision, &snapshot(file)).unwrap();
        };
        // Each order begins with B held by window 6, before it has a file.
        for index in 0..24 {
            let mut actions = vec!["snapshot", "other window", "agent", "other bot"];
            let mut permutation = index;
            while !actions.is_empty() {
                let n = actions.len();
                match actions.remove(permutation % n) {
                    "snapshot" => {
                        publish(&a);
                        ctl.observe_bots();
                    }
                    "other window" => {
                        publish(&b);
                        let home = ctl.open_home_chat("ada").await.unwrap();
                        assert_eq!(home["path"], b);
                        let held = launch().unwrap();
                        assert!(held.get("botChatPort").is_none());
                        let answer = open_bot_in(Some(ctx.clone()), 7, held, true).await.unwrap();
                        assert_eq!(answer["tabId"], "held");
                        assert_eq!(answer["attached"], true);
                        assert_eq!(answer["joined"], true);
                        // A second open finds the view: it is not that open's to end.
                        let again = open_bot_in(Some(ctx.clone()), 7, launch().unwrap(), true)
                            .await
                            .unwrap();
                        assert_eq!(again["attached"], true);
                        assert!(again.get("joined").is_none());
                        ctx.with(|p| {
                            assert_eq!(p.entries.len(), 1);
                            let held = p.entry("held").unwrap();
                            assert!(held.shown_in(7));
                            assert!(held.bot_chat_id.is_none() && held.bot_chat_port.is_none());
                        });
                    }
                    "agent" => agent_opens(&ctx, cwd, &a).await,
                    "other bot" => {
                        ctl.bots().add(crate::agentctl::journal::bots::BotRecord {
                            id: "other".into(),
                            name: "Other".into(),
                            folder: "elsewhere".into(),
                            sessions: vec![a.clone()],
                            ..Default::default()
                        });
                        assert!(ctl.bots_state()["bots"][0].get("sessionAliases").is_none());
                    }
                    _ => unreachable!(),
                }
                permutation /= n;
                let bot = ctl.bot_named("ada").unwrap();
                assert_eq!(bot.sessions, std::slice::from_ref(&b), "order {index}");
                assert_eq!(bot.superseded_sessions.len(), 1, "order {index}");
                assert_eq!(bot.superseded_sessions[&a], b);
                assert!(bot.chat_pins.is_empty());
            }
            ctl.bots().remove("other").unwrap();
            assert!(ctx.detach_viewer(7, "held").await.unwrap());
        }
        publish(&b);
        let held = launch().unwrap();
        // Neither a stale owner nor a different bot can turn this into a launch or a viewer.
        let refused = |home| open_bot_in(Some(ctx.clone()), 7, held.clone(), home);
        assert_eq!(
            refused(false).await.unwrap()["refusal"],
            "bot-chat-occupied"
        );
        ctx.with(|p| p.entry_mut("held").unwrap().bot_chat_id = Some("other".into()));
        assert_eq!(refused(true).await.unwrap()["refusal"], "bot-chat-occupied");
        ctx.with(|p| p.entry_mut("held").unwrap().bot_chat_id = None);
        ctl.bots().add(crate::agentctl::journal::bots::BotRecord {
            id: "other".into(),
            name: "Other".into(),
            folder: "elsewhere".into(),
            sessions: vec![b.clone()],
            ..Default::default()
        });
        assert_eq!(launch().unwrap_err().code, "bot_chat_unavailable");
        ctx.register_session_file("held", &a).await.unwrap();
        assert_eq!(refused(true).await.unwrap()["refusal"], "bot-chat-occupied");
        assert!(!ctx.with(|p| p.entry("held").unwrap().shown_in(7)));
        assert!(!std::path::Path::new(&b).exists());
        service::test_unregister(PORT);
        ctl.host.port().close();
    }

    async fn agent_opens(ctx: &Ctx, cwd: &str, a: &str) {
        // The desktop callback sets the parent only after the shared acquire returns.
        let tab = ctx
            .open_window_tab(Acquire {
                win: 6,
                cwd: cwd.into(),
                session_path: Some(a.into()),
                kind: "agent".into(),
                defer_start: true,
                ..Default::default()
            })
            .await
            .unwrap()
            .unwrap();
        ctx.set_tab_opener(&tab, Some("held")).await.unwrap();
        ctx.release(&tab).await.unwrap();
    }

    #[tokio::test]
    async fn switched_bot_agent_acquire_before_set_opener_keeps_alias() {
        check_passive_open(false).await;
    }

    #[tokio::test]
    async fn switched_bot_owned_refusal_keeps_alias() {
        check_passive_open(true).await;
    }

    async fn check_passive_open(refused: bool) {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop_without_omp();
        let cwd = dir.path().to_str().unwrap();
        let [a, b] = ["original", "current"].map(|name| {
            dir.path()
                .join(format!("{name}.jsonl"))
                .display()
                .to_string()
        });
        for path in [&a, &b] {
            std::fs::write(path, "").unwrap();
        }
        let (events, _tx, _rx) = Events::capture();
        let ctl = bot_control(&events, PORT, dir.path(), &a);
        ctl.switched_home(cwd, &a, &b, None).unwrap();
        ctx.with(|p| {
            p.windows.entry(6).or_default();
            p.entry_mut("held").unwrap().cwd = Some(cwd.to_owned());
        });
        service::test_register(PORT, ctl.clone());
        if refused {
            ctx.register_session_file("held", &a).await.unwrap();
            let result = ctx
                .reopen_held_file(6, &a, None, false, true)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(result["refusal"], "owned");
        } else {
            agent_opens(&ctx, cwd, &a).await;
        }
        let bot = ctl.bot_named("ada").unwrap();
        assert_eq!(bot.sessions, std::slice::from_ref(&b));
        assert_eq!(bot.superseded_sessions[&a], b);
        if refused {
            // A successful control attachment is also passive. Only the person's
            // subsequent successful open of A can split it back out.
            ctx.with(|p| {
                p.windows.entry(7).or_default();
            });
            for user in [false, true] {
                let result = ctx
                    .reopen_held_file(7, &a, None, true, user)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(result["attached"], true);
                assert_eq!(result["joined"], true);
                let again = ctx
                    .reopen_held_file(7, &a, None, true, false)
                    .await
                    .unwrap();
                assert!(again.unwrap().get("joined").is_none());
                let bot = ctl.bot_named("ada").unwrap();
                assert_eq!(bot.sessions.len(), if user { 2 } else { 1 });
                assert_eq!(bot.superseded_sessions.is_empty(), user);
                assert!(ctx.detach_viewer(7, "held").await.unwrap());
            }
        }
        service::test_unregister(PORT);
        ctl.host.port().close();
    }

    #[tokio::test]
    async fn what_is_typed_in_a_home_chat_is_never_mirrored() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let (events, _tx, _rx) = crate::server::Events::capture();
        let ctl = bot_control(&events, PORT, dir.path(), "/s/home.jsonl");
        let mirrors = crate::hub::desktop::mirrors;
        assert!(!mirrors(Some(&ctl), "/s/home.jsonl"));
        assert!(mirrors(Some(&ctl), "/s/thread.jsonl"));
        // Without the registry nobody can tell which chat is a home.
        assert!(!mirrors(None, "/s/thread.jsonl"));
        ctl.host.port().close();
    }

    #[tokio::test]
    async fn a_turn_typed_in_a_window_reaches_who_waits_on_its_tab() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (dir, _ctx) = test_desktop_without_omp();
        let (events, _tx, _rx) = crate::server::Events::capture();
        let ctl = bot_control(&events, PORT, dir.path(), "/s/home.jsonl");
        service::test_register(PORT, ctl.clone());
        for (typed, arrived) in [(false, 0), (true, 1)] {
            crate::pool::desktop_push(
                crate::pool::DESKTOP,
                json!({"k":"pageTurn","typed":typed,"tab":"held","command":{"message":"hi"}}),
            );
            crate::hub::run_here();
            assert_eq!(ctl.arrivals("held"), arrived);
        }
        service::test_unregister(PORT);
        ctl.host.port().close();
    }

    #[tokio::test]
    async fn switched_bot_buffered_start_does_not_reopen_the_next_lanes_session() {
        use crate::pool::page;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (dir, ctx) = test_desktop_without_omp();
        let cwd = dir.path().to_str().unwrap();
        let [a, b] = ["a", "b"].map(|name| {
            dir.path()
                .join(format!("{name}.jsonl"))
                .display()
                .to_string()
        });
        let (events, _tx, _rx) = crate::server::Events::capture();
        let ctl = bot_control(&events, PORT, dir.path(), &a);
        ctl.switched_home(cwd, &a, &b, None).unwrap();
        service::test_register(PORT, ctl.clone());
        ctx.with(|pool| {
            let e = pool.entry_mut("held").unwrap();
            e.cwd = Some(cwd.into());
            e.session_file = Some(b.clone());
        });
        ctx.name_lane("held", Some("before".into()));
        page::lane_event(
            "before",
            "sidecar.frame",
            json!({"frame":{"type":"agent_start"}}),
            None,
            true,
            &events,
        );
        page::lane_event(
            "before",
            "sidecar.frame",
            json!({"frame":{"type":"message_end","message":{"role":"user","content":"old input"}}}),
            None,
            true,
            &events,
        );
        page::flush_lane("before");
        ctx.name_lane("held", Some("after".into()));
        ctx.with(|pool| pool.entry_mut("held").unwrap().session_file = Some(a.clone()));
        crate::hub::run_here();
        let bot = ctl.bot_named("ada").unwrap();
        ctx.name_lane("held", None);
        service::test_unregister(PORT);
        ctl.host.port().close();
        assert_eq!(bot.sessions, std::slice::from_ref(&b));
        assert_eq!(bot.superseded_sessions[&a], b);
    }
}

#[tokio::test]
async fn manual_child_release_notifies_once_through_desktop_activity() {
    use crate::agentctl::{
        journal::system_clock,
        runtime::{self, RuntimeConfig},
        service::{self, AgentControl, Files},
    };
    use crate::pool::{
        close_tab::{CloseHow, Only, TabClose},
        desktop_control::{self, PORT},
        desktop_resume,
        state::owner_key,
    };
    use crate::server::Events;
    // The paired book and desktop service are process-wide.
    const CHILD: &str = "MOMO_TEST_CLOSE_OPENER";
    let home = tempfile::tempdir().unwrap();
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "pool::windows::manual_child_release_notifies_once_through_desktop_activity",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("MOMO_TEST_MOMO_HOME", home.path())
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let (profile, ctx) = desktop_resume::test_desktop_without_omp();
    crate::prefs::set(
        profile.path().join("prefs.json").to_str().unwrap(),
        "agentControl",
        json!(true),
    )
    .unwrap();
    let (events, _frames, mut rx) = Events::capture();
    let mut wire = crate::remote::devices::routes::Loopback::open(
        home.path(),
        events.clone(),
        |_, _, _, _, _, _| unreachable!(),
    )
    .await;
    wire.heartbeat().await;
    let peer = wire.peer.clone();
    let port = crate::ports::Port::open(
        &events,
        PORT,
        serde_json::from_value(json!({"enabled":true})).unwrap(),
    )
    .unwrap();
    let ctl = AgentControl::new(
        port,
        Default::default(),
        &Files::default(),
        Default::default(),
        system_clock(),
    )
    .unwrap();
    service::test_register(PORT, ctl.clone());
    let _runtime = runtime::start(
        ctl.clone(),
        PORT,
        RuntimeConfig {
            sweep_ms: 0,
            ..Default::default()
        },
    );
    ctx.with(|p| {
        p.entries[0].session_file = Some("parent".into());
        p.own_session("parent".into(), "held".into(), 6);
    });
    for (id, device) in [
        ("finished", None),
        ("automatic", None),
        ("unregistered", None),
        ("moved", None),
        ("quit", None),
        ("local", None),
        ("paired", Some(peer.as_str())),
        ("reconnected", Some(peer.as_str())),
    ] {
        let file = format!("saved-{id}");
        ctx.with(|p| {
            let mut e = Entry::new(p.next_seq(), id.into(), 6, "agent".into(), "ready".into());
            e.cwd = Some("/work".into());
            e.device = device.map(str::to_owned);
            e.agent_opened = true;
            e.session_file = Some(file.clone());
            p.entries.push(e);
            p.own_session(owner_key(device, &file), id.into(), 6);
            assert_eq!(p.bind_opener(id, "held"), Some(6));
            if id == "unregistered" {
                p.entry_mut(id).unwrap().agent_opened = false;
            } else if id == "moved" {
                p.entry_mut(id).unwrap().opened_by_session = Some("old".into());
            }
            p.quitting = id == "quit";
            assert_eq!(
                close_opener(p, p.entry(id).unwrap()).is_none(),
                matches!(id, "unregistered" | "moved")
            );
        });
        desktop_control::refresh(&ctx).await.unwrap();
        assert_eq!(ctl.host.state().parent_of(id), Some("held"));
        if id == "reconnected" {
            wire.reconnect().await;
            wire.heartbeat().await;
        }
        let how = || CloseHow {
            expected: None,
            unless_dirty: None,
            reject_if_busy: false,
            only: if id == "automatic" {
                Only::Any
            } else {
                Only::Person
            },
            session: None,
        };
        if id == "finished" {
            ctx.close_finished(&[id.into()]).await.unwrap();
        } else {
            assert_eq!(
                ctx.close_tab(6, id, how()).await.unwrap(),
                TabClose::Released
            );
            assert_eq!(
                ctx.close_tab(6, id, how()).await.unwrap(),
                TabClose::Refused
            );
        }
        if matches!(
            id,
            "finished" | "automatic" | "quit" | "unregistered" | "moved"
        ) {
            crate::hub::run_here();
            continue;
        }
        let mail = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                crate::hub::run_here();
                while let Ok(frame) = rx.try_recv() {
                    let event: Value = serde_json::from_slice(frame.parts().0).unwrap();
                    let data = &event["data"];
                    if data["method"] == "mail" {
                        crate::ports::apply_answer(
                            ctl.host.port(),
                            data["ask"].as_u64().unwrap(),
                            Ok("true"),
                        );
                        return data["args"].clone();
                    }
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(mail["tabId"], "held");
        assert_eq!(mail["details"]["from"], id);
        assert_eq!(mail["delivery"]["triggerTurn"], false);
    }
    ctl.host.port().close();
    service::test_unregister(PORT);
}
