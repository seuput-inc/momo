//! A paired viewer's streamed Preview page (Stage 2 B3-48, #436), ported from main's `web/preview-stream.ts`: the
//! offscreen page's paints become paced JPEG frames, the viewer's polls are the acknowledgements, its gestures reach
//! the page in order, and the JS dialogs the page opens wait here for the viewer's answer.
//!
//! Main still owns the logical tab (`src/main/preview/host.ts`): which page a viewer shows, where its frame sits in
//! the viewer's surface, and its zoom. It says so on the page's own queue with `wc.op` `streamOpen`, `streamConfigure`,
//! `streamVisible`, `streamRefresh` and `streamRelease` (in order with the page's other operations); the page's end
//! ends its stream. A pinch is told back to main as the page's `preview-stream-pinch` event, since the zoom is the
//! tab's.
//!
//! The viewer's side never reaches main's stream any more: the core names the page from main's tab table
//! (`pageTarget` `stream`) and asks `previewStream.poll`, `previewStream.input` and `previewStream.dialog` on the
//! shell's port (`core_ask`). The standalone e2e fixture asks the same methods over the host wire (`dispatch`).
//!
//! `poll {page, request: {ack, wait?}}` answers the next frame, held until the pacer (`pacer.rs`) lets one go — never
//! before the viewer acknowledged the last — or a dialog, or an empty answer after `wait` ms (at most 20 s). A paint
//! only marks the stream dirty and wakes a waiting poll; the JPEG is made from the paint the page still holds when the
//! pacer says send, so a page painting at 60 fps costs 12 encodes a second at most, and a still page none. A page
//! nobody polls for 15 s stops painting until the next poll. A dialog nobody answers is dismissed after 60 s; a page
//! opening more than 5 in 10 s has the rest dismissed unseen.

mod input;
mod live;
mod pacer;

pub(super) use live::Live;

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::WireError;

/// The longest a poll is held; a still page answers empty and the viewer asks again.
pub(super) const POLL_MAX_WAIT_MS: u64 = 20_000;
/// A page nobody polls for this long stops painting until the next poll (a phone asleep or gone).
const IDLE_PAUSE: Duration = Duration::from_secs(15);
/// An unanswered dialog is dismissed after this long: the page must not stay blocked on a phone that left.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(60);
/// A page that opens more dialogs than this in the window is flooding the phone: the rest are dismissed unseen.
const DIALOG_FLOOD_COUNT: usize = 5;
const DIALOG_FLOOD_WINDOW: Duration = Duration::from_secs(10);
/// The longest prompt answer a viewer may send, in UTF-16 code units.
const DIALOG_TEXT_MAX: usize = 2000;

pub(super) type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A paint encoded for the viewer: base64 JPEG and the size it came out at.
pub(super) struct Encoded {
    pub jpeg: String,
    pub width: u32,
    pub height: u32,
}

/// The slice of an offscreen Preview page the stream drives (`Live` for the shell's page, a fake in the tests).
pub(super) trait PageSurface: Send + Sync + 'static {
    fn set_frame_rate(&self, fps: u32);
    fn set_painting(&self, on: bool);
    /// A fresh paint of the whole page (nothing changed, but the viewer needs a frame); it also starts painting.
    fn invalidate(&self);
    /// The paint the page holds as a JPEG, no wider than `cap` px when it is more than 2 % wider; None without one.
    fn encode(&self, quality: u8, cap: u32) -> BoxFuture<Option<Encoded>>;
    /// An Electron input event (`electron_input.rs`), sent without waiting: events keep the order they are sent in.
    fn event(&self, event: Value);
    fn text(&self, text: String) -> BoxFuture<()>;
    /// Answers once the page's main thread answered: committed text never overtakes the events before it.
    fn round_trip(&self) -> BoxFuture<()>;
    fn pinch(&self, scale: f64);
}

/// Where the viewer shows the page and how fast it may be sent, as main's tab table decided (`placeStreamed`).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Geometry {
    /// Where the frame sits in the viewer's surface, in CSS px (`{x, y, width, height}`), sent with each frame.
    rect: Value,
    /// The widest a frame is sent: the surface's CSS width × the profile's pixel ratio.
    pixel_width: u32,
    max_fps: u32,
    /// The offscreen window's size and its DIPs per frame CSS px, for the viewer's gestures.
    surface: input::Surface,
}

impl Geometry {
    fn parse(args: &Value) -> Result<Self, WireError> {
        let invalid = |what: &str| WireError::new("invalid", format!("invalid stream {what}"));
        let number = |value: &Value, key: &str| value[key].as_f64().filter(|n| n.is_finite());
        let rect = &args["rect"];
        let (x, y, width, height) = (
            number(rect, "x").ok_or_else(|| invalid("rect"))?,
            number(rect, "y").ok_or_else(|| invalid("rect"))?,
            number(rect, "width").ok_or_else(|| invalid("rect"))?,
            number(rect, "height").ok_or_else(|| invalid("rect"))?,
        );
        let pixel_width = args["pixelWidth"]
            .as_u64()
            .and_then(|width| u32::try_from(width).ok())
            .ok_or_else(|| invalid("pixel width"))?;
        let max_fps = args["maxFps"]
            .as_u64()
            .filter(|fps| (1..=240).contains(fps))
            .ok_or_else(|| invalid("frame rate"))? as u32;
        let surface = &args["surface"];
        let positive = |key: &str| {
            number(surface, key)
                .filter(|n| *n > 0.0)
                .ok_or_else(|| invalid("surface"))
        };
        Ok(Self {
            rect: json!({"x": x, "y": y, "width": width, "height": height}),
            pixel_width,
            max_fps,
            surface: input::Surface {
                width: positive("width")?,
                height: positive("height")?,
                scale: positive("scale")?,
            },
        })
    }

