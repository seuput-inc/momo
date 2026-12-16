//! This computer's keep-awake (was main's `workAwakePolicy`, `lidAwake` and the `powerSaveBlocker` they and the host
//! role drove, `src/main/index.ts` before the native desktop cutover, #361). The desktop services own, all under their
//! own events so the lid (`keepawake/lid.rs` `working`) counts every policy beside the host role's (`web.rs`):
//! - the work policy: General's "Keep this computer awake while it is used" (`keepAwakeWhileWorking`, on unless a
//!   stored `false`) while any tab of the pool runs a turn, bot workers and background turns included, as the pool
//!   tells at each run change (`running`, main's `tabInventory().some(inFlight)`);
//! - the person's manual hold (`keep-awake:set-manual-hold`, the status bar's pin): a policy held while it is set,
//!   whatever the switch, let go at once when it is cleared. Kept in memory only, so a forgotten hold ends with the app;
//! - the lid on a charging laptop (`keepAwake.lidPower`), from the power source the shell reads at the start
//!   (`tools.onBattery`) and pushes on each change (`desktop.power`); a test or isolated launch leaves it alone
//!   (`tools.lid`), as main's `MOMO_HEADLESS`/second-instance check did. Released, and the OS setting restored, before
//!   the desktop's stop answers (`close`);
//! - the OS blockers: each policy's `keepAwake.changed` asks the shell to start or stop that policy's blocker
//!   (`power.blockerStart`/`power.blockerStop`, `tauri-shell/src/native_services/power.rs`), one ask at a time in the
//!   order decided. The shell lets a core's blockers go when that core ends, so a crash leaves none behind.
//!
//! The switch is read through `prefs.watch`, so a change from Settings, a paired page or the file applies at once, here
//! and to the host role (`remote.devices.configure {keepAwakeEnabled}`). The windows read `keep-awake:get-state` and
//! hear `keep-awake:state` (`KeepAwakeState` in `src/shared/ipc-types.ts`).
use super::*;
use crate::keepawake::Input;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::sync::watch;

/// General's switch (`KEEP_AWAKE_WORKING_PREF`).
pub(super) const PREF: &str = "keepAwakeWhileWorking";
/// What every window hears each time the state changes (`IPC_EVENTS.KEEP_AWAKE_STATE`).
const STATE_CHANNEL: &str = "keep-awake:state";
/// The blocker type main started for both policies.
const BLOCKER: &str = "prevent-app-suspension";
/// A blocker the shell could not start is asked for again after this long, if nothing changed meanwhile.
const RETRY: Duration = Duration::from_secs(5);

/// The power source the shell pushed last (`desktop.power`); a push that lands before the desktop opened its lid wins
/// over the start's reading.
static ON_AC: Mutex<Option<bool>> = Mutex::new(None);

#[derive(Default)]
pub(super) struct Awake {
    policies: OnceLock<Policies>,
    facts: Mutex<Facts>,
    /// The policies whose blocker the shell should hold, for `ask_shell`; taken at `close_awake`, which ends it.
    want: Mutex<Option<watch::Sender<BTreeSet<u64>>>>,
    asker: Mutex<Option<JoinHandle<()>>>,
    /// This launch may change the lid setting.
    lid: OnceLock<()>,
}

#[derive(Clone, Copy)]
struct Policies {
    work: u64,
    manual: u64,
}

/// What the policies are fed from and what the windows are told.
#[derive(Default)]
struct Facts {
    /// General's switch.
    enabled: bool,
    /// A tab of the pool runs a turn.
    running: bool,
    /// The person's hold.
    manual: bool,
    /// The switch was read (`prefs.watch`'s answer or a later `prefs.changed`): only then is `enabled` worth telling
    /// the host role.
    watched: bool,
    /// The paired devices whose tab here runs a turn (the pool's last run change).
    peers: BTreeSet<String>,
    /// What the host role heard last of the switch and of `peers` (`awake_host`).
    host_enabled: Option<bool>,
    host_peers: Option<BTreeSet<String>>,
    /// The policies whose blocker is wanted (their last `keepAwake.changed`).
    held: BTreeSet<u64>,
    /// The shell holds a blocker (its answers, `keepAwake.blocking`).
    blocking: bool,
    /// The lid setting is held (`keepAwake.lidState`).
    lid: bool,
    /// The state the windows heard last.
    told: Option<Value>,
}

