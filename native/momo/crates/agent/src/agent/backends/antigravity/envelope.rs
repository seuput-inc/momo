//! agy can append a restored prompt to an answer inside agent chunks, even
//! without a newline ("NO_REPLYrestore user <USER_REQUEST>…"). Only hold a
//! possible opener between chunks. Never accumulate the private payload.

use super::AgentEvent;

const OPENERS: &[&str] = &[
    "<USER_REQUEST>",
    "<ADDITIONAL_METADATA>",
    "<USER_SETTINGS_CHANGE>",
    "<SYSTEM_MESSAGE>",
    "The following is a <SYSTEM_MESSAGE>",
    "[momo-mail:",
];

enum Boundary {
    Envelope(usize),
    Incomplete(usize),
}

#[derive(Debug, Default, Clone, Copy)]
enum Code {
    #[default]
    Prose,
    Span(usize),
    // A backtick in the info string would make this an inline span instead.
    FenceOpen(usize),
    Fence(u8, usize),
}

/// Delimiters may span chunks. Count the run until its first non-matching byte,
/// so that byte (including an opener immediately after inline code) sees the new state.
#[derive(Debug, Default, Clone, Copy)]
struct Markdown {
    code: Code,
    run: Option<(u8, usize)>,
    indent: usize,
    line_has_text: bool,
    after_cr: bool,
    closing_fence: bool,
    escaped: bool,
}

impl Markdown {
    fn accepts_opener(&mut self, byte: u8) -> bool {
        let crlf = self.after_cr && byte == b'\n';
        self.after_cr = byte == b'\r';
        if crlf {
            return false;
        }
        if let Some((marker, width)) = &mut self.run
            && *marker == byte
        {
            *width += 1;
            return false;
        }
        if let Some((marker, width)) = self.run.take() {
            match self.code {
                Code::Prose if self.indent <= 3 && width >= 3 => {
                    self.code = if marker == b'`' {
                        Code::FenceOpen(width)
                    } else {
                        Code::Fence(marker, width)
                    };
                }
                Code::Prose if marker == b'`' => self.code = Code::Span(width),
                Code::FenceOpen(n) | Code::Span(n) if marker == b'`' => {
                    self.code = if width == n {
                        Code::Prose
                    } else {
                        Code::Span(n)
                    };
                }
                Code::Fence(mark, n) if self.indent <= 3 && mark == marker && width >= n => {
                    self.closing_fence = true;
                }
                _ => {}
            }
            self.indent = 4;
        }
        if matches!(byte, b'\r' | b'\n') {
            self.code = match self.code {
                Code::FenceOpen(n) => Code::Fence(b'`', n),
                Code::Span(_) if !self.line_has_text => Code::Prose,
                Code::Fence(..) if self.closing_fence => Code::Prose,
                code => code,
            };
            self.closing_fence = false;
            self.line_has_text = false;
            self.indent = 0;
            self.escaped = false;
            return false;
        }
        // agy can append an envelope directly to a closing fence. Ordinary
        // non-whitespace here invalidates the close and stays inside the fence.
        let accepts = self.closing_fence || matches!(self.code, Code::Prose);
        if !matches!(byte, b' ' | b'\t') {
            self.closing_fence = false;
            self.line_has_text = true;
        }
        if !self.escaped && (byte == b'`' || (byte == b'~' && self.indent <= 3)) {
            self.run = Some((byte, 1));
            return false;
        }
        self.indent = if byte == b' ' && self.indent < 4 {
            self.indent + 1
        } else {
            4
        };
        self.escaped = !self.escaped && byte == b'\\' && matches!(self.code, Code::Prose);
        accepts
    }
}

fn boundary(text: &str, markdown: &mut Markdown) -> Option<Boundary> {
    for (at, byte) in text.bytes().enumerate() {
        // A pending suffix is scanned again with the next chunk. Restore the
        // state before its first byte, including a possible closing run.
        let before = *markdown;
        if !markdown.accepts_opener(byte) || !matches!(byte, b'r' | b'<' | b'[' | b'T') {
            continue;
        }
        let tail = &text[at..];
        let candidate = if let Some(rest) = tail.strip_prefix("restore") {
            // "restore user settings" is prose. Wait for a protocol opener.
            let rest = rest.trim_start();
            if "user".starts_with(rest) {
                *markdown = before;
                return Some(Boundary::Incomplete(at));
            }
            rest.strip_prefix("user").unwrap_or(rest).trim_start()
        } else {
            tail
        };
        if OPENERS.iter().any(|open| candidate.starts_with(open)) {
            return Some(Boundary::Envelope(at));
        }
        if "restore".starts_with(tail) || OPENERS.iter().any(|open| open.starts_with(candidate)) {
            *markdown = before;
            return Some(Boundary::Incomplete(at));
        }
    }
    None
}

pub(crate) fn clean_saved_reply(text: &mut String) {
    if let Some(Boundary::Envelope(at)) = boundary(text, &mut Markdown::default()) {
        text.truncate(at);
    }
}

#[derive(Debug, Default)]
struct Filter {
    pending: String,
    index: Option<u32>,
    suppressed: bool,
    markdown: Markdown,
}

impl Filter {
    fn keep(&mut self, text: &mut String, index: Option<u32>) -> bool {
        if self.suppressed {
            return false;
        }
        if !self.pending.is_empty() {
            self.pending.push_str(text);
            *text = std::mem::take(&mut self.pending);
        }
        match boundary(text, &mut self.markdown) {
            Some(Boundary::Envelope(at)) => {
                self.suppressed = true;
                text.truncate(at);
            }
            Some(Boundary::Incomplete(at)) => {
                self.pending = text.split_off(at);
                self.index = index;
            }
            None => {}
        }
        !text.is_empty()
    }
}

#[derive(Debug, Default)]
pub(super) struct Output {
    answer: Filter,
    thought: Filter,
}

impl Output {
    pub(super) fn filter(&mut self, events: &mut Vec<AgentEvent>) {
        events.retain_mut(|event| match event {
            AgentEvent::TextDelta { text, block_index } => self.answer.keep(text, *block_index),
            AgentEvent::ThinkingDelta { text, block_index } => {
                self.thought.keep(text, *block_index)
            }
            _ => true,
        });
        if !self.thought.pending.is_empty()
            && let Some(at) = events
                .iter()
                .position(|event| matches!(event, AgentEvent::TextDelta { .. }))
        {
            events.insert(
                at,
                AgentEvent::ThinkingDelta {
                    text: std::mem::take(&mut self.thought.pending),
                    block_index: self.thought.index,
                },
            );
        }
        if let Some(at) = events.iter().position(|event| {
            matches!(
                event,
                AgentEvent::ToolCallStarted { .. }
                    | AgentEvent::ApprovalRequested { .. }
                    | AgentEvent::TurnFinished { .. }
            )
        }) {
            events.splice(at..at, self.finish());
        }
    }

    // An ordinary word can end in a partial match. Emit it before closing the step.
    pub(super) fn finish(&mut self) -> impl Iterator<Item = AgentEvent> + use<> {
        let Self { answer, thought } = std::mem::take(self);
        [
            (!thought.pending.is_empty()).then_some(AgentEvent::ThinkingDelta {
                text: thought.pending,
                block_index: thought.index,
            }),
            (!answer.pending.is_empty()).then_some(AgentEvent::TextDelta {
                text: answer.pending,
                block_index: answer.index,
            }),
        ]
        .into_iter()
        .flatten()
    }
}