    fn resized(&self, other: &Self) -> bool {
        self.pixel_width != other.pixel_width || self.rect != other.rect
    }
}

#[derive(Debug, Clone, PartialEq)]
enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

#[derive(Debug, Clone)]
struct DialogRequest {
    kind: DialogKind,
    initial: Option<String>,
}

impl DialogRequest {
    /// What the page's function gets back: null for `alert`, a boolean for `confirm`, a string or null for `prompt`.
    fn returns(&self, accept: bool, text: Option<String>) -> Value {
        match self.kind {
            DialogKind::Alert => Value::Null,
            DialogKind::Confirm => json!(accept),
            DialogKind::Prompt if accept => {
                json!(text.or_else(|| self.initial.clone()).unwrap_or_default())
            }
            DialogKind::Prompt => Value::Null,
        }
    }
}

struct Pending {
    request: DialogRequest,
    answer: oneshot::Sender<Option<Value>>,
}

struct State {
    tab: String,
    geometry: Geometry,
    pacer: pacer::Pacer,
    /// The page holds a paint newer than the last refresh (its pixels stay the page's, `frame_pixels`).
    latest: bool,
    waiter: Option<(u64, oneshot::Sender<Value>)>,
    waiters: u64,
    /// Counts the scheduled deliveries, so a later `arm` or `dispose` cancels an earlier one.
    schedule: u64,
    /// Counts the idle timers, so a poll restarts it.
    idle: u64,
    painting: bool,
    visible: bool,
    disposed: bool,
    /// A frame is being encoded: no second one starts, and no poll waits for a timer meanwhile.
    encoding: bool,
    /// Counts the moments the frame being encoded stopped being current (`refresh`, `dispose`).
    epoch: u64,
    /// A frame the pacer counted as sent whose poll had gone: the next poll takes it.
    parked: Option<Value>,
    /// Dialogs no poll carried yet, as the viewer gets them.
    queued: VecDeque<(u64, Value)>,
    pending: HashMap<u64, Pending>,
    dialog_times: VecDeque<Instant>,
    mapper: input::Mapper,
}

fn empty_poll() -> Value {
    json!({"frame": null, "dialogs": []})
}

pub(super) struct Stream {
    page: Arc<dyn PageSurface>,
    /// The viewer's one frame counter: a tab switch never reuses a number, so an ack never names another page's frame.
    seq: Arc<AtomicU64>,
    started: Instant,
    state: Mutex<State>,
    input: mpsc::UnboundedSender<input::Op>,
}

impl Stream {
    fn new(
        page: Arc<dyn PageSurface>,
        tab: String,
        geometry: Geometry,
        seq: Arc<AtomicU64>,
    ) -> Arc<Self> {
        let (input, ops) = mpsc::unbounded_channel();
        tokio::spawn(apply_input(Arc::clone(&page), ops));
        page.set_frame_rate(geometry.max_fps);
        let stream = Arc::new(Self {
            page,
            seq,
            started: Instant::now(),
            state: Mutex::new(State {
                tab,
                pacer: pacer::Pacer::new(geometry.max_fps),
                geometry,
                latest: false,
                waiter: None,
                waiters: 0,
                schedule: 0,
                idle: 0,
                painting: true,
                visible: true,
                disposed: false,
                encoding: false,
                epoch: 0,
                parked: None,
                queued: VecDeque::new(),
                pending: HashMap::new(),
                dialog_times: VecDeque::new(),
                mapper: input::Mapper::default(),
            }),
            input,
        });
        let mut state = stream.lock();
        stream.restart_idle(&mut state);
        drop(state);
        stream
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("Preview stream")
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }

    /// The page painted (an empty paint never reaches here: the shell keeps only pictures of the window).
    fn painted(self: &Arc<Self>) {
        {
            let mut state = self.lock();
            if state.disposed || !state.visible || !state.painting {
                return;
            }
            state.latest = true;
            state.pacer.mark_dirty();
        }
        self.arm();
    }

    /// Answer a waiting poll empty now (the viewer moved to another page: it must poll that one instead).
    fn release(&self) {
        release(&mut self.lock(), empty_poll());
    }

    /// The viewer's surface changed (a rotation, the keyboard, another viewport): the next frame is for the new size.
    fn configure(&self, geometry: Geometry) {
        let mut state = self.lock();
        let resized = geometry.resized(&state.geometry);
        state.pacer.set_max_fps(geometry.max_fps);
        self.page.set_frame_rate(geometry.max_fps);
        state.geometry = geometry;
        // The paint kept is of the old size; a new one is coming once the page repaints at the new one.
        if resized {
            self.refresh_locked(&mut state);
        }
    }