/// What the work and the manual policy are fed. The manual hold needs no turn and ignores the switch; clearing it
/// turns its policy off, which lets its blocker go at once instead of after the quiet period.
fn inputs(facts: &Facts) -> (Input, Input) {
    (
        Input {
            enabled: facts.enabled,
            connected: false,
            running: facts.running,
        },
        Input {
            enabled: facts.manual,
            connected: false,
            running: facts.manual,
        },
    )
}

/// What the host role has not heard of the switch and the running paired devices (`remote.devices.configure`'s
/// fields), now marked heard.
fn host_news(facts: &mut Facts) -> serde_json::Map<String, Value> {
    let mut news = serde_json::Map::new();
    if facts.watched && facts.host_enabled != Some(facts.enabled) {
        facts.host_enabled = Some(facts.enabled);
        news.insert("keepAwakeEnabled".into(), json!(facts.enabled));
    }
    if facts.host_peers.as_ref() != Some(&facts.peers) {
        facts.host_peers = Some(facts.peers.clone());
        news.insert("runningPeers".into(), json!(facts.peers));
    }
    news
}

/// The host role was just opened: it has heard nothing this desktop decided.
fn host_opened(facts: &mut Facts) {
    facts.host_enabled = None;
    facts.host_peers = None;
}

fn state(facts: &Facts) -> Value {
    json!({"workingEnabled": facts.enabled, "manualHold": facts.manual,
        "blocking": facts.blocking, "lidBlocking": facts.lid})
}

/// The shell's id of a policy's blocker.
fn blocker(policy: u64) -> String {
    format!("keepAwake:{policy}")
}

/// A shell that is gone holds nothing: what it was asked to stop is stopped.
fn shell_gone(fault: &Fault) -> bool {
    matches!(&*fault.code, "shell_unavailable" | "port_closed")
}

/// Asks the shell for each wanted policy's blocker and to let go of the others, one ask at a time, so a start and the
/// stop after it reach the shell in the order they were decided. A start that failed is asked again on the next
/// change or after `RETRY`. Each change of whether the shell holds any is sent back as `keepAwake.blocking`.
async fn ask_shell(events: Events, log: Log, mut want: watch::Receiver<BTreeSet<u64>>) {
    let mut applied = BTreeSet::new();
    let mut told = None;
    loop {
        let wanted = want.borrow_and_update().clone();
        let mut failed = false;
        for policy in wanted.difference(&applied).copied().collect::<Vec<_>>() {
            let ask = json!({"id": blocker(policy), "type": BLOCKER});
            match crate::ipc::shell_request::<Value>("power.blockerStart", &ask).await {
                Ok(_) => {
                    applied.insert(policy);
                }
                Err(fault) => {
                    failed = true;
                    log.line(
                        "failed",
                        json!({"step": "blockerStart", "error": fault.message}),
                    );
                }
            }
        }
        for policy in applied.difference(&wanted).copied().collect::<Vec<_>>() {
            let ask = json!({"id": blocker(policy)});
            match crate::ipc::shell_request::<Value>("power.blockerStop", &ask).await {
                Ok(_) => {
                    applied.remove(&policy);
                }
                Err(fault) if shell_gone(&fault) => {
                    applied.remove(&policy);
                }
                Err(fault) => {
                    failed = true;
                    log.line(
                        "failed",
                        json!({"step": "blockerStop", "error": fault.message}),
                    );
                }
            }
        }
        let blocking = !applied.is_empty();
        if told != Some(blocking) {
            told = Some(blocking);
            events.send("keepAwake.blocking", &json!({"blocking": blocking}));
        }
        let changed = want.changed();
        let closed = if failed {
            tokio::select! {
                result = changed => result.is_err(),
                () = tokio::time::sleep(RETRY) => false,
            }
        } else {
            changed.await.is_err()
        };
        if closed {
            break;
        }
    }
}

