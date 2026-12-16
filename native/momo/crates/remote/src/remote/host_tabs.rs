//! The host's tab events and read answers as a device's link carries them (native-rust ledger R-H, first unit; was
//! `host-services.ts`' `#emit`, `#newCommands`, `#sender`, `#send`, `sendTabEvent` and `#encodedRead`, and
//! `link-events.ts`' `createLinkEventSender`, `createReadEncoder` and `encodedReadKey`). Main still decides every tab
//! event; the core encodes it for what the device reads and sends it on the link's own task, so it keeps its place
//! among the frames main sends there (`remote.send`), a response included.
//!
//! Pushes: `remote.host.tabEvent` {link, tab, rtab, name} with the event's argument as JSON in `bin` (none for
//! `undefined`), `remote.host.tabFlush` {link, tab}, `remote.host.dropTab` {link, tab} (the tab left this link: what
//! it held back is not sent), `remote.host.forgetTab` {tab} (it ended: its read chains go), `remote.host.echo` {on}
//! (the traffic harnesses: each frame sent here is told as `remote.hostSent` {link, bytes} with its JSON). Method:
//! `remote.host.read` {tab, slim, command, fresh} with the answer's data as JSON in `bin` → {data} when it crosses
//! encoded, {} when it goes as it is. `tab` is main's number for one hosted tab (`HostTab`), never reused.

use momo_base::relock::Relock;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use tokio::time::Instant;

use super::codec::MAX_FRAME_BYTES;
use super::events::delta::{ReadEncoder, encoded_read_key};
use super::events::encoder::{BATCH_INTERVAL, EVENTS, Options, SUBAGENT_FRAME, Sender};
use super::events::js;
use crate::server::{Call, Fault, Registry, Reply};

/// A tab event before a link has encoded it. Undefined (no argument) differs from JSON null.
#[derive(Debug, Clone)]
pub struct Event {
    name: String,
    arg: Option<Arc<Value>>,
    stream_bytes: usize,
}

impl Event {
    pub fn new(name: String, arg: Option<Value>) -> Self {
        let stream_bytes = arg
            .as_ref()
            .filter(|arg| contains_stream(&name, arg))
            .map_or(0, retained_bytes);
        Self {
            name,
            arg: arg.map(Arc::new),
            stream_bytes,
        }
    }
}

/// The only events that may be skipped. A batch with even one such update
/// must be charged, while the rest of it must get through even at the cap.
fn update(event: &Value) -> bool {
    matches!(
        js::type_of(event),
        Some("message_update" | "tool_execution_update")
    )
}

fn contains_stream(name: &str, arg: &Value) -> bool {
    match name {
        EVENTS => arg.as_array().is_some_and(|batch| batch.iter().any(update)),
        SUBAGENT_FRAME => match js::type_of(arg) {
            Some("subagent_progress") => true,
            Some("subagent_event") => update(&arg["payload"]["event"]),
            _ => false,
        },
        _ => false,
    }
}

/// Budget retained data without serializing it. Count the value slots as well as
/// text, including keys and space for the ordered map's index.
fn retained_bytes(value: &Value) -> usize {
    size_of::<Value>()
        + match value {
            Value::String(text) => text.capacity(),
            Value::Array(items) => items.iter().map(retained_bytes).sum(),
            Value::Object(fields) => fields
                .iter()
                .map(|(key, item)| {
                    size_of::<String>()
                        + 2 * size_of::<usize>()
                        + key.capacity()
                        + retained_bytes(item)
                })
                .sum(),
            _ => 0,
        }
}