    /// The panel is covered or closed: the page stops painting and no frame goes out.
    fn set_visible(&self, visible: bool) {
        let mut state = self.lock();
        if state.visible == visible {
            return;
        }
        state.visible = visible;
        self.apply_painting(&state);
        self.refresh_locked(&mut state);
    }

    /// The viewer needs a frame now (a navigation, a tab switch, a resize, a new viewer): repaint, skip the interval.
    fn refresh(&self) {
        self.refresh_locked(&mut self.lock());
    }

    fn refresh_locked(&self, state: &mut State) {
        if state.disposed {
            return;
        }
        state.latest = false;
        state.parked = None;
        state.epoch += 1;
        state.pacer.mark_urgent();
        if state.painting && state.visible {
            self.page.invalidate();
        }
    }

    /// The viewer acknowledges `ack` and waits up to `wait` ms for the next frame or dialog.
    async fn poll(self: &Arc<Self>, ack: Option<u64>, wait: u64) -> Value {
        let (id, answer) = {
            let mut state = self.lock();
            if state.disposed {
                return empty_poll();
            }
            self.restart_idle(&mut state);
            if !state.painting {
                // A viewer is back after an idle pause: paint again and send what the page looks like now.
                state.painting = true;
                self.apply_painting(&state);
                self.refresh_locked(&mut state);
            }
            let now = self.now();
            state.pacer.ack(ack, now);
            release(&mut state, empty_poll());
            let (send, answer) = oneshot::channel();
            state.waiters += 1;
            let id = state.waiters;
            state.waiter = Some((id, send));
            (id, answer)
        };
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(wait.min(POLL_MAX_WAIT_MS))).await;
            if let Some(stream) = weak.upgrade() {
                let mut state = stream.lock();
                if state
                    .waiter
                    .as_ref()
                    .is_some_and(|(current, _)| *current == id)
                {
                    release(&mut state, empty_poll());
                }
            }
        });
        tokio::spawn(Arc::clone(self).kick());
        answer.await.unwrap_or_else(|_| empty_poll())
    }

    /// Takes what may go now and gives it to the waiting poll; with nothing to send, waits for the pacer.
    async fn kick(self: Arc<Self>) {
        let epoch = self.lock().epoch;
        let Some((mut frame, dialogs)) = self.take().await else {
            self.arm();
            return;
        };
        let mut state = self.lock();
        if frame.is_some() && epoch != state.epoch {
            frame = None;
            if dialogs.is_empty() {
                drop(state);
                self.arm();
                return;
            }
        }
        let poll = json!({
            "frame": frame,
            "dialogs": dialogs.iter().map(|(_, dialog)| dialog.clone()).collect::<Vec<_>>(),
        });
        if release(&mut state, poll) {
            return;
        }
        // The poll left while the frame was being made: what it took is kept for the next one.
        for dialog in dialogs.into_iter().rev() {
            state.queued.push_front(dialog);
        }
        if frame.is_some() {
            state.parked = frame;
        }
    }

    /// What a poll may carry right now: queued dialogs, and a frame when the pacer allows one.
    async fn take(&self) -> Option<(Option<Value>, Vec<(u64, Value)>)> {
        let (dialogs, parked, visible) = {
            let mut state = self.lock();
            let dialogs: Vec<_> = state.queued.drain(..).collect();
            (dialogs, state.parked.take(), state.visible)
        };
        let frame = match parked {
            Some(frame) => Some(frame),
            None if visible => self.frame().await,
            None => None,
        };
        (frame.is_some() || !dialogs.is_empty()).then_some((frame, dialogs))
    }

    async fn frame(&self) -> Option<Value> {
        let (quality, cap, epoch) = {
            let mut state = self.lock();
            if !state.latest || state.disposed || state.encoding {
                return None;
            }
            let now = self.now();
            if state.pacer.readiness(now) != pacer::Readiness::Ready {
                return None;
            }
            state.encoding = true;
            (
                state.pacer.quality(),
                state.geometry.pixel_width,
                state.epoch,
            )
        };
        let encoded = self.page.encode(quality, cap).await;
        let mut state = self.lock();
        state.encoding = false;
        // The shell could not encode this paint (the page went away or no longer holds it): the next paint is tried
        // instead, never this one again.
        let Some(encoded) = encoded else {
            state.latest = false;
            return None;
        };
        // The page navigated or the viewer left while the shell encoded: the frame shows what is gone.
        if state.disposed || epoch != state.epoch {
            return None;
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let now = self.now();
        state.pacer.sent(seq, now);
        Some(json!({
            "seq": seq,
            "tab": state.tab,
            "width": encoded.width,
            "height": encoded.height,
            "rect": state.geometry.rect,
            "jpeg": encoded.jpeg,
        }))
    }

    /// A poll is waiting: deliver when the pacer allows, else look again when it will.
    fn arm(self: &Arc<Self>) {
        let mut state = self.lock();
        if state.waiter.is_none() || state.disposed || state.encoding {
            return;
        }
        state.schedule += 1;
        let schedule = state.schedule;
        let delay = if !state.queued.is_empty() {
            Some(0)
        } else {
            let now = self.now();
            match state.pacer.readiness(now) {
                pacer::Readiness::Ready if state.latest && state.visible => Some(0),
                pacer::Readiness::Wait(ms) => Some(ms),
                // Blocked and idle: the viewer's ack or the page's next paint arms again.
                _ => None,
            }
        };
        drop(state);
        let Some(delay) = delay else {
            return;
        };
        let weak = Arc::downgrade(self);
        // Off the paint's own call: the page's next paint and the socket's work are not held behind the encode.
        tokio::spawn(async move {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let Some(stream) = weak.upgrade() else {
                return;
            };
            if stream.lock().schedule == schedule {
                stream.kick().await;
            }
        });
    }

    /// The page opened a dialog and is blocked until it is answered: the viewer's answer, a dismissal after
    /// `DIALOG_TIMEOUT`, a withdrawal (`answer` with no viewer) or the stream's end.
    fn open_dialog(
        self: &Arc<Self>,
        id: u64,
        kind: DialogKind,
        message: String,
        initial: Option<String>,
    ) -> oneshot::Receiver<Option<Value>> {
        let (send, receive) = oneshot::channel();
        let request = DialogRequest {
            kind: kind.clone(),
            initial: initial.clone(),
        };
        let mut state = self.lock();
        let now = Instant::now();
        while state
            .dialog_times
            .front()
            .is_some_and(|at| now.duration_since(*at) > DIALOG_FLOOD_WINDOW)
        {
            state.dialog_times.pop_front();
        }
        if state.disposed || state.dialog_times.len() >= DIALOG_FLOOD_COUNT {
            let _ = send.send(Some(request.returns(false, None)));
            return receive;
        }
        state.dialog_times.push_back(now);
        state.pending.insert(
            id,
            Pending {
                request,
                answer: send,
            },
        );
        let kind = match kind {
            DialogKind::Alert => "alert",
            DialogKind::Confirm => "confirm",
            DialogKind::Prompt => "prompt",
        };
        state.queued.push_back((
            id,
            json!({"id": id, "kind": kind, "message": message, "initial": initial}),
        ));
        drop(state);
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(DIALOG_TIMEOUT).await;
            if let Some(stream) = weak.upgrade() {
                stream.answer_dialog(id, false, None);
            }
        });
        self.arm();
        receive
    }

    /// The viewer's answer (or a dismissal); an unknown or answered id does nothing.
    fn answer_dialog(&self, id: u64, accept: bool, text: Option<String>) {
        let mut state = self.lock();
        let Some(pending) = state.pending.remove(&id) else {
            return;
        };
        // An answered dialog no poll carried yet is not shown to the viewer any more.
        state.queued.retain(|(queued, _)| *queued != id);
        let _ = pending
            .answer
            .send(Some(pending.request.returns(accept, text)));
        // The page continues and repaints; the viewer's frame must not wait for the interval.
        state.pacer.mark_urgent();
    }

    /// The viewer's gestures and keys, in order behind the ones before them; a malformed batch is dropped whole.
    fn input(&self, batch: &Value) {
        let mut state = self.lock();
        if state.disposed {
            return;
        }
        let surface = state.geometry.surface;
        let Some(ops) = state.mapper.map_batch(batch, surface) else {
            return;
        };
        for op in ops {
            let _ = self.input.send(op);
        }
    }

    fn apply_painting(&self, state: &State) {
        self.page.set_painting(state.painting && state.visible);
    }

    fn restart_idle(self: &Arc<Self>, state: &mut State) {
        state.idle += 1;
        let idle = state.idle;
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(IDLE_PAUSE).await;
            let Some(stream) = weak.upgrade() else {
                return;
            };
            let mut state = stream.lock();
            if state.idle == idle && !state.disposed {
                state.painting = false;
                stream.apply_painting(&state);
            }
        });
    }

    fn dispose(&self) {
        let mut state = self.lock();
        if state.disposed {
            return;
        }
        state.disposed = true;
        state.schedule += 1;
        state.idle += 1;
        release(&mut state, empty_poll());
        for (_, pending) in state.pending.drain() {
            let _ = pending
                .answer
                .send(Some(pending.request.returns(false, None)));
        }
        state.latest = false;
        state.parked = None;
        state.epoch += 1;
        state.queued.clear();
    }
}