/// The `keep-awake` lines of `gui-runtime.jsonl`.
#[derive(Clone)]
struct Log {
    file: PathBuf,
    context: crate::logs::runtime::Context,
}

impl Log {
    fn line(&self, message: &str, details: Value) {
        let (file, context) = (self.file.clone(), self.context.clone());
        let report = json!({"source": "keep-awake", "message": message, "details": details});
        tokio::task::spawn_blocking(move || crate::logs::runtime::append(&file, &report, &context));
    }
}

impl Services {
    fn awake_log(&self) -> Log {
        let (file, context) = runtime_log(&self.profile, &self.opts);
        Log { file, context }
    }

    /// Opens the work and manual policies, watches the switch and takes the lid. A failure is logged, never fatal to
    /// the desktop: keep-awake is lost, nothing else.
    pub(super) async fn open_awake(self: &Arc<Self>) {
        if let Err(fault) = self.try_open_awake().await {
            self.awake_log()
                .line("failed", json!({"step": "open", "error": fault.message}));
        }
    }

    async fn try_open_awake(self: &Arc<Self>) -> R<()> {
        let prefs = self.profile.join("prefs.json");
        let watched = self
            .call("prefs.watch", json!({"file": prefs, "keys": [PREF]}))
            .await?;
        {
            // A `prefs.changed` the pump handled meanwhile is newer than this answer.
            let mut facts = self.awake.facts.relock();
            if !facts.watched {
                facts.enabled = watched[PREF] != Value::Bool(false);
                facts.watched = true;
            }
        }
        let work = self.call("keepAwake.open", json!({})).await?["policy"].as_u64();
        let manual = self.call("keepAwake.open", json!({})).await?["policy"].as_u64();
        let (Some(work), Some(manual)) = (work, manual) else {
            return Err(Fault::internal("keepAwake.open answered no policy"));
        };
        let (want, wanted) = watch::channel(BTreeSet::new());
        *self.awake.asker.relock() = Some(tokio::spawn(ask_shell(
            self.events.clone(),
            self.awake_log(),
            wanted,
        )));
        *self.awake.want.relock() = Some(want);
        {
            let mut facts = self.awake.facts.relock();
            let _ = self.awake.policies.set(Policies { work, manual });
            self.awake_sync(&mut facts);
        }
        if self.opts["lid"] == true {
            // Under the source's lock: a `desktop.power` push that lands meanwhile is either read here or fed after
            // this, never overwritten by the start's older reading.
            let source = ON_AC.relock();
            let _ = self.awake.lid.set(());
            self.lid_power(source.unwrap_or(self.opts["onBattery"] != true));
        }
        Ok(())
    }

    fn lid_power(&self, on_ac: bool) {
        if self.awake.lid.get().is_none() {
            return;
        }
        if let Err(fault) = crate::keepawake::lid_power(&self.events, &self.profile, on_ac) {
            self.awake_log()
                .line("failed", json!({"step": "power", "error": fault.message}));
        }
    }

    /// Feeds both policies from `facts` and tells the windows if what they show changed. The policies send what
    /// changed as `keepAwake.changed` to this desktop's events (`awake_event`).
    fn awake_sync(&self, facts: &mut Facts) {
        if let Some(policies) = self.awake.policies.get() {
            let (work, manual) = inputs(facts);
            crate::keepawake::update(policies.work, work);
            crate::keepawake::update(policies.manual, manual);
        }
        self.awake_tell(facts);
    }

    fn awake_tell(&self, facts: &mut Facts) {
        let now = state(facts);
        if facts.told.as_ref() != Some(&now) {
            facts.told = Some(now.clone());
            broadcast(STATE_CHANNEL, now);
        }
    }

    fn awake_state(&self) -> Value {
        state(&self.awake.facts.relock())
    }

    /// The person pinned or let go of the hold. Answers the state after it.
    fn set_manual_hold(&self, hold: bool) -> Value {
        let mut facts = self.awake.facts.relock();
        facts.manual = hold;
        self.awake_sync(&mut facts);
        state(&facts)
    }

