//! The work board's list for the sessions a tab opened: when it is rebuilt, what main is told of it, and the live read
//! of a running child (`#pushReview`, `#sendReview`, `#sendChildren`, `review`, `familyEdits`, `liveReview`).
//!
//! One read of an opener's list runs at a time, whoever asks (#786: a child's activity, every `momo_*` tool's run, the
//! 10 s timer and the board each started their own, and their gits piled up). A push while one reads makes one more
//! read after it, however many came; a push while one waits to settle joins it; the board's own ask gets the answer
//! of the read under way. A list equal to the one last sent is not sent again, and main applies an opener's lists one
//! at a time, in the order the core took them as sent (`Lane`), so it never ends on an older one.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use super::{Runtime, is_outside, no_review};
use crate::agentctl::service::desktop::is_closed;
use crate::agentctl::service::fail::{Fail, R};
use crate::agentctl::service::js::slice16;
use crate::agentctl::service::util::{Flight, FlightGuard};
use crate::ports::PortError;

/// How many running or waiting children the opener's prompt suggestions hear of (`MAX_NEXT_PROMPT_CHILDREN`).
const MAX_NEXT_PROMPT_CHILDREN: usize = 20;
/// A child's title is cut to this for them.
const NEXT_PROMPT_TITLE_CHARS: usize = 200;

/// The children of `items` still running or waiting, for the opener's prompt suggestions (bridge next-prompt): those run
/// in their own tabs, so the opener's omp lists none of them as running work, and a suggestion once told the user to
/// approve work a child was already doing.
fn children_of(items: &[Value]) -> Value {
    items
        .iter()
        .filter(|item| {
            item.get("state").and_then(Value::as_str) == Some("running")
                || item.get("waiting").and_then(Value::as_bool) == Some(true)
        })
        .take(MAX_NEXT_PROMPT_CHILDREN)
        .map(|item| {
            let title = slice16(
                item.get("title").and_then(Value::as_str).unwrap_or(""),
                0,
                NEXT_PROMPT_TITLE_CHARS,
            );
            if item.get("waiting").and_then(Value::as_bool) == Some(true) {
                json!({ "title": title, "waiting": true })
            } else {
                json!({ "title": title })
            }
        })
        .collect()
}

/// One read of an opener's list: its answer, which everyone who asked meanwhile waits for.
type Read = Flight<R<Arc<Value>>>;

/// The read of each opener's list under way (`Rt::sweep_reviews`).
#[derive(Default)]
pub(super) struct Reads(HashMap<String, Read>);

impl Reads {
    pub(super) fn contains(&self, tab: &str) -> bool {
        self.0.contains_key(tab)
    }
}

/// An opener's read slot, held by its read. However the read ends it frees the slot: with its answer (`finish`), or
/// dropped by a panic or with its task (a runtime that ended, before or after the task first ran). A slot left taken
/// would stop that opener's list for good: every later read would join the one that never ends, and every push and
/// timer tick would wait for it. Only its own read removes a slot, so the one in `Reads` is this one until it is freed.
struct Slot {
    runtime: Arc<Runtime>,
    tab: String,
    read: Read,
    /// Whoever waits on the read hears it never ended when it is dropped unsettled.
    _unanswered: FlightGuard<R<Arc<Value>>>,
    freed: bool,
}

impl Slot {
    /// The read is over: waiters get `review`, the slot is freed, and a push that came while it read makes one more.
    fn finish(mut self, review: R<Arc<Value>>) {
        self.read.settle(review);
        if self.free() {
            self.runtime.settle_review(&self.tab);
        }
    }

    /// Frees the slot (once); whether a push came while it was taken.
    fn free(&mut self) -> bool {
        if std::mem::replace(&mut self.freed, true) {
            return false;
        }
        let mut rt = self.runtime.rt();
        rt.sweep_reviews.0.remove(&self.tab);
        rt.review_again.remove(&self.tab)
    }
}

impl Drop for Slot {
    /// A read that never finished (`_unanswered` tells its waiters after this). The push it owed one more read is
    /// dropped with it: no task starts from here, where the runtime may be ending, and the 10 s timer reads this opener
    /// again now that nothing holds it.
    fn drop(&mut self) {
        self.free();
    }
}