/// Answers the waiting poll (the newest request supersedes an older one: a reconnected viewer has no use for it).
/// False when no poll waits or it went away meanwhile.
fn release(state: &mut State, poll: Value) -> bool {
    state
        .waiter
        .take()
        .is_some_and(|(_, waiter)| waiter.send(poll).is_ok())
}

/// Applies a viewer's ops to one page in the order the viewer made them. Events and committed text reach the page by
/// different routes, and while its main thread is busy committed text lands before the keys sent ahead of it
/// (Windows, a page repainting under load: "a", "b", Backspace, then "한글" typed "한글a" in 5 of 40 runs of
/// e2e/preview-stream). So committed text waits for a round trip to the page after any events before it, and what
/// follows text waits for the insert to finish.
async fn apply_input(page: Arc<dyn PageSurface>, mut ops: mpsc::UnboundedReceiver<input::Op>) {
    let mut events_in_flight = false;
    while let Some(op) = ops.recv().await {
        match op {
            input::Op::Event(event) => {
                page.event(event);
                events_in_flight = true;
            }
            input::Op::Text(text) => {
                if events_in_flight {
                    events_in_flight = false;
                    page.round_trip().await;
                }
                page.text(text).await;
            }
            input::Op::Pinch(scale) => page.pinch(scale),
        }
    }
}

