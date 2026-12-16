//! What a window and a device both receive of the live stream (was `src/main/message-update-slim.ts`,
//! `frame-bookkeeping.ts` and `subagent-frames.ts`'s `slimSubagentFrame`).
//!
//! omp's default `set_event_filter` (messageUpdates "full") attaches the whole accumulated message to every streaming
//! `message_update`, twice (`message` and `assistantMessageEvent.partial`): O(reply²) over a run. The renderer reads
//! `message.role`/`timestamp`, the provider's `message.usage`, the snapshot's text/thinking blocks on the first update of
//! a message it missed the start of, and for `toolcall_delta` the toolCall block at `partial.content[contentIndex]` (its
//! id, name and intent). So the first update of each message goes whole and every later one reduced ([`slim_message_update`]).
//! Kept over stock's own delta projection (`modes/rpc/rpc-session-events`), which drops every snapshot: a renderer that
//! joins mid-stream needs the first one.
//!
//! A running call's `tool_execution_update` has the same shape: stock's bash, eval and task tools send the call's whole
//! output so far on each update, so a minute of build log is O(log²) on the way to the windows. [`PageOutputs`] sends a
//! tab's windows what follows the output they already hold instead (`src/shared/tool-output-delta.ts` rebuilds it).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use serde_json::{Map, Value, json};

use super::js;
use super::refs::{OUTPUT, continuation_of, is_terminal_end, output_text};

/// Reduce one `message_update` to the fields the renderer reads after the first update of its message.
pub fn slim_message_update(event: &Value) -> Value {
    let Some(base) = event.as_object() else {
        return event.clone();
    };
    let source = js::field(Some(event), "message");
    let mut message = Map::new();
    for key in ["role", "timestamp", "usage"] {
        if let Some(value) = js::field(source, key) {
            message.insert(key.into(), value.clone());
        }
    }
    let stream = base.get("assistantMessageEvent").and_then(Value::as_object);
    let empty = Map::new();
    let stream = stream.unwrap_or(&empty);
    let mut increment = js::without(
        stream,
        &["partial", "content", "toolCall", "message", "error"],
    );
    if let Some(partial) = reduced_partial(stream) {
        js::set(&mut increment, "partial", partial);
    }
    Value::Object(js::replaced(
        base,
        vec![
            ("message", Value::Object(message)),
            ("assistantMessageEvent", Value::Object(increment)),
        ],
    ))
}

/// The two kinds of increment that read a block from the duplicate snapshot.
fn reduced_partial(stream: &Map<String, Value>) -> Option<Value> {
    let partial = stream.get("partial");
    let index = js::index_of(stream.get("contentIndex"));
    if js::truthy(partial)
        && let Some(blocks) = js::field(partial, "content").and_then(Value::as_array)
        && let Some(block) = index.and_then(|index| blocks.get(index))
        && let Some(index) = index
    {
        let kind = stream.get("type").and_then(Value::as_str);
        let reduced = match (kind, js::type_of(block)) {
            (Some("toolcall_delta"), Some("toolCall")) => {
                let mut call = Map::new();
                call.insert("type".into(), json!("toolCall"));
                for key in ["id", "name", "intent"] {
                    if let Some(value) = block.get(key) {
                        call.insert(key.into(), value.clone());
                    }
                }
                call.insert("arguments".into(), json!({}));
                Some(Value::Object(call))
            }
            // Only now does stock know the block is narration (its signature closes it): the renderer moves it to the
            // reply.
            (Some("thinking_end"), Some("thinking")) if js::truthy(block.get("narration")) => {
                let mut thinking = Map::new();
                thinking.insert("type".into(), json!("thinking"));
                if let Some(text) = block.get("thinking") {
                    thinking.insert("thinking".into(), text.clone());
                }
                thinking.insert("narration".into(), Value::Bool(true));
                Some(Value::Object(thinking))
            }
            _ => None,
        };
        if let Some(reduced) = reduced {
            // Sparse on purpose: consumers index by contentIndex; JSON spells the holes as null.
            let mut content = vec![Value::Null; index];
            content.push(reduced);
            let mut wire = Map::new();
            if let Some(role) = js::field(partial, "role") {
                wire.insert("role".into(), role.clone());
            }
            wire.insert("content".into(), Value::Array(content));
            return Some(Value::Object(wire));
        }
    }

    None
}