    /// The pool's run change: whether a tab runs a turn, and the paired devices whose tab here does (the host role's
    /// `runningPeers`).
    fn work_running(&self, running: bool, peers: BTreeSet<String>) {
        let mut facts = self.awake.facts.relock();
        facts.running = running;
        facts.peers = peers;
        self.awake_sync(&mut facts);
        self.awake_host(&mut facts);
    }

    /// Tells the host role what it has not heard of the switch and of the running paired devices
    /// (`remote.devices.configure`), once `open_web` opened it. Under the facts' lock, so the role's copy never ends
    /// older than a change told before it.
    fn awake_host(&self, facts: &mut Facts) {
        let Some(devices) = self.devices.get() else {
            return;
        };
        let mut configure = host_news(facts);
        if !configure.is_empty() {
            configure.insert("devices".into(), json!(devices));
            self.push("remote.devices.configure", Value::Object(configure), None);
        }
    }

    /// `open_web` just opened the host role with the switch it read from the file: a toggle or a run change that
    /// landed while it was opening is told now, as is everything it was opened without.
    pub(super) fn awake_host_opened(&self) {
        let mut facts = self.awake.facts.relock();
        host_opened(&mut facts);
        self.awake_host(&mut facts);
    }

    /// An event of the keep-awake parts on this desktop's events; true when it was one. `host` hears that the host
    /// role's policy changed, which its settings state shows (`keepingAwake`).
    pub(super) fn awake_event(&self, name: &str, data: &Value, host: impl FnOnce()) -> bool {
        match name {
            "keepAwake.changed" => {
                let Some(policy) = data["policy"].as_u64() else {
                    return true;
                };
                let ours = self
                    .awake
                    .policies
                    .get()
                    .is_some_and(|p| p.work == policy || p.manual == policy);
                let hosts = self.web.awake_policy() == Some(policy);
                if !ours && !hosts {
                    return true;
                }
                let mut facts = self.awake.facts.relock();
                if data["held"] == true {
                    facts.held.insert(policy);
                } else {
                    facts.held.remove(&policy);
                }
                if let Some(want) = self.awake.want.relock().as_ref() {
                    want.send_if_modified(|wanted| {
                        let changed = *wanted != facts.held;
                        wanted.clone_from(&facts.held);
                        changed
                    });
                }
                drop(facts);
                if hosts {
                    host();
                }
            }
            "keepAwake.blocking" => {
                let mut facts = self.awake.facts.relock();
                facts.blocking = data["blocking"] == true;
                self.awake_tell(&mut facts);
            }
            "keepAwake.lidState" => {
                let mut facts = self.awake.facts.relock();
                facts.lid = data["held"] == true;
                self.awake_tell(&mut facts);
            }
            "keepAwake.lidLog" => {
                let message = data["message"].as_str().unwrap_or("unknown");
                self.awake_log().line(message, data["details"].clone());
            }
            "prefs.changed" => {
                let Some(value) = data["values"].as_object().and_then(|v| v.get(PREF)) else {
                    return false;
                };
                let enabled = *value != Value::Bool(false);
                let mut facts = self.awake.facts.relock();
                let first = !facts.watched;
                facts.watched = true;
                if first || facts.enabled != enabled {
                    facts.enabled = enabled;
                    self.awake_sync(&mut facts);
                    self.awake_host(&mut facts);
                }
            }
            _ => return false,
        }
        true
    }

    /// The desktop stops (a quit, or the shell's connection ended): the policies go, the shell is asked to let go of
    /// every blocker, and the lid setting is restored, all before this answers. A shell that does not answer within
    /// `RETRY` does not hold the stop: it lets the blockers go itself when this core ends.
    pub(super) async fn close_awake(&self) {
        if let Some(policies) = self.awake.policies.get() {
            crate::keepawake::dispose(policies.work);
            crate::keepawake::dispose(policies.manual);
        }
        // The asker applies the empty set, then ends: its sender is gone.
        if let Some(want) = self.awake.want.relock().take() {
            want.send_replace(BTreeSet::new());
        }
        let asker = self.awake.asker.relock().take();
        if let Some(mut asker) = asker
            && tokio::time::timeout(RETRY, &mut asker).await.is_err()
        {
            asker.abort();
        }
        if let Err(fault) = crate::keepawake::close_connection(&self.events).await {
            self.awake_log()
                .line("failed", json!({"step": "close", "error": fault.message}));
        }
    }
}

