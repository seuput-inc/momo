//! Sample once per desktop. Pressure can only nominate tabs; the pool and the
//! exact stock process still have to agree that each one can go to sleep.
use super::{Ctx, Desktop, R, desktop_launch, page, state::Entry};
use crate::memory::{
    self, Reading,
    hibernate::{HibernateEngine, HibernatePolicy, TabInput},
};
use crate::server::{Fault, Scope};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

fn log(profile: &Path, source: &str, message: &str, details: Value) {
    let (file, context) = crate::hub::desktop::runtime_log(profile, &Value::Null);
    let line = json!({"source":source,"message":message,"details":details});
    tokio::task::spawn_blocking(move || crate::logs::runtime::append(&file, &line, &context));
}

fn fixture_reading(v: Value) -> Option<Reading> {
    let total = v["totalGb"].as_f64()?;
    let available = v["availableGb"].as_f64()?;
    if total <= 0.0 || !(0.0..=total).contains(&available) {
        return None;
    }
    let bytes = |gb: f64| (gb * 1073741824.0) as u64;
    Some(Reading {
        total_bytes: bytes(total),
        available_bytes: bytes(available),
        pressure: serde_json::from_value(v["pressure"].clone()).ok()?,
        machine: Default::default(),
    })
}

// Match src/shared/idle-stop.ts. Never disables the proactive window only.
// Pressure and the resident cap remain the engine's own decisions.
fn idle_quiet_ms(minutes: Option<&Value>) -> Option<u64> {
    match minutes.and_then(Value::as_f64).filter(|v| *v >= 0.0) {
        Some(0.0) => None,
        Some(minutes) => Some((minutes * 60_000.0) as u64),
        None => Some(memory::hibernate::DEFAULT_PROACTIVE_QUIET_MS),
    }
}

pub(super) fn start(ctx: &Ctx) {
    let ctx = ctx.clone();
    let Some((profile, locale, prefs)) = ctx.with(|p| {
        let d = p.desktop.as_ref()?;
        Some((
            d.profile.clone(),
            d.inputs["locale"].as_str().unwrap_or("en").to_owned(),
            d.inputs["prefs"].as_str()?.to_owned(),
        ))
    }) else {
        return;
    };
    let fixture = std::env::var_os("MOMO_TEST_MEMORY")
        .map(PathBuf::from)
        .filter(|p| {
            std::env::var_os("MOMO_TEST_MOMO_HOME").is_some_and(|s| !s.is_empty())
                && p.parent().is_some()
                && p.parent() == profile.parent()
        });
    let timing = |name: &str, default| {
        fixture
            .as_ref()
            .and_then(|_| std::env::var(name).ok()?.parse::<u64>().ok())
            .filter(|ms| *ms > 0)
            .unwrap_or(default)
    };
    let delay = Duration::from_millis(timing("MOMO_TEST_MEMORY_MS", 5000));
    let mut engine = HibernateEngine::new(HibernatePolicy {
        pressure_quiet_ms: timing(
            "MOMO_TEST_IDLE_RELEASE_MS",
            memory::hibernate::DEFAULT_PRESSURE_QUIET_MS,
        ),
        ..Default::default()
    });
    super::spawn(async move {
        let mut next_record = 0;
        loop {
            tokio::time::sleep(delay).await;
            if !ctx.out.open() || ctx.with(|p| p.quitting) {
                break;
            }
            let reading = match &fixture {
                Some(file) => tokio::fs::read(file)
                    .await
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .and_then(fixture_reading),
                None => memory::reading(4000, Scope::detached())
                    .await
                    .ok()
                    .flatten(),
            };
            let Some(reading) = reading else { continue };
            if reading.pressure == memory::Pressure::Critical {
                // The Preview's Memory Saver gives up one long-hidden page.
                let _ = crate::ipc::shell_request::<Value>("previewTabs.memory", &json!({})).await;
            }
            let now = momo_base::clock::now_ms();
            let short = memory::hibernate::is_memory_short(
                Some(&reading),
                engine.policy().reserve_fraction,
            );
            if !short {
                next_record = 0
            } else if now >= next_record
                && let Ok(record) = crate::procs::desktop_pressure(|| owners(&ctx), &locale).await
            {
                log(
                    &profile,
                    "memory",
                    "memory short",
                    json!({"reading":reading,"top":record["top"].to_string(),"sessions":record["sessions"].to_string()}),
                );
                next_record = now + 300_000;
            }
            if let Ok(stored) = crate::prefs::get(&prefs, "idleStopMinutes") {
                let proactive_quiet_ms = idle_quiet_ms(stored.as_ref());
                if proactive_quiet_ms != engine.policy().proactive_quiet_ms {
                    engine.configure(HibernatePolicy {
                        proactive_quiet_ms,
                        ..engine.policy().clone()
                    });
                }
            }
            let _ = release(&ctx, &mut engine, &reading, &profile).await;
        }
    });
}

