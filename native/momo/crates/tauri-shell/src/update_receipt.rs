//! The install helper and the first page of the next launch share these receipts with NSIS and the swap script.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{fs, io, path::Path};

const PENDING: &str = "update-install.json";
const FAILED: &str = "update-start-failed.json";

#[derive(Deserialize)]
struct Pending {
    from: String,
    to: String,
    mode: String,
    trigger: String,
    at: i64,
    presence: Option<Value>,
    local: Option<Value>,
}

fn pending(bytes: &[u8]) -> Option<Pending> {
    let p: Pending = serde_json::from_slice(bytes).ok()?;
    (matches!(p.mode.as_str(), "relaunch" | "nsis") && p.at.unsigned_abs() <= 8_640_000_000_000_000)
        .then_some(p)
}

pub(crate) fn presence(windows: &[(bool, bool, bool)]) -> Option<&'static str> {
    if windows.is_empty() {
        return None;
    }
    if !windows.iter().any(|w| w.0) {
        return Some("hidden");
    }
    if windows.iter().filter(|w| w.0).all(|w| w.1) {
        return Some("minimized");
    }
    (!windows.iter().any(|w| w.2)).then_some("behind")
}

fn last_swap(log: &str) -> Option<(&str, &str)> {
    let mut outcome = None;
    for line in log.lines().rev() {
        if let Some((date, paths)) = line.strip_prefix("swap ").and_then(|s| s.split_once(": "))
            && !date.is_empty()
            && paths
                .split_once(" -> ")
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        {
            return Some((date, outcome.unwrap_or("unknown")));
        }
        let line = line.trim();
        if outcome.is_none()
            && (matches!(
                line,
                "installed"
                    | "started"
                    | "start failed; previous app restored"
                    | "start failed; previous app lost"
                    | "start failed; the swap restores"
                    | "install failed; previous app restored"
                    | "copy failed"
                    | "cannot move old app"
                    | "staged app missing"
                    | "app still running; swap skipped"
            ) || line.starts_with("start failed; restore failed:"))
        {
            outcome = Some(line);
        }
    }
    None
}

pub(crate) fn relaunch_presence(profile: &Path, now: i64) -> Value {
    fs::read(profile.join(PENDING))
        .ok()
        .and_then(|bytes| pending(&bytes))
        .filter(|p| (0..=900_000).contains(&now.saturating_sub(p.at)))
        .and_then(|p| p.presence)
        .filter(|v| matches!(v.as_str(), Some("hidden" | "minimized" | "behind")))
        .unwrap_or_default()
}

fn save(profile: &Path, name: &str, v: &Value) -> io::Result<()> {
    crate::profile_file::replace(profile, name, &serde_json::to_vec(v)?)
}

pub(crate) fn record(
    profile: &Path,
    version: &str,
    now: i64,
    request: &Value,
    presence: Option<&str>,
) -> io::Result<Value> {
    let mut p = json!({"mode":request["mode"],"trigger":request["trigger"],"from":version,"to":request["version"],"at":now});
    if let Some(presence) = presence {
        p["presence"] = presence.into();
    }
    if request["local"] == true {
        p["local"] = true.into();
    }
    save(profile, PENDING, &p)?;
    p.as_object_mut().unwrap().remove("at");
    p["event"] = "helper".into();
    Ok(p)
}