/// The pool's run change (`onRunningChange`, on the hub's thread): feeds the active desktop's work policy and the
/// host role's running devices.
pub(crate) fn work_running(running: bool, peers: BTreeSet<String>) {
    if let Some(svc) = active() {
        svc.work_running(running, peers);
    }
}

/// `keep-awake:get-state`: this computer's keep-awake. Before the desktop services run (or after they stopped) it reads
/// the switch and holds nothing.
pub(crate) fn ipc_get_state(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        if let Some(svc) = active() {
            return Ok(Some(svc.awake_state()));
        }
        let enabled =
            crate::prefs::ipc::with_file(ctx, |file| crate::prefs::get(file, PREF)).await?;
        Ok(Some(state(&Facts {
            enabled: enabled != Some(Value::Bool(false)),
            ..Facts::default()
        })))
    })
}

/// `keep-awake:set-manual-hold (hold: boolean)`: answers the state after it.
pub(crate) fn ipc_set_manual_hold(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let hold = args
            .first()
            .and_then(Value::as_bool)
            .ok_or_else(|| Fault::invalid_params("keep-awake:set-manual-hold takes a boolean"))?;
        let svc = active()
            .ok_or_else(|| Fault::new("desktop_closed", "Desktop services have stopped"))?;
        Ok(Some(svc.set_manual_hold(hold)))
    })
}

