//! Desktop callbacks and queries over the live run state.

use super::coordinator::{self, Msg, locked};
use super::{Tuning, approval};
use crate::ports::PortError;
use crate::server::Fault;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{future::Future, pin::Pin};
use tokio::sync::oneshot;

pub type Reply = Pin<Box<dyn Future<Output = Result<Value, Fault>> + Send>>;
type Invoke = fn(&'static str, Value) -> Reply;

#[derive(Clone)]
pub enum Host {
    #[cfg(any(test, feature = "test-support"))]
    Hosted(std::sync::Arc<crate::ports::Port<()>>),
    Desktop(Invoke),
}

impl Host {
    pub(super) async fn ask<T: DeserializeOwned, A: Serialize>(
        &self,
        method: &'static str,
        args: &A,
    ) -> Result<T, PortError> {
        let invalid = |e: serde_json::Error| PortError {
            code: Some("invalid_params".into()),
            message: format!("{method}: {e}"),
        };
        match self {
            #[cfg(any(test, feature = "test-support"))]
            Self::Hosted(port) => port.ask(method, args).await,
            Self::Desktop(invoke) => {
                let value = invoke(method, serde_json::to_value(args).map_err(invalid)?)
                    .await
                    .map_err(|e| PortError {
                        code: Some(e.code.into_owned()),
                        message: e.message,
                    })?;
                serde_json::from_value(value).map_err(invalid)
            }
        }
    }

    pub(super) fn tell<A: Serialize>(&self, method: &'static str, args: &A) {
        match self {
            #[cfg(any(test, feature = "test-support"))]
            Self::Hosted(port) => port.tell(method, args),
            Self::Desktop(invoke) => {
                let Ok(args) = serde_json::to_value(args) else {
                    return;
                };
                let task = invoke(method, args);
                tokio::spawn(async move {
                    if let Err(e) = task.await {
                        eprintln!("autopilot {method}: {}", e.message);
                    }
                });
            }
        }
    }
}

// This process has one desktop.
const DESKTOP: u64 = 0;

pub fn open(invoke: Invoke) -> Result<(), Fault> {
    let contracts =
        serde_json::from_str(include_str!("desktop-contracts.json")).map_err(Fault::internal)?;
    coordinator::start(DESKTOP, Host::Desktop(invoke), contracts, Tuning::default());
    Ok(())
}

fn ended() -> Fault {
    Fault::new(
        "autopilot_closed",
        "The Autopilot coordinator is not available.",
    )
}

pub fn post(msg: Msg) -> Result<(), Fault> {
    coordinator::instance(DESKTOP)
        .ok_or_else(ended)?
        .inbox
        .send(msg)
        .map_err(|_| ended())
}

pub async fn request(build: impl FnOnce(oneshot::Sender<Value>) -> Msg) -> Result<Value, Fault> {
    let (tx, rx) = oneshot::channel();
    post(build(tx))?;
    rx.await.map_err(|_| ended())
}

pub fn overlay(tab: &str, status: &Value, busy: &dyn Fn(&str) -> bool, all_cycles: bool) -> Value {
    coordinator::overlay(tab, status, busy, all_cycles).unwrap_or_else(|| status.clone())
}

pub fn stopping(tab: &str) -> bool {
    coordinator::instance(DESKTOP)
        .and_then(|c| c.runs_get(tab))
        .is_some_and(|r| r.lock().stopping)
}

pub fn run_root(tab: &str) -> Option<String> {
    let c = coordinator::instance(DESKTOP)?;
    let parent = locked(&c.child_runs)
        .get(tab)
        .map(|child| child.parent.clone());
    c.runs_get(parent.as_deref().unwrap_or(tab))
        .map(|run| run.lock().root.clone())
}

/// Only the parent's ordinary questions and a run's one-call approval belong to Autopilot.
/// Agent-control cards still require the person's own answer, including in a child tab.
pub fn answer(tab: &str, request: &Value, once: Option<String>) -> Option<Value> {
    let c = coordinator::instance(DESKTOP)?;
    let child = locked(&c.child_runs)
        .get(tab)
        .map(|child| (child.parent.clone(), child.root.clone()));
    let parent = c.runs_get(child.as_ref().map_or(tab, |(parent, _)| parent.as_str()))?;
    if let Some(once) = once {
        let facts = {
            let state = parent.lock();
            if let Some((_, root)) = child {
                json!({"role":"child","root":root,"ship":c.contracts.default_ship_policy,"oneShotRelease":false,"defaultBranch":state.base_branch})
            } else {
                json!({"role":"parent","root":state.root,"ship":state.settings.ship(),
                    "oneShotRelease":state.settings.auto_release() || state.release_requested,"defaultBranch":state.base_branch})
            }
        };
        let decision = serde_json::from_value(json!({"request":request,"run":facts,"once":once}))
            .map(approval::decide)
            .unwrap_or_else(|_| json!({"answer":"Deny"}));
        if let Some(reason) = decision["reason"].as_str() {
            eprintln!("autopilot: denied a card in {tab}: {reason}");
        }
        return Some(
            json!({"type":"extension_ui_response","id":request["id"],"value":decision["answer"]}),
        );
    }
    if child.is_some()
        || !matches!(
            request["method"].as_str(),
            Some("ask" | "confirm" | "select" | "editor")
        )
        || request["title"]
            .as_str()
            .is_some_and(|title| title.starts_with("[Momo] ") || title.starts_with("Allow tool:"))
    {
        return None;
    }
    serde_json::from_value(json!({"request":request}))
        .ok()
        .map(approval::answer_question)
}

/// The PR body follows the renderer's Markdown copy (src/shared/autopilot-log.ts).
/// The native host cannot import renderer code when there is no open window.
pub fn pr_text(input: &Value) -> Value {
    use std::collections::HashSet;
    let cycles = input["cycles"].as_array().map_or(&[][..], Vec::as_slice);
    let count = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let total = count(cycles.len(), "cycle");
    let title = format!("{}: {total}", word(&input["branch"]));
    let commits = count(
        cycles
            .iter()
            .filter(|c| c["commit"].as_str().is_some_and(|s| !s.is_empty()))
            .count(),
        "commit",
    );
    let red = cycles.iter().filter(|c| c["verify"] == "red").count();
    let mut lines = vec![format!("# {title}\n\n{total} · {commits} · {red} red")];
    let short = |s: &str| s.chars().take(7).collect::<String>();
    for (area, section) in [
        ("design", "Design"),
        ("performance", "Performance"),
        ("features", "Features"),
        ("refactoring", "Refactoring"),
        ("tests", "Tests"),
        ("bugs", "Bugs"),
        ("docs", "Docs"),
        ("user", "Your requests"),
        ("release", "Release"),
        ("unreported", "Unreported"),
    ] {
        let mut rows: Vec<_> = cycles.iter().filter(|c| c["area"] == area).collect();
        if rows.is_empty() {
            continue;
        }
        rows.sort_by_key(|v| std::cmp::Reverse(v["n"].as_u64()));
        lines.push(format!("\n## {section}"));
        for cycle in rows {
            let number = &cycle["n"];
            let name = cycle["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("(untitled)");
            let verify = match cycle["verify"].as_str() {
                Some("unreported") | None => "no report",
                Some(s) => s,
            };
            let mut parts = vec![format!("- **#{number}** {name} — {verify}")];
            if let Some(sha) = cycle["commit"].as_str().filter(|s| !s.is_empty()) {
                parts.push(format!("`{}`", short(sha)));
            }
            let change = &cycle["change"];
            if change.is_object() {
                parts.push(format!(
                    "+{} −{} in {}",
                    change["added"],
                    change["removed"],
                    count(
                        change["files"].as_u64().unwrap_or_default() as usize,
                        "file"
                    )
                ));
            }
            if cycle["reverted"] == true {
                parts.push("reverted".into());
            }
            lines.push(parts.join(" · "));
            let summary = word(&cycle["summary"])
                .split(crate::fs::order::is_js_space)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !summary.is_empty() {
                let units: Vec<_> = summary.encode_utf16().take(401).collect();
                let text = if units.len() > 400 {
                    format!("{}…", String::from_utf16_lossy(&units[..399]))
                } else {
                    summary
                };
                lines.push(format!("  {text}"));
            }
            let note = &cycle["verifyNote"];
            if let Some(kind) = note["kind"].as_str() {
                let reason = match kind {
                    "no_check" => "reported green, but no check ran this cycle",
                    "check_failed" => "reported green, but the last check failed",
                    _ => "reported green, but files were edited after the last check",
                };
                let suffix = note["command"]
                    .as_str()
                    .filter(|cmd| kind == "check_failed" && !cmd.is_empty())
                    .map(|cmd| format!(" (`{cmd}`)"))
                    .unwrap_or_default();
                lines.push(format!("  - Verify: {reason}{suffix}"));
            }
            for follow in cycle["followups"].as_array().into_iter().flatten() {
                lines.push(format!("  - Follow-up: {}", word(follow)));
            }
            for child in cycle["children"].as_array().into_iter().flatten() {
                let sha = child["sha"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(" `{}`", short(s)))
                    .unwrap_or_default();
                lines.push(format!(
                    "  - Child `{}`: {}{sha}",
                    word(&child["branch"]),
                    word(&child["outcome"])
                ));
            }
            let ship = &cycle["ship"];
            if let Some(version) = ship["version"].as_str() {
                let url = ship["runUrl"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                lines.push(format!("  - Released {version}{url}"));
            }
        }
    }
    let mut seen = HashSet::new();
    for follow in cycles
        .iter()
        .flat_map(|c| c["followups"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
    {
        if seen.insert(follow) {
            if seen.len() == 1 {
                lines.push("\n## Open follow-ups".into());
            }
            lines.push(format!("- {follow}"));
        }
    }
    json!({"title":title,"body":format!("{}\n",lines.join("\n"))})
}

#[cfg(test)]
mod tests {
    use super::coordinator::{CommandParams, Source};
    use super::*;
    use crate::autopilot::run::{ChildRun, RunState, Settings};
    use crate::autopilot::start::NewRun;

    #[tokio::test]
    async fn a_desktop_command_and_ready_reach_the_ordered_coordinator_without_a_port() {
        static BRIDGES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn invoke(method: &'static str, args: Value) -> Reply {
            Box::pin(async move {
                assert_eq!(args["tab"], "native");
                Ok(match method {
                    "sidecar" => json!({"cwd":"/project","status":"ready","device":false}),
                    "bridge" => {
                        assert_eq!(args["method"], "modes.autopilot_status");
                        BRIDGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        json!({"success":true,"data":{"active":true,"role":"child"}})
                    }
                    _ => panic!("unexpected {method}"),
                })
            })
        }
        open(invoke).unwrap();
        post(Msg::Ready {
            tab: "native".into(),
        })
        .unwrap();
        request(|reply| Msg::Idle { reply }).await.unwrap();
        let params = CommandParams {
            call: 1,
            tab: "native".into(),
            source: Source {
                device: false,
                cwd: "/project".into(),
            },
            command: json!({"type":"get_autopilot"}),
            today: "2026-12-12".into(),
            now: None,
        };
        let reply = request(|reply| Msg::Command { params, reply })
            .await
            .unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["status"]["role"], "child");
        assert_eq!(BRIDGES.load(std::sync::atomic::Ordering::Relaxed), 3);
        let question = json!({"id":"question","method":"confirm"});
        assert!(answer("native", &question, None).is_none());

        let owner = coordinator::instance(DESKTOP).unwrap();
        let state = RunState::begin(NewRun {
            run: "test".into(),
            root: "/project".into(),
            checkout_root: "/main".into(),
            branch: "autopilot/native".into(),
            base_branch: "main".into(),
            target: None,
            land_to: None,
            settings: Settings(json!({"ship":owner.contracts.default_ship_policy})),
            release_procedure: None,
            release_blocked: None,
        });
        let run = owner.new_run("native", state);
        let status =
            json!({"active":true,"cycles":(0..32).collect::<Vec<_>>(),"ship":{"label":"live"}});
        let page = overlay("native", &status, &|_| false, false);
        assert_eq!(page["cycles"][0], 2);
        assert_eq!(page["cycleCount"], 32);
        assert_eq!(page["ship"], json!({"label":"live","queue":[]}));
        assert_eq!(page["children"], json!([]));
        let full = overlay("native", &status, &|_| false, true);
        assert_eq!(full["cycles"], status["cycles"]);
        assert!(full.get("cycleCount").is_none());
        locked(&owner.child_runs).insert(
            "child".into(),
            ChildRun {
                parent: "native".into(),
                root: "/worker".into(),
            },
        );
        assert_eq!(run_root("child").as_deref(), Some("/project"));
        assert_eq!(
            answer("native", &question, None).unwrap()["cancelled"],
            true
        );
        assert!(answer("child", &question, None).is_none());
        assert!(
            answer(
                "native",
                &json!({"method":"select","title":"[Momo] Close session?"}),
                None
            )
            .is_none()
        );
        let once = || Some("Approve Once".to_string());
        let mut request = json!({"method":"select","id":"card","title":"Allow tool: edit"});
        assert_eq!(
            answer("native", &request, once()).unwrap()["value"],
            "Approve Once"
        );
        request["optionDetails"] = json!([{"description":"sudo id"}]);
        assert_eq!(answer("child", &request, once()).unwrap()["value"], "Deny");
        run.lock().stopping = true;
        assert!(stopping("native"));
        for tab in ["child", "native"] {
            post(Msg::Released { tab: tab.into() }).unwrap();
        }
        super::request(|reply| Msg::Idle { reply }).await.unwrap();
        assert_eq!(run_root("native"), None);
        assert!(answer("native", &question, None).is_none());
    }

    #[test]
    fn log_orders_areas_and_deduplicates_followups() {
        let fixture: Value =
            serde_json::from_str(include_str!("desktop-log.fixture.json")).unwrap();
        assert_eq!(pr_text(&fixture["request"]), fixture["expected"]);
    }
}