/// What main is told of an opener's list.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tell {
    /// The board's rows, for every window showing the opener (`reviewSent`).
    Review,
    /// The children still running or waiting, for the opener's prompt suggestions (`nextPromptChildren`).
    Children,
}

impl Tell {
    fn method(self) -> &'static str {
        match self {
            Tell::Review => "reviewSent",
            Tell::Children => "nextPromptChildren",
        }
    }

    /// The core no longer counts `told` (with none, whatever it holds) as sent to `tab`: the next list goes out
    /// whatever it holds.
    fn forget(self, rt: &mut super::Rt, tab: &str, told: Option<&Arc<Value>>) {
        match self {
            Tell::Review => {
                if told.is_none_or(|told| {
                    rt.review_sent
                        .get(tab)
                        .is_some_and(|sent| Arc::ptr_eq(sent, told))
                }) {
                    rt.review_sent.remove(tab);
                }
            }
            Tell::Children => {
                // No entry counts as no children told; an empty one matches no list.
                if let Some(sent) = rt.children_sent.get_mut(tab)
                    && told.is_none_or(|told| *sent == told.to_string())
                {
                    sent.clear();
                }
            }
        }
    }
}

/// A tell's args, `{tabId, review}` or `{tabId, children}`, written from the list itself.
struct Args<'a> {
    tell: Tell,
    tab: &'a str,
    told: &'a Value,
}

impl Serialize for Args<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let field = match self.tell {
            Tell::Review => "review",
            Tell::Children => "children",
        };
        let mut args = serializer.serialize_map(Some(2))?;
        args.serialize_entry("tabId", self.tab)?;
        args.serialize_entry(field, self.told)?;
        args.end()
    }
}

/// Per opener and kind of tell, the newest list owed after the one on its way to main (`None`: none yet); an opener
/// with nothing on its way has no lane. Main applies an opener's lists one at a time, in the order the core took them
/// as sent: on the desktop its callbacks run in this process, and two tells started side by side could end in either
/// order, leaving main on the older list while the core held the newer one as sent and never sent it again.
#[derive(Default)]
pub(super) struct Outbox(HashMap<(Tell, String), Option<Arc<Value>>>);

/// The task telling main an opener's lists of one kind, holding its lane. However it ends it frees the lane: with
/// nothing owed after what it told (`next`), or dropped by a panic or with its runtime; then what it was telling may
/// not have reached main, so the core forgets it as sent and the next read sends it again. A lane left taken would
/// keep every later list of that kind from main.
struct Lane {
    runtime: Arc<Runtime>,
    key: (Tell, String),
    freed: bool,
}

impl Lane {
    /// Takes `tell`'s lane of `tab` for `told` (under the lock that took it as sent), or owes `told` after the list on
    /// its way, in place of one owed before: once that one is applied only the newest list matters.
    fn claim(
        runtime: &Arc<Runtime>,
        rt: &mut super::Rt,
        tell: Tell,
        tab: &str,
        told: Arc<Value>,
    ) -> Option<(Lane, Arc<Value>)> {
        match rt.outbox.0.entry((tell, tab.to_owned())) {
            Entry::Occupied(mut owed) => {
                owed.insert(Some(told));
                None
            }
            Entry::Vacant(lane) => {
                let key = lane.key().clone();
                lane.insert(None);
                let lane = Lane {
                    runtime: runtime.clone(),
                    key,
                    freed: false,
                };
                Some((lane, told))
            }
        }
    }

    /// Tells main `told`, then the newest list that came meanwhile, each once main is done with the one before.
    async fn run(mut self, mut told: Arc<Value>) {
        loop {
            let (tell, tab) = (self.key.0, self.key.1.as_str());
            let args = Args {
                tell,
                tab,
                told: &told,
            };
            let sent = self
                .runtime
                .host()
                .port()
                .deliver(tell.method(), &args)
                .await;
            match self.next(sent, &told) {
                Some(newer) => told = newer,
                None => return,
            }
        }
    }