fn owners(ctx: &Ctx) -> Value {
    ctx.with(|pool| {
        let mut owners = Vec::new();
        let mut tabs = Vec::new();
        for e in &pool.entries {
            let Some(tag) = e.process_tag.as_ref() else {
                continue;
            };
            let pid = e
                .page
                .lane
                .as_deref()
                .and_then(page::stock_process)
                .map(|p| p.0);
            let label = e
                .title
                .as_ref()
                .and_then(|s| s.as_deref())
                .unwrap_or(&e.tab_id);
            owners.push(json!({"tag":tag,"cwd":e.cwd.as_deref().unwrap_or_default(),"pid":pid}));
            tabs.push(json!({"pid":pid,"label":label}));
        }
        json!({"owners":owners,"tabs":tabs})
    })
}

/// The project list of this computer (`device` none) or of paired `device` names folders that are gone. A Momo worktree
/// among them is finished (disk care removed it once its work landed, or it was discarded): its session never comes
/// back through a tab a relaunch restored and nobody has shown since. The tab closes; the session stays.
pub(crate) fn close_finished_tabs(device: Option<String>, state: &Value) {
    let folders: Vec<String> = state["gone"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|folder| crate::git::project::is_momo_worktree_folder(folder))
        .map(str::to_owned)
        .collect();
    if folders.is_empty() {
        return;
    }
    crate::hub::post(move || {
        super::spawn(async move {
            if let Some(ctx) = super::ctx_of(super::DESKTOP) {
                close_finished(&ctx, device.as_deref(), &folders).await;
            }
        });
    });
}

async fn close_finished(ctx: &Ctx, device: Option<&str>, folders: &[String]) {
    let Ok(closed) = ctx.close_asleep_tabs_in(device, folders).await else {
        return;
    };
    let tabs = closed.as_array().map_or(0, Vec::len);
    if tabs > 0
        && let Some(profile) =
            ctx.with(|pool| pool.desktop.as_ref().map(|desktop| desktop.profile.clone()))
    {
        log(
            &profile,
            "tab-layout",
            "closed restored tabs of finished worktrees",
            json!({"level":"info","device":device.unwrap_or("local"),"tabs":tabs}),
        );
    }
}

async fn release(
    ctx: &Ctx,
    engine: &mut HibernateEngine,
    reading: &Reading,
    profile: &Path,
) -> R<()> {
    let tabs: Vec<TabInput> =
        serde_json::from_value(ctx.memory_tabs().await?).map_err(Fault::internal)?;
    let sample = if tabs.iter().any(|t| t.quiet == Some(true)) {
        memory::hibernate::process_sample(None, &tabs, 4000, Scope::detached()).await?
    } else {
        Default::default()
    };
    let pass = engine.evaluate(momo_base::clock::now_ms(), Some(reading), &tabs, &sample);
    for pick in pass.evict {
        if !ctx.with(|pool| {
            !pool.quitting
                && pool.entry(&pick.tab_id).is_some_and(|e| {
                    e.session_file == pick.session_path
                        && e.page
                            .lane
                            .as_deref()
                            .and_then(page::stock_process)
                            .is_some_and(|(pid, _)| pid == pick.pid)
                })
        }) {
            continue;
        }
        let outcome = ctx.try_sleep(&pick.tab_id).await?;
        log(
            profile,
            "memory",
            if outcome.is_ok() {
                "memory release"
            } else {
                "memory release kept"
            },
            json!({"tab":pick.tab_id,"bytes":pick.bytes,"quietMs":pick.quiet_ms,
                "trigger":pick.reason,"kept":outcome.err()}),
        );
    }
    Ok(())
}