/// Where a slimmer stands: no message yet, or the message whose first update it sent whole (`None`: one without a
/// timestamp, which stands for itself as `undefined` did).
#[derive(Clone, Debug)]
pub enum Mark {
    NoMessage,
    At(Option<Value>),
}

impl Mark {
    fn is(&self, timestamp: Option<&Value>) -> bool {
        match self {
            Mark::NoMessage => false,
            Mark::At(at) => js::strict_equal(at.as_ref(), timestamp),
        }
    }

    /// `===` of two marks: an object timestamp never equals another.
    pub fn same(&self, other: &Mark) -> bool {
        match (self, other) {
            (Mark::NoMessage, Mark::NoMessage) => true,
            (Mark::At(a), Mark::At(b)) => js::strict_equal(a.as_ref(), b.as_ref()),
            _ => false,
        }
    }
}

fn is_update(event: &Value) -> bool {
    js::type_of(event) == Some("message_update")
}

/// One per receiver of a tab's stream (a window's attachment, a device's link). The first `message_update` of each
/// message it passes keeps the full snapshot, because a receiver that just attached never saw that message's
/// `message_start`; every later update of the same message is slimmed. Messages stream one at a time per session, so
/// the last full message's timestamp is the whole state.
#[derive(Debug)]
pub struct Slimmer {
    full: Mark,
}

impl Default for Slimmer {
    fn default() -> Self {
        Slimmer::new()
    }
}

impl Slimmer {
    pub fn new() -> Slimmer {
        Slimmer {
            full: Mark::NoMessage,
        }
    }

    /// Starts over, as a fresh slimmer (a receiver that needs the snapshot again).
    pub fn reset(&mut self) {
        self.full = Mark::NoMessage;
    }

    /// Where it stands.
    pub fn mark(&self) -> &Mark {
        &self.full
    }

    /// One event as this receiver gets it; `None` when it goes as it is.
    fn slim_one(&mut self, event: &Value) -> Option<Value> {
        if !is_update(event) {
            return None;
        }
        let timestamp =
            js::field(Some(event), "message").and_then(|message| message.get("timestamp"));
        if self.full.is(timestamp) {
            Some(slim_message_update(event))
        } else {
            self.full = Mark::At(timestamp.cloned());
            None
        }
    }

    /// [`Slimmer::slim`] of a batch only this receiver gets: each update it slims is replaced where it stands, and no
    /// other event is copied.
    pub fn slim_owned(&mut self, events: &mut [Value]) {
        for event in events {
            if let Some(slimmed) = self.slim_one(event) {
                *event = slimmed;
            }
        }
    }

    /// The batch as this receiver gets it; borrowed when nothing changed.
    pub fn slim<'a>(&mut self, events: &'a [Value]) -> Cow<'a, [Value]> {
        let mut out: Option<Vec<Value>> = None;
        for (index, event) in events.iter().enumerate() {
            let slimmed = self.slim_one(event);
            match (slimmed, &mut out) {
                (Some(slimmed), None) => {
                    let mut copy = Vec::with_capacity(events.len());
                    copy.extend_from_slice(&events[..index]);
                    copy.push(slimmed);
                    out = Some(copy);
                }
                (Some(slimmed), Some(copy)) => copy.push(slimmed),
                (None, Some(copy)) => copy.push(event.clone()),
                (None, None) => {}
            }
        }
        out.map_or(Cow::Borrowed(events), Cow::Owned)
    }

    /// [`Slimmer::slim`] of a batch several receivers slim one after another: those that stand at the same message get
    /// the very result the first made (`None`: the batch goes as it is), so what is made of it downstream can be made
    /// once too. Once the [`SharedBatch`] is dropped, a result only one group holds is that group's alone
    /// (`Arc::try_unwrap` takes it back without a copy).
    pub fn slim_shared(
        &mut self,
        events: &[Value],
        shared: &mut SharedBatch,
    ) -> Option<Arc<Vec<Value>>> {
        if let Some(known) = shared.kept.iter().find(|batch| batch.from.same(&self.full)) {
            self.full = known.to.clone();
            return known.out.clone();
        }
        let from = self.full.clone();
        let out = match self.slim(events) {
            Cow::Borrowed(_) => None,
            Cow::Owned(out) => Some(Arc::new(out)),
        };
        if shared.kept.len() < BATCH_STARTS_KEPT {
            shared.kept.push(SlimmedBatch {
                from,
                to: self.full.clone(),
                out: out.clone(),
            });
        }
        out
    }
}

