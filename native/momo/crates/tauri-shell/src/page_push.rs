#[path = "page_push_coalesce.rs"]
mod coalesce;

use crate::registry::{Identity, Registry};
use crate::{WireError, failed, log, runtime, window_for_wc};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const DISK_FULL: &str = "disk-full:state";
/// Channels accepted from `momo_base::ipc::pages`. Per-window pushes
/// arrive via the separate numbered stream in `core_pages`.
const CORE_BROADCASTS: &[&str] = &[
    "vms:changed",
    "fs:changed",
    "profiles:changed",
    "prefs:changed",
    "github-auth:state",
    "orchestration:changed",
    "host-omp-update:state",
    "bridge-health:changed",
    "ssh-tools:state",
    "ssh-tools:prompt",
    "mobile-web:state",
    "mobile-web:devices-changed",
    "mobile-web:device-connected",
    "mobile-web:pairing-request",
    "remote:state",
    "remote:tailnet",
    // The desktop hub publishes both local and paired session changes through this path.
    "sessions:changed",
    "accounts:changed",
    "remote:accounts-changed",
    "sessions:summaries-changed",
    "sessions:remote-opened-changed",
    "sessions:held-changed",
    "sessions:links-changed",
    "sidebar-projects:state",
    "schedules:state",
    "host-schedules:state",
    "ai-memory:state",
    "disk-care:state",
    "keep-awake:state",
    "setup:state",
    "omp-update:state",
    "cli-update:state",
    "cli-tools:state",
    "extension-update:state",
    "updater:status",
];
type Submitted = oneshot::Sender<Result<(), WireError>>;

#[derive(Serialize)]
struct Message<'a> {
    channel: &'a str,
    args: &'a [Value],
}

struct Push {
    script: String,
    submitted: Option<Submitted>,
}

impl Push {
    fn new(id: Identity, channel: &str, args: &[Value], submitted: Option<Submitted>) -> Self {
        let mut script = format!("window.__ompTauriPush({}, ", id.generation).into_bytes();
        serde_json::to_writer(&mut script, &Message { channel, args }).expect("JSON into Vec");
        script.extend_from_slice(b");");
        Self {
            script: String::from_utf8(script).expect("JSON is UTF-8"),
            submitted,
        }
    }

    #[cfg(test)]
    fn submit(self, eval: impl FnOnce(String) -> Result<(), WireError>) -> Result<(), WireError> {
        let result = eval(self.script);
        if let Some(receipt) = self.submitted {
            let _ = receipt.send(result.clone());
        }
        result
    }
}

/// A missed completion is recoverable once a later page-watch script actually
/// runs. Time alone must never pile up evaluations behind a hung renderer.
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
enum Drain {
    #[default]
    Idle,
    Scheduled,
    Executing {
        since: Instant,
        recovery_probe: Option<u64>,
    },
}

#[derive(Default)]
pub(super) struct Outbox {
    ready: bool,
    drain: Drain,
    sequence: u64,
    pending: VecDeque<Push>,
}

impl Outbox {
    fn schedule(&mut self) -> bool {
        if self.ready && matches!(self.drain, Drain::Idle) && !self.pending.is_empty() {
            self.drain = Drain::Scheduled;
            return true;
        }
        false
    }

    fn begin(&mut self, now: Instant) -> Option<(u64, coalesce::CoalescedBatch)> {
        if !matches!(self.drain, Drain::Scheduled) {
            return None;
        }
        let batch = coalesce::take_batch(&mut self.pending)?;
        self.sequence += 1;
        self.drain = Drain::Executing {
            since: now,
            recovery_probe: None,
        };
        Some((self.sequence, batch))
    }

    fn finish(&mut self, sequence: u64) -> bool {
        if self.sequence != sequence || !matches!(self.drain, Drain::Executing { .. }) {
            return false;
        }
        self.drain = Drain::Idle;
        self.schedule()
    }

    pub(super) fn probe_started(&mut self, probe: u64, now: Instant) {
        if let Drain::Executing {
            since,
            recovery_probe,
        } = &mut self.drain
            && now.duration_since(*since) >= COMPLETION_TIMEOUT
        {
            *recovery_probe = Some(probe);
        }
    }

    fn recovery_sequence(&self, probe: u64) -> Option<u64> {
        match self.drain {
            Drain::Executing {
                recovery_probe: Some(sent),
                ..
            } if sent == probe => Some(self.sequence),
            _ => None,
        }
    }
}

