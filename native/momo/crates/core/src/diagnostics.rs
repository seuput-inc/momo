//! The report shared by Copy diagnostics and the diagnostic ZIP. The shell reads its OS,
//! display and protected log files. The core reads peer versions, redacts full log entries before
//! clipping them, then redacts the joined report, including secrets spanning several lines.
mod redact;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};
use momo_base::relock::Relock;
use std::sync::Mutex;

/// In particular, unredacted conclusions never leave the core.
pub(crate) async fn redact(texts: &[&str]) -> Result<Vec<String>, Fault> {
    let texts: Vec<_> = texts.iter().map(|s| s.to_string()).collect();
    tokio::task::spawn_blocking(move || texts.iter().map(|text| redact::text(text)).collect())
        .await
        .map_err(|_| redaction_failure())
}

fn redaction_failure() -> Fault {
    Fault::new(
        "redaction_failed",
        "The diagnostics redactor did not return text",
    )
}

// Only a hosted launch has these counters. No log text or credentials cross
// this boundary. Discard a detached launcher's contribution on its next read.
static HOST: Mutex<Option<(crate::server::Events, Host)>> = Mutex::new(None);

pub(crate) fn register(registry: &mut Registry) {
    registry.add("diagnostics.hostFacts", |call| {
        crate::server::at_once((|| {
            let facts: Host = call.params()?;
            *HOST.relock() = Some((call.events, facts));
            crate::server::Reply::json(&Value::Null)
        })())
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Shell {
    system: System,
    display: Display,
    log_lines: Vec<String>,
    probe_lines: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct System {
    app_version: String,
    packaged: bool,
    electron: String,
    chrome: String,
    platform: String,
    arch: String,
    os_release: String,
    os_version: String,
    language: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Display {
    rendering: String,
    reduced_motion: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[derive(Default, Clone)]
struct Host {
    node: String,
    cut_off_callers: u64,
    #[serde(skip)]
    paired: Paired,
}

#[derive(Default, Clone)]
struct Paired {
    hosts: Vec<String>,
    devices: Vec<String>,
}

// Only public versions of connected computers belong in a report. Never include
// names, device IDs, addresses or offline clients' stale versions.
fn paired(state: &Value) -> Paired {
    let versions = |rows: &Value, key: &str, online: Value| {
        rows.as_array()
            .into_iter()
            .flatten()
            .filter(|row| row[key] == online)
            .filter_map(|row| {
                row["appVersion"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            })
            .collect()
    };
    Paired {
        hosts: versions(&state["hosts"], "state", json!("online")),
        devices: versions(&state["host"]["peers"], "online", json!(true)),
    }
}

fn clipped_detail(text: &str) -> String {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        units += c.len_utf16();
        if units > 300 {
            return format!("{}…", &text[..byte]);
        }
    }
    text.to_owned()
}

fn field<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().unwrap_or_default()
}

fn presence(value: &Value) -> String {
    match field(value, "kind") {
        "present" => {
            let mut shown = String::from("present");
            let version = field(value, "version");
            let path = field(value, "path");
            if !version.is_empty() {
                shown.push(' ');
                shown.push_str(version);
            }
            if !path.is_empty() {
                shown.push_str(&format!(" ({path})"));
            }
            shown
        }
        "missing" => "missing".into(),
        "outdated" => format!(
            "outdated {} < {}",
            field(value, "version"),
            field(value, "minimum")
        ),
        "broken" => format!("broken: {}", clipped_detail(field(value, "detail"))),
        _ => "not checked yet".into(),
    }
}

fn setup_item(item: &Value) -> String {
    let required = if item["required"] == true {
        " (required)"
    } else {
        ""
    };
    let mut line = format!(
        "- {}{required}: {}; {}",
        field(item, "id"),
        field(item, "phase"),
        presence(&item["presence"])
    );
    let failure = &item["failure"];
    if !failure.is_null() {
        line.push_str(&format!("; failed: {}", field(failure, "reason")));
        if let Some(exit) = failure["exitCode"].as_i64() {
            line.push_str(&format!(" exit {exit}"));
        }
        if let Some(detail) = failure["detail"].as_str().filter(|s| !s.is_empty()) {
            line.push(' ');
            line.push_str(&clipped_detail(detail));
        }
    }
    line
}

fn paired_line(label: &str, versions: &[String]) -> String {
    if versions.is_empty() {
        format!("{label}: none connected")
    } else {
        format!(
            "{label}: {} connected ({})",
            versions.len(),
            versions.join(", ")
        )
    }
}

// Mark log lines so the shared redactor can remove secrets *before* applying its per-entry clip.
// A PEM block or credential extending beyond the clip must never be partially exposed.
fn lines(generated: &str, facts: Shell, host: Host, setup: Option<Value>) -> Vec<Value> {
    let s = facts.system;
    let setup = setup.as_ref().filter(|state| state.is_object());
    let items = setup
        .and_then(|s| s["items"].as_array())
        .map_or(&[][..], Vec::as_slice);
    let omp = items
        .iter()
        .find(|i| i["id"] == "omp")
        .map(|i| &i["presence"])
        .filter(|p| matches!(field(p, "kind"), "present" | "outdated"))
        .and_then(|p| p["version"].as_str())
        .unwrap_or("not detected");
    let dev = if s.packaged { "" } else { " (dev build)" };
    let reduce = match facts.display.reduced_motion {
        None => "unknown",
        Some(true) => "on",
        Some(false) => "off",
    };
    let mut lines: Vec<Value> = [
        "Momo diagnostics".into(),
        "Redacted on this computer; nothing was uploaded. Check it before you share it.".into(),
        format!("Generated: {generated}"),
        String::new(),
        "## Versions".into(),
        format!("Momo: {}{dev}", s.app_version),
        format!("omp: {omp}"),
        if host.node.is_empty() {
            format!("Shell: {}, Chrome {}", s.electron, s.chrome)
        } else {
            format!(
                "Shell: {}, Chrome {}, Node {}",
                s.electron, s.chrome, host.node
            )
        },
        format!(
            "OS: {} {} (kernel {}), {}",
            s.platform, s.os_version, s.os_release, s.arch
        ),
        format!("Language: {}", s.language.as_deref().unwrap_or("unknown")),
        format!(
            "Display: {} rendering, Reduce motion {reduce}",
            facts.display.rendering
        ),
    ]
    .into_iter()
    .map(Value::String)
    .collect();
    if host.cut_off_callers != 0 {
        lines.push(json!(format!(
            "Hub calls given up that cut off their caller (core kept): {}",
            host.cut_off_callers
        )));
    }
    lines.extend([json!(""), json!("## Machine setup")]);
    if let Some(state) = setup {
        let omp = if state["ompReady"] == true {
            "ready"
        } else {
            "not ready"
        };
        let automatic = if state["automatic"] == true {
            "on"
        } else {
            "off"
        };
        lines.push(json!(format!(
            "Machine setup: omp {omp}, automatic install {automatic}"
        )));
        lines.extend(items.iter().map(|item| Value::String(setup_item(item))));
    } else {
        lines.push(json!("Machine setup: not started"));
    }
    lines.extend([
        json!(""),
        json!("## Paired computers"),
        json!(paired_line("Hosts this computer uses", &host.paired.hosts)),
        json!(paired_line(
            "Devices using this computer",
            &host.paired.devices
        )),
        json!(""),
    ]);
    if !facts.probe_lines.is_empty() {
        lines.push(json!(
            "## Probes (console windows, slow steps, long waits, stalls; last 30)"
        ));
        lines.extend(
            facts
                .probe_lines
                .into_iter()
                .map(|line| json!({"log": line})),
        );
        lines.push(json!(""));
    }
    lines.push(json!("## Runtime log (last 100 entries, repeats folded)"));
    if facts.log_lines.is_empty() {
        lines.push(json!("(empty)"));
    } else {
        lines.extend(facts.log_lines.into_iter().map(|line| json!({"log": line})));
    }
    lines
}

pub(crate) fn build(ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let generated = momo_base::clock::iso(momo_base::clock::wall_ms());
        let mut host = HOST
            .relock()
            .as_ref()
            .filter(|(events, _)| events.same_output(events))
            .map(|(_, facts)| facts.clone())
            .unwrap_or_default();
        // A diagnostic must still work during setup or if the device service is unavailable.
        if let Ok(Some(state)) = crate::remote::ipc_get_state(ctx.clone(), vec![]).await {
            host.paired = paired(&state);
        }
        let shell: Shell = crate::ipc::shell_request("diagnostics.facts", &Value::Null).await?;
        let setup = match crate::tools::ipc::ipc_setup_get_state(ctx.clone(), vec![]).await {
            Err(e) if e.code == "closed" => None,
            result => result?,
        };
        let lines = lines(&generated, shell, host, setup);
        let report = tokio::task::spawn_blocking(move || redact::report(&lines))
            .await
            .map_err(|_| redaction_failure())?;
        Ok(Some(Value::String(report)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> Shell {
        serde_json::from_value(json!({
            "system": {"appVersion": "0.35.1", "packaged": true, "electron": "36.4.0", "chrome": "136.0.7103.113",
                "platform": "darwin", "arch": "arm64", "osRelease": "25.0.0", "osVersion": "26.0.1", "language": "ko"},
            "display": {"rendering": "software", "reducedMotion": true},
            "logLines": ["recent"], "probeLines": ["probe"]
        })).unwrap()
    }
    fn host() -> Host {
        Host {
            node: "22.16.0".into(),
            cut_off_callers: 3,
            paired: paired(&json!({
                "hosts":[{"state":"online","appVersion":"0.52.7"},{"state":"offline","appVersion":"0.51.0"},
                         {"state":"online","appVersion":"0.50.0"},{"state":"online","appVersion":""}],
                "host":{"peers":[{"online":false,"appVersion":"0.52.1"},{"online":true}]}
            })),
        }
    }

    /// Exercise the page entry with distinct shell/main outputs. The shell only sees a fixed
    /// request (the page's args never choose a path). Raw logs never reach the hosted client.
    #[tokio::test]
    async fn the_report_is_redacted_before_leaving_the_core() {
        use crate::server::{Call, Events, Scope};
        use serde_json::value::to_raw_value;

        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let registry = crate::registry();
        let (main, _main_output, mut main_frames) = Events::capture();
        let (shell, _shell_output, mut shell_frames) = Events::capture();
        let send = |name: &str, events: &Events, params: Value| {
            registry.get(name).unwrap()(Call {
                params: to_raw_value(&params).unwrap(),
                bin: None,
                scope: Scope::detached(),
                events: events.clone(),
            })
        };
        send(
            "ipc.start",
            &shell,
            json!({"policy":crate::ipc::test_policy(),"windowCreates":true}),
        )
        .await
        .unwrap();
        send(
            "diagnostics.hostFacts",
            &main,
            json!({"node":"24","cutOffCallers":0}),
        )
        .await
        .unwrap();
        let page = tokio::spawn(send(
            "ipc.call",
            &shell,
            json!({
                "channel":"diagnostics:build","dir":"invoke","caller":{"key":"w2","window":2},"args":["/untrusted"]
            }),
        ));
        let ask = |frame: crate::wire::Frame, name: &str| {
            let frame: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(frame["event"], "port");
            assert_eq!(frame["data"]["method"], name);
            frame["data"].clone()
        };
        let native = ask(shell_frames.recv().await.unwrap(), "diagnostics.facts");
        assert_eq!(native["port"], 0);
        assert!(native["args"].is_null());
        send("ports.answer",&shell,json!({"port":0,"ask":native["ask"],"ok":true,"value":{
            "system":{"appVersion":"1","packaged":true,"electron":"shell","chrome":"?","platform":"darwin",
                "arch":"arm64","osRelease":"25","osVersion":"26","language":"ko"},
            "display":{"rendering":"hardware","reducedMotion":false},
            "logLines":["token=private-marker"], "probeLines":[]
        }})).await.unwrap();
        let answer = page.await.unwrap().unwrap();
        let report: Value = serde_json::from_str(answer.result.get()).unwrap();
        let text = report["value"].as_str().unwrap();
        assert!(text.contains("token=<secret>"));
        assert!(!text.contains("private-marker"));
        assert!(main_frames.try_recv().is_err());
        *HOST.relock() = None;
        crate::ports::close_all(&shell);
    }

    #[test]
    fn report_preserves_versions_setup_peers_and_folds_log_sections_in_order() {
        let setup = json!({"ompReady":true,"automatic":false,"items":[
            {"id":"bun","required":true,"phase":"present","presence":{"kind":"present","version":"1.2.19","path":"/Users/example/.bun/bin/bun"}},
            {"id":"omp","phase":"present","presence":{"kind":"outdated","version":"18.11.1","minimum":"19.2.0"}},
            {"id":"gh","phase":"failed","presence":{"kind":"missing"},"failure":{"reason":"network","exitCode":6}}
        ]});
        let report = lines("2026-10-18T05:00:00.000Z", shell(), host(), Some(setup));
        assert_eq!(
            json!(report),
            json!([
                "Momo diagnostics","Redacted on this computer; nothing was uploaded. Check it before you share it.",
                "Generated: 2026-10-18T05:00:00.000Z","","## Versions","Momo: 0.35.1","omp: 18.11.1",
                "Shell: 36.4.0, Chrome 136.0.7103.113, Node 22.16.0","OS: darwin 26.0.1 (kernel 25.0.0), arm64",
                "Language: ko","Display: software rendering, Reduce motion on","Hub calls given up that cut off their caller (core kept): 3",
                "","## Machine setup","Machine setup: omp ready, automatic install off",
                "- bun (required): present; present 1.2.19 (/Users/example/.bun/bin/bun)",
                "- omp: present; outdated 18.11.1 < 19.2.0","- gh: failed; missing; failed: network exit 6",
                "","## Paired computers","Hosts this computer uses: 2 connected (0.52.7, 0.50.0)",
                "Devices using this computer: none connected","",
                "## Probes (console windows, slow steps, long waits, stalls; last 30)",{"log":"probe"},"",
                "## Runtime log (last 100 entries, repeats folded)",{"log":"recent"}
            ])
        );
    }

    #[test]
    fn empty_sources_keep_the_empty_log_and_omit_probe_and_failure_sections() {
        let mut facts = shell();
        facts.system.packaged = false;
        facts.system.language = None;
        facts.display.reduced_motion = None;
        facts.log_lines.clear();
        facts.probe_lines.clear();
        let mut host = host();
        host.cut_off_callers = 0;
        let report = lines("now", facts, host, None);
        let text = report
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        for wanted in [
            "Momo: 0.35.1 (dev build)",
            "omp: not detected",
            "Language: unknown",
            "Reduce motion unknown",
            "Machine setup: not started",
            "(empty)",
        ] {
            assert!(text.contains(wanted), "{wanted}");
        }
        assert!(!text.contains("## Probes"));
        assert!(!text.contains("Hub calls"));
        assert_eq!(presence(&Value::Null), "not checked yet");
        assert_eq!(
            presence(&json!({"kind":"broken","detail":"a".repeat(301)})),
            format!("broken: {}…", "a".repeat(300))
        );
    }
}