/// Starting points kept per batch; the slimmers of one tab almost always stand at the same message.
const BATCH_STARTS_KEPT: usize = 4;

#[derive(Debug)]
struct SlimmedBatch {
    from: Mark,
    to: Mark,
    out: Option<Arc<Vec<Value>>>,
}

/// What one batch became from each starting point; kept beside the batch while its receivers slim it.
#[derive(Debug, Default)]
pub struct SharedBatch {
    kept: Vec<SlimmedBatch>,
}

/// The key of a `tool_execution_update` that numbers its output for a page (`OUTPUT_SEQ` in
/// `src/shared/tool-output-delta.ts`).
pub const OUTPUT_SEQ: &str = "~seq";

/// An output shorter than this (UTF-16 units) always goes whole: its delta would save next to nothing.
const OUTPUT_DELTA_MIN: usize = 256;

/// The running calls one tab's windows are known to hold; past it all are forgotten and their next updates go whole.
const OUTPUT_CALLS_KEPT: usize = 256;

/// A call goes whole again at the latest this many batches after its last whole update (about 16 s of a streaming
/// tab's 32 ms batches): a desktop page that lost pushes without the core knowing (its reload, a lost shell stream)
/// shows the output again in that time even when the output grows slowly.
const OUTPUT_WHOLE_AFTER: u64 = 512;

/// The number of every update a page gets: one counter for the process, started at the clock in microseconds (about
/// 2^51, inside JavaScript's exact integers), so a core that restarts never numbers an update as one before it did.
static OUTPUT_SEQS: LazyLock<AtomicU64> = LazyLock::new(|| {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64);
    AtomicU64::new(now.saturating_mul(1000).max(1))
});

/// What a tab's windows last got of one running call's output.
#[derive(Debug)]
struct PageCall {
    /// The number it went with.
    seq: u64,
    text: Vec<u16>,
    /// The batch the call's last whole update went in, and that update's length.
    whole_batch: u64,
    whole_len: usize,
    /// What the deltas since that whole update added.
    added: usize,
}

/// What a tab's windows get of its running calls' output. The first update of a call that a window may not hold goes
/// whole; a later one whose output continues the last ([`continuation_of`]: the same start, or the last's end after a
/// dropped head) goes as `partialResult.content = {"~output": {base, from, add}}`: `base` the number of the update it
/// continues, `from` where in that update's output the new one picks up, `add` what follows (UTF-16 units, as the
/// link's [`super::refs::OutputEncoder`] counts them). Every encoded update carries its own number (`"~seq"`), so a
/// page that missed one (a reload, a lost stream) sees the gap and waits for the next whole update instead of building
/// on output it does not hold. That one comes at the latest once the deltas added as much as the last whole update
/// held, so the whole updates of a call at most double what was added (O(output) over the call), or
/// [`OUTPUT_WHOLE_AFTER`] batches after the last.
///
/// The encoding depends only on the text sent and never on what the text means, so an output that grows by deltas of
/// its own (an agent lane's) is rebuilt exactly too. The windows of a tab share one encoding: a call goes whole while any
/// of them joined after its last whole update (`joined`, read from [`PageOutputs::batch`] when the window was wired or
/// asked to start over).
#[derive(Debug, Default)]
pub struct PageOutputs {
    calls: HashMap<String, PageCall>,
    /// The batches encoded so far.
    batches: u64,
    /// A test's own numbering, instead of the process's counter.
    seqs: Option<u64>,
}

impl PageOutputs {
    /// Numbers its updates from `first` instead of the process's counter (a test's stable output).
    pub fn numbered_from(first: u64) -> PageOutputs {
        PageOutputs {
            seqs: Some(first),
            ..PageOutputs::default()
        }
    }

    /// The batch the next encoding is: a window that joins now holds the output of no call yet.
    pub fn batch(&self) -> u64 {
        self.batches
    }

    /// One batch for windows of which the last joined at batch `joined`, encoded in place.
    pub fn encode(&mut self, events: &mut [Value], joined: u64) {
        let batch = self.batches;
        self.batches += 1;
        for event in events {
            match js::type_of(event) {
                Some("tool_execution_update") => self.update(event, joined, batch),
                Some("tool_execution_end") => {
                    if let Some(call) = event.get("toolCallId").and_then(Value::as_str) {
                        self.calls.remove(call);
                    }
                }
                _ if is_terminal_end(event) => self.calls.clear(),
                _ => {}
            }
        }
    }