    /// The list owed after `told`. With none the lane is freed, under the lock a new list takes it with, and `told`,
    /// had main not taken it, is no longer counted as sent.
    fn next(&mut self, sent: Result<(), PortError>, told: &Arc<Value>) -> Option<Arc<Value>> {
        let (tell, tab) = (self.key.0, self.key.1.as_str());
        let mut rt = self.runtime.rt();
        let next = rt.outbox.0.get_mut(&self.key).and_then(Option::take);
        if let Err(error) = sent {
            if next.is_none() {
                tell.forget(&mut rt, tab, Some(told));
            }
            if !is_closed(&error) {
                eprintln!("agent control: {}: {}", tell.method(), error.message);
            }
        }
        if next.is_none() {
            rt.outbox.0.remove(&self.key);
            self.freed = true;
        }
        next
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        if self.freed {
            return;
        }
        let mut rt = self.runtime.rt();
        rt.outbox.0.remove(&self.key);
        self.key.0.forget(&mut rt, &self.key.1, None);
    }
}

impl Runtime {
    /// The parent's review list changed (a child started, finished or closed): push it after a short settle.
    pub fn push_review(self: &Arc<Self>, tab: &str) {
        if is_outside(tab) {
            return;
        }
        // A full review can wait on git or a sleeping worker. Retire an old
        // warning immediately, including for viewers without the child's tab.
        let last = self.rt().review_sent.get(tab).cloned();
        if let Some(last) = last
            && last["items"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["waiting"] == true))
        {
            let mut updated = (*last).clone();
            self.control.refresh_review_waits(tab, &mut updated);
            self.publish_review(tab, Arc::new(updated), Some(&last));
        }
        self.settle_review(tab);
    }

    /// Reads `tab`'s list once a burst of pushes settled (`review_settle_ms`). A push while the settle waits joins it,
    /// so a run of tool calls or child steps is one read, never one put off for good; a push while a read runs (which
    /// may have read before what the push says changed) makes one read after it.
    fn settle_review(self: &Arc<Self>, tab: &str) {
        let mut rt = self.rt();
        if rt.sweep_reviews.contains(tab) {
            rt.review_again.insert(tab.to_owned());
            return;
        }
        if rt.review_timers.contains_key(tab) {
            return;
        }
        let (me, id) = (self.clone(), tab.to_owned());
        let settle = Duration::from_millis(self.config.review_settle_ms);
        let timer = tokio::spawn(async move {
            tokio::time::sleep(settle).await;
            me.rt().review_timers.remove(&id);
            me.read_review(&id);
        });
        rt.review_timers.insert(tab.to_owned(), timer);
    }

    /// The read of `tab`'s list: the one under way, else one started now. A read covers whatever was pushed before it
    /// started, so a settle still waiting is called off. Its list is taken as sent (when it differs from the last one)
    /// before the next read can start, so lists reach main in the order they were read.
    fn read_review(self: &Arc<Self>, tab: &str) -> Read {
        let slot = match self.claim_review(tab) {
            Ok(slot) => slot,
            Err(under_way) => return under_way,
        };
        let read = slot.read.clone();
        tokio::spawn(async move {
            let review = slot.runtime.control.review(&slot.tab).await.map(Arc::new);
            if let Ok(review) = &review {
                slot.runtime.publish_review(&slot.tab, review.clone(), None);
            }
            slot.finish(review);
        });
        read
    }

    /// Takes `tab`'s read slot for a read starting now (calling off a settle still waiting), or the read under way.
    fn claim_review(self: &Arc<Self>, tab: &str) -> Result<Slot, Read> {
        let mut rt = self.rt();
        if let Some(read) = rt.sweep_reviews.0.get(tab) {
            return Err(read.clone());
        }
        if let Some(pending) = rt.review_timers.remove(tab) {
            pending.abort();
        }
        let read = Read::new();
        rt.sweep_reviews.0.insert(tab.to_owned(), read.clone());
        Ok(Slot {
            runtime: self.clone(),
            tab: tab.to_owned(),
            _unanswered: read.guard(),
            read,
            freed: false,
        })
    }

    /// Reads `tab`'s list now unless a read or a settle is under way (the 10 s timer): one of those reads it anyway.
    pub(super) fn sweep_review(self: &Arc<Self>, tab: &str) {
        if is_outside(tab) {
            return;
        }
        {
            let rt = self.rt();
            if rt.sweep_reviews.contains(tab) || rt.review_timers.contains_key(tab) {
                return;
            }
        }
        self.read_review(tab);
    }

    /// To every window showing the opener: its owner and a phone viewing it (main does the sending). A viewer's tab
    /// list never holds the children (they are tabs of the window that opened them), so these rows are all it knows
    /// of them: without them its work strip said nothing while the children worked.
    pub fn send_review(self: &Arc<Self>, tab: &str, review: Value) {
        self.publish_review(tab, Arc::new(review), None);
    }

    /// Takes `review` as `tab`'s list sent, with the children it names, and hands both to main after the ones on their
    /// way (`Lane`): main applies them in the order this lock took them.
    fn publish_review(
        self: &Arc<Self>,
        tab: &str,
        review: Arc<Value>,
        based_on: Option<&Arc<Value>>,
    ) {
        // No board shows an outside caller's sessions: it lists them with momo_sessions.
        if is_outside(tab) {
            return;
        }
        let items = review
            .get("items")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let lanes = {
            let mut rt = self.rt();
            // A partial update must never replace a newer full review.
            if let Some(last) = based_on
                && (last == &review
                    || !rt
                        .review_sent
                        .get(tab)
                        .is_some_and(|sent| Arc::ptr_eq(sent, last)))
            {
                return;
            }
            for item in items {
                if let Some(child) = item.get("tabId").and_then(Value::as_str)
                    && rt.listed_in.get(child).map(String::as_str) != Some(tab)
                {
                    rt.listed_in.insert(child.to_owned(), tab.to_owned());
                }
            }
            // Every window showing the opener already shows this list, and its omp knows the children it names unless
            // telling it failed (`Tell::forget`).
            let shown = rt.review_sent.get(tab).is_some_and(|sent| *sent == review);
            if shown && !rt.children_sent.get(tab).is_some_and(String::is_empty) {
                return;
            }
            let rows = if shown {
                None
            } else {
                rt.review_sent.insert(tab.to_owned(), review.clone());
                Lane::claim(self, &mut rt, Tell::Review, tab, review.clone())
            };
            let children = children_of(items);
            let sent = children.to_string();
            let children = if rt.children_sent.get(tab).map_or("[]", String::as_str) == sent {
                None
            } else {
                rt.children_sent.insert(tab.to_owned(), sent);
                Lane::claim(self, &mut rt, Tell::Children, tab, Arc::new(children))
            };
            [rows, children]
        };
        // Started once the lock is released: a task dropped as it is spawned (a runtime that is ending) frees its lane.
        for (lane, told) in lanes.into_iter().flatten() {
            tokio::spawn(lane.run(told));
        }
    }

    /// The work board's opened-session rows (`review`): empty while the control tools are off. The answer of the read
    /// under way, else of one started now; a list it finds changed goes to every window showing the opener too.
    pub async fn review(self: &Arc<Self>, tab: &str) -> R<Value> {
        if !self.host().state().enabled {
            return Ok(no_review());
        }
        match self.read_review(tab).wait().await {
            Some(review) => review.map(|review| (*review).clone()),
            None => Err(Fail::other("the work board's list was not read")),
        }
    }

    /// What the sessions this one opened changed (the work board's "Changed" row).
    pub async fn family_edits(&self, tab: &str, since: Option<f64>) -> R<Value> {
        if !self.host().state().enabled {
            return Ok(json!({ "members": [] }));
        }
        self.control.family_edits(tab, since).await
    }

    /// A running child's step and cost move inside its turn, with no busy or idle edge to push them. A work board that
    /// shows the opener's children asks for them (`agent_control_review {live: true}`, only while it is mounted in a
    /// visible window); only the running children whose omp sent a step since are read, over the list last sent, and
    /// it is pushed only when they moved and no fuller list went out meanwhile. A child that did nothing costs
    /// nothing, on this computer or over a paired device's link.
    pub async fn live_review(self: &Arc<Self>, tab: &str) {
        let (sent, moved) = {
            let rt = self.rt();
            let Some(sent) = rt.review_sent.get(tab).cloned() else {
                return;
            };
            if rt.live_reviews.contains(tab)
                || rt.sweep_reviews.contains(tab)
                || rt.review_timers.contains_key(tab)
            {
                return;
            }
            let moved: Vec<String> = sent
                .get("items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|item| item.get("state").and_then(Value::as_str) == Some("running"))
                .filter_map(|item| item.get("tabId").and_then(Value::as_str))
                .filter(|child| rt.moved.contains(*child))
                .map(str::to_owned)
                .collect();
            (sent, moved)
        };
        if moved.is_empty() {
            return;
        }
        {
            let mut rt = self.rt();
            for child in &moved {
                rt.moved.remove(child);
            }
            rt.live_reviews.insert(tab.to_owned());
        }
        let answer = self
            .control
            .live_review(tab, (*sent).clone(), Some(moved))
            .await
            .ok()
            .flatten();
        self.rt().live_reviews.remove(tab);
        if let Some(review) = answer {
            self.publish_review(tab, Arc::new(review), Some(&sent));
        }
    }
}

