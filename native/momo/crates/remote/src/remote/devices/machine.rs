//! Paired Settings and Usage replies, projected to the same fields as remote/app-protocol.ts.
use super::shape::{ANY, STRING, Shape, object};
use super::{host_call, notices};
use crate::server::Fault;
use Shape::{Array, Bool, Choice, Dictionary, Integer, Nullable, Number, Optional, Tagged};
use serde_json::Value;

pub fn device(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

const CLI: Shape = object! {
    autoUpdate: Bool, tools: Array(&object! {
        cli: Choice(&["claude_code","codex","antigravity"]), binary: STRING,
        phase: Choice(&["idle","missing","checking","installing","updating","up_to_date","update_available","deferred_in_use","error"]),
        installed: Bool, version: Nullable(&STRING), latest: Nullable(&STRING),
        source: Nullable(&Choice(&["managed","system"])), message: Nullable(&STRING), error: Nullable(&STRING),
        received: Nullable(&Number), total: Nullable(&Number), activeSessions: Number, checkedAt: Nullable(&Number),
        installable: Bool, downloadPage: STRING
    }, ANY)
};
const RELEASE: Shape = object! {
    version: STRING, mode: Choice(&["automatic","relaunch","manual"]),
    summary: Optional(&object! { en: STRING, ko: STRING })
};
const DESKTOP: Shape = object! {
    version: STRING, appearance: object! {themeName: Nullable(&STRING), language: Nullable(&STRING)},
    update: Tagged("state", &[
        ("idle",object!{}), ("checking",object!{}), ("available", RELEASE),
        ("downloading", Shape::Extend(&RELEASE, &object! { percent: Number })),
        ("downloaded", Shape::Extend(&RELEASE, &object! { restartAt: Optional(&Number), installing: Optional(&Shape::True) })),
        ("not-available", object! {version: STRING, unsupportedSystem: Optional(&object! {version: STRING, minimumMacOS: STRING})}),
        ("error", object! { message: STRING, detail: Optional(&STRING), showInBanner: Optional(&Bool) }),
        ("auth-required", object! { reason: Choice(&["missing","invalid","denied"]) })
    ])
};
const BRIDGE: Shape = object! {
    results: Array(&object! {
        ompVersion: STRING, at: Number, ok: Bool, running: Integer,
        unavailable: Array(&object! { feature: STRING, missing: Array(&STRING,ANY) },ANY), unreachable: Optional(&STRING)
    }, ANY),
    held: Optional(&object! {version: STRING, reason: STRING, since: Optional(&STRING), installed: Nullable(&STRING)})
};
const STATUS: Shape = object! {
    running: Bool, startedAt: Optional(&Number), activity: Optional(&object! {tool: STRING, detail: Optional(&STRING)})
};
const OVERRIDE: Shape = Nullable(&object! {
    name: Optional(&STRING), api: Optional(&STRING), reasoning: Optional(&Bool),
    thinking: Optional(&object! { mode: STRING, efforts: Array(&STRING, ANY), effortMap: Optional(&Dictionary(&STRING)) }),
    contextWindow: Optional(&Number), maxTokens: Optional(&Number), replayReasoning: Optional(&Bool)
});

// Wire contract of MachineResourcesSchema (remote/app-protocol.ts). Unknown fields are stripped
// at every depth. Older hosts omit histories and core counts, newer ones may name a new backend.
const OPTIONAL_NULLABLE_NUMBER: Shape = Optional(&Nullable(&Number));
const HISTORY: Shape = Shape::Catch(&Array(&Number, ANY), b"[]");
const PROCESSES: Shape = Array(
    &object! {
        cpuPercent: OPTIONAL_NULLABLE_NUMBER, pid: Number, ppid: Number, name: STRING, bytes: Number,
        cpuMs: Optional(&Number), startedMs: Optional(&Number), omp: Bool, stock: Optional(&Bool)
    },
    ANY,
);
const BACKEND: Shape = Tagged(
    "kind",
    &[
        ("omp", object! {}),
        (
            "provider_cli",
            object! {provider: Choice(&["claude_code", "codex", "antigravity", "generic_pty"])},
        ),
        (
            "direct_api",
            object! {provider: Choice(&["anthropic", "open_ai", "google", "open_router", "open_ai_compatible"])},
        ),
    ],
);
const SESSIONS: Shape = Array(
    &object! {
        rootOnly: Optional(&Bool), quiet: Optional(&Bool), cpuPercent: OPTIONAL_NULLABLE_NUMBER,
        backend: Optional(&Shape::Catch(&BACKEND, b"null")), botId: Optional(&Nullable(&STRING)),
        tag: STRING, tabId: Optional(&STRING), sessionPath: Optional(&STRING), cwd: Optional(&STRING),
        label: Optional(&STRING), ompPid: Optional(&Number), totalBytes: Number, ompBytes: Number,
        childrenBytes: Number, stockWorkerBytes: Number, totalCpuMs: Number, processCount: Number,
        childCount: Number, stockWorkerCount: Number, hasBlockingChildren: Bool, overBudget: Bool,
        topProcesses: PROCESSES, history: HISTORY
    },
    ANY,
);
const INDICES: Shape = Array(&Shape::NonnegativeInteger, ANY);
const USAGE: Shape = object! {
    systemBytes: Nullable(&Number), availableBytes: OPTIONAL_NULLABLE_NUMBER, cpuCores: OPTIONAL_NULLABLE_NUMBER,
    agentBytes: Number, terminalBytes: Number,
    ptys: Array(&object! {
        id: STRING, incarnation: STRING, ownerLabel: Optional(&Nullable(&STRING)), workspace: Optional(&Nullable(&STRING)),
        owner: STRING, session: Nullable(&STRING), pid: Number, title: STRING, shell: STRING, cwd: STRING,
        attached: Bool, cpuPercent: Nullable(&Number), bytes: Number
    }, ANY),
    groups: Array(&object! {key: STRING, name: STRING, bots: Bool, cpuPercent: Nullable(&Number),
        bytes: Number, workspaces: INDICES}, ANY),
    sampledAtMs: Number, totalBytes: Number,
    workspaces: Array(&object! {terminals: Optional(&INDICES), cpuPercent: OPTIONAL_NULLABLE_NUMBER,
        botId: Optional(&Nullable(&STRING)), path: STRING, name: STRING, repo: Optional(&STRING), repoName: Optional(&STRING),
        known: Bool, bytes: Number, cpuMs: Number, processCount: Number, sessions: SESSIONS, history: HISTORY}, ANY),
    app: object! {cpuPercent: OPTIONAL_NULLABLE_NUMBER, pid: Optional(&Number), bytes: Number, processCount: Number,
        topProcesses: PROCESSES, history: HISTORY},
    closed: object! {cpuPercent: OPTIONAL_NULLABLE_NUMBER, bytes: Number, processCount: Number, groups: Array(&object!{
        tag: STRING, totalBytes: Number, totalCpuMs: Number, processCount: Number, topProcesses: PROCESSES}, ANY), history: HISTORY},
    history: HISTORY, ms: Number
};

pub fn resources(reply: &Value) -> Value {
    const READING: Shape = object! {
        sampledAtMs: Number, cpuPercent: Nullable(&Number), momoBytes: Number, systemBytes: Nullable(&Number),
        availableBytes: Nullable(&Number), cpuCores: Shape::Catch(&Nullable(&Number), b"null"),
        sessions: Shape::NonnegativeInteger, usage: Optional(&USAGE)
    };
    READING.read(reply).unwrap_or(Value::Null)
}

pub fn model_override(input: &Value) -> Option<Value> {
    OVERRIDE.read(input).filter(|v| {
        !v["thinking"]["efforts"]
            .as_array()
            .is_some_and(Vec::is_empty)
    })
}

fn checked(method: &str, reply: &Value) -> Option<Value> {
    match method {
        "host.cliTools.get" | "host.cliTools.run" => CLI.read(reply),
        "host.desktop.get" | "host.desktop.update" => DESKTOP.read(reply),
        "host.bridgeHealth.get" => BRIDGE.read(reply).filter(|v| {
            v["results"].as_array().is_some_and(|rows| {
                rows.iter()
                    .all(|r| r["running"].as_f64().is_some_and(|n| n >= 0.0))
            })
        }),
        "host.ompUpdate.get" | "host.ompUpdate.now" => notices::omp_update(reply),
        "host.modelSetup.status" => STATUS.read(reply),
        "host.creditSpend.get"
        | "host.creditSpend.set"
        | "host.localEngines.get"
        | "host.localEngines.set" => object! {enabled: Bool}.read(reply),
        "host.accountRotation.get" | "host.accountRotation.set" => object! {
            mode: Choice(&["quota", "drain"]), evenSupported: Nullable(&Bool)
        }
        .read(reply),
        _ => None,
    }
}

pub async fn request(device: &str, method: &str, params: Value) -> Result<Value, Fault> {
    let deadline = (method == "host.desktop.update").then_some(95_000);
    let answer = host_call::page_request(device, method, params, deadline).await?;
    checked(method, &answer)
        .ok_or_else(|| Fault::new("port_error", format!("Invalid {method} reply")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paired_states_keep_declared_fields_and_refuse_missing_or_invalid_ones() {
        let desktop = json!({"version":"1","appearance":{"themeName":null,"language":"ko"}, "update":{"state":"downloaded","version":"2","mode":"automatic","restartAt":3}});
        let mut extra = desktop.clone();
        extra["update"]["extra"] = json!(true);
        assert_eq!(checked("host.desktop.get", &extra), Some(desktop));
        extra["update"]["installing"] = json!(false);
        assert_eq!(checked("host.desktop.update", &extra), None);
        assert_eq!(
            checked(
                "host.cliTools.get",
                &json!({"autoUpdate":true,"tools":[{}]})
            ),
            None
        );
        assert_eq!(
            checked(
                "host.cliTools.run",
                &json!({"autoUpdate":true,"tools":[],"extra":1})
            ),
            Some(json!({"autoUpdate":true,"tools":[]}))
        );
        assert_eq!(
            model_override(&json!({"thinking":{"mode":"on","efforts":[]}})),
            None
        );
    }
}