pub(super) fn released(entry: &Entry, desktop: &Desktop) {
    let (Some(tag), Some(id), Some(lane)) = (
        entry.process_tag.clone(),
        entry.page.lane.clone(),
        entry.local_lane.clone(),
    ) else {
        return;
    };
    let profile = desktop.profile.clone();
    let session = entry.session_file.clone();
    // Register before yielding the pool, even for a tab with no journal yet.
    let finish = super::windows_lifecycle::closing_children(entry);
    super::spawn(async move {
        // A journaled tab already has a receipt registered by retiring().
        let gone = match session.as_deref() {
            Some(file) => super::windows_lifecycle::exited(super::DESKTOP, file, None)
                .await
                .is_ok(),
            None => lane.exit_confirmed(&id).await,
        };
        if !gone {
            finish(false);
            return;
        }
        let report = desktop_launch::probe(
            "procs.end",
            json!({"env":crate::procs::SESSION_TAG_ENV,"tags":[tag],
                "keepArg":crate::procs::STOCK_WORKER_ARG,"graceMs":5000,"timeoutMs":15000}),
        )
        .await;
        finish(report.as_ref().is_ok_and(children_gone));
        if let Ok(report) = report
            && let Some(ended) = report["ended"].as_array()
            && !ended.is_empty()
        {
            log(
                &profile,
                "session-processes",
                "ended",
                json!({"reason":"closed","session":session,"processes":ended.len()}),
            );
        }
    });
}

fn children_gone(report: &Value) -> bool {
    ["left", "kept", "own"]
        .iter()
        .all(|field| report[*field].as_array().is_some_and(Vec::is_empty))
}

#[test]
fn a_folder_needs_a_complete_process_cleanup_report() {
    let clean = json!({"ended":[{"pid":1}],"left":[],"kept":[],"own":[]});
    assert!(children_gone(&clean));
    assert!(!children_gone(&Value::Null));
    for field in ["left", "kept", "own"] {
        let mut report = clean.clone();
        report[field] = json!(["still held"]);
        assert!(!children_gone(&report));
    }
}

#[test]
fn idle_stop_setting_controls_the_proactive_window() {
    assert_eq!(idle_quiet_ms(None), Some(30 * 60_000));
    assert_eq!(idle_quiet_ms(Some(&json!(-1))), Some(30 * 60_000));
    assert_eq!(idle_quiet_ms(Some(&json!(0))), None);
    assert_eq!(idle_quiet_ms(Some(&json!(15))), Some(15 * 60_000));
}

#[test]
fn only_the_low_memory_reading_requests_release() {
    for (available, short) in [(8.0, false), (1.5, true)] {
        let reading =
            fixture_reading(json!({"totalGb":16,"availableGb":available,"pressure":"normal"}))
                .unwrap();
        assert_eq!(
            memory::hibernate::is_memory_short(Some(&reading), 0.15),
            short
        );
    }
    assert!(fixture_reading(json!({"totalGb":16,"availableGb":-1,"pressure":"normal"})).is_none());
}

#[cfg(test)]
#[tokio::test]
async fn a_restored_tab_nobody_showed_goes_with_its_finished_worktree() {
    let (_profile, ctx) = super::desktop_resume::test_desktop();
    let gone = "/Users/me/momo/workspaces/app/fix";
    ctx.with(|pool| {
        for (seq, tab, status, cwd) in [
            (2, "restored", "asleep", gone),
            (3, "used", "ready", gone),
            (
                4,
                "elsewhere",
                "asleep",
                "/Users/me/momo/workspaces/app/other",
            ),
        ] {
            let mut entry = Entry::new(seq, tab.into(), 6, "agent".into(), status.into());
            entry.cwd = Some(cwd.into());
            pool.entries.push(entry);
        }
    });
    close_finished(&ctx, None, &[gone.to_owned()]).await;
    let left = ctx.with(|pool| {
        pool.entries
            .iter()
            .map(|entry| entry.tab_id.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(left, ["held", "used", "elsewhere"]);
}