/// A later progress snapshot or tool output can replace the earlier one.
/// Text and thinking updates also owe the old increment to windows that
/// already saw this message (their own slimmer removes the snapshot).
fn prefix<'a>(previous: &'a Event, next: &Event) -> Option<&'a str> {
    if previous.name != next.name {
        return None;
    }
    let (old, new) = (previous.arg.as_deref()?, next.arg.as_deref()?);
    if next.name == SUBAGENT_FRAME {
        return (new["type"] == "subagent_progress"
            && old["type"] == "subagent_progress"
            && new["payload"]["progress"]["id"].is_string()
            && new["payload"]["progress"]["id"] == old["payload"]["progress"]["id"])
            .then_some("");
    }
    let ([a], [b]) = (old.as_array()?.as_slice(), new.as_array()?.as_slice()) else {
        return None;
    };
    if a["type"] != b["type"] {
        return None;
    }
    if a["type"] == "tool_execution_update" {
        use super::events::refs::output_text;
        return (a["toolCallId"].is_string()
            && a["toolCallId"] == b["toolCallId"]
            && output_text(b)?.starts_with(output_text(a)?))
        .then_some("");
    }
    let x = &a["assistantMessageEvent"];
    let y = &b["assistantMessageEvent"];
    if a["message"]["timestamp"] != b["message"]["timestamp"]
        || a["messageId"] != b["messageId"]
        || x["contentIndex"] != y["contentIndex"]
        || !matches!(js::type_of(x), Some("text_delta" | "thinking_delta"))
        || x["type"] != y["type"]
        || !y["delta"].is_string()
    {
        return None;
    }
    x["delta"].as_str()
}

/// Each Queued command occupies the same position in the command FIFO as the
/// data it names. Only the contiguous tail can be replaced under pressure.
/// Leave half the budget for a growing snapshot, other views and new calls.
pub(super) const STREAM_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default, Debug)]
pub(super) struct StreamQueue {
    items: VecDeque<Pending>,
    bytes: usize,
    adjacent: bool,
    missed: HashSet<u64>,
}

#[derive(Debug)]
struct Pending {
    tab: u64,
    rtab: String,
    event: Event,
    resnapshot: bool,
    prefix: String,
}

impl Pending {
    fn bytes(&self) -> usize {
        self.event.stream_bytes
            + self.prefix.capacity()
            + self.rtab.capacity()
            + self.event.name.capacity()
            + size_of::<Self>()
            + size_of::<super::Command>()
    }
}