/// The streams of the viewers' offscreen pages, by the page's contents id.
#[derive(Default)]
pub(super) struct Streams {
    pages: Mutex<HashMap<u64, Arc<Stream>>>,
    /// Each viewer's frame counter (main's sender id of the viewer), shared by its pages.
    viewers: Mutex<HashMap<i64, Weak<AtomicU64>>>,
    /// Which page asked each dialog, for its withdrawal.
    dialogs: Mutex<HashMap<u64, u64>>,
    next_dialog: AtomicU64,
}

impl Streams {
    fn get(&self, wc: u64) -> Option<Arc<Stream>> {
        self.pages
            .lock()
            .expect("Preview streams")
            .get(&wc)
            .cloned()
    }

    fn counter(&self, viewer: i64) -> Arc<AtomicU64> {
        let mut viewers = self.viewers.lock().expect("Preview stream viewers");
        viewers.retain(|_, counter| counter.strong_count() > 0);
        if let Some(counter) = viewers.get(&viewer).and_then(Weak::upgrade) {
            return counter;
        }
        let counter = Arc::new(AtomicU64::new(0));
        viewers.insert(viewer, Arc::downgrade(&counter));
        counter
    }

    /// `streamOpen {tab, viewer, …geometry}`: the page is a viewer's; a second open replaces its stream.
    pub(super) fn open(
        &self,
        wc: u64,
        page: Arc<dyn PageSurface>,
        args: &Value,
    ) -> Result<(), WireError> {
        let tab = args["tab"]
            .as_str()
            .filter(|tab| !tab.is_empty())
            .ok_or_else(|| WireError::new("invalid", "a stream names its tab"))?;
        let viewer = args["viewer"]
            .as_i64()
            .ok_or_else(|| WireError::new("invalid", "a stream names its viewer"))?;
        let geometry = Geometry::parse(args)?;
        let stream = Stream::new(page, tab.to_owned(), geometry, self.counter(viewer));
        let replaced = self
            .pages
            .lock()
            .expect("Preview streams")
            .insert(wc, stream);
        if let Some(replaced) = replaced {
            replaced.dispose();
        }
        Ok(())
    }

    /// Main's `streamConfigure`, `streamVisible`, `streamRefresh` and `streamRelease` for page `wc`.
    pub(super) fn control(&self, wc: u64, op: &str, args: &Value) -> Result<(), WireError> {
        let stream = self
            .get(wc)
            .ok_or_else(|| WireError::new("gone", "No streamed preview page"))?;
        match op {
            "streamConfigure" => stream.configure(Geometry::parse(args)?),
            "streamVisible" => stream.set_visible(
                args["visible"]
                    .as_bool()
                    .ok_or_else(|| WireError::new("invalid", "visible must be a boolean"))?,
            ),
            "streamRefresh" => stream.refresh(),
            "streamRelease" => stream.release(),
            _ => return Err(WireError::new("unknown_method", op)),
        }
        Ok(())
    }

    /// The page painted: true when a stream takes the paint (Node is then not told).
    pub(super) fn painted(&self, wc: u64) -> bool {
        let Some(stream) = self.get(wc) else {
            return false;
        };
        stream.painted();
        true
    }

    /// The page ended: its stream answers its poll and dismisses its dialogs.
    pub(super) fn end(&self, wc: u64) {
        let ended = self.pages.lock().expect("Preview streams").remove(&wc);
        self.dialogs
            .lock()
            .expect("Preview stream dialogs")
            .retain(|_, page| *page != wc);
        if let Some(ended) = ended {
            ended.dispose();
        }
    }

    /// A dialog of page `wc` (`dialogs.rs` `{kind, message, initial}`) for its viewer: its id and the value the page's
    /// function returns, or None when no viewer streams the page (the dialog is then dismissed unseen).
    pub(super) fn ask_dialog(
        &self,
        wc: u64,
        question: &Value,
    ) -> Option<(u64, oneshot::Receiver<Option<Value>>)> {
        let stream = self.get(wc)?;
        let kind = match question["kind"].as_str()? {
            "alert" => DialogKind::Alert,
            "confirm" => DialogKind::Confirm,
            "prompt" => DialogKind::Prompt,
            _ => return None,
        };
        let message = question["message"].as_str()?.to_owned();
        let initial = question["initial"].as_str().map(str::to_owned);
        let id = self.next_dialog.fetch_add(1, Ordering::Relaxed) + 1;
        self.dialogs
            .lock()
            .expect("Preview stream dialogs")
            .insert(id, wc);
        Some((id, stream.open_dialog(id, kind, message, initial)))
    }