/// `desktop.power {onAc}` (the shell, on each change of the power source): the lid follows it.
pub(crate) fn register(registry: &mut crate::server::Registry) {
    registry.add_push("desktop.power", |push| {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Power {
            on_ac: bool,
        }
        let Ok(Power { on_ac }) = serde_json::from_str(push.params.get()) else {
            return;
        };
        // Under the source's lock, as the desktop's first reading (`try_open_awake`): the newest source wins.
        let mut source = ON_AC.relock();
        *source = Some(on_ac);
        if let Some(svc) = active() {
            svc.lid_power(on_ac);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Frame;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn parts(frame: &Frame) -> (String, Value) {
        let mut line: Value = serde_json::from_slice(frame.parts().0).unwrap();
        let name = line["event"].as_str().unwrap_or_default().to_owned();
        (name, line["data"].take())
    }

    /// `wait`'s value; a test that would hang fails instead, naming what never came.
    async fn next<T>(what: &str, wait: impl Future<Output = Option<T>>) -> T {
        tokio::time::timeout(Duration::from_secs(20), wait)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("{what} never came"))
    }

    /// The next blocker ask the shell hears, answered: `(method, id)`.
    async fn answer(
        asks: &mut UnboundedReceiver<Frame>,
        port: &crate::ports::Port<()>,
    ) -> (String, String) {
        let (event, data) = parts(&next("a blocker ask", asks.recv()).await);
        assert_eq!(event, "port");
        crate::ports::apply_answer(port, data["ask"].as_u64().unwrap(), Ok("{}"));
        if data["method"] == "power.blockerStart" {
            assert_eq!(data["args"]["type"], BLOCKER);
        }
        (
            data["method"].as_str().unwrap().to_owned(),
            data["args"]["id"].as_str().unwrap().to_owned(),
        )
    }

    /// The next state every window hears: `[workingEnabled, manualHold, blocking, lidBlocking]`.
    async fn told(pages: &mut UnboundedReceiver<Frame>) -> [bool; 4] {
        loop {
            let (event, data) = parts(&next("a keep-awake state", pages.recv()).await);
            if event == "pages.broadcast" && data["channel"] == STATE_CHANNEL {
                return ["workingEnabled", "manualHold", "blocking", "lidBlocking"]
                    .map(|key| data["data"][key].as_bool().unwrap());
            }
        }
    }

    #[tokio::test]
    async fn a_turn_and_the_manual_hold_reach_the_shells_blocker_and_the_switch_lets_go() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let _registry = crate::server::registry();
        let profile = tempfile::tempdir().unwrap();
        let (shell, _shell_out, mut asks) = Events::capture();
        let port = crate::ipc::test_shell(Some(&shell)).unwrap();
        let (windows, _windows_out, mut pages) = Events::capture();
        momo_base::ipc::pages::attach(windows);
        // The desktop as `start` makes it: its events go through `listen`.
        let (frames, receiver) = mpsc::unbounded_channel();
        let svc = Services::new(shell, profile.path().into(), json!({}), &frames);
        let pump = tokio::spawn(svc.clone().listen(receiver));
        *ACTIVE.relock() = Some(Desktop {
            services: svc.clone(),
            _frames: frames,
            pump,
        });
        svc.try_open_awake().await.unwrap();
        let policies = *svc.awake.policies.get().unwrap();
        let (work, manual) = (blocker(policies.work), blocker(policies.manual));
        assert_eq!(told(&mut pages).await, [true, false, false, false]);

        // A tab runs a turn (the pool's run change; the switch is on by default): the shell holds the work blocker.
        work_running(true, BTreeSet::new());
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStart".into(), work.clone())
        );
        assert_eq!(told(&mut pages).await, [true, false, true, false]);
        // The turn ended: the quiet period keeps it.
        work_running(false, BTreeSet::new());

        // The switch goes off in Settings: the blocker goes at once, without a relaunch.
        let file = profile.path().join("prefs.json");
        crate::prefs::set(&file.to_string_lossy(), PREF, json!(false)).unwrap();
        assert_eq!(told(&mut pages).await, [false, false, true, false]);
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStop".into(), work)
        );
        assert_eq!(told(&mut pages).await, [false, false, false, false]);
        // A turn while it is off holds nothing.
        work_running(true, BTreeSet::new());

        // The person's hold needs neither an idle-time turn nor the switch, and goes at once when cleared.
        assert_eq!(svc.set_manual_hold(true)["manualHold"], true);
        assert_eq!(told(&mut pages).await, [false, true, false, false]);
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStart".into(), manual.clone())
        );
        assert_eq!(told(&mut pages).await, [false, true, true, false]);
        svc.set_manual_hold(false);
        assert_eq!(told(&mut pages).await, [false, false, true, false]);
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStop".into(), manual)
        );
        assert_eq!(told(&mut pages).await, [false, false, false, false]);

        let desktop = ACTIVE.relock().take().unwrap();
        desktop.services.close_awake().await;
        desktop.pump.abort();
        assert!(asks.try_recv().is_err());
        crate::ipc::test_shell(None);
    }

    #[tokio::test]
    async fn the_stop_asks_the_shell_to_let_go_of_what_it_holds() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let _registry = crate::server::registry();
        let profile = tempfile::tempdir().unwrap();
        let (shell, _shell_out, mut asks) = Events::capture();
        let port = crate::ipc::test_shell(Some(&shell)).unwrap();
        let (frames, receiver) = mpsc::unbounded_channel();
        let svc = Services::new(shell, profile.path().into(), json!({}), &frames);
        let pump = tokio::spawn(svc.clone().listen(receiver));
        svc.try_open_awake().await.unwrap();
        let manual = blocker(svc.awake.policies.get().unwrap().manual);
        svc.set_manual_hold(true);
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStart".into(), manual.clone())
        );
        // A quit while held: the stop answers only once the shell let the blocker go.
        let closing = tokio::spawn({
            let svc = svc.clone();
            async move { svc.close_awake().await }
        });
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStop".into(), manual)
        );
        next("the stop", async { closing.await.ok() }).await;
        pump.abort();
        crate::ipc::test_shell(None);
    }

    /// The shell's connection ends without `desktop.teardown` (a crash, a killed shell) while it holds a blocker:
    /// nobody is left to answer the stop. The EOF teardown must not wait out `RETRY` for it, or the owner's
    /// `STOP_KILL` (also 5 s) kills the core before the lid is restored and the stores are flushed. Paused clock: a
    /// wait for an answer that never comes would move it by `RETRY`.
    #[tokio::test(start_paused = true)]
    async fn an_eof_teardown_does_not_wait_for_a_shell_that_is_gone() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let _registry = crate::server::registry();
        let profile = tempfile::tempdir().unwrap();
        let (shell, _shell_out, mut asks) = Events::capture();
        let port = crate::ipc::test_shell(Some(&shell)).unwrap();
        let (frames, receiver) = mpsc::unbounded_channel();
        let svc = Services::new(shell.clone(), profile.path().into(), json!({}), &frames);
        let pump = tokio::spawn(svc.clone().listen(receiver));
        *ACTIVE.relock() = Some(Desktop {
            services: svc.clone(),
            _frames: frames,
            pump,
        });
        svc.try_open_awake().await.unwrap();
        let manual = blocker(svc.awake.policies.get().unwrap().manual);
        svc.set_manual_hold(true);
        assert_eq!(
            answer(&mut asks, &port).await,
            ("power.blockerStart".into(), manual.clone())
        );

        let started = tokio::time::Instant::now();
        let closing = crate::server::close_first(&shell).await;
        closing.await;
        let took = started.elapsed();
        assert!(
            took < Duration::from_millis(500),
            "the EOF teardown took {took:?}"
        );
        // The desktop stopped and its keep-awake ended: the closed port refused the stop at once, nothing was sent
        // to the gone shell, and the shell lets the blocker go itself when this core ends (`power::core_gone`).
        assert!(ACTIVE.relock().is_none());
        assert!(port.is_closed());
        assert!(asks.try_recv().is_err());
        assert!(svc.awake.asker.relock().is_none());
        assert!(svc.awake.want.relock().is_none());
        crate::ipc::test_shell(None);
    }

    /// `open_web` reads the switch from the file, then opens the host role; a toggle or a run change between the two
    /// found no role to tell. The role hears them once it is open, and after that only what changed.
    #[test]
    fn the_host_role_hears_what_changed_while_it_was_opening() {
        let mut facts = Facts::default();
        let news = |facts: &mut Facts| Value::Object(host_news(facts));
        // The switch is read (on); `open_web` reads the file and starts opening the role.
        facts.watched = true;
        facts.enabled = true;
        // Meanwhile the switch goes off and a paired device's turn starts here: no role yet, nothing is told.
        facts.enabled = false;
        facts.peers = BTreeSet::from(["phone".to_owned()]);
        // The role is open: it hears both, though it was opened with the file's older "on".
        host_opened(&mut facts);
        assert_eq!(
            news(&mut facts),
            json!({"keepAwakeEnabled": false, "runningPeers": ["phone"]})
        );
        assert_eq!(news(&mut facts), json!({}));
        facts.enabled = true;
        assert_eq!(news(&mut facts), json!({"keepAwakeEnabled": true}));
        facts.peers.clear();
        assert_eq!(news(&mut facts), json!({"runningPeers": []}));
        // Before the switch was read, its default is never told.
        let mut unread = Facts::default();
        assert_eq!(news(&mut unread), json!({"runningPeers": []}));
    }

    #[test]
    fn the_manual_hold_ignores_the_switch_and_the_work_policy_follows_it() {
        let facts = |enabled, running, manual| Facts {
            enabled,
            running,
            manual,
            ..Facts::default()
        };
        let fed = |f: &Facts| {
            let (work, manual) = inputs(f);
            (
                (work.enabled, work.connected, work.running),
                (manual.enabled, manual.connected, manual.running),
            )
        };
        assert_eq!(
            fed(&facts(true, true, false)),
            ((true, false, true), (false, false, false))
        );
        assert_eq!(
            fed(&facts(false, true, false)),
            ((false, false, true), (false, false, false))
        );
        assert_eq!(
            fed(&facts(false, false, true)),
            ((false, false, false), (true, false, true))
        );
        assert_eq!(
            state(&facts(true, false, true)),
            json!({"workingEnabled": true, "manualHold": true, "blocking": false, "lidBlocking": false})
        );
        assert!(shell_gone(&Fault::new("port_closed", "")));
        assert!(!shell_gone(&Fault::new("failed", "")));
    }
}
