//! The schedule shapes accepted on a paired link. Object projection drops unknown fields at every
//! depth (a local draft's resultsTo: an edit leaves one the host set as it is). The service still applies its own save rules.

use super::super::codec::scan;
use super::shape::{ANY, STRING, Shape, object};
use Shape::{Array, Bool, Choice, Dictionary, Integer, Nullable, Number, Optional, Tagged, Text};
use serde_json::Value;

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
        (
            "telegram",
            object! { account: SHORT, from: Array(&SHORT, 10) },
        ),
        (
            "discord",
            object! { account: SHORT, channel: SHORT, from: Array(&SHORT, 10) },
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
    precheck: Optional(&Nullable(&Text(0, 200_000))),
};
/// A person's edit in Settings names the bot chat it wakes; an agent's `host.schedules.create` never does.
const EDIT: Shape = Shape::Extend(&DRAFT, &object! { wakeSession: Optional(&PATH) });
const WITH_ID: Shape = object! { id: ID };
const REQUEST: Shape = Tagged(
    "action",
    &[
        ("get", object! {}),
        ("save", object! { id: Optional(&ID), draft: EDIT }),
        ("delete", WITH_ID),
        (
            "setEnabled",
            object! { id: ID, enabled: Bool, person: Optional(&Bool) },
        ),
        ("setPaused", object! { paused: Bool }),
        ("runNow", WITH_ID),
        ("stop", object! { runId: ID }),
        ("rotateKey", object! { id: ID, keepOld: Bool }),
        (
            "setSecret",
            object! { id: ID, sender: Nullable(&SENDER), secret: Optional(&Text(1, 500)) },
        ),
        ("sampleCall", WITH_ID),
        ("resend", object! { runId: ID }),
        ("answerAsker", object! { id: ID, person: ID, allow: Bool }),
    ],
);
const SCHEDULE: Shape = Shape::Extend(
    &EDIT,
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
const ASKER: Shape = object! {
    person: STRING, name: STRING, place: STRING, link: Optional(&STRING), at: STRING, declined: Optional(&Bool),
};
const STATE: Shape = object! {
    paused: Bool, schedules: Array(&SCHEDULE, ANY), runs: Array(&RUN, ANY),
    nextRuns: Dictionary(&Nullable(&STRING)), calls: Optional(&Dictionary(&Array(&CALL, ANY))),
    asking: Optional(&Dictionary(&Array(&ASKER, ANY))), deviceEdits: Optional(&Bool),
    devicePrechecks: Optional(&Bool),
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
