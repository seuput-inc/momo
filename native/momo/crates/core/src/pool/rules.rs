//! The pool's pure rules (were `src/main/omp-restart.ts`, `src/main/quit-guard.ts` and `src/main/extension-reload.ts`):
//! which tab moves to a new omp or picks up an extension update and when, and what a quit or an update restart costs
//! and whether it asks first. The pool applies them to its own tabs; main reaches them over the hub kind `poolRules`,
//! which holds nothing (`src/main/omp-restart.ts` and `src/main/extension-reload.ts` for the tabs LocalHostServices
//! runs for paired devices, `src/main/quit-guard.ts` for `app-quit.ts`' confirms).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::hub::{self, Kind, Outcome};

pub const KIND: Kind = Kind {
    name: "poolRules",
    open: |_, _, _| Ok(()),
    call,
    close: |_| {},
};

/// After `omp update`, what one tab does (`ompRestartDecision`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OmpRestart {
    Restart,
    Wait,
    Skip,
}

/// An omp process keeps the code it loaded, so a tab that is running a turn is never touched: it restarts the moment
/// its turn ends. A tab whose relaunch continuation is still owed (`resuming`: turn resume's `relaunchContinuation` is
/// `after_restore`, its restore may be on its way to the omp and the tab reads idle until stock starts the restored
/// turn) waits the same way, and restarts once the continuation ended or its turn did. Every other tab restarts at
/// once, resuming the session file it is attached to, so no conversation is lost; the composer draft lives in the
/// window, not in the process. A tab that never started (`asleep`) needs nothing: its first spawn resolves the new omp.
pub(crate) fn omp_restart_decision(status: &str, busy: bool, resuming: bool) -> OmpRestart {
    if status == "asleep" {
        OmpRestart::Skip
    } else if busy || resuming {
        OmpRestart::Wait
    } else {
        OmpRestart::Restart
    }
}

/// After an extension update, what one tab does (`extensionApplyDecision`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ExtensionApply {
    Now,
    Wait,
    Skip,
}

/// A running turn is never touched: a ready tab in a turn applies the update one tick after the turn ends (`Wait`), as
/// does one restarting in a turn. Every other ready tab applies it at once: a plugin that ships extensions, tools or
/// hooks needs a restart (they bind at session creation), so the tab restarts on its session file; everything else is
/// the `/reload-plugins` reload and, for an MCP server whose package changed, stock's reconnect of that server. A tab
/// that never started (`asleep`) needs nothing: its first spawn loads the current files. A tab still starting or in
/// `error` is left alone (it loads the current files, or restarts anyway), and so is an idle one restarting or exited.
pub(crate) fn extension_apply_decision(status: &str, busy: bool) -> ExtensionApply {
    match (status, busy) {
        ("asleep" | "starting" | "error", _) => ExtensionApply::Skip,
        (_, true) => ExtensionApply::Wait,
        ("ready", false) => ExtensionApply::Now,
        _ => ExtensionApply::Skip,
    }
}

/// One tab's line of a quit's inventory (`SidecarPool.tabInventory`).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowTabFact {
    pub window_id: i64,
    pub in_flight: bool,
}

/// What a quit right now would stop: the working tabs, every tab, and the windows holding a working one (the dialog
/// names their count).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuitRisk {
    pub working_tabs: usize,
    pub total_tabs: usize,
    pub working_windows: usize,
}

pub(crate) fn assess_quit_risk(facts: impl IntoIterator<Item = (i64, bool)>) -> QuitRisk {
    let mut windows = HashSet::new();
    let mut risk = QuitRisk::default();
    for (window, in_flight) in facts {
        risk.total_tabs += 1;
        if in_flight {
            risk.working_tabs += 1;
            windows.insert(window);
        }
    }
    risk.working_windows = windows.len();
    risk
}

/// Why a quit or an update restart asks first, if it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) enum QuitConfirm {
    #[serde(rename = "running work")]
    RunningWork,
    #[serde(rename = "background work")]
    BackgroundWork,
}