    fn next_seq(&mut self) -> u64 {
        match &mut self.seqs {
            Some(next) => {
                let seq = *next;
                *next += 1;
                seq
            }
            None => OUTPUT_SEQS.fetch_add(1, Ordering::Relaxed),
        }
    }

    fn update(&mut self, event: &mut Value, joined: u64, batch: u64) {
        let Some(call) = event.get("toolCallId").and_then(Value::as_str) else {
            return;
        };
        let call = call.to_owned();
        let Some(text) = page_output(event) else {
            // An output a page could not rebuild from text: the call's next text goes whole.
            self.calls.remove(&call);
            return;
        };
        let text: Vec<u16> = text.encode_utf16().collect();
        let seq = self.next_seq();
        let continued = self
            .calls
            .get(&call)
            .filter(|sent| sent.whole_batch >= joined)
            .and_then(|sent| {
                let from = continuation_of(&sent.text, &text)?;
                let kept = sent.text.len() - from;
                let added = text.len() - kept;
                (text.len() >= OUTPUT_DELTA_MIN
                    && added * 2 <= text.len()
                    && sent.added + added < sent.whole_len
                    && batch - sent.whole_batch < OUTPUT_WHOLE_AFTER)
                    .then_some((sent.seq, from, kept, sent))
            });
        let sent = match continued {
            Some((base, from, kept, sent)) => {
                let (whole_batch, whole_len) = (sent.whole_batch, sent.whole_len);
                let added = sent.added + (text.len() - kept);
                let add = String::from_utf16_lossy(&text[kept..]);
                if let Some(partial) = event
                    .get_mut("partialResult")
                    .and_then(Value::as_object_mut)
                {
                    partial.insert(
                        "content".into(),
                        json!({ OUTPUT: { "base": base, "from": from, "add": add } }),
                    );
                }
                PageCall {
                    seq,
                    text,
                    whole_batch,
                    whole_len,
                    added,
                }
            }
            None => PageCall {
                seq,
                whole_batch: batch,
                whole_len: text.len(),
                added: 0,
                text,
            },
        };
        if !self.calls.contains_key(&call) && self.calls.len() >= OUTPUT_CALLS_KEPT {
            self.calls.clear();
        }
        self.calls.insert(call, sent);
        event[OUTPUT_SEQ] = json!(seq);
    }
}

/// The page's side of [`PageOutputs`] as `src/shared/tool-output-delta.ts` reads it, for tests of what a page rebuilds:
/// an update it cannot rebuild (one it missed the base of) is left out.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub struct PageOutputsReader {
    held: HashMap<String, (u64, Vec<u16>)>,
}

#[cfg(any(test, feature = "test-support"))]
impl PageOutputsReader {
    /// The batch as the page rebuilds it.
    pub fn read(&mut self, events: &[Value]) -> Vec<Value> {
        let mut out = Vec::with_capacity(events.len());
        for event in events {
            let call = event.get("toolCallId").and_then(Value::as_str);
            if js::type_of(event) == Some("tool_execution_end") {
                if let Some(call) = call {
                    self.held.remove(call);
                }
            } else if is_terminal_end(event) {
                self.held.clear();
            }
            let seq = event.get(OUTPUT_SEQ).and_then(Value::as_u64);
            let (Some(seq), Some(call), Some("tool_execution_update")) =
                (seq, call, js::type_of(event))
            else {
                out.push(event.clone());
                continue;
            };
            let call = call.to_owned();
            let mut event = event.clone();
            if let Some(map) = event.as_object_mut() {
                js::delete(map, OUTPUT_SEQ);
            }
            let Some(delta) = event["partialResult"]["content"].get(OUTPUT).cloned() else {
                if let Some(text) = output_text(&event) {
                    self.held.insert(call, (seq, text.encode_utf16().collect()));
                }
                out.push(event);
                continue;
            };
            let base = delta["base"].as_u64();
            let text = match self.held.get(&call) {
                Some((held, text)) if *held == seq => text.clone(),
                Some((held, text)) if Some(*held) == base => {
                    let from = (delta["from"].as_u64().unwrap_or(0) as usize).min(text.len());
                    let mut text = text[from..].to_vec();
                    text.extend(delta["add"].as_str().unwrap_or_default().encode_utf16());
                    text
                }
                _ => continue,
            };
            event["partialResult"]["content"] =
                json!([{"type": "text", "text": String::from_utf16_lossy(&text)}]);
            self.held.insert(call, (seq, text));
            out.push(event);
        }
        out
    }
}

