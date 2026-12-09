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

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use tokio::time::Instant;

use super::codec::MAX_FRAME_BYTES;
use super::events::delta::{ReadEncoder, encoded_read_key};
use super::events::encoder::{BATCH_INTERVAL, EVENTS, Options, SUBAGENT_FRAME, Sender};
use super::events::js;
use crate::server::{Call, Fault, Registry, Reply};

/// What main asks of a host link's tabs, in the order of the link's other commands.
#[derive(Debug)]
pub enum TabCommand {
    /// The device's hello: what it reads beyond whole frames (`LinkSlim`). Sent before main hears of the link.
    Slim(Value),
    /// One tab event; `arg` is its argument's JSON, `None` for `undefined`.
    Event {
        tab: u64,
        rtab: String,
        name: String,
        arg: Option<Vec<u8>>,
    },
    /// A response the omp is about to give: the subagent frames held back for a batch leave first.
    Flush { tab: u64 },
    /// The tab left this link (its device is away or back on another, or it ended): what it holds back is not sent.
    Drop { tab: u64 },
}

/// What one tab sent on this link.
#[derive(Debug)]
struct Wire {
    rtab: String,
    sender: Option<Sender>,
    /// The last `commandsUpdate` list (JSON): stock repeats an unchanged list, which goes no further.
    commands: Option<Option<Vec<u8>>>,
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
            TabCommand::Event {
                tab,
                rtab,
                name,
                arg,
            } => self.event(tab, rtab, &name, arg, now, out),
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

    fn event(
        &mut self,
        tab: u64,
        rtab: String,
        name: &str,
        arg: Option<Vec<u8>>,
        now: Instant,
        out: &mut dyn FnMut(Vec<u8>),
    ) {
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
        let text = arg.as_deref().map(String::from_utf8_lossy);
        let Some(options) = self.options else {
            send_tab_event(&wire.rtab, name, text.as_deref(), out);
            return;
        };
        let sender = wire.sender.get_or_insert_with(|| Sender::new(options));
        let mut send = encoded(&wire.rtab, out);
        match name {
            EVENTS | SUBAGENT_FRAME => {
                let Some(Ok(value)) = text.as_deref().map(serde_json::from_str::<Value>) else {
                    eprintln!(
                        "momo-core: [remote-host] dropped tab.event {name}: no JSON argument"
                    );
                    return;
                };
                if name == EVENTS {
                    let Value::Array(batch) = value else {
                        eprintln!("momo-core: [remote-host] dropped tab.event events: not a batch");
                        return;
                    };
                    sender.events(&batch, &mut send);
                } else if let Some(generation) = sender.subagent_frame(value, &mut send) {
                    self.timers.push((now + BATCH_INTERVAL, tab, generation));
                }
            }
            _ => {
                // The subagent frames held back for a batch came first and leave first.
                sender.flush(&mut send);
                drop(send);
                send_tab_event(&wire.rtab, name, text.as_deref(), out);
            }
        }
    }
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
    READS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A new encoder's own id: a device keeps its copies across a reconnect, and a new encoder must never name one.
fn epoch() -> String {
    let mut bytes = [0u8; 16];
    crate::sys::random(&mut bytes).expect("the system's random generator failed");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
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
        .map_err(|error| Fault::new("invalid_params", error.to_string()))?;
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
    let result =
        RawValue::from_string(text).map_err(|error| Fault::new("internal", error.to_string()))?;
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