#[cfg(test)]
mod tests {
    //! The work board's list of an opener is read by one read at a time, whatever asks for it (#786): a child's
    //! activity, a tool's run, the 10 s timer and the board itself. What comes while a read runs makes one read after
    //! it, and a list that did not change is not sent again.

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::super::{Runtime, RuntimeConfig, start};
    use crate::agentctl::journal::system_clock;
    use crate::agentctl::service::host::{Caps, HostState};
    use crate::agentctl::service::tuning::Tuning;
    use crate::agentctl::service::{AgentControl, Files};
    use crate::ports::Port;

    /// How long a push waits to settle here.
    const SETTLE_MS: u64 = 20;
    const ANSWER: &str = r#"{"type":"response","success":true,"data":{}}"#;

    /// Plays main: every ask and tell is kept; a `command` is answered at once, or kept unanswered while `held`.
    #[derive(Clone, Default)]
    struct Main {
        seen: Arc<Mutex<Vec<(String, Value)>>>,
        held: Arc<AtomicBool>,
        kept: Arc<Mutex<Vec<u64>>>,
    }

    impl Main {
        fn open(&self, id: u64, state: Value) -> (AgentControl, Arc<Runtime>) {
            let (writer, reader) = tokio::io::duplex(1 << 20);
            let (tx, _task) = crate::wire::spawn_writer(writer);
            let events = crate::server::test_events(&tx);
            // The writer holds the sender weakly through `Events`: keep it for the test's life.
            std::mem::forget(tx);
            let port = Port::<HostState>::open(&events, id, serde_json::from_value(state).unwrap())
                .unwrap();
            let (main, answers) = (self.clone(), port.clone());
            tokio::spawn(async move {
                let mut lines = BufReader::new(reader).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let event: Value = serde_json::from_str(&line).unwrap();
                    let data = &event["data"];
                    let method = data["method"].as_str().unwrap_or("").to_owned();
                    main.seen
                        .lock()
                        .unwrap()
                        .push((method.clone(), data["args"].clone()));
                    let Some(ask) = data["ask"].as_u64() else {
                        continue;
                    };
                    if method != "command" {
                        let refusal = format!("no {method}");
                        crate::ports::apply_answer(&answers, ask, Err((&refusal, None)));
                    } else if main.held.load(Ordering::SeqCst) {
                        main.kept.lock().unwrap().push(ask);
                    } else {
                        crate::ports::apply_answer(&answers, ask, Ok(ANSWER));
                    }
                }
            });
            let control = AgentControl::new(
                port,
                Caps::default(),
                &Files::default(),
                Tuning::default(),
                system_clock(),
            )
            .unwrap();
            let runtime = start(
                control.clone(),
                id,
                RuntimeConfig {
                    sweep_ms: 0,
                    // No auto-close pass runs while a test looks.
                    sweep_settle_ms: 600_000,
                    review_settle_ms: SETTLE_MS,
                    ..RuntimeConfig::default()
                },
            );
            (control, runtime)
        }