impl StreamQueue {
    pub fn enqueue(
        &mut self,
        command: super::Command,
        shared: &Arc<Mutex<Self>>,
    ) -> Option<super::Command> {
        let adjacent = std::mem::take(&mut self.adjacent);
        if let super::Command::HostTab(TabCommand::Drop { tab }) = &command {
            self.missed.remove(tab);
        }
        let super::Command::HostTab(TabCommand::Event { tab, rtab, event }) = command else {
            return Some(command);
        };
        if event.stream_bytes == 0 {
            if event.name == EVENTS || event.name == SUBAGENT_FRAME {
                self.missed.remove(&tab);
            }
            return Some(super::Command::HostTab(TabCommand::Event {
                tab,
                rtab,
                event,
            }));
        }
        let mut next = Pending {
            tab,
            rtab,
            event,
            resnapshot: false,
            prefix: String::new(),
        };
        if adjacent
            && self.bytes + next.bytes() > STREAM_BYTES / 2
            && let Some(prev) = self.items.back_mut()
            && prev.tab == tab
            && prev.rtab == next.rtab
            && let Some(delta) = prefix(&prev.event, &next.event)
            && self.bytes - prev.bytes()
                + next.bytes()
                + 2 * (prev.prefix.capacity() + delta.len() + 8)
                <= STREAM_BYTES
        {
            self.bytes -= prev.bytes();
            next.prefix = std::mem::take(&mut prev.prefix);
            next.prefix.push_str(delta);
            self.bytes += next.bytes();
            next.resnapshot = true;
            *prev = next;
            self.adjacent = true;
            return None;
        }
        if self.bytes + next.bytes() > STREAM_BYTES {
            // Preserve every non-stream item of a mixed batch in place. In
            // particular a final burst may include approvals and agent_end.
            let protected = next
                .event
                .arg
                .as_deref()
                .and_then(Value::as_array)
                .map(|batch| {
                    batch
                        .iter()
                        .filter(|item| !update(item))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .filter(|batch| !batch.is_empty())
                .map(|batch| (next.rtab, batch));
            if protected.is_some() {
                self.missed.remove(&tab);
            } else if !self.missed.insert(tab) {
                // Only one reset is needed until this tab sends data again.
                return None;
            }
            return Some(super::Command::HostTab(TabCommand::Resnapshot {
                tab,
                protected,
            }));
        }
        self.missed.remove(&tab);
        self.bytes += next.bytes();
        self.items.push_back(next);
        self.adjacent = true;
        Some(super::Command::HostTab(TabCommand::Queued(shared.clone())))
    }

    fn pop(&mut self) -> Pending {
        let item = self.items.pop_front().expect("one command per stream item");
        self.bytes -= item.bytes();
        item
    }
}

/// What main asks of a host link's tabs, in the order of the link's other commands.
#[derive(Debug)]
pub enum TabCommand {
    /// The device's hello: what it reads beyond whole frames (`LinkSlim`). Sent before main hears of the link.
    Slim(Value),
    Event {
        tab: u64,
        rtab: String,
        event: Event,
    },
    Queued(Arc<Mutex<StreamQueue>>),
    Resnapshot {
        tab: u64,
        protected: Option<(String, Vec<Value>)>,
    },
    /// A response the omp is about to give: the subagent frames held back for a batch leave first.
    Flush {
        tab: u64,
    },
    /// The tab left this link (its device is away or back on another, or it ended): what it holds back is not sent.
    Drop {
        tab: u64,
    },
}

/// What one tab sent on this link.
#[derive(Debug)]
struct Wire {
    rtab: String,
    sender: Option<Sender>,
    /// The last `commandsUpdate` list (JSON): stock repeats an unchanged list, which goes no further.
    commands: Option<Option<Arc<Value>>>,
}

/// One host link's tabs: the encoder and sender of each (one per tab and connection), and the batch timers due.
#[derive(Debug, Default)]
pub struct HostTabs {
    /// `None` while the device reads whole events (its hello had no `slimEvents`).
    options: Option<Options>,
    tabs: HashMap<u64, Wire>,
    timers: Vec<(Instant, u64, u64)>,
}

impl HostTabs {
    /// Runs one command; each frame to send goes to `out` as its JSON, in order.
    pub fn command(&mut self, command: TabCommand, now: Instant, out: &mut dyn FnMut(Vec<u8>)) {
        match command {
            TabCommand::Slim(slim) => {
                self.options = js::truthy(slim.get("events")).then(|| Options::from_value(&slim));
            }
            TabCommand::Event { tab, rtab, event } => self.event(tab, rtab, event, now, out),
            TabCommand::Queued(queue) => {
                let mut pending = queue.relock().pop();
                if !pending.prefix.is_empty() {
                    let batch = Arc::make_mut(pending.event.arg.as_mut().unwrap());
                    let delta = &mut batch[0]["assistantMessageEvent"]["delta"];
                    pending.prefix.push_str(delta.as_str().unwrap());
                    *delta = Value::String(pending.prefix);
                }
                if pending.resnapshot {
                    self.resnapshot(pending.tab, out);
                }
                self.event(pending.tab, pending.rtab, pending.event, now, out)
            }
            TabCommand::Resnapshot { tab, protected } => {
                self.resnapshot(tab, out);
                if let Some((rtab, batch)) = protected {
                    let event = Event::new(EVENTS.into(), Some(Value::Array(batch)));
                    self.event(tab, rtab, event, now, out);
                }
            }
            TabCommand::Flush { tab } => {
                if let Some(wire) = self.tabs.get_mut(&tab)
                    && let Some(sender) = wire.sender.as_mut()
                {
                    sender.flush(&mut encoded(&wire.rtab, out));
                }
            }
            TabCommand::Drop { tab } => {
                self.tabs.remove(&tab);
                self.timers.retain(|(_, of, _)| *of != tab);
            }
        }
    }

    /// When the next batch timer runs out.
    pub fn deadline(&self) -> Option<Instant> {
        self.timers.iter().map(|(at, _, _)| *at).min()
    }

    /// Sends the batches whose timer ran out by `now`.
    pub fn due(&mut self, now: Instant, out: &mut dyn FnMut(Vec<u8>)) {
        let (due, later): (Vec<_>, Vec<_>) =
            self.timers.drain(..).partition(|(at, _, _)| *at <= now);
        self.timers = later;
        for (_, tab, generation) in due {
            if let Some(wire) = self.tabs.get_mut(&tab)
                && let Some(sender) = wire.sender.as_mut()
            {
                sender.timer(generation, &mut encoded(&wire.rtab, out));
            }
        }
    }

    /// Flush earlier subagent frames before forgetting the bases. The next
    /// snapshot is sent whole even if its timestamp or call id stayed the same.
    fn resnapshot(&mut self, tab: u64, out: &mut dyn FnMut(Vec<u8>)) {
        if let Some(wire) = self.tabs.get_mut(&tab)
            && let Some(sender) = wire.sender.as_mut()
        {
            sender.resnapshot(&mut encoded(&wire.rtab, out));
            self.timers.retain(|(_, of, _)| *of != tab);
        }
    }

    fn event(
        &mut self,
        tab: u64,
        rtab: String,
        Event { name, arg, .. }: Event,
        now: Instant,
        out: &mut dyn FnMut(Vec<u8>),
    ) {
        let name = name.as_str();
        let wire = self.tabs.entry(tab).or_insert_with(|| Wire {
            rtab: rtab.clone(),
            sender: None,
            commands: None,
        });
        wire.rtab = rtab;
        if name == "commandsUpdate" {
            if wire.commands.as_ref() == Some(&arg) {
                return;
            }
            wire.commands = Some(arg.clone());
        }
        let Some(options) = self.options else {
            send_whole(&wire.rtab, name, arg.as_deref(), out);
            return;
        };
        let sender = wire.sender.get_or_insert_with(|| Sender::new(options));
        let mut send = encoded(&wire.rtab, out);
        match name {
            EVENTS | SUBAGENT_FRAME => {
                let Some(value) = arg else {
                    eprintln!(
                        "momo-core: [remote-host] dropped tab.event {name}: no JSON argument"
                    );
                    return;
                };
                if name == EVENTS {
                    let Some(batch) = value.as_array() else {
                        eprintln!("momo-core: [remote-host] dropped tab.event events: not a batch");
                        return;
                    };
                    sender.flush(&mut send);
                    drop(send);
                    sender.send_batch(batch, |events| {
                        let arg = match events {
                            std::borrow::Cow::Borrowed(_) => js::stringify(&value),
                            std::borrow::Cow::Owned(events) => js::stringify(&Value::Array(events)),
                        };
                        send_tab_event(&wire.rtab, EVENTS, Some(&arg), out)
                    });
                } else if let Some(generation) = sender.subagent_frame(value, &mut send) {
                    self.timers.push((now + BATCH_INTERVAL, tab, generation));
                }
            }
            _ => {
                // The subagent frames held back for a batch came first and leave first.
                sender.flush(&mut send);
                drop(send);
                send_whole(&wire.rtab, name, arg.as_deref(), out);
            }
        }
    }
}

fn send_whole(rtab: &str, name: &str, arg: Option<&Value>, out: &mut dyn FnMut(Vec<u8>)) {
    let json = arg.map(|value| serde_json::to_string(value).expect("JSON value"));
    send_tab_event(rtab, name, json.as_deref(), out);
}

/// The sender's `send`: one encoded tab event of `rtab`; false when some of it did not go out.
fn encoded<'a>(
    rtab: &'a str,
    out: &'a mut dyn FnMut(Vec<u8>),
) -> impl FnMut(&'static str, Value) -> bool + 'a {
    move |name, arg| send_tab_event(rtab, name, Some(&js::stringify(&arg)), out)
}

/// One `tab.event` frame; false when some of it did not go out. An `events` batch (or a flush of subagent frames)
/// over the frame cap goes as several frames, in order: an older device gets every `message_update` whole, so a burst
/// of a long reply passed 16 MiB in one 32 ms batch, and dropping it lost the turn's `agent_end` with it. The halves
/// leave in order, so a decoder that rebuilds from deltas sees the items in the order they were encoded.
fn send_tab_event(rtab: &str, name: &str, arg: Option<&str>, out: &mut dyn FnMut(Vec<u8>)) -> bool {
    let mut frame = format!(
        r#"{{"t":"evt","event":"tab.event","data":{{"rtab":{},"name":{}"#,
        js::stringify(&Value::String(rtab.into())),
        js::stringify(&Value::String(name.into())),
    );
    if let Some(arg) = arg {
        frame.push_str(r#","arg":"#);
        frame.push_str(arg);
    }
    frame.push_str("}}");
    if frame.len() <= MAX_FRAME_BYTES {
        out(frame.into_bytes());
        return true;
    }
    let splittable = name == EVENTS || name == SUBAGENT_FRAME;
    if let Some(items) = arg
        .filter(|_| splittable)
        .and_then(|arg| serde_json::from_str::<Vec<&RawValue>>(arg).ok())
        .filter(|items| items.len() > 1)
    {
        let half = items.len().div_ceil(2);
        let join = |part: &[&RawValue]| {
            let inner: Vec<&str> = part.iter().map(|item| item.get()).collect();
            format!("[{}]", inner.join(","))
        };
        let first = send_tab_event(rtab, name, Some(&join(&items[..half])), out);
        let second = send_tab_event(rtab, name, Some(&join(&items[half..])), out);
        return first && second;
    }
    eprintln!(
        "momo-core: [remote-host] dropped tab.event: frame of {} bytes exceeds the 16 MiB cap",
        frame.len()
    );
    false
}

/// Each frame sent here is told to main (`remote.hostSent`): the traffic harnesses count what main no longer sends.
static ECHO: AtomicBool = AtomicBool::new(false);

pub fn echoes() -> bool {
    ECHO.load(Ordering::Relaxed)
}

/// A tab's read chains: one encoder per read, kept across the device's reconnects while it reads the same way.
struct Reads {
    slim: String,
    chains: HashMap<String, ReadEncoder>,
}

static READS: LazyLock<Mutex<HashMap<u64, Reads>>> = LazyLock::new(Mutex::default);

fn reads() -> std::sync::MutexGuard<'static, HashMap<u64, Reads>> {
    READS.relock()
}

/// A new encoder's own id: a device keeps its copies across a reconnect, and a new encoder must never name one.
fn epoch() -> String {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes).expect("the system's random generator failed");
    crate::uuid_v4(bytes)
}

/// A read's answer as the asking connection reads it: `None` when it goes as it is (no chain for this command, a
/// device that did not ask, or a tail read of an unchanged transcript, which names no page: the chain stays on the
/// last page sent, so the next page that changed is still a delta of it).
pub fn encode_read(
    tab: u64,
    slim: &Map<String, Value>,
    command: &Value,
    data: Option<&Value>,
    fresh: bool,
) -> Option<Value> {
    let (key, needs) = encoded_read_key(command)?;
    if !js::truthy(slim.get(needs)) {
        return None;
    }
    if data.and_then(|data| data.get("unchanged")) == Some(&Value::Bool(true)) {
        return None;
    }
    let slim_key = js::stringify(&Value::Object(slim.clone()));
    let mut reads = reads();
    let tab_reads = reads.entry(tab).or_insert_with(|| Reads {
        slim: slim_key.clone(),
        chains: HashMap::new(),
    });
    if tab_reads.slim != slim_key {
        *tab_reads = Reads {
            slim: slim_key,
            chains: HashMap::new(),
        };
    }
    let shifts = js::truthy(slim.get("shiftedReads"));
    let fields = needs == "rosterReads" || needs == "jobsReads";
    let encoder = tab_reads
        .chains
        .entry(key)
        .or_insert_with(|| ReadEncoder::new(epoch(), shifts, fields));
    Some(encoder.encode(data, fresh))
}

/// The tab ended: its read chains go.
pub fn forget_reads(tab: u64) {
    reads().remove(&tab);
}

#[derive(Deserialize)]
struct ReadParams {
    tab: u64,
    slim: Map<String, Value>,
    command: Value,
    #[serde(default)]
    fresh: bool,
}

fn read(call: Call) -> crate::server::Answer {
    crate::server::at_once(answer_read(&call))
}

/// Encoded in the call's own turn: two reads of one chain encode in the order main asked them.
fn answer_read(call: &Call) -> Result<Reply, Fault> {
    let params: ReadParams = call.params()?;
    let data = call
        .bin
        .as_deref()
        .map(serde_json::from_slice::<Value>)
        .transpose()
        .map_err(Fault::invalid_params)?;
    let encoded = encode_read(
        params.tab,
        &params.slim,
        &params.command,
        data.as_ref(),
        params.fresh,
    );
    let text = match encoded {
        Some(encoded) => format!(r#"{{"data":{}}}"#, js::stringify(&encoded)),
        None => "{}".into(),
    };
    let result = RawValue::from_string(text).map_err(Fault::internal)?;
    Ok(Reply { result, bin: None })
}

pub fn register(registry: &mut Registry) {
    registry.add("remote.host.read", read);
    registry.add_push("remote.host.echo", |push| {
        let on = serde_json::from_str::<Map<String, Value>>(push.params.get())
            .ok()
            .and_then(|params| params.get("on").and_then(Value::as_bool))
            .unwrap_or(false);
        ECHO.store(on, Ordering::Relaxed);
    });
}

#[cfg(test)]
#[path = "host_tabs_tests.rs"]
mod tests;
