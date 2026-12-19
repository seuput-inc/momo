//! What main reads of a tab's frames (native-rust ledger, "Slim lane stream"). omp's `message_update` carries the whole
//! partial message twice, so main's parse of a reply grew with its square. The lane slims the stream as a host slims it
//! for a device ([`crate::remote::events::slim`]): the first update of each message whole, every later one reduced, and
//! the request bookkeeping left out of an update. Main rebuilds whole events with the link's decoder
//! (`createLinkEventDecoder`, `src/main/sidecar.ts` `#onFrame`) before anything there reads them. A subagent's event
//! stays as omp wrote it: the decoder cannot rebuild its snapshot, and a device older than `slimEvents` gets it whole.
//!
//! The decoder rebuilds a reduced update only on the whole one of its message, so a reduced update never goes where
//! main may lack that whole one: the slimmer starts over at the message's `message_end` and at `agent_end` (as the
//! decoder forgets its base), and when the lane tears its omp down (`Lane::cleanup`), which every command main fences
//! a frame out on (`restart`, `kill`, `sleep`, `dispose`) does first. A new lane (a new core) starts with a new one.

use super::frames::Decoded;
use serde_json::Value;

use crate::remote::events::js;
use crate::remote::events::slim::{Slimmer, without_frame_bookkeeping};

#[derive(Debug, Default)]
pub struct Stream {
    slim: Slimmer,
}

impl Stream {
    /// The next update of every message goes whole.
    pub fn reset(&mut self) {
        self.slim.reset();
    }

    /// Only receivers that read bytes need a wire encoding. The routed pool reads the value
    /// directly and keeps its own slimmer for each viewer, including viewers that just joined.
    pub fn frame(&mut self, frame: &mut Decoded) -> Vec<u8> {
        match frame.ty.as_deref() {
            Some("message_update") => {
                if let std::borrow::Cow::Owned(slimmed) =
                    self.slim.slim(std::slice::from_ref(&frame.value))
                {
                    return js::stringify(&slimmed[0]).into_bytes();
                }
            }
            Some("message_end" | "agent_end") => self.slim.reset(),
            _ => {}
        }
        frame.wire()
    }
}

impl Decoded {
    /// Strip the remaining bookkeeping before handing a value to a receiver. A changed
    /// value invalidates its wire bytes. The stream decoder already compacted updates.
    pub(super) fn prepare(&mut self) {
        if self.ty.as_deref() == Some("message_update") {
            if self.value["assistantMessageEvent"]["partial"]["usage"]["output"].is_u64() {
                crate::remote::events::slim::compact_update(&mut self.value);
            }
        } else if let Some(trimmed) = without_frame_bookkeeping(&self.value) {
            self.value = trimmed;
            self.raw.clear();
        }
    }

    pub(super) fn wire(&mut self) -> Vec<u8> {
        if self.raw.is_empty() {
            js::stringify(&self.value).into_bytes()
        } else {
            std::mem::take(&mut self.raw)
        }
    }
}

/// What a line that may carry bookkeeping names.
const MARKS: [&[u8]; 4] = [
    b"inputTransformations",
    b"requestControls",
    b"contextSnapshot",
    b"turn_end",
];

fn names_bookkeeping(raw: &[u8]) -> bool {
    MARKS
        .iter()
        .any(|mark| memchr::memmem::find(raw, mark).is_some())
}