fn gone() -> WireError {
    WireError::new("gone", "original app document ended")
}

fn admit(registry: &mut Registry, id: Identity, push: Push) -> Result<bool, WireError> {
    let outbox = registry.outbox(id).ok_or_else(gone)?;
    coalesce::push_bounded(&mut outbox.pending, id, push, coalesce::PENDING_LIMIT);
    Ok(outbox.schedule())
}

/// None means duplicate ready. Keep the retained prefix in this same queue so
/// pushes arriving during reload cannot overtake it.
fn ready(registry: &mut Registry, id: Identity) -> Result<Option<bool>, WireError> {
    let outbox = registry.outbox(id).ok_or_else(gone)?;
    Ok((!std::mem::replace(&mut outbox.ready, true)).then(|| outbox.schedule()))
}

#[cfg(test)]
fn next(registry: &mut Registry, id: Identity) -> Option<Push> {
    registry.outbox(id)?.pending.pop_front()
}

fn take_drain_batch(
    registry: &mut Registry,
    id: Identity,
) -> Option<(u64, coalesce::CoalescedBatch)> {
    registry.outbox(id)?.begin(Instant::now())
}

fn complete(id: Identity, sequence: u64) {
    let again = runtime()
        .registry
        .lock()
        .expect("registry")
        .outbox(id)
        .is_some_and(|outbox| outbox.finish(sequence));
    if again && let Err(error) = schedule_drain(id) {
        log_failure(id, error);
    }
}

/// A successful probe dispatched after the deadline fences an abandoned
/// callback. A late completion can only release its own document and batch.
pub(super) fn probe_answered(wc: u64, probe: u64) {
    let recovery = {
        let mut registry = runtime().registry.lock().expect("registry");
        registry
            .app_document(wc)
            .and_then(|id| Some((id, registry.outbox(id)?.recovery_sequence(probe)?)))
    };
    if let Some((id, sequence)) = recovery {
        log::log(
            "push.completion_timeout",
            json!({"wcId":wc, "sequence":sequence}),
        );
        complete(id, sequence);
    }
}

fn drain_turn(id: Identity) {
    let batch = take_drain_batch(&mut runtime().registry.lock().expect("registry"), id);
    let Some((sequence, batch)) = batch else {
        return;
    };
    // Receipts still acknowledge submission before an invoke reply. Only the
    // engine's completion makes room for another batch.
    if let Err(error) = batch.submit(|script| {
        window_for_wc(id.wc)?
            .eval_with_callback(script, move |_| complete(id, sequence))
            .map_err(failed)
    }) {
        log_failure(id, error);
        complete(id, sequence);
    }
}

fn schedule_drain(id: Identity) -> Result<(), WireError> {
    let post = move || {
        runtime()
            .app
            .run_on_main_thread(move || drain_turn(id))
            .map_err(|error| {
                // The event loop closed. Release receipts no UI turn can now complete.
                if let Some(outbox) = runtime().registry.lock().expect("registry").outbox(id) {
                    outbox.drain = Drain::Idle;
                    outbox.pending.clear();
                }
                failed(error)
            })
    };
    // Tauri runs UI-thread dispatch inline. Leave the window procedure or
    // completion callback and give the message pump a turn before evaluating.
    if crate::on_main_thread() {
        tauri::async_runtime::spawn(async move {
            if let Err(error) = post() {
                log_failure(id, error);
            }
        });
        Ok(())
    } else {
        post()
    }
}

/// A native invoke passes a oneshot sender and awaits its receiver before replying. The UI never waits.
/// A closed receiver means its document or buffered event ended before submission to the WebView.
/// Node's socket reader passes None so it stays free to answer requests from the UI thread.
pub(super) fn enqueue(
    id: Identity,
    channel: &str,
    args: &[Value],
    submitted: Option<Submitted>,
) -> Result<(), WireError> {
    #[cfg(feature = "test-automation")]
    crate::test_driver::count(channel, None);
    let push = Push::new(id, channel, args, submitted);
    let should_schedule = admit(&mut runtime().registry.lock().expect("registry"), id, push)?;
    if should_schedule {
        schedule_drain(id)?;
    }
    Ok(())
}

pub(super) fn document_ready(id: Identity) -> Result<bool, WireError> {
    let Some(schedule) = ready(&mut runtime().registry.lock().expect("registry"), id)? else {
        return Ok(false);
    };
    if schedule {
        schedule_drain(id)?;
    }
    Ok(true)
}