    /// The dialog ended without the viewer (Chromium closed it, a newer one replaced it): it is never shown.
    pub(super) fn withdraw(&self, id: u64) {
        let page = self
            .dialogs
            .lock()
            .expect("Preview stream dialogs")
            .remove(&id);
        if let Some(stream) = page.and_then(|page| self.get(page)) {
            stream.answer_dialog(id, false, None);
        }
    }

    /// `previewStream.poll`, `.input` and `.dialog` (the core's port asks and the e2e fixture's host calls).
    pub(super) async fn ask(&self, method: &str, params: &Value) -> Result<Value, WireError> {
        let page = params["page"]
            .as_u64()
            .ok_or_else(|| WireError::new("invalid", "page is required"))?;
        let stream = self.get(page);
        match method {
            "previewStream.poll" => {
                let request = &params["request"];
                let ack = match &request["ack"] {
                    Value::Null if request.get("ack").is_some() => None,
                    ack => Some(
                        ack.as_u64()
                            .ok_or_else(|| WireError::new("invalid", "invalid ack"))?,
                    ),
                };
                let wait = match request.get("wait") {
                    None => POLL_MAX_WAIT_MS,
                    Some(wait) => wait
                        .as_u64()
                        .filter(|wait| *wait <= POLL_MAX_WAIT_MS)
                        .ok_or_else(|| WireError::new("invalid", "invalid wait"))?,
                };
                let stream =
                    stream.ok_or_else(|| WireError::new("gone", "No streamed preview page"))?;
                Ok(stream.poll(ack, wait).await)
            }
            "previewStream.input" => {
                if let Some(stream) = stream {
                    stream.input(&params["batch"]);
                }
                Ok(Value::Null)
            }
            "previewStream.dialog" => {
                let answer = &params["answer"];
                let id = answer["id"]
                    .as_u64()
                    .filter(|id| *id > 0)
                    .ok_or_else(|| WireError::new("invalid", "invalid dialog id"))?;
                let accept = answer["accept"]
                    .as_bool()
                    .ok_or_else(|| WireError::new("invalid", "invalid dialog answer"))?;
                let text = match answer.get("text") {
                    None | Some(Value::Null) => None,
                    Some(text) => Some(
                        text.as_str()
                            .filter(|text| text.encode_utf16().count() <= DIALOG_TEXT_MAX)
                            .ok_or_else(|| WireError::new("invalid", "invalid dialog text"))?
                            .to_owned(),
                    ),
                };
                stream
                    .ok_or_else(|| WireError::new("gone", "No streamed preview page"))?
                    .answer_dialog(id, accept, text);
                Ok(Value::Null)
            }
            _ => Err(WireError::new("unknown_method", method)),
        }
    }
}

pub(crate) fn core_asks(method: &str) -> bool {
    matches!(
        method,
        "previewStream.poll" | "previewStream.input" | "previewStream.dialog"
    )
}

/// One core ask (`core_asks`) on the blocking pool: a poll may wait its full `wait` there.
pub(crate) fn core_ask(method: &str, params: &Value) -> Result<Value, WireError> {
    tokio::runtime::Handle::current()
        .block_on(super::runtime().preview.pages.streams.ask(method, params))
}

