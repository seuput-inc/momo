//! The schedule shapes accepted on a paired link. Object projection drops unknown fields at every
//! depth (including a local draft's wakeSession). The service still applies its own save rules.

use super::super::codec::scan;
use serde_json::Value;
use std::collections::HashMap;

use Shape::{Array, Bool, Choice, Dictionary, Integer, Nullable, Number, Optional, Tagged, Text};

type Fields = &'static [(&'static str, Shape)];

enum Shape {
    Text(usize, usize),
    Bool,
    True,
    Number,
    Integer,
    Choice(&'static [&'static str]),
    Nullable(&'static Shape),
    Array(&'static Shape, usize),
    Dictionary(&'static Shape),
    Optional(&'static Shape),
    Object(Fields),
    Extend(&'static Shape, &'static Shape),
    Tagged(&'static str, Fields),
}

impl Shape {
    /// Copy only declared members from the validated wire JSON. The link scanner sees the same
    /// last key and UTF-16 units as JSON.parse, without decoding discarded subtrees into Rust values.
    fn project(&self, raw: scan::Value<'_>, out: &mut Vec<u8>) -> Option<()> {
        let bytes = raw.raw();
        match self {
            Text(min, max) => {
                if bytes.first() != Some(&b'"') {
                    return None;
                }
                // Zod's string limits count Unicode code points. A lone surrogate counts once.
                if *min != 0 || *max != ANY {
                    let length = char::decode_utf16(raw.string()?)
                        .take(max.saturating_add(1))
                        .count();
                    if !(*min..=*max).contains(&length) {
                        return None;
                    }
                }
            }
            Bool if bytes == b"true" || bytes == b"false" => {}
            Self::True if bytes == b"true" => {}
            Number if raw.number()?.is_finite() => {}
            Integer => {
                let n = raw.number()?;
                if n.fract() != 0.0 || n.abs() > 9_007_199_254_740_991.0 {
                    return None;
                }
            }
            Choice(names) if names.iter().any(|name| string_is(raw, name)) => {}
            Nullable(_) if bytes == b"null" => {}
            Nullable(shape) | Optional(shape) => return shape.project(raw, out),
            Array(shape, max) if raw.is_array() => {
                out.push(b'[');
                for (idx, item) in raw.items().enumerate() {
                    if idx >= *max {
                        return None;
                    }
                    if idx > 0 {
                        out.push(b',');
                    }
                    shape.project(item, out)?;
                }
                out.push(b']');
                return Some(());
            }
            Dictionary(shape) if raw.is_object() => {
                out.push(b'{');
                // JSON.parse keeps the last value at a key's original insertion position.
                let mut positions = HashMap::new();
                let mut entries = Vec::new();
                for (key, value) in raw.entries().filter(|(k, _)| !scan::key_is(k, "__proto__")) {
                    let index = positions
                        .entry(scan::unescape(key))
                        .or_insert(entries.len());
                    if *index == entries.len() {
                        entries.push((key, value));
                    } else {
                        entries[*index] = (key, value);
                    }
                }
                for (key, value) in entries {
                    member(out, key);
                    shape.project(value, out)?;
                }
                out.push(b'}');
                return Some(());
            }
            Self::Object(_) | Self::Extend(..) | Tagged(..) if raw.is_object() => {
                out.push(b'{');
                self.members(raw, out)?;
                out.push(b'}');
                return Some(());
            }
            _ => return None,
        }
        out.extend_from_slice(bytes);
        Some(())
    }

    fn members(&self, raw: scan::Value<'_>, out: &mut Vec<u8>) -> Option<()> {
        match self {
            Self::Object(fields) => {
                // Skip each incoming subtree once, including large unknowns, then emit in schema order.
                let mut values = vec![None; fields.len()];
                for (key, value) in raw.entries() {
                    if let Some(index) = fields.iter().position(|(name, _)| scan::key_is(key, name))
                    {
                        values[index] = Some(value);
                    }
                }
                for ((key, shape), value) in fields.iter().zip(values) {
                    if let Some(value) = value {
                        member(out, key.as_bytes());
                        shape.project(value, out)?;
                    } else if !matches!(shape, Optional(_)) {
                        return None;
                    }
                }
            }
            Self::Extend(base, extra) => {
                base.members(raw, out)?;
                extra.members(raw, out)?;
            }
            Tagged(tag, variants) => {
                let value = raw.get(tag)?;
                let (_, variant) = variants.iter().find(|(name, _)| string_is(value, name))?;
                member(out, tag.as_bytes());
                out.extend_from_slice(value.raw());
                variant.members(raw, out)?;
            }
            _ => return None,
        }
        Some(())
    }

    fn bytes(&self, raw: scan::Value<'_>) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        self.project(raw, &mut out)?;
        Some(out)
    }

    #[cfg(test)]
    fn read(&self, raw: &Value) -> Option<Value> {
        let bytes = serde_json::to_vec(raw).ok()?;
        serde_json::from_slice(&self.bytes(scan::Value::root(&bytes)?)?).ok()
    }
}

/// A schema key is ASCII, a dictionary key is already escaped on the wire.
fn member(out: &mut Vec<u8>, key: &[u8]) {
    if out.last() != Some(&b'{') {
        out.push(b',');
    }
    out.push(b'"');
    out.extend_from_slice(key);
    out.extend_from_slice(b"\":");
}

fn string_is(raw: scan::Value<'_>, name: &str) -> bool {
    let token = raw.raw();
    token.len() >= 2 && token[0] == b'"' && scan::key_is(&token[1..token.len() - 1], name)
}

// Wire field names stay in the same spelling as the paired page's contract.
macro_rules! object {
    ($($name:ident: $shape:expr),* $(,)?) => {
        Shape::Object(&[$((stringify!($name), $shape)),*])
    };
}

const ANY: usize = usize::MAX;
const STRING: Shape = Text(0, ANY);
const SHORT: Shape = Text(0, 200);
const PATH: Shape = Text(0, 4096);
const ID: Shape = Text(1, 200);
const SENDER: Shape = Choice(&[
    "standard",
    "github",
    "sentry",
    "linear",
    "pagerduty",
    "stripe",
]);
const OUTCOME: Shape = Choice(&["event_matched", "deadline_expired"]);
const THINKING: Shape = Choice(&[
    "off", "minimal", "low", "medium", "high", "xhigh", "max", "auto",
]);
const GITHUB_EVENTS: &[&str] = &[
    "pull_request",
    "pr_merged",
    "pr_closed",
    "issue",
    "issue_closed",
    "comment",
    "labeled",
    "ci_failure",
    "ci_passed",
    "workflow_finished",
    "release",
    "push",
];
const SESSION_EVENTS: &[&str] = &["done", "failed", "waiting"];
const CONCLUSION: Shape = Choice(&[
    "success",
    "failure",
    "cancelled",
    "timed_out",
    "action_required",
    "neutral",
    "skipped",
    "stale",
    "startup_failure",
]);

const FILTER: Shape = object! {
    path: SHORT, op: Choice(&["=", "!=", "contains", "exists", "!exists"]),
    values: Optional(&Array(&SHORT, 10)),
};
const WEBHOOK: Shape = object! {
    key: SHORT, previousKey: Optional(&object! { key: SHORT, until: Text(0, 40) }),
    signedBy: Optional(&SENDER), where: Optional(&Array(&FILTER, 8)),
    contains: Optional(&SHORT), pick: Optional(&Array(&SHORT, 12)),
};
const GITHUB: Shape = object! {
    repo: SHORT, events: Array(&Choice(GITHUB_EVENTS), GITHUB_EVENTS.len()),
    from: Optional(&Array(&SHORT, 20)), contains: Optional(&SHORT), label: Optional(&SHORT),
    ask: Optional(&Text(0, 40)), run: Optional(&object! { id: Integer, repoId: Optional(&Integer) }),
    conclusion: Optional(&CONCLUSION),
};
const EVENT: Shape = Tagged(
    "source",
    &[
        ("webhook", WEBHOOK),
        ("github", GITHUB),
        ("files", object! { path: PATH }),
        ("git", object! { repo: PATH, branch: Text(0, 250) }),
        (
            "session",
            object! { events: Array(&Choice(SESSION_EVENTS), SESSION_EVENTS.len()), folder: Optional(&PATH) },
        ),
        (
            "email",
            object! { account: SHORT, from: Optional(&SHORT), subject: Optional(&SHORT), to: Optional(&SHORT) },
        ),
        (
            "calendar",
            object! { url: Text(0, 2000), leadMinutes: Integer },
        ),
        ("slack", object! { account: SHORT, from: Array(&SHORT, 10) }),
        (
            "linear",
            object! { account: SHORT, handle: Text(0, 40), from: Array(&SHORT, 10) },
        ),
        ("google", object! { account: SHORT, leadMinutes: Integer }),
    ],
);
const FREQUENCY: Shape = Tagged(
    "kind",
    &[
        ("interval", object! { minutes: Integer }),
        (
            "daily",
            object! { time: Text(0, 5), days: Array(&Integer, 7) },
        ),
        ("once", object! { at: Text(0, 40) }),
        ("cron", object! { expr: SHORT }),
        (
            "event",
            object! { event: EVENT, by: Optional(&Text(0, 40)) },
        ),
    ],
);
const DRAFT: Shape = object! {
    name: SHORT, prompt: Text(0, 200_000), cwd: PATH, frequency: FREQUENCY,
    model: Nullable(&SHORT), autoApprove: Bool, enabled: Bool,
    thinking: Optional(&Nullable(&THINKING)), worktree: Optional(&Bool),
};
const WITH_ID: Shape = object! { id: ID };
const REQUEST: Shape = Tagged(
    "action",
    &[
        ("get", object! {}),
        ("save", object! { id: Optional(&ID), draft: DRAFT }),
        ("delete", WITH_ID),
        ("setEnabled", object! { id: ID, enabled: Bool }),
        ("setPaused", object! { paused: Bool }),
        ("runNow", WITH_ID),
        ("stop", object! { runId: ID }),
        ("rotateKey", object! { id: ID, keepOld: Bool }),
        (
            "setSecret",
            object! { id: ID, sender: Nullable(&SENDER), secret: Optional(&Text(1, 500)) },
        ),
        ("sampleCall", WITH_ID),
    ],
);
const SCHEDULE: Shape = Shape::Extend(
    &DRAFT,
    &object! {
        id: STRING, createdAt: STRING, device: Optional(&STRING), needsHostActivation: Optional(&Bool),
        fired: Optional(&object! { run: STRING, at: STRING, outcome: OUTCOME }),
    },
);
const USAGE: Shape =
    object! { input: Number, output: Number, cacheRead: Number, cacheWrite: Number, cost: Number };
const RUN: Shape = object! {
    id: STRING, scheduleId: STRING, trigger: Choice(&["schedule", "manual", "event"]),
    startedAt: STRING, endedAt: Nullable(&STRING),
    status: Choice(&["running", "succeeded", "failed", "stopped", "skipped"]),
    exitCode: Nullable(&Number), error: Nullable(&STRING), detail: Optional(&STRING),
    repeats: Optional(&Number), notStarted: Optional(&Bool), resentAs: Optional(&STRING),
    usage: Optional(&USAGE), session: Optional(&STRING), worktree: Optional(&STRING),
    outcome: Optional(&OUTCOME), asked: Optional(&Array(&Text(0, 400), 50)),
};
const CALL: Shape = object! {
    id: STRING, at: STRING, verdict: Choice(&["started", "queued", "ignored", "duplicate", "refused", "off"]),
    reason: Optional(&STRING), run: Optional(&STRING), sample: Optional(&Shape::True), count: Optional(&Number),
};
const STATE: Shape = object! {
    paused: Bool, schedules: Array(&SCHEDULE, ANY), runs: Array(&RUN, ANY),
    nextRuns: Dictionary(&Nullable(&STRING)), calls: Optional(&Dictionary(&Array(&CALL, ANY))),
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Method {
    Command,
    Create,
    Log,
}

impl Method {
    pub(super) fn of(name: &str) -> Option<Self> {
        match name {
            "host.schedules.command" => Some(Self::Command),
            "host.schedules.create" => Some(Self::Create),
            "host.schedules.log" => Some(Self::Log),
            _ => None,
        }
    }

    fn params_shape(self) -> Shape {
        match self {
            Self::Command => object! { requestId: Optional(&Text(1, 100)), request: REQUEST },
            Self::Create => object! { draft: DRAFT },
            Self::Log => object! { runId: ID },
        }
    }

    pub(super) fn wire_params(self, raw: scan::Value<'_>) -> Option<Vec<u8>> {
        self.params_shape().bytes(raw)
    }

    fn reply_shape(self) -> Shape {
        match self {
            Self::Command => STATE,
            Self::Create => object! { id: STRING, state: STATE },
            Self::Log => STRING,
        }
    }

    pub(super) fn wire_reply(self, frame: &[u8], field: &str) -> Option<Value> {
        let raw = scan::Value::root(frame)?.get(field)?;
        serde_json::from_slice(&self.reply_shape().bytes(raw)?).ok()
    }

    #[cfg(test)]
    fn params(self, raw: &Value) -> Option<Value> {
        self.params_shape().read(raw)
    }

    #[cfg(test)]
    fn reply(self, raw: &Value) -> Option<Value> {
        self.reply_shape().read(raw)
    }
}

#[cfg(test)]
mod tests;