fn log_failure(id: Identity, error: WireError) {
    if error.code != "gone" {
        log::log("push.failed", json!({"wcId":id.wc,"error":error.message}));
    }
}

pub(super) fn detached(id: Identity, channel: &str, args: &[Value]) {
    if let Err(error) = enqueue(id, channel, args, None) {
        log_failure(id, error);
    }
}

/// The core receiver validated and saved this snapshot before forwarding it.
pub(super) fn disk_full_state(data: &Value) {
    to_every_document(DISK_FULL, std::slice::from_ref(data), None);
}

/// `channel` and its one argument of the core's `pages.broadcast {channel, data}`, for a channel it may send.
fn core_broadcast_args(data: &Value) -> Option<(&'static str, [Value; 1])> {
    let channel = data["channel"].as_str()?;
    let channel = CORE_BROADCASTS.iter().find(|known| **known == channel)?;
    Some((channel, [data.get("data").cloned().unwrap_or(Value::Null)]))
}

/// The core's `pages.broadcast` (`core_ipc`): into every live app document's outbox, as main's `broadcast` sent it.
pub(super) fn core_broadcast(data: &Value) {
    let Some((channel, args)) = core_broadcast_args(data) else {
        log::log(
            "core.broadcast.invalid",
            json!({"channel": data["channel"]}),
        );
        return;
    };
    to_every_document(channel, &args, data["except"].as_u64());
}