/// Idle tabs die quietly. Live agent runs ask first only when quitting stops them: with Settings › General › Continue
/// interrupted work on (`resumes`), a quit, an update restart or a crash leaves their markers and the next launch
/// continues them, so nothing asks.
///
/// A user-initiated update restart ("Restart & install", the countdown's "Now", a paired device's apply) also says
/// whether background subagents or jobs run (`background`). Setting off: the quit confirm for running turns
/// (background work only exists while a run is on, so it is covered). Setting on: running turns continue after the
/// relaunch and ask nothing, but background subagents and jobs start over from the beginning, so a restart over them
/// is named first. The scheduler's own automatic install never asks.
pub(crate) fn quit_confirmation(
    risk: QuitRisk,
    resumes: bool,
    background: Option<bool>,
) -> Option<QuitConfirm> {
    if !resumes {
        return (risk.working_tabs > 0).then_some(QuitConfirm::RunningWork);
    }
    (background == Some(true)).then_some(QuitConfirm::BackgroundWork)
}

#[derive(Deserialize)]
struct DecisionParams {
    status: String,
    busy: bool,
    #[serde(default)]
    resuming: bool,
}

#[derive(Deserialize)]
struct ExtensionParams {
    status: String,
    busy: bool,
    /// The plan the tab still owes from an earlier update, if any.
    pending: Option<Value>,
    plan: Value,
}

/// `extensionApply`: the decision, and for `wait` the plan the tab then owes (`pending` merged with `plan`).
#[derive(Serialize)]
struct ExtensionAnswer {
    decision: ExtensionApply,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<Value>,
}

fn extension_apply(p: ExtensionParams) -> ExtensionAnswer {
    let decision = extension_apply_decision(&p.status, p.busy);
    let pending = (decision == ExtensionApply::Wait).then(|| match p.pending {
        Some(pending) if !pending.is_null() => crate::ext::plan::merge(&pending, &p.plan),
        _ => p.plan,
    });
    ExtensionAnswer { decision, pending }
}

#[derive(Deserialize)]
struct QuitParams {
    facts: Vec<WindowTabFact>,
    #[serde(default)]
    resumes: bool,
    background: Option<bool>,
}

#[derive(Serialize)]
struct QuitCheck {
    risk: QuitRisk,
    confirm: Option<QuitConfirm>,
}

/// Ordered, lazy account probes for the synchronous lane factory. A saved CLI/API account or
/// resume owner is a boundary: a missing owner must not open its thread on another account.
#[derive(Deserialize)]
pub(super) struct LaunchAccounts {
    pub(super) routed: bool,
    pub(super) pinned: bool,
    pub(super) worker: bool,
    pub(super) saved: bool,
    pub(super) stock: bool,
    pub(super) owner: bool,
    pub(super) role: bool,
    pub(super) existing: bool,
}

impl LaunchAccounts {
    pub(super) fn order(&self) -> Vec<&'static str> {
        if self.routed || self.pinned {
            let first = if self.routed {
                "routedWorker"
            } else if self.worker {
                "pinnedWorker"
            } else {
                "pinnedCoordinator"
            };
            let mut order = vec![first];
            if self.pinned {
                order.push("sameBackend");
            }
            return order;
        }
        let mut order = Vec::new();
        if self.saved {
            order.push("saved");
            if !self.stock {
                return order;
            }
        }
        if self.owner {
            order.push("owner");
            return order;
        }
        if self.role {
            order.push("role");
        }
        if self.existing {
            order.push("sameBackend");
            if !self.stock {
                return order;
            }
        } else if self.worker {
            order.push("worker");
        }
        order.push("coordinator");
        order
    }
}