        /// Reads of the boss's list begun so far: each asks the child's state once.
        fn reads(&self) -> usize {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, args)| {
                    method == "command"
                        && args["tabId"] == "kid"
                        && args["command"]["type"] == "get_state"
                })
                .count()
        }

        fn sent(&self) -> Vec<Value> {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, _)| method == "reviewSent")
                .map(|(_, args)| args.clone())
                .collect()
        }

        /// Answers every command kept, and every later one at once.
        fn release(&self, control: &AgentControl) {
            self.held.store(false, Ordering::SeqCst);
            for ask in self.kept.lock().unwrap().drain(..) {
                crate::ports::apply_answer(control.host.port(), ask, Ok(ANSWER));
            }
        }
    }

    fn tab(id: &str) -> Value {
        json!({ "tabId": id, "title": id, "cwd": "/w", "status": "ready", "backend": { "kind": "omp" }, "busy": false,
                "asks": [], "hidden": false, "sessionPath": format!("/s/{id}.jsonl") })
    }

    /// A boss with one child it opened, resting.
    fn family(kid_title: &str) -> Value {
        let mut kid = tab("kid");
        kid["autoClosable"] = json!(true);
        kid["title"] = json!(kid_title);
        kid["lastRun"] = json!({ "id": 1, "stopReason": "stop" });
        json!({ "enabled": true, "tabs": [tab("boss"), kid], "windowOf": { "boss": "w", "kid": "w" },
                "parents": { "kid": { "callerTabId": "boss" } } })
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..400 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {what}");
    }

    /// Long enough for any settle, read and send to have happened.
    async fn quiet() {
        tokio::time::sleep(Duration::from_millis(SETTLE_MS * 8)).await;
    }

    #[tokio::test]
    async fn one_read_of_an_opener_s_list_at_a_time_and_one_more_for_whatever_came_meanwhile() {
        let main = Main::default();
        let (control, runtime) = main.open(7_460, family("Kid"));
        main.held.store(true, Ordering::SeqCst);
        runtime.push_review("boss");
        until("the first read began", || main.reads() == 1).await;

        // While it reads: the child moves again and again, tools run, the timer ticks and the board asks.
        for _ in 0..10 {
            runtime.push_review("boss");
        }
        runtime.sweep_all();
        let board = tokio::spawn({
            let runtime = runtime.clone();
            async move { runtime.review("boss").await }
        });
        quiet().await;
        assert_eq!(main.reads(), 1, "nothing read beside the read under way");

        main.release(&control);
        until("one more read", || main.reads() == 2).await;
        quiet().await;
        assert_eq!(
            main.reads(),
            2,
            "everything that came meanwhile made one read"
        );
        let board = board.await.unwrap().ok().unwrap();
        assert_eq!(
            board["items"][0]["tabId"], "kid",
            "the board got the read it joined"
        );
        control.host.port().close();
    }

    /// A read whose task is dropped before it ends (its runtime ended under it, as a panic would unwind it) leaves the
    /// opener free: whoever waited on it hears it never ended, and the next push reads and sends the list.
    #[tokio::test]
    async fn a_read_whose_task_was_dropped_frees_its_opener() {
        let main = Main::default();
        let (control, runtime) = main.open(7_462, family("Kid"));
        main.held.store(true, Ordering::SeqCst);
        // The read runs on a runtime of its own, which ends while main has not answered: its task is dropped mid-read.
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let side = std::thread::spawn({
            let runtime = runtime.clone();
            move || {
                let side = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let read = side.block_on(async move {
                    let read = runtime.read_review("boss");
                    let _ = stopped.await;
                    read
                });
                drop(side);
                read
            }
        });
        until("the read began", || main.reads() == 1).await;
        // A push while it reads asks for one more read after it.
        runtime.push_review("boss");
        stop.send(()).unwrap();
        let read = tokio::task::spawn_blocking(move || side.join().unwrap())
            .await
            .unwrap();
        assert!(
            read.wait().await.is_none(),
            "its waiters heard it never ended"
        );
        assert!(
            !runtime.rt().sweep_reviews.contains("boss"),
            "the opener is free"
        );
        assert!(!runtime.rt().review_again.contains("boss"));

        main.release(&control);
        runtime.push_review("boss");
        until("the next read", || main.reads() == 2).await;
        until("its list went out", || main.sent().len() == 1).await;
        control.host.port().close();
    }

    /// A read that panics frees the opener the same way.
    #[tokio::test]
    async fn a_read_that_panicked_frees_its_opener() {
        let main = Main::default();
        let (control, runtime) = main.open(7_463, family("Kid"));
        let slot = runtime.claim_review("boss").ok().unwrap();
        let read = slot.read.clone();
        runtime.push_review("boss");
        assert!(runtime.rt().review_again.contains("boss"));
        let broke = tokio::spawn(async move {
            let _slot = slot;
            panic!("a read broke");
        })
        .await;
        assert!(broke.unwrap_err().is_panic());
        assert!(
            read.wait().await.is_none(),
            "its waiters heard it never ended"
        );
        assert!(!runtime.rt().sweep_reviews.contains("boss"));
        assert!(!runtime.rt().review_again.contains("boss"));

        runtime.push_review("boss");
        until("the next read", || main.reads() == 1).await;
        until("its list went out", || main.sent().len() == 1).await;
        control.host.port().close();
    }

    /// What the slow main below applied, in order (method, args).
    static APPLIED: Mutex<Vec<(String, Value)>> = Mutex::new(Vec::new());
    /// The tell of list "A" reached the slow main and waits for `GATE`.
    static ENTERED: AtomicBool = AtomicBool::new(false);
    static GATE: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(0));

    /// Main's callbacks run in this process (the desktop): the board's list "A" takes until `GATE` opens to apply.
    fn slow_main(method: &str, args: Value) -> crate::agentctl::service::desktop::Response {
        let method = method.to_owned();
        Box::pin(async move {
            if method == "reviewSent" && args["review"]["items"][0]["title"] == "A" {
                ENTERED.store(true, Ordering::SeqCst);
                GATE.acquire().await.unwrap().forget();
            }
            APPLIED.lock().unwrap().push((method, args));
            Ok(Value::Null)
        })
    }

    /// The titles main applied of `method`, in order.
    fn applied(method: &str) -> Vec<String> {
        APPLIED
            .lock()
            .unwrap()
            .iter()
            .filter(|(told, _)| told == method)
            .map(|(_, args)| {
                let first = if method == "reviewSent" {
                    &args["review"]["items"][0]
                } else {
                    &args["children"][0]
                };
                first["title"].as_str().unwrap_or("").to_owned()
            })
            .collect()
    }

    fn running(title: &str) -> Value {
        json!({ "items": [{ "tabId": "kid", "title": title, "state": "running" }], "usage": {} })
    }

    /// The desktop's callbacks are not done in the order they were started (each tell ran in a task of its own). A
    /// list sent while an earlier one is still being applied waits for it, so main never ends on the older list while
    /// the core holds the newer one as sent (it would never send it again).
    #[tokio::test]
    async fn a_list_sent_while_an_older_one_is_still_applied_reaches_main_after_it() {
        let main = Main::default();
        let (control, runtime) = main.open(7_464, family("Kid"));
        control.host.port().test_attach(slow_main);
        runtime.send_review("boss", running("A"));
        until("main applies A", || ENTERED.load(Ordering::SeqCst)).await;
        runtime.send_review("boss", running("B"));
        quiet().await;
        assert_eq!(
            applied("reviewSent"),
            Vec::<String>::new(),
            "B never overtakes A"
        );

        GATE.add_permits(1);
        until("both lists were applied", || {
            applied("reviewSent").len() == 2
        })
        .await;
        quiet().await;
        assert_eq!(applied("reviewSent"), ["A", "B"]);
        assert_eq!(
            applied("nextPromptChildren").last().map(String::as_str),
            Some("B")
        );
        let rt = runtime.rt();
        assert_eq!(rt.review_sent["boss"]["items"][0]["title"], "B");
        assert_eq!(rt.children_sent["boss"], r#"[{"title":"B"}]"#);
        drop(rt);
        control.host.port().close();
    }

    /// The moody main below refuses every tell while set (its omp restarting, say).
    static REFUSING: AtomicBool = AtomicBool::new(true);
    static REFUSED: AtomicUsize = AtomicUsize::new(0);
    /// The tells it took, in order.
    static TOOK: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn moody_main(method: &str, _args: Value) -> crate::agentctl::service::desktop::Response {
        let method = method.to_owned();
        Box::pin(async move {
            if REFUSING.load(Ordering::SeqCst) {
                REFUSED.fetch_add(1, Ordering::SeqCst);
                return Err(crate::server::Fault::new("gone", "the opener restarted"));
            }
            TOOK.lock().unwrap().push(method);
            Ok(Value::Null)
        })
    }

    /// A list main did not take is not counted as sent: the next read that finds it sends it again, rows and children.
    #[tokio::test]
    async fn a_list_main_did_not_take_is_sent_again() {
        let main = Main::default();
        let (control, runtime) = main.open(7_465, family("Kid"));
        control.host.port().test_attach(moody_main);
        runtime.send_review("boss", running("X"));
        until("main refused both", || REFUSED.load(Ordering::SeqCst) == 2).await;
        until("both lanes ended", || runtime.rt().outbox.0.is_empty()).await;
        {
            let rt = runtime.rt();
            assert!(!rt.review_sent.contains_key("boss"));
            assert_eq!(rt.children_sent["boss"], "", "matches no list");
        }

        REFUSING.store(false, Ordering::SeqCst);
        runtime.send_review("boss", running("X"));
        until("main took both", || TOOK.lock().unwrap().len() == 2).await;
        {
            let rt = runtime.rt();
            assert_eq!(rt.review_sent["boss"]["items"][0]["title"], "X");
            assert_eq!(rt.children_sent["boss"], r#"[{"title":"X"}]"#);
        }

        // The children alone failed: the same rows send them again, not the rows.
        super::Tell::Children.forget(&mut runtime.rt(), "boss", None);
        runtime.send_review("boss", running("X"));
        until("main took the children again", || {
            TOOK.lock().unwrap().len() == 3
        })
        .await;
        quiet().await;
        assert_eq!(
            *TOOK.lock().unwrap(),
            ["reviewSent", "nextPromptChildren", "nextPromptChildren"]
                .map(str::to_owned)
                .to_vec()
        );
        control.host.port().close();
    }

    #[tokio::test]
    async fn sweep_shares_the_board_and_does_not_list_sessions_for_other_families() {
        let main = Main::default();
        let mut state = family("Kid");
        for n in 0..212 {
            let id = format!("other-{n}");
            let mut unrelated = tab(&id);
            unrelated["title"] = json!("");
            state["tabs"].as_array_mut().unwrap().push(unrelated);
            state["windowOf"][&id] = json!("w");
        }
        let (control, runtime) = main.open(7_469, state);
        let review = runtime
            .read_review("boss")
            .wait()
            .await
            .unwrap()
            .ok()
            .unwrap();
        assert!(Arc::ptr_eq(&review, &runtime.rt().review_sent["boss"]));
        assert_eq!(review["items"].as_array().unwrap().len(), 1);
        assert!(
            main.seen
                .lock()
                .unwrap()
                .iter()
                .all(|(method, _)| method != "stored")
        );
        control.host.port().close();
    }

    #[tokio::test]
    async fn a_list_that_did_not_change_is_not_sent_again_by_any_path() {
        let main = Main::default();
        let (control, runtime) = main.open(7_461, family("Kid"));
        runtime.push_review("boss");
        until("the list went out", || main.sent().len() == 1).await;
        quiet().await;

        // A child's activity, a tool's run, the timer and the board's own read find the same list: nothing is sent.
        runtime.push_review("boss");
        until("the push read", || main.reads() == 2).await;
        quiet().await;
        runtime.sweep_all();
        until("the timer read", || main.reads() == 3).await;
        quiet().await;
        let board = runtime.review("boss").await.ok().unwrap();
        assert_eq!(board["items"][0]["title"], "Kid");
        quiet().await;
        assert_eq!(main.sent().len(), 1, "{:?}", main.sent());

        // The child changed: the next read sends it.
        crate::ports::apply_state(control.host.port(), 2, &family("Kid renamed").to_string())
            .unwrap();
        runtime.push_review("boss");
        until("the changed list went out", || main.sent().len() == 2).await;
        assert_eq!(main.sent()[1]["review"]["items"][0]["title"], "Kid renamed");
        control.host.port().close();
    }
}