/// The e2e fixture's `previewStream.*` over the host wire (it has no core): answered off the Preview queue.
pub(super) fn from_main(call: crate::node_host::Call) {
    tauri::async_runtime::spawn(async move {
        let method = call.method.clone();
        match super::runtime()
            .preview
            .pages
            .streams
            .ask(&method, &call.params)
            .await
        {
            Ok(value) => call.ok(value),
            Err(error) => call.err(&error.code, error.message),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[derive(Default)]
    struct Fake {
        log: Mutex<Vec<String>>,
        encodes: AtomicU64,
        fail_encode: AtomicBool,
    }

    impl Fake {
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
        fn note(&self, entry: String) {
            self.log.lock().unwrap().push(entry);
        }
    }

    impl PageSurface for Arc<Fake> {
        fn set_frame_rate(&self, fps: u32) {
            self.note(format!("fps {fps}"));
        }
        fn set_painting(&self, on: bool) {
            self.note(format!("painting {on}"));
        }
        fn invalidate(&self) {
            self.note("invalidate".into());
        }
        fn encode(&self, quality: u8, cap: u32) -> BoxFuture<Option<Encoded>> {
            let fake = Arc::clone(self);
            Box::pin(async move {
                fake.encodes.fetch_add(1, Ordering::Relaxed);
                fake.note(format!("encode {quality} {cap}"));
                (!fake.fail_encode.load(Ordering::Relaxed)).then(|| Encoded {
                    jpeg: "AAAA".into(),
                    width: 780,
                    height: 1688,
                })
            })
        }
        fn event(&self, event: Value) {
            self.note(format!("event {}", event["type"].as_str().unwrap_or("")));
        }
        fn text(&self, text: String) -> BoxFuture<()> {
            let fake = Arc::clone(self);
            Box::pin(async move { fake.note(format!("text {text}")) })
        }
        fn round_trip(&self) -> BoxFuture<()> {
            let fake = Arc::clone(self);
            Box::pin(async move { fake.note("round trip".into()) })
        }
        fn pinch(&self, scale: f64) {
            self.note(format!("pinch {scale}"));
        }
    }

    fn geometry() -> Value {
        json!({
            "rect": {"x": 0, "y": 0, "width": 390, "height": 844},
            "pixelWidth": 780,
            "maxFps": 12,
            "surface": {"width": 390, "height": 844, "scale": 1},
        })
    }

    fn open(streams: &Streams, wc: u64, viewer: i64) -> Arc<Fake> {
        let fake = Arc::new(Fake::default());
        let mut args = geometry();
        args["tab"] = json!(format!("tab-{wc}"));
        args["viewer"] = json!(viewer);
        streams
            .open(wc, Arc::new(Arc::clone(&fake)), &args)
            .unwrap();
        fake
    }

    async fn poll(streams: &Streams, wc: u64, ack: Value, wait: u64) -> Value {
        streams
            .ask(
                "previewStream.poll",
                &json!({"page": wc, "request": {"ack": ack, "wait": wait}}),
            )
            .await
            .unwrap()
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_frame_goes_before_a_paint_and_none_before_the_ack() {
        let streams = Streams::default();
        let fake = open(&streams, 7, 1);
        assert_eq!(fake.log(), vec!["fps 12"]);
        // A still page: the poll is answered empty after its wait.
        assert_eq!(poll(&streams, 7, Value::Null, 50).await, empty_poll());
        assert!(streams.painted(7));
        let first = poll(&streams, 7, Value::Null, 1000).await;
        assert_eq!(first["frame"]["seq"], 1);
        assert_eq!(first["frame"]["tab"], "tab-7");
        assert_eq!(first["frame"]["rect"]["width"], 390.0);
        assert_eq!(first["frame"]["jpeg"], "AAAA");
        // A new paint, but the viewer did not acknowledge frame 1: nothing within the ack timeout.
        streams.painted(7);
        let waiting = poll(&streams, 7, Value::from(0), 1000).await;
        assert_eq!(waiting, empty_poll());
        // Acknowledged: the next frame waits out the 12 fps interval at most.
        let second = poll(&streams, 7, Value::from(1), 1000).await;
        assert_eq!(second["frame"]["seq"], 2);
        assert_eq!(fake.encodes.load(Ordering::Relaxed), 2);
        assert!(fake.log().contains(&"encode 75 780".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_viewers_pages_share_one_frame_counter() {
        let streams = Streams::default();
        open(&streams, 1, 9);
        open(&streams, 2, 9);
        streams.painted(1);
        assert_eq!(poll(&streams, 1, Value::Null, 100).await["frame"]["seq"], 1);
        streams.painted(2);
        assert_eq!(poll(&streams, 2, Value::Null, 100).await["frame"]["seq"], 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_forgets_the_paint_until_the_page_paints_again() {
        let streams = Streams::default();
        let fake = open(&streams, 3, 1);
        streams.painted(3);
        streams.control(3, "streamRefresh", &Value::Null).unwrap();
        // The refresh forgot the paint: nothing is encoded until the page paints again.
        assert_eq!(poll(&streams, 3, Value::Null, 100).await, empty_poll());
        assert_eq!(fake.encodes.load(Ordering::Relaxed), 0);
        assert!(fake.log().contains(&"invalidate".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_hidden_page_stops_painting_and_sends_nothing() {
        let streams = Streams::default();
        let fake = open(&streams, 4, 1);
        streams
            .control(4, "streamVisible", &json!({"visible": false}))
            .unwrap();
        assert!(fake.log().contains(&"painting false".to_owned()));
        streams.painted(4);
        assert_eq!(poll(&streams, 4, Value::Null, 100).await, empty_poll());
        streams
            .control(4, "streamVisible", &json!({"visible": true}))
            .unwrap();
        assert!(
            fake.log()
                .ends_with(&["painting true".into(), "invalidate".into()])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_polling_pauses_the_page_until_the_next_poll() {
        let streams = Streams::default();
        let fake = open(&streams, 5, 1);
        tokio::time::sleep(IDLE_PAUSE + Duration::from_millis(1)).await;
        settle().await;
        assert_eq!(fake.log().last().unwrap(), "painting false");
        let streams = Arc::new(streams);
        let polling = tokio::spawn({
            let streams = Arc::clone(&streams);
            async move { poll(&streams, 5, Value::Null, 100).await }
        });
        settle().await;
        assert!(
            fake.log()
                .ends_with(&["painting true".into(), "invalidate".into()])
        );
        polling.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_resize_refreshes_and_a_release_answers_the_waiting_poll() {
        let streams = Arc::new(Streams::default());
        let fake = open(&streams, 6, 1);
        let mut resized = geometry();
        resized["rect"]["width"] = json!(400);
        streams.control(6, "streamConfigure", &resized).unwrap();
        assert_eq!(fake.log(), vec!["fps 12", "fps 12", "invalidate"]);
        let polling = tokio::spawn({
            let streams = Arc::clone(&streams);
            async move { poll(&streams, 6, Value::Null, 20_000).await }
        });
        settle().await;
        streams.control(6, "streamRelease", &Value::Null).unwrap();
        assert_eq!(polling.await.unwrap(), empty_poll());
    }

    #[tokio::test(start_paused = true)]
    async fn a_dialog_waits_for_the_viewers_answer() {
        let streams = Arc::new(Streams::default());
        open(&streams, 8, 1);
        let (id, answer) = streams
            .ask_dialog(
                8,
                &json!({"kind":"prompt","message":"Name?","initial":"dflt"}),
            )
            .unwrap();
        let carried = poll(&streams, 8, Value::Null, 100).await;
        assert_eq!(
            carried["dialogs"],
            json!([{"id": id, "kind": "prompt", "message": "Name?", "initial": "dflt"}])
        );
        streams
            .ask(
                "previewStream.dialog",
                &json!({"page": 8, "answer": {"id": id, "accept": true, "text": null}}),
            )
            .await
            .unwrap();
        // An accepted prompt without text keeps its default.
        assert_eq!(answer.await.unwrap(), Some(json!("dflt")));
        // A confirm the shell withdrew is dismissed and never shown.
        let (id, answer) = streams
            .ask_dialog(
                8,
                &json!({"kind":"confirm","message":"Sure?","initial":null}),
            )
            .unwrap();
        streams.withdraw(id);
        assert_eq!(answer.await.unwrap(), Some(json!(false)));
        assert_eq!(poll(&streams, 8, Value::Null, 100).await, empty_poll());
        // No viewer streams page 99: the shell dismisses its dialog unseen.
        assert!(
            streams
                .ask_dialog(99, &json!({"kind":"alert","message":"x"}))
                .is_none()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn unanswered_and_flooding_dialogs_are_dismissed() {
        let streams = Streams::default();
        open(&streams, 9, 1);
        let mut answers = Vec::new();
        for _ in 0..DIALOG_FLOOD_COUNT + 1 {
            answers.push(
                streams
                    .ask_dialog(9, &json!({"kind":"confirm","message":"?","initial":null}))
                    .unwrap()
                    .1,
            );
        }
        // The sixth in ten seconds is dismissed at once.
        assert_eq!(answers.pop().unwrap().await.unwrap(), Some(json!(false)));
        tokio::time::sleep(DIALOG_TIMEOUT + Duration::from_millis(1)).await;
        for answer in answers {
            assert_eq!(answer.await.unwrap(), Some(json!(false)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_pages_end_answers_its_poll_and_dismisses_its_dialogs() {
        let streams = Arc::new(Streams::default());
        open(&streams, 10, 1);
        let (_, answer) = streams
            .ask_dialog(10, &json!({"kind":"alert","message":"bye","initial":null}))
            .unwrap();
        streams.end(10);
        assert_eq!(answer.await.unwrap(), Some(Value::Null));
        let gone = streams
            .ask(
                "previewStream.poll",
                &json!({"page": 10, "request": {"ack": null}}),
            )
            .await
            .unwrap_err();
        assert_eq!(gone.code, "gone");
        assert!(!streams.painted(10));
    }

    #[tokio::test(start_paused = true)]
    async fn committed_text_waits_for_the_events_before_it() {
        let streams = Streams::default();
        let fake = open(&streams, 11, 1);
        streams
            .ask(
                "previewStream.input",
                &json!({"page": 11, "batch": [
                    {"t":"key","key":"a"},
                    {"t":"text","text":"한글"},
                    {"t":"text","text":"!"},
                    {"t":"pinch","scale":1.5},
                ]}),
            )
            .await
            .unwrap();
        settle().await;
        assert_eq!(
            fake.log()[1..],
            [
                "event keyDown",
                "event char",
                "event keyUp",
                "round trip",
                "text 한글",
                "text !",
                "pinch 1.5",
            ]
        );
        // A malformed batch is dropped whole, as main dropped it.
        streams
            .ask(
                "previewStream.input",
                &json!({"page": 11, "batch": [{"t":"key","key":"b"}, {"t":"tap"}]}),
            )
            .await
            .unwrap();
        settle().await;
        assert_eq!(fake.log().len(), 8);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_encode_sends_nothing_and_the_requests_are_checked() {
        let streams = Streams::default();
        let fake = open(&streams, 12, 1);
        fake.fail_encode.store(true, Ordering::Relaxed);
        streams.painted(12);
        assert_eq!(poll(&streams, 12, Value::Null, 100).await, empty_poll());
        for (method, params) in [
            (
                "previewStream.poll",
                json!({"page": 12, "request": {"ack": -1}}),
            ),
            (
                "previewStream.poll",
                json!({"page": 12, "request": {"ack": null, "wait": 20_001}}),
            ),
            ("previewStream.poll", json!({"page": 12, "request": {}})),
            (
                "previewStream.dialog",
                json!({"page": 12, "answer": {"id": 0, "accept": true}}),
            ),
            (
                "previewStream.dialog",
                json!({"page": 12, "answer": {"id": 1, "accept": true, "text": "x".repeat(2001)}}),
            ),
        ] {
            let refused = streams.ask(method, &params).await.unwrap_err();
            assert_eq!(refused.code, "invalid", "{params}");
        }
        assert!(
            streams
                .open(
                    13,
                    Arc::new(Arc::new(Fake::default())),
                    &json!({"tab": "t"})
                )
                .is_err()
        );
    }
}