/// An absent tag creates a guest identity. An explicit null is a restored tab that opted out.
/// A backend switch calls the same rule as the initial launch.
fn wsl_launch(input: Value) -> Result<Value, crate::server::Fault> {
    if input["kind"] != "agent"
        || input["peer"] == true
        || input["web"] == true
        || (!input["backend"].is_null() && input["backend"]["kind"] != "omp")
        || input.get("tag") == Some(&Value::Null)
    {
        return Ok(Value::Null);
    }
    if let Some(tag) = input["tag"].as_str() {
        let mut launch = serde_json::json!({"tabTag":tag});
        if !tag.is_empty() {
            launch["resumePending"] = true.into();
        }
        return Ok(launch);
    }
    let mut bytes = [0; 16];
    momo_base::sys::random(&mut bytes).map_err(crate::server::Fault::internal)?;
    Ok(serde_json::json!({"tabTag":momo_base::hex(&bytes)}))
}

fn call(_: u64, method: &str, params: &RawValue) -> Outcome {
    match method {
        "wslLaunch" => match hub::params::<Value>(params).and_then(wsl_launch) {
            Ok(launch) => Outcome::ok(&launch),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "launchAccounts" => match hub::params::<LaunchAccounts>(params) {
            Ok(inputs) => Outcome::ok(&inputs.order()),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "hostedRun" => match hub::params::<super::run::HostedRun>(params) {
            Ok(input) => Outcome::ok(&input.answer()),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "ompRestartDecision" => match hub::params::<DecisionParams>(params) {
            Ok(p) => Outcome::ok(&omp_restart_decision(&p.status, p.busy, p.resuming)),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "extensionApply" => match hub::params::<ExtensionParams>(params) {
            Ok(p) => Outcome::ok(&extension_apply(p)),
            Err(fault) => Outcome::Now(Err(fault)),
        },
        "quitCheck" => match hub::params::<QuitParams>(params) {
            Ok(p) => {
                let risk = assess_quit_risk(p.facts.iter().map(|f| (f.window_id, f.in_flight)));
                Outcome::ok(&QuitCheck {
                    risk,
                    confirm: quit_confirmation(risk, p.resumes, p.background),
                })
            }
            Err(fault) => Outcome::Now(Err(fault)),
        },
        _ => Outcome::fault("no_method", format!("poolRules has no {method}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wsl_tags_are_issued_only_for_an_eligible_local_agent_and_reused_on_resume() {
        for fields in [
            json!({"peer":true}),
            json!({"web":true}),
            json!({"backend":{"kind":"directApi"}}),
            json!({"kind":"chat"}),
            json!({"tag":null}),
        ] {
            let mut input = json!({"kind":"agent"});
            input
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            assert_eq!(wsl_launch(input).unwrap(), Value::Null);
        }
        let tag = wsl_launch(json!({"kind":"agent"})).unwrap();
        let key = tag["tabTag"].as_str().unwrap();
        assert!(crate::wsl_copy::reference::valid_key(key));
        assert!(tag.get("resumePending").is_none());
        assert_eq!(
            wsl_launch(json!({"kind":"agent","tag":key})).unwrap(),
            json!({"tabTag":key,"resumePending":true})
        );
    }

    #[test]
    fn a_new_omp_restarts_idle_tabs_waits_for_turns_and_continuations_and_skips_asleep_ones() {
        use OmpRestart::*;
        assert_eq!(omp_restart_decision("ready", false, false), Restart);
        assert_eq!(omp_restart_decision("error", false, false), Restart);
        assert_eq!(omp_restart_decision("ready", true, false), Wait);
        assert_eq!(omp_restart_decision("ready", false, true), Wait);
        assert_eq!(omp_restart_decision("asleep", true, true), Skip);
        assert_eq!(serde_json::to_value(Wait).unwrap(), json!("wait"));
    }

    #[test]
    fn an_extension_update_applies_now_to_idle_ready_tabs_waits_for_turns_and_skips_the_rest() {
        use ExtensionApply::*;
        let table = [
            ("asleep", false, Skip),
            ("asleep", true, Skip),
            ("starting", false, Skip),
            ("starting", true, Skip),
            ("error", false, Skip),
            ("error", true, Skip),
            ("ready", false, Now),
            ("ready", true, Wait),
            ("restarting", false, Skip),
            ("exited", false, Skip),
            ("restarting", true, Wait),
        ];
        for (status, busy, expected) in table {
            assert_eq!(
                extension_apply_decision(status, busy),
                expected,
                "{status} {busy}"
            );
        }
        assert_eq!(serde_json::to_value(Now).unwrap(), json!("now"));
    }

    #[test]
    fn a_waiting_tab_owes_its_pending_plan_merged_with_the_new_one() {
        let ask = |status: &str, busy: bool, pending: Value, plan: Value| {
            let params = json!({"status": status, "busy": busy, "pending": pending, "plan": plan});
            serde_json::to_value(extension_apply(serde_json::from_value(params).unwrap())).unwrap()
        };
        let a = json!({"reload": true, "restart": false, "reconnect": ["a", "b"]});
        let b = json!({"reload": false, "restart": true, "reconnect": ["b", "c"]});
        assert_eq!(
            ask("ready", true, a.clone(), b.clone()),
            json!({"decision": "wait", "pending": {"reload": true, "restart": true, "reconnect": ["a", "b", "c"]}})
        );
        assert_eq!(
            ask("ready", true, Value::Null, b.clone()),
            json!({"decision": "wait", "pending": b})
        );
        assert_eq!(
            ask("ready", false, a.clone(), b.clone()),
            json!({"decision": "now"})
        );
        assert_eq!(ask("asleep", true, a, b), json!({"decision": "skip"}));
    }

    #[test]
    fn the_quit_risk_counts_only_in_flight_tabs_and_the_windows_holding_them() {
        let risk = |facts: &[(i64, bool)]| {
            serde_json::to_value(assess_quit_risk(facts.iter().copied())).unwrap()
        };
        assert_eq!(
            risk(&[(1, true), (1, false), (2, true), (3, false)]),
            json!({"workingTabs": 2, "totalTabs": 4, "workingWindows": 2})
        );
        assert_eq!(
            risk(&[(7, true), (7, true), (7, true)])["workingWindows"],
            json!(1)
        );
        assert_eq!(
            risk(&[]),
            json!({"workingTabs": 0, "totalTabs": 0, "workingWindows": 0})
        );
    }

    #[test]
    fn a_quit_asks_only_while_work_is_in_flight_and_quitting_would_stop_it() {
        let idle = assess_quit_risk([]);
        let working = assess_quit_risk([(1, true)]);
        assert_eq!(quit_confirmation(idle, false, None), None);
        assert_eq!(
            quit_confirmation(assess_quit_risk([(1, false)]), false, None),
            None
        );
        assert_eq!(
            quit_confirmation(working, false, None),
            Some(QuitConfirm::RunningWork)
        );
        // On: the marker stays and the next launch continues the run, so nothing asks.
        assert_eq!(quit_confirmation(working, true, None), None);
        assert_eq!(quit_confirmation(idle, true, None), None);
    }

    #[test]
    fn an_update_restart_with_resume_on_asks_only_over_background_work() {
        let idle = assess_quit_risk([]);
        let working = assess_quit_risk([(1, true)]);
        assert_eq!(quit_confirmation(working, true, Some(false)), None);
        assert_eq!(quit_confirmation(idle, true, Some(false)), None);
        assert_eq!(
            quit_confirmation(working, true, Some(true)),
            Some(QuitConfirm::BackgroundWork)
        );
        // Off: the quit confirm for running turns, background work included.
        assert_eq!(
            quit_confirmation(working, false, Some(true)),
            Some(QuitConfirm::RunningWork)
        );
        assert_eq!(quit_confirmation(idle, false, Some(false)), None);
        assert_eq!(
            serde_json::to_value(QuitConfirm::BackgroundWork).unwrap(),
            json!("background work")
        );
    }
}