/// The output of an update a page can rebuild from its text alone: one `{type: "text", text}` block, nothing else on it.
fn page_output(event: &Value) -> Option<&str> {
    let text = output_text(event)?;
    let block = js::field(event.get("partialResult"), "content")?
        .as_array()?
        .first()?
        .as_object()?;
    block.keys().eq(["type", "text"]).then_some(text)
}

/// Provider request bookkeeping stock keeps on each assistant message (`resources/gui-bridge/transcript-page.ts`
/// `REQUEST_BOOKKEEPING`): nothing renders it.
pub const REQUEST_BOOKKEEPING: [&str; 3] =
    ["inputTransformations", "requestControls", "contextSnapshot"];

#[test]
fn journal_boundary_first_and_later_tool_deltas_retain_intent() {
    let block = json!({"type":"toolCall","name":"read","id":"c","intent":"Inspect file","arguments":{"path":"large"}});
    let message = json!({"role":"assistant","timestamp":1,"content":[null,block]});
    let mut frame = json!({"type":"message_update","message":message,"assistantMessageEvent":{"type":"toolcall_delta","contentIndex":1,"partial":message}});
    assert!(compact_update(&mut frame));
    for value in [&frame, &slim_message_update(&frame)] {
        let reduced = &value["assistantMessageEvent"]["partial"]["content"][1];
        assert_eq!(reduced["intent"], "Inspect file");
        assert_eq!(reduced["arguments"], json!({}));
    }
}

/// Drop the second copy even on the first update, keeping the complete `message` for a
/// window that joins mid-stream. Only the tool identity and closed narration need a partial.
pub fn compact_update(frame: &mut Value) -> bool {
    let mut changed = false;
    let needs_snapshot = !frame["message"].is_object();
    if let Some(stream) = frame
        .get_mut("assistantMessageEvent")
        .and_then(Value::as_object_mut)
        && stream.contains_key("partial")
    {
        let reduced = reduced_partial(stream);
        let full = match reduced {
            Some(partial) => stream.insert("partial".into(), partial),
            None => stream.shift_remove("partial"),
        };
        // On an increment with no primary message the partial is the only snapshot.
        if needs_snapshot && let Some(snapshot) = full.filter(Value::is_object) {
            frame["message"] = snapshot;
        }
        changed = true;
    }
    if let Some(message) = frame.get_mut("message").and_then(Value::as_object_mut) {
        for key in REQUEST_BOOKKEEPING {
            changed |= message.shift_remove(key).is_some();
        }
    }
    changed
}

/// The message without request bookkeeping; `None` when it carries none.
fn without_request_bookkeeping(message: &Value) -> Option<Value> {
    let map = message.as_object()?;
    REQUEST_BOOKKEEPING
        .iter()
        .any(|key| map.contains_key(*key))
        .then(|| Value::Object(js::without(map, &REQUEST_BOOKKEEPING)))
}

/// A live frame without the bookkeeping on the messages it carries, and a `turn_end` with its type alone: its message
/// and tool results were each already sent by their own events. `None` when the frame stays as it is.
pub fn without_frame_bookkeeping(frame: &Value) -> Option<Value> {
    let map = frame.as_object()?;
    if js::type_of(frame) == Some("turn_end")
        && (map.contains_key("message") || map.contains_key("toolResults"))
    {
        return Some(Value::Object(js::without(map, &["message", "toolResults"])));
    }
    let mut fields: Vec<(&str, Value)> = Vec::new();
    if let Some(slim) = map.get("message").and_then(without_request_bookkeeping) {
        fields.push(("message", slim));
    }
    if let Some(messages) = map.get("messages").and_then(Value::as_array) {
        let slim: Vec<Option<Value>> = messages.iter().map(without_request_bookkeeping).collect();
        if slim.iter().any(Option::is_some) {
            let messages = messages
                .iter()
                .zip(slim)
                .map(|(message, slim)| slim.unwrap_or_else(|| message.clone()))
                .collect();
            fields.push(("messages", Value::Array(messages)));
        }
    }
    if let Some(stream) = map.get("assistantMessageEvent").and_then(Value::as_object)
        && let Some(partial) = stream.get("partial").and_then(without_request_bookkeeping)
    {
        fields.push((
            "assistantMessageEvent",
            Value::Object(js::with(stream, "partial", partial)),
        ));
    }
    (!fields.is_empty()).then(|| Value::Object(js::replaced(map, fields)))
}