/// A launch may die before showing a page. Only consume the previous receipt once a page actually loaded.
pub(crate) fn started(profile: &Path, current: &str, now: i64, pid: u32) -> Value {
    let mut logs = Vec::new();
    if let Err(e) = save(
        profile,
        "app-started.json",
        &json!({"version":current,"at":now,"pid":pid}),
    ) {
        logs.push(json!({"event":"start-mark-failed","reason":e.to_string()}));
    }
    let earlier: Value = fs::read(profile.join(FAILED))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut local = Value::Null;
    let mut held = earlier["version"]
        .as_str()
        .filter(|_| earlier["at"].is_number())
        .map(str::to_owned);
    if let Ok(bytes) = fs::read(profile.join(PENDING))
        && fs::remove_file(profile.join(PENDING)).is_ok()
        && let Some(p) = pending(&bytes)
    {
        let outcome = if p.to == current {
            "installed"
        } else if p.from == current {
            "rolled back"
        } else {
            "changed"
        };
        let mut result = json!({"event":"result","outcome":outcome,"previous":p.from,"expected":p.to,
            "current":current,"mode":p.mode,"trigger":p.trigger,"launchedAt":crate::js_date::iso_ms(p.at)});
        if p.local == Some(Value::Bool(true)) {
            local = json!({"version":p.to,"result": if current == p.to {"started"} else {"rolled back"}});
        }
        if p.mode == "relaunch"
            && let Ok(log) = fs::read_to_string(profile.join("updates/swap.log"))
            && let Some((at, swap)) =
                last_swap(&log[log.ceil_char_boundary(log.len().saturating_sub(16384))..])
        {
            result["swapAt"] = at.into();
            result["swapOutcome"] = swap.into();
            if swap.starts_with("start failed") && current != p.to && p.to != "unknown" {
                held = Some(p.to.clone());
                let count = if earlier["version"] == p.to && earlier["at"].is_number() {
                    earlier["count"].as_f64().unwrap_or(1.0).max(1.0) as u64
                } else {
                    0
                };
                if let Err(e) = save(
                    profile,
                    FAILED,
                    &json!({"version":p.to,"at":now,"count":count.saturating_add(1)}),
                ) {
                    logs.push(json!({"event":"start-failure-not-saved","reason":e.to_string()}));
                }
            }
        }
        logs.push(result);
    }
    // NSIS can have written the failure itself. A successful retry clears only the running version.
    if held.as_deref() == Some(current) {
        held = None;
        if let Err(e) = fs::remove_file(profile.join(FAILED))
            && e.kind() != io::ErrorKind::NotFound
        {
            logs.push(json!({"event":"start-failure-not-cleared","reason":e.to_string()}));
        }
    }
    json!({"logs":logs,"local":local,"held":held})
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn relaunch_restores_only_a_recent_known_presence() {
        assert_eq!(presence(&[]), None);
        assert_eq!(presence(&[(false, false, false)]), Some("hidden"));
        assert_eq!(
            presence(&[(false, false, false), (true, true, false)]),
            Some("minimized")
        );
        assert_eq!(presence(&[(true, false, false)]), Some("behind"));
        assert_eq!(presence(&[(true, false, true)]), None);
        let dir = tempdir().unwrap();
        let root = dir.path();
        let input = json!({"version":"2", "mode":"relaunch","trigger":"quit"});
        record(root, "1", 100, &input, Some("hidden")).unwrap();
        assert_eq!(relaunch_presence(root, 100), "hidden");
        assert_eq!(relaunch_presence(root, 900100), "hidden");
        for now in [99, 900101] {
            assert!(relaunch_presence(root, now).is_null());
        }
        for invalid in [r#"{"presence":"hidden","at":100}"#, "null", "bad"] {
            fs::write(root.join(PENDING), invalid).unwrap();
            assert!(relaunch_presence(root, 100).is_null());
        }
    }

    #[test]
    fn newest_swap_entry_keeps_the_last_outcome_after_its_header() {
        for outcome in [
            "started",
            "start failed; previous app restored",
            "start failed; previous app lost",
            "start failed; the swap restores",
            "start failed; restore failed: no .previous",
            "copy failed",
        ] {
            let text = format!(
                "swap old: /s -> /d\nstarted\nswap Tue 14:03:22: /s -> /d\ninstalled\nnoise\n{outcome}\n"
            );
            assert_eq!(last_swap(&text), Some(("Tue 14:03:22", outcome)));
        }
        assert_eq!(
            last_swap("swap t: /s -> /d\nstill running\n"),
            Some(("t", "unknown"))
        );
        assert_eq!(last_swap("started\n"), None);
    }

    #[test]
    fn first_page_records_the_outcome_and_counts_only_failed_starts_of_the_target() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("updates")).unwrap();
        let input = json!({"version":"2","mode":"relaunch","trigger":"auto","local":true});
        fs::write(
            root.join("updates/swap.log"),
            "swap date: /s -> /d\nstart failed; previous app restored\n",
        )
        .unwrap();
        for (current, count, outcome) in [
            ("1", 1, "rolled back"),
            ("3", 2, "changed"),
            ("2", 0, "installed"),
        ] {
            record(root, "1", 1, &input, None).unwrap();
            let report = started(root, current, 2, 4242);
            assert_eq!(
                report["logs"][0],
                json!({"event":"result","previous":"1","expected":"2","current":current,
                "mode":"relaunch","trigger":"auto","launchedAt":"1970-01-01T00:00:00.001Z","swapAt":"date",
                "swapOutcome":"start failed; previous app restored","outcome":outcome})
            );
            assert!(!root.join(PENDING).exists());
            assert!(
                fs::read_to_string(root.join("app-started.json"))
                    .unwrap()
                    .contains(&format!("\"version\":\"{current}\""))
            );
            if count == 0 {
                assert!(!root.join(FAILED).exists());
            } else {
                let held: Value =
                    serde_json::from_slice(&fs::read(root.join(FAILED)).unwrap()).unwrap();
                assert_eq!(held, json!({"version":"2","count":count,"at":2}));
            }
        }
        for (mode, v, swap) in [
            ("nsis", "2", "start failed; previous app restored"),
            ("relaunch", "unknown", "start failed; previous app lost"),
            ("relaunch", "2", "copy failed"),
        ] {
            fs::write(
                root.join("updates/swap.log"),
                format!("swap t: /s -> /d\n{swap}\n"),
            )
            .unwrap();
            record(
                root,
                "1",
                1,
                &json!({"mode":mode,"version":v,"trigger":"quit"}),
                None,
            )
            .unwrap();
            started(root, "1", 2, 1);
            assert!(!root.join(FAILED).exists());
        }
    }
}