/// omp's line without the request bookkeeping nobody reads (`without_frame_bookkeeping`): main, its listeners and the
/// link take every frame and answer as the pool does, so main keeps no copy of the rule. The line as omp wrote it when
/// there is none; only a line naming a bookkeeping key or a `turn_end` is parsed.
pub fn without_bookkeeping(raw: Vec<u8>) -> Vec<u8> {
    if !names_bookkeeping(&raw) {
        return raw;
    }
    serde_json::from_slice::<Value>(&raw)
        .ok()
        .and_then(|frame| without_frame_bookkeeping(&frame))
        .map_or(raw, |frame| js::stringify(&frame).into_bytes())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::frames::Decoder;
    use super::{MARKS, Stream, names_bookkeeping, without_bookkeeping};

    fn update(timestamp: u64, kind: &str, text: &str) -> Value {
        let message = json!({
            "role": "assistant", "content": [{ "type": "text", "text": text }], "api": "x", "timestamp": timestamp,
            "usage": { "input": 1 }, "inputTransformations": ["big"],
        });
        json!({
            "type": "message_update", "message": message,
            "assistantMessageEvent": { "type": kind, "contentIndex": 0, "delta": "b", "partial": message },
        })
    }

    fn pass(stream: &mut Stream, frame: &Value) -> Value {
        serde_json::from_slice(&wire(stream, frame.to_string().as_bytes())).unwrap()
    }

    fn wire(stream: &mut Stream, raw: &[u8]) -> Vec<u8> {
        let mut frame = Decoder::default().line(raw).unwrap();
        frame.prepare();
        stream.frame(&mut frame)
    }

    /// The search for a bookkeeping key finds what a window-by-window scan finds, wherever the key sits.
    #[test]
    fn a_bookkeeping_key_is_found_where_a_byte_scan_finds_it() {
        let scan = |raw: &[u8]| {
            MARKS
                .iter()
                .any(|mark| raw.windows(mark.len()).any(|window| window == *mark))
        };
        let mut lines: Vec<Vec<u8>> = ["", "t", "turn_en", "TURN_END", "turn_\nend", "턴 끝"]
            .iter()
            .map(|text| text.as_bytes().to_vec())
            .collect();
        lines.push(vec![0xff; 300]);
        for mark in MARKS {
            for at in [0, 1, 15, 16, 31, 32, 63, 64, 255] {
                for tail in [0, 1, 40] {
                    // A near miss right before the key: its first half.
                    let mut line = vec![b'x'; at];
                    line.extend_from_slice(&mark[..mark.len() / 2]);
                    let cut = line.len() + mark.len() - 1;
                    line.extend_from_slice(mark);
                    line.extend(std::iter::repeat_n(b'x', tail));
                    lines.push(line[..cut].to_vec());
                    lines.push(line);
                }
            }
        }
        let found = lines.iter().filter(|line| scan(line)).count();
        assert!(found > 0 && found < lines.len());
        for line in lines {
            assert_eq!(names_bookkeeping(&line), scan(&line), "{line:?}");
        }
        // Only the line that names a key loses it. A huge line without one keeps its bytes.
        let kept = format!(
            r#"{{ "type": "message_end", "data": "{}" }}"#,
            "A".repeat(1 << 20)
        );
        assert_eq!(
            without_bookkeeping(kept.clone().into_bytes()),
            kept.into_bytes()
        );
        let ended =
            br#"{"type":"message_end","message":{"role":"assistant","requestControls":{}}}"#;
        assert_eq!(
            without_bookkeeping(ended.to_vec()),
            br#"{"type":"message_end","message":{"role":"assistant"}}"#
        );
    }

    #[test]
    fn a_late_viewer_gets_the_only_snapshot_and_tool_deltas_stay_incremental() {
        let mut first = Stream::default();
        let mut late = Stream::default();
        let raw = br#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"b","partial":{"timestamp":1,"role":"assistant","content":[{"type":"text","text":"ab"}],"requestControls":{}}}}"#;
        let only = Decoder::default().line(raw).unwrap().value;
        assert_eq!(only["message"]["content"][0]["text"], "ab");
        assert!(only["message"].get("requestControls").is_none());
        assert!(only["assistantMessageEvent"].get("partial").is_none());
        pass(&mut first, &only);
        let mut event = update(1, "toolcall_delta", "ab");
        let block = json!({"type":"toolCall","id":"t","name":"read","arguments":{"path":"file"}});
        event["message"]["content"][0] = block.clone();
        event["assistantMessageEvent"]["partial"] = event["message"].clone();
        let mut arguments = String::new();
        for delta in [r#"{"path":"#, r#""file"}"#] {
            event["assistantMessageEvent"]["delta"] = json!(delta);
            let incremental = pass(&mut first, &event);
            assert!(incremental["message"].get("content").is_none());
            assert_eq!(
                incremental["assistantMessageEvent"]["partial"]["content"][0]["id"],
                "t"
            );
            arguments.push_str(
                incremental["assistantMessageEvent"]["delta"]
                    .as_str()
                    .unwrap(),
            );
        }
        assert_eq!(
            serde_json::from_str::<Value>(&arguments).unwrap(),
            block["arguments"]
        );
        assert_eq!(pass(&mut late, &event)["message"]["content"][0], block);
        let unknown = br#"{ "type": "future_event", "partial": {"unrecognized": true} }"#;
        assert_eq!(wire(&mut first, unknown), unknown);
    }

    #[test]
    fn first_snapshot_keeps_one_copy_and_only_the_block_needed_by_a_delta() {
        let mut stream = Stream::default();
        let text = "x".repeat(128 * 1024);
        let first = pass(&mut stream, &update(1, "text_delta", &text));
        assert_eq!(first["message"]["content"][0]["text"], text);
        assert!(first["assistantMessageEvent"].get("partial").is_none());
        assert!(first.to_string().len() < text.len() + 512);

        for (kind, block, expected) in [
            (
                "toolcall_delta",
                json!({"type":"toolCall","id":"abc","name":"read","arguments":{"a":1}}),
                json!({"type":"toolCall","id":"abc","name":"read","arguments":{}}),
            ),
            (
                "thinking_end",
                json!({"type":"thinking","thinking":"plan","narration":true,"signature":"omit"}),
                json!({"type":"thinking","thinking":"plan","narration":true}),
            ),
        ] {
            stream.reset();
            let mut event = update(2, kind, "text");
            event["message"]["content"]
                .as_array_mut()
                .unwrap()
                .push(block);
            event["assistantMessageEvent"]["contentIndex"] = json!(1);
            event["assistantMessageEvent"]["partial"] = event["message"].clone();
            for _ in 0..2 {
                let sent = pass(&mut stream, &event);
                assert_eq!(
                    sent["assistantMessageEvent"]["partial"],
                    json!({"role":"assistant","content":[null, expected]})
                );
            }
        }
    }

    #[test]
    fn the_first_update_of_a_message_goes_whole_without_bookkeeping_and_the_rest_reduced() {
        let mut stream = Stream::default();
        let first = pass(&mut stream, &update(7, "text_start", "a"));
        assert_eq!(
            first["message"]["content"],
            json!([{ "type": "text", "text": "a" }])
        );
        assert_eq!(first["message"]["api"], "x");
        assert!(first["message"].get("inputTransformations").is_none());
        assert!(
            first["assistantMessageEvent"]["partial"]
                .get("inputTransformations")
                .is_none()
        );
        let next = pass(&mut stream, &update(7, "text_delta", "ab"));
        assert_eq!(
            next,
            json!({
                "type": "message_update",
                "message": { "role": "assistant", "timestamp": 7, "usage": { "input": 1 } },
                "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "b" },
            })
        );
    }

    #[test]
    fn a_frame_with_nothing_to_slim_crosses_as_omp_wrote_it() {
        let mut stream = Stream::default();
        let raw = br#"{ "type": "message_update", "message": {"role":"assistant","content":[],"timestamp":1}, "assistantMessageEvent": {"type":"start","contentIndex":0} }"#;
        assert_eq!(wire(&mut stream, raw), raw);
        let raw = br#"{ "type": "tool_execution_update", "toolCallId": "t" }"#;
        assert_eq!(wire(&mut stream, raw), raw);
    }

    #[test]
    fn a_message_end_agent_end_or_reset_sends_the_next_update_whole_again() {
        for end in [
            Some(json!({ "type": "message_end", "message": {} })),
            Some(json!({ "type": "agent_end", "messages": [] })),
            None,
        ] {
            let mut stream = Stream::default();
            pass(&mut stream, &update(7, "text_start", "a"));
            match &end {
                Some(end) => {
                    pass(&mut stream, end);
                }
                None => stream.reset(),
            }
            let again = pass(&mut stream, &update(7, "text_delta", "ab"));
            assert_eq!(again["message"]["content"][0]["text"], "ab", "{end:?}");
        }
    }

    #[test]
    fn a_subagent_event_crosses_as_omp_wrote_it_and_leaves_the_tabs_slimmer_alone() {
        let mut stream = Stream::default();
        pass(&mut stream, &update(3, "text_start", "a"));
        let frame = json!({ "type": "subagent_event", "payload": { "id": "0-Explore", "event": update(3, "text_delta", "ab") } });
        let raw = frame.to_string().into_bytes();
        assert_eq!(wire(&mut stream, &raw), raw);
        let own = pass(&mut stream, &update(3, "text_delta", "ab"));
        assert!(own["message"].get("content").is_none());
    }

    #[test]
    fn a_line_loses_its_bookkeeping_and_a_turn_end_its_copies_else_it_crosses_as_omp_wrote_it() {
        let end = json!({ "type": "message_end", "message": { "role": "assistant", "requestControls": {} } });
        let out: Value =
            serde_json::from_slice(&without_bookkeeping(end.to_string().into_bytes())).unwrap();
        assert_eq!(
            out,
            json!({ "type": "message_end", "message": { "role": "assistant" } })
        );
        let turn = json!({ "type": "turn_end", "message": {}, "toolResults": [] });
        let out: Value =
            serde_json::from_slice(&without_bookkeeping(turn.to_string().into_bytes())).unwrap();
        assert_eq!(out, json!({ "type": "turn_end" }));
        let answer =
            json!({ "type": "response", "success": true, "data": { "inputTransformations": [] } });
        let raw = answer.to_string().into_bytes();
        assert_eq!(without_bookkeeping(raw.clone()), raw);
        let plain = br#"{ "type": "agent_start" }"#.to_vec();
        assert_eq!(without_bookkeeping(plain.clone()), plain);
    }
}
