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
            mode: Choice(&["quota", "even"]), evenSupported: Nullable(&Bool)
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