fn to_every_document(channel: &str, args: &[Value], except: Option<u64>) {
    let ids: Vec<_> = runtime()
        .registry
        .lock()
        .expect("registry")
        .app_documents()
        .filter(|id| Some(id.wc) != except)
        .collect();
    for id in ids {
        detached(id, channel, args);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneshot::error::TryRecvError;

    fn document() -> (Registry, Identity) {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        let id = registry
            .navigate(1, "app://momo/index.html".into())
            .unwrap();
        (registry, id)
    }

    fn frame(script: &str) -> (u64, Value) {
        let args = script
            .strip_prefix("window.__ompTauriPush(")
            .unwrap()
            .strip_suffix(");")
            .unwrap();
        serde_json::from_str(&format!("[{args}]")).unwrap()
    }

    fn delivered(push: Push) -> (u64, Value) {
        let mut sent = None;
        push.submit(|script| {
            sent = Some(frame(&script));
            Ok(())
        })
        .unwrap();
        sent.unwrap()
    }

    #[test]
    fn node_and_native_pushes_keep_admission_order_across_ready_and_before_invoke_reply() {
        let (mut registry, id) = document();
        let node = Push::new(id, "node", &[json!(1)], None);
        assert!(!admit(&mut registry, id, node).unwrap());
        assert_eq!(ready(&mut registry, id).unwrap(), Some(true));
        let (ack, mut receipt) = oneshot::channel();
        let native = Push::new(id, "native", &[json!(2)], Some(ack));
        assert!(!admit(&mut registry, id, native).unwrap());
        let args = [json!({"files":["settings.json"]})];
        assert!(!admit(&mut registry, id, Push::new(id, DISK_FULL, &args, None)).unwrap());
        assert!(ready(&mut registry, id).unwrap().is_none());
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(
            delivered(next(&mut registry, id).unwrap()),
            (1, json!({"channel":"node","args":[1]}))
        );

        // The disk-full producer's UI turn may run before the native producer's turn.
        next(&mut registry, id)
            .unwrap()
            .submit(|script| {
                assert_eq!(frame(&script), (1, json!({"channel":"native","args":[2]})));
                assert_eq!(receipt.try_recv(), Err(TryRecvError::Empty));
                Ok(())
            })
            .unwrap();
        assert_eq!(receipt.try_recv(), Ok(Ok(())));
        assert_eq!(
            delivered(next(&mut registry, id).unwrap()),
            (
                1,
                json!({"channel":"disk-full:state","args":[{"files":["settings.json"]}]})
            )
        );
        assert!(next(&mut registry, id).is_none());
    }

    #[test]
    fn stale_ui_turn_and_captured_sender_cannot_reach_the_next_document() {
        let (mut registry, id) = document();
        ready(&mut registry, id).unwrap();
        let (ack, mut receipt) = oneshot::channel();
        admit(&mut registry, id, Push::new(id, "old", &[], Some(ack))).unwrap();
        let (new, _) = registry.process_gone(id.wc).unwrap();
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Closed));
        assert!(admit(&mut registry, id, Push::new(id, "late", &[], None)).is_err());
        assert!(!admit(&mut registry, new, Push::new(new, "new", &[], None)).unwrap());
        assert!(next(&mut registry, id).is_none());
        assert!(ready(&mut registry, id).is_err());
        assert_eq!(ready(&mut registry, new).unwrap(), Some(true));
        let sent = std::mem::take(&mut registry.outbox(new).unwrap().pending);
        assert_eq!(
            sent.into_iter().map(delivered).collect::<Vec<_>>(),
            [(new.generation, json!({"channel":"new","args":[]}))]
        );
    }

    #[test]
    fn preview_and_closing_pages_are_neither_broadcast_nor_direct_targets() {
        let (mut registry, id) = document();
        registry.create_view(1, 2).unwrap();
        registry.create_offscreen(2, 3).unwrap();
        registry.create(3, 4).unwrap();
        let (ack, mut receipt) = oneshot::channel();
        admit(&mut registry, id, Push::new(id, "pending", &[], Some(ack))).unwrap();
        registry.begin_close(id.wc);
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(
            registry.app_documents().collect::<Vec<_>>(),
            [registry.app_document(4).unwrap()]
        );
        for wc in [1, 2, 3] {
            let target = registry.page(wc).unwrap().identity;
            assert!(registry.app_document(wc).is_none());
            assert!(
                admit(
                    &mut registry,
                    target,
                    Push::new(target, "denied", &[], None)
                )
                .is_err()
            );
            assert!(ready(&mut registry, target).is_err());
            assert!(next(&mut registry, target).is_none());
        }
    }

    #[test]
    fn pre_ready_overflow_cancels_displaced_receipts_and_resets_before_the_retained_suffix() {
        let (mut registry, id) = document();
        let (ack, mut receipt) = oneshot::channel();
        admit(&mut registry, id, Push::new(id, "first", &[], Some(ack))).unwrap();
        for _ in 1..coalesce::PENDING_LIMIT {
            admit(&mut registry, id, Push::new(id, "old", &[], None)).unwrap();
        }
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Empty));
        for channel in ["after loss", "last"] {
            admit(&mut registry, id, Push::new(id, channel, &[], None)).unwrap();
        }
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(ready(&mut registry, id).unwrap(), Some(true));
        let sent = std::mem::take(&mut registry.outbox(id).unwrap().pending);
        assert_eq!(
            sent.into_iter().map(delivered).collect::<Vec<_>>(),
            [
                (1, json!({"stream":"reset"})),
                (1, json!({"channel":"after loss","args":[]})),
                (1, json!({"channel":"last","args":[]})),
            ]
        );
    }

    #[test]
    fn failed_webview_submission_does_not_acknowledge_a_successful_push() {
        let (_, id) = document();
        let (ack, mut receipt) = oneshot::channel();
        let push = Push::new(id, "native", &[], Some(ack));
        let failure = failed("webview ended");
        assert_eq!(push.submit(|_| Err(failure.clone())), Err(failure.clone()));
        assert_eq!(receipt.try_recv(), Ok(Err(failure)));
    }

    #[test]
    fn arriving_while_the_last_batch_executes_does_not_post_another_ui_turn() {
        let (mut registry, id) = document();
        ready(&mut registry, id).unwrap();
        assert!(admit(&mut registry, id, Push::new(id, "first", &[], None)).unwrap());
        let (first, _) = take_drain_batch(&mut registry, id).unwrap();
        assert!(!admit(&mut registry, id, Push::new(id, "later", &[], None)).unwrap());
        assert!(take_drain_batch(&mut registry, id).is_none());
        assert!(registry.outbox(id).unwrap().finish(first));
        let (second, _) = take_drain_batch(&mut registry, id).unwrap();
        assert!(!registry.outbox(id).unwrap().finish(first));
        assert!(!registry.outbox(id).unwrap().finish(second));
    }

    #[test]
    fn reload_keeps_the_backlog_in_the_document_until_each_turn() {
        let (mut registry, id) = document();
        for n in 0..coalesce::PENDING_LIMIT {
            assert!(!admit(&mut registry, id, Push::new(id, "ch", &[json!(n)], None)).unwrap());
        }
        ready(&mut registry, id).unwrap();
        assert_eq!(
            registry.outbox(id).unwrap().pending.len(),
            coalesce::PENDING_LIMIT
        );
        let mut remaining = coalesce::PENDING_LIMIT;
        while remaining > 0 {
            let (sequence, batch) = take_drain_batch(&mut registry, id).unwrap();
            assert_eq!(batch.count, coalesce::MAX_COALESCE_ITEMS);
            remaining -= batch.count;
            assert!(take_drain_batch(&mut registry, id).is_none());
            assert_eq!(
                registry.outbox(id).unwrap().finish(sequence),
                remaining != 0
            );
        }
    }

    #[test]
    fn missing_callback_needs_a_successful_later_probe_and_late_callbacks_are_inert() {
        let (mut registry, id) = document();
        ready(&mut registry, id).unwrap();
        assert!(admit(&mut registry, id, Push::new(id, "a", &[], None)).unwrap());
        let start = Instant::now();
        let (first, _) = registry.outbox(id).unwrap().begin(start).unwrap();
        assert!(!admit(&mut registry, id, Push::new(id, "b", &[], None)).unwrap());
        let queue = registry.outbox(id).unwrap();
        queue.probe_started(1, start);
        assert_eq!(queue.recovery_sequence(1), None);
        queue.probe_started(2, start + COMPLETION_TIMEOUT);
        assert!(queue.begin(start + 2 * COMPLETION_TIMEOUT).is_none());
        assert_eq!(queue.recovery_sequence(1), None);
        assert_eq!(queue.recovery_sequence(2), Some(first));
        assert!(queue.finish(first));
        let (second, _) = queue.begin(start + 2 * COMPLETION_TIMEOUT).unwrap();
        assert_eq!(queue.recovery_sequence(2), None);
        assert!(!queue.finish(first));
        assert!(matches!(queue.drain, Drain::Executing { .. }));
        registry
            .navigate(id.wc, "app://momo/index.html".into())
            .unwrap();
        assert!(registry.outbox(id).is_none_or(|q| !q.finish(second)));
    }

    #[test]
    fn a_hung_push_leaves_the_renderer_watch_free_to_detect_loss_and_reload() {
        use crate::page_watch::Step;

        let (mut registry, id) = document();
        registry.page_mut(id.wc).unwrap().loading = false;
        ready(&mut registry, id).unwrap();
        assert!(admit(&mut registry, id, Push::new(id, "held", &[], None)).unwrap());
        let (held, _) = take_drain_batch(&mut registry, id).unwrap();
        let (submitted, mut receipt) = oneshot::channel();
        assert!(
            !admit(
                &mut registry,
                id,
                Push::new(id, "queued", &[], Some(submitted))
            )
            .unwrap()
        );

        let steps: Vec<_> = (0..60)
            .filter_map(|_| {
                registry.watch_turn(
                    id.wc,
                    Duration::from_secs(1),
                    crate::page_watch::Activity::Settled,
                )
            })
            .collect();
        assert_eq!(steps, [(id, Step::Probe(1)), (id, Step::Unresponsive)]);
        assert!(take_drain_batch(&mut registry, id).is_none());
        registry.process_gone(id.wc).unwrap();
        assert_eq!(receipt.try_recv(), Err(TryRecvError::Closed));

        let new = registry
            .navigate(id.wc, "app://momo/index.html".into())
            .unwrap();
        assert!(!admit(&mut registry, new, Push::new(new, "restored", &[], None)).unwrap());
        assert_eq!(ready(&mut registry, new).unwrap(), Some(true));
        let (restored, _) = take_drain_batch(&mut registry, new).unwrap();
        assert_eq!(held, restored);
        assert!(registry.outbox(id).is_none());
        assert!(!admit(&mut registry, new, Push::new(new, "later", &[], None)).unwrap());
        assert!(registry.outbox(new).unwrap().finish(restored));
    }

    #[test]
    fn post_ready_burst_schedules_one_drain_until_emptied() {
        let (mut registry, id) = document();
        ready(&mut registry, id).unwrap();

        let (ack1, mut r1) = oneshot::channel();
        let (ack2, mut r2) = oneshot::channel();
        assert!(
            admit(
                &mut registry,
                id,
                Push::new(id, "a", &[json!(1)], Some(ack1))
            )
            .unwrap()
        );
        assert!(
            !admit(
                &mut registry,
                id,
                Push::new(id, "b", &[json!(2)], Some(ack2))
            )
            .unwrap()
        );
        assert!(!admit(&mut registry, id, Push::new(id, "c", &[json!(3)], None)).unwrap());

        let (sequence, batch) = take_drain_batch(&mut registry, id).expect("coalesced batch");
        assert_eq!(batch.count, 3);
        let mut evaluated = String::new();
        batch
            .submit(|script| {
                evaluated = script;
                Ok(())
            })
            .unwrap();
        assert!(evaluated.contains("\"channel\":\"a\""));
        assert!(evaluated.contains("\"channel\":\"b\""));
        assert!(evaluated.contains("\"channel\":\"c\""));
        assert_eq!(r1.try_recv(), Ok(Ok(())));
        assert_eq!(r2.try_recv(), Ok(Ok(())));

        // The next push schedules a fresh turn only after completion.
        assert!(!registry.outbox(id).unwrap().finish(sequence));
        assert!(admit(&mut registry, id, Push::new(id, "d", &[json!(4)], None)).unwrap());
    }

    fn assert_broadcast_reaches_page(channel: &str, update: Value) {
        let (_, id) = document();
        let event = json!({"channel":channel,"data":update});
        let (routed, args) = core_broadcast_args(&event).expect("desktop broadcast");
        assert_eq!(
            delivered(Push::new(id, routed, &args, None)),
            (id.generation, json!({"channel":channel,"args":[update]}))
        );
    }

    #[test]
    fn session_changes_reach_the_page_with_their_local_or_paired_scope() {
        for change in [
            json!({}),
            json!({"list":{"base":"a.1","version":"a.2","set":[
                {"path":"local.jsonl","title":"Alpha"}
            ],"remove":[]}}),
            json!({"device":"host"}),
            json!({"device":"host","list":{"base":"b.2","version":"b.3","set":[
                {"path":"child.jsonl","openedBySession":"parent.jsonl","title":"Redesign the header"},
                {"path":"independent.jsonl","title":"Redesign the header"}
            ],"remove":[]}}),
        ] {
            assert_broadcast_reaches_page("sessions:changed", change);
        }
    }

    #[test]
    fn paired_routine_activation_reaches_the_page_with_its_host() {
        let update = json!({"device":"studio","state":{
            "paused":false,"runs":[],"nextRuns":{},
            "schedules":[{"id":"dependency-check","enabled":true}]
        }});
        assert_broadcast_reaches_page("host-schedules:state", update);
    }

    #[test]
    fn core_broadcasts_pass_only_their_channels_with_one_argument() {
        let devices = json!([{"id": "phone"}]);
        assert_eq!(
            core_broadcast_args(&json!({"channel": "mobile-web:devices-changed", "data": devices})),
            Some(("mobile-web:devices-changed", [devices]))
        );
        let state = json!({"recipes": [], "instances": []});
        let (channel, args) =
            core_broadcast_args(&json!({"channel": "vms:changed", "data": state})).unwrap();
        assert_eq!((channel, args), ("vms:changed", [state]));
        assert_eq!(
            core_broadcast_args(&json!({"channel": "vms:changed"}))
                .unwrap()
                .1,
            [Value::Null]
        );
        for channel in [
            "ssh-tools:state",
            "ssh-tools:prompt",
            "mobile-web:state",
            "mobile-web:device-connected",
            "mobile-web:pairing-request",
            "remote:state",
            "remote:tailnet",
            "accounts:changed",
            "remote:accounts-changed",
            "orchestration:changed",
            "github-auth:state",
            "profiles:changed",
            "prefs:changed",
            "fs:changed",
            "host-omp-update:state",
            "bridge-health:changed",
            "sessions:summaries-changed",
            "sessions:remote-opened-changed",
            "sessions:held-changed",
            "sessions:links-changed",
            "sidebar-projects:state",
            "schedules:state",
            "ai-memory:state",
            "disk-care:state",
            "keep-awake:state",
            "setup:state",
            "omp-update:state",
            "cli-update:state",
            "cli-tools:state",
            "extension-update:state",
            "updater:status",
        ] {
            assert_eq!(
                core_broadcast_args(&json!({"channel": channel, "data": {"x": 1}})),
                Some((channel, [json!({"x": 1})]))
            );
        }
        for refused in [
            // Log batches use the numbered page.push stream only for following windows.
            json!({"channel": "log:line", "data": {}}),
            json!({"channel": "sessions:list", "data": {}}),
            json!({"channel": "schedules:command", "data": {}}),
            json!({"channel": "sidebar-projects:command", "data": {}}),
            json!({"channel": "mobile-web:pairing-respond", "data": {}}),
            json!({"channel": "disk-full:state", "data": {}}),
            json!({"channel": 3, "data": {}}),
            json!({"data": {}}),
        ] {
            assert!(core_broadcast_args(&refused).is_none());
        }
    }
}