/// A subagent's event reduced to what the renderer reads; `None` for a frame that stays as it is.
pub fn slim_subagent_frame(frame: &Value) -> Option<Value> {
    if js::type_of(frame) != Some("subagent_event") {
        return None;
    }
    let payload = frame.get("payload")?.as_object()?;
    let source = payload.get("event")?;
    let trimmed = without_frame_bookkeeping(source);
    let trimmed_ref = trimmed.as_ref().unwrap_or(source);
    let event = if is_update(trimmed_ref) {
        slim_message_update(trimmed_ref)
    } else {
        trimmed?
    };
    let mut out = Map::new();
    if let Some(kind) = frame.get("type") {
        out.insert("type".into(), kind.clone());
    }
    out.insert(
        "payload".into(),
        Value::Object(js::with(payload, "event", event)),
    );
    Some(Value::Object(out))
}

/// [`slim_subagent_frame`]'s frame, borrowed when unchanged.
pub fn slimmed_subagent_frame(frame: &Value) -> Cow<'_, Value> {
    slim_subagent_frame(frame).map_or(Cow::Borrowed(frame), Cow::Owned)
}

/// What main reads of a batch (`full`: the whole stream, else no `message_update` or `tool_execution_update`): a
/// `message_update` slimmed by `main`, which starts over whenever main missed an update.
pub fn main_copy(full: bool, main: &mut Slimmer, batch: &[Value]) -> Vec<Value> {
    let mut missed = false;
    let mut out = Vec::with_capacity(batch.len());
    for event in batch {
        match event["type"].as_str() {
            Some("message_update" | "tool_execution_update") if !full => missed = true,
            Some("message_update") => {
                out.push(main.slim_one(event).unwrap_or_else(|| event.clone()))
            }
            Some("message_end" | "agent_end") => {
                main.reset();
                out.push(event.clone());
            }
            _ => out.push(event.clone()),
        }
    }
    if missed {
        main.reset();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(call: &str, text: &str) -> Value {
        json!({"type": "tool_execution_update", "toolCallId": call, "toolName": "bash", "args": {"command": "make"},
            "partialResult": {"content": [{"type": "text", "text": text}], "details": {"terminalId": "t1"}}})
    }

    fn start(call: &str) -> Value {
        json!({"type": "tool_execution_start", "toolCallId": call, "toolName": "bash", "args": {"command": "make"}})
    }

    fn end(call: &str, text: &str) -> Value {
        json!({"type": "tool_execution_end", "toolCallId": call, "toolName": "bash",
            "result": {"content": [{"type": "text", "text": text}]}, "isError": false})
    }

    /// `lines` lines of a build log.
    fn log(lines: usize) -> String {
        (0..lines)
            .map(|line| format!("[{line:>3}] Compiling crate-{line} v0.{line}.0\n"))
            .collect()
    }

    /// The last `units` UTF-16 units of `text` (a tool that keeps only the tail of its output).
    fn tail(text: &str, units: usize) -> String {
        let all: Vec<u16> = text.encode_utf16().collect();
        String::from_utf16(&all[all.len().saturating_sub(units)..]).unwrap()
    }

    /// A batch with the batch its last window joined at.
    type Joined = (u64, Vec<Value>);

    /// The streams of the page fixture.
    fn cases() -> Vec<(&'static str, Vec<Joined>)> {
        let wide: Vec<String> = (8..14)
            .map(|lines| {
                (0..lines)
                    .map(|line| format!("빌드 {line}단계 완료 🦀 crate-{line} ✅\n"))
                    .collect()
            })
            .collect();
        let piece =
            "chunk of output that an agent backend sends on its own, never the whole so far\n"
                .repeat(4);
        vec![
            (
                "grows",
                vec![
                    (0, vec![start("c1"), update("c1", &log(8))]),
                    (0, vec![update("c1", &log(9))]),
                    (0, vec![update("c1", &log(10)), update("c1", &log(11))]),
                    (0, vec![update("c1", &log(11))]),
                    (0, vec![update("c1", &log(12)), end("c1", &log(12))]),
                ],
            ),
            (
                "head dropped",
                (10..15)
                    .map(|lines| (0, vec![update("c1", &tail(&log(lines), 300))]))
                    .collect(),
            ),
            (
                "replaced and cut",
                vec![
                    (0, vec![update("c1", &log(10))]),
                    (0, vec![update("c1", &log(11))]),
                    (0, vec![update("c1", &"other output\n".repeat(30))]),
                    (0, vec![update("c1", &"other output\n".repeat(25))]),
                    (0, vec![update("c1", &log(3))]),
                ],
            ),
            (
                "pieces",
                vec![
                    (0, vec![update("c1", &piece)]),
                    (0, vec![update("c1", &format!("{piece}{piece}"))]),
                    (0, vec![update("c1", &piece)]),
                    (
                        0,
                        vec![update("c1", &"another piece of the stream\n".repeat(12))],
                    ),
                ],
            ),
            (
                "a window joins",
                vec![
                    (0, vec![update("c1", &log(8))]),
                    (0, vec![update("c1", &log(9))]),
                    (2, vec![update("c1", &log(10))]),
                    (2, vec![update("c1", &log(11))]),
                ],
            ),
            (
                "wide characters",
                wide.iter()
                    .map(|text| (0, vec![update("c1", text)]))
                    .collect(),
            ),
            (
                "two calls and the run's end",
                vec![
                    (0, vec![update("c1", &log(8)), update("c2", &log(9))]),
                    (0, vec![update("c2", &log(10)), update("c1", &log(9))]),
                    (
                        0,
                        vec![json!({"type": "agent_end", "isTerminal": false, "messages": []})],
                    ),
                    (0, vec![update("c1", &log(10))]),
                    (0, vec![json!({"type": "agent_end", "messages": []})]),
                    (0, vec![update("c1", &log(11))]),
                ],
            ),
            (
                "not text",
                vec![
                    (0, vec![update("c1", &log(8))]),
                    (
                        0,
                        vec![
                            json!({"type": "tool_execution_update", "toolCallId": "c1", "toolName": "task", "args": {},
                            "partialResult": {"content": [], "details": {"progress": 0.5}}}),
                        ],
                    ),
                    (0, vec![update("c1", &log(9))]),
                    (
                        0,
                        vec![
                            json!({"type": "tool_execution_update", "toolCallId": "c1", "toolName": "bash", "args": {},
                            "partialResult": {"content": [{"type": "text", "text": log(10), "cached": true}]}}),
                        ],
                    ),
                    (0, vec![update("c1", &log(11))]),
                    (
                        0,
                        vec![
                            json!({"type": "tool_execution_update", "toolCallId": "c1", "toolName": "bash", "args": {},
                            "partialResult": {"content": [{"type": "text", "text": log(12)}, {"type": "image", "data": "AA==", "mimeType": "image/png"}]}}),
                        ],
                    ),
                ],
            ),
        ]
    }

    const CASES: &str = "src/remote/events/page-output-cases.json";

    /// The fixture `src/shared/tool-output-delta.test.ts` rebuilds: what the encoder sends for each case, numbered from
    /// 1000. `MOMO_WRITE_PAGE_OUTPUT_CASES=1` writes it again.
    #[test]
    fn the_page_fixture_is_what_the_encoder_sends_and_the_page_rebuilds_every_update() {
        let mut streams = Vec::new();
        for (name, batches) in cases() {
            let mut outputs = PageOutputs::numbered_from(1000);
            let mut page = PageOutputsReader::default();
            let mut rows = Vec::new();
            for (joined, events) in batches {
                let mut sent = events.clone();
                outputs.encode(&mut sent, joined);
                assert_eq!(
                    js::stringify(&Value::Array(page.read(&sent))),
                    js::stringify(&Value::Array(events.clone())),
                    "{name}"
                );
                rows.push(json!({"joined": joined, "in": events, "out": sent}));
            }
            streams.push(json!({"name": name, "batches": rows}));
        }
        let fixture = json!({"streams": streams});
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(CASES);
        if std::env::var_os("MOMO_WRITE_PAGE_OUTPUT_CASES").is_some() {
            std::fs::write(
                &path,
                serde_json::to_string_pretty(&fixture).unwrap() + "\n",
            )
            .unwrap();
        }
        let kept: Value = serde_json::from_str(include_str!("page-output-cases.json")).unwrap();
        assert_eq!(
            kept, fixture,
            "{CASES} is stale: MOMO_WRITE_PAGE_OUTPUT_CASES=1 writes it"
        );
        // Each kind of update the fixture holds.
        let sent: Vec<&Value> = fixture["streams"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|stream| stream["batches"].as_array().unwrap())
            .flat_map(|batch| batch["out"].as_array().unwrap())
            .collect();
        let delta = |event: &&Value| event["partialResult"]["content"].get(OUTPUT).is_some();
        assert!(sent.iter().any(delta));
        assert!(sent.iter().any(|event| delta(event) && event["partialResult"]["content"][OUTPUT]["from"] != 0));
        assert!(
            sent.iter()
                .any(|event| event.get(OUTPUT_SEQ).is_some() && !delta(event))
        );
        assert!(sent.iter().any(
            |event| event["type"] == "tool_execution_update" && event.get(OUTPUT_SEQ).is_none()
        ));
    }

    #[test]
    fn a_window_that_joins_or_starts_over_gets_the_whole_output_first() {
        let mut outputs = PageOutputs::numbered_from(1);
        let mut first = vec![update("c1", &log(10))];
        outputs.encode(&mut first, 0);
        let mut second = vec![update("c1", &log(11))];
        outputs.encode(&mut second, 0);
        assert!(second[0]["partialResult"]["content"].get(OUTPUT).is_some());
        let joined = outputs.batch();
        let mut third = vec![update("c1", &log(12))];
        outputs.encode(&mut third, joined);
        assert_eq!(output_text(&third[0]), Some(log(12).as_str()));
        let mut fourth = vec![update("c1", &log(13))];
        outputs.encode(&mut fourth, joined);
        assert_eq!(
            fourth[0]["partialResult"]["content"][OUTPUT]["base"],
            third[0][OUTPUT_SEQ]
        );
    }

    /// A page that missed updates (a lost stream, a reload the core never heard of) shows no output it cannot rebuild,
    /// and the whole output again once it comes whole: after the deltas added as much as the last whole update held.
    #[test]
    fn a_page_that_missed_an_update_waits_for_the_next_whole_one() {
        let mut outputs = PageOutputs::numbered_from(1);
        let mut page = PageOutputsReader::default();
        let mut shown = Vec::new();
        let mut wholes = 0;
        for lines in 10..60 {
            let mut batch = vec![update("c1", &log(lines))];
            outputs.encode(&mut batch, 0);
            if batch[0]["partialResult"]["content"].is_array() {
                wholes += 1;
            }
            // The page lost the stream for the second and third update.
            if lines == 11 || lines == 12 {
                continue;
            }
            for event in page.read(&batch) {
                assert_eq!(output_text(&event), Some(log(lines).as_str()));
                shown.push(lines);
            }
        }
        // It went on with the first whole update after the gap: once the deltas had added the first update's length.
        let resumed = shown[1];
        assert!(resumed > 12 && resumed <= 21, "{shown:?}");
        assert_eq!(shown[1..], (resumed..60).collect::<Vec<_>>()[..]);
        // The whole updates double: 10 lines, 20, 40.
        assert_eq!(wholes, 3);
    }

    #[test]
    fn a_call_goes_whole_again_after_its_batches_run_long() {
        let mut outputs = PageOutputs::numbered_from(1);
        let big = log(400);
        let mut whole_at = Vec::new();
        for batch in 0..1100 {
            let text = format!("{big}{}", "x".repeat(batch));
            let mut events = vec![update("c1", &text)];
            outputs.encode(&mut events, 0);
            if events[0]["partialResult"]["content"].is_array() {
                whole_at.push(batch);
            }
        }
        assert_eq!(
            whole_at,
            [
                0,
                OUTPUT_WHOLE_AFTER as usize,
                2 * OUTPUT_WHOLE_AFTER as usize
            ]
        );
    }

    #[test]
    fn slimming_a_batch_in_place_is_slimming_a_copy() {
        let update = |timestamp: u64, text: &str| {
            json!({"type": "message_update",
                "message": {"role": "assistant", "timestamp": timestamp, "content": [{"type": "text", "text": text}]},
                "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "x",
                    "partial": {"role": "assistant", "content": [{"type": "text", "text": text}]}}})
        };
        let batch = vec![
            update(1, "a"),
            json!({"type": "tool_execution_start", "toolCallId": "c"}),
            update(1, "ab"),
            update(2, "b"),
            update(2, "bc"),
        ];
        let (mut copy, mut owned) = (Slimmer::new(), Slimmer::new());
        let slimmed = copy.slim(&batch).into_owned();
        let mut in_place = batch.clone();
        owned.slim_owned(&mut in_place);
        assert_eq!(in_place, slimmed);
        assert!(copy.mark().same(owned.mark()));
    }
}
