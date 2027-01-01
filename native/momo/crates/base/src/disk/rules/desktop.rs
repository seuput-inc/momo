//! Desktop scheduling and history for automatic workspace cleanup. Repository
//! inspection and removal run in the owning pool, under its checkout claims.
use super::{Run, RunRow, State, read_state, update};
use crate::clock::{Timer, after, now_ms};
use crate::disk::{self, Care, care::Desktop};
use crate::relock::Relock;
use crate::server::{Closing, Fault, Scope, on_pool};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

const SETTINGS_MS: u64 = 10_000;

use crate::disk::care::{FreeSpace, diagnostic};

type Sweep =
    fn(PathBuf, Scope, State, u64, &'static str) -> Closing<'static, Result<Vec<RunRow>, Fault>>;
static SWEEP: OnceLock<Sweep> = OnceLock::new();

pub fn bind_desktop(sweep: Sweep) {
    let _ = SWEEP.set(sweep);
}

type Receipt = watch::Receiver<Option<Result<(), Fault>>>;

#[derive(Default)]
struct Schedule {
    next: Option<(u64, &'static str)>,
    timer: Option<Timer>,
    running: Option<Receipt>,
    failures: u32,
}

impl Schedule {
    fn clear(&mut self) {
        self.next = None;
        if let Some(timer) = self.timer.take() {
            timer.cancel();
        }
    }

    fn finished(&mut self, failed: bool, now: u64) -> (u64, &'static str) {
        self.running = None;
        let delay = disk::retry_delay(&mut self.failures, failed);
        self.next
            .unwrap_or_else(|| (now.saturating_add(delay), "hourly"))
    }
}

pub(in crate::disk) struct DesktopCleanup {
    automatic: bool,
    schedule: Mutex<Schedule>,
}

impl DesktopCleanup {
    pub(in crate::disk) fn new(automatic: bool) -> Self {
        Self {
            automatic,
            schedule: Mutex::default(),
        }
    }

    /// Called after cancelling the desktop scope. Do not release its claims while Git is working.
    pub(in crate::disk) async fn drain(&self) {
        let running = {
            let mut schedule = self.schedule.relock();
            schedule.clear();
            schedule.running.clone()
        };
        if let Some(mut running) = running {
            let _ = running.wait_for(Option::is_some).await;
        }
    }
}

/// A handle tied to one generation. Hosted callers continue to use their own port.
#[derive(Clone)]
pub struct Local(Arc<Desktop>);

pub fn local(profile: &Path) -> Result<Option<Local>, Fault> {
    match disk::current()? {
        Care::Hosted(_) => Ok(None),
        Care::Desktop(service) if service.profile == profile => Ok(Some(Local(service))),
        Care::Desktop(_) => Err(Fault::invalid_params("Wrong cleanup profile")),
    }
}

pub(in crate::disk) fn start_desktop(service: &Arc<Desktop>) {
    let local = Local(service.clone());
    local.arm(
        &mut service.cleanup.schedule.relock(),
        "startup",
        now_ms().saturating_add(disk::FIRST_DELAY_MS),
    );
}

impl Local {
    pub fn report_error(&self, error: &Fault) {
        self.0.report(
            "auto-cleanup report failed",
            json!({
                "code":error.code, "error":diagnostic(&error.message)
            }),
        );
    }

    pub fn preview_seen(&self, run: &str) {
        self.0
            .report("auto-cleanup preview seen", json!({"run":run}));
    }

    pub fn status(&self) -> (bool, Option<u64>, bool) {
        let schedule = self.0.cleanup.schedule.relock();
        (
            schedule.running.is_some(),
            schedule.next.map(|(at, _)| at),
            self.0.cleanup.automatic,
        )
    }

    pub fn settings_changed(&self) {
        self.arm(
            &mut self.0.cleanup.schedule.relock(),
            "settings",
            now_ms().saturating_add(SETTINGS_MS),
        );
    }

    pub async fn run_now(&self) -> Result<(), Fault> {
        if self.0.isolated {
            return Err(Fault::new(
                "unavailable",
                "Workspace cleanup is unavailable in an isolated profile.",
            ));
        }
        let mut receipt = self.begin(None).ok_or_else(Fault::cancelled)?;
        let result = receipt
            .wait_for(Option::is_some)
            .await
            .map_err(|_| Fault::cancelled())?;
        result.clone().ok_or_else(Fault::cancelled)?
    }

    fn arm(&self, schedule: &mut Schedule, trigger: &'static str, at: u64) {
        schedule.clear();
        if !self.0.cleanup.automatic || self.0.scope.cancelled() {
            return;
        }
        let due = (at, trigger);
        schedule.next = Some(due);
        // A settings write during a run queues exactly one new pass behind it.
        if schedule.running.is_none() {
            let weak = Arc::downgrade(&self.0);
            schedule.timer = Some(after(
                Duration::from_millis(at.saturating_sub(now_ms())),
                move || {
                    if let Some(service) = weak.upgrade() {
                        Local(service).begin(Some(due));
                    }
                },
            ));
        }
    }

    fn begin(&self, due: Option<(u64, &'static str)>) -> Option<Receipt> {
        let mut schedule = self.0.cleanup.schedule.relock();
        if self.0.scope.cancelled() || (due.is_some() && schedule.next != due) {
            return None;
        }
        if let Some(running) = &schedule.running {
            return Some(running.clone());
        }
        schedule.clear();
        let (send, receipt) = watch::channel(None);
        schedule.running = Some(receipt.clone());
        let local = self.clone();
        let trigger = due.map_or("run-now", |(_, trigger)| trigger);
        // A window going away cannot cancel a Git mutation or strand the schedule.
        tokio::spawn(async move {
            let runner = local.clone();
            let result = tokio::spawn(async move { runner.perform(trigger).await })
                .await
                .map_err(Fault::io)
                .and_then(|answer| answer);
            if let Err(error) = &result
                && !local.0.scope.cancelled()
            {
                local.0.report(
                    "auto-cleanup failed",
                    json!({"trigger":trigger,"code":error.code,"error":diagnostic(&error.message)}),
                );
            }
            let mut schedule = local.0.cleanup.schedule.relock();
            let (at, next) = schedule.finished(!matches!(result, Ok(false)), now_ms());
            local.arm(&mut schedule, next, at);
            send.send_replace(Some(result.map(|_| ())));
        });
        Some(receipt)
    }

    /// A partial failure still returns the report to the window, with a shorter retry.
    async fn perform(&self, trigger: &'static str) -> Result<bool, Fault> {
        let service = &self.0;
        disk::tree::live(&service.scope)?;
        let file = service.profile.join("disk-care/cleanup.json");
        let path = file.clone();
        let started_at = now_ms();
        let state = on_pool(move || read_state(&path, started_at), "Cleanup read failed").await??;
        if !state.rules.any_on() {
            service.report(
                "auto-cleanup skipped",
                json!({"trigger":trigger, "reason":"rules-off"}),
            );
            return Ok(false);
        }
        disk::tree::live(&service.scope)?;
        let id = disk::random_token()?;
        let preview = !state.may_remove();
        let upgrade_at = state.upgrade_at;
        let sweep = SWEEP.get().ok_or_else(disk::unavailable)?;
        let mut baseline = FreeSpace::default();
        if !preview {
            baseline
                .include(|| {
                    crate::paths::checked_workspaces_root(&crate::paths::momo_home())
                        .into_iter()
                        .collect()
                })
                .await;
        }
        let result = sweep(
            service.profile.clone(),
            service.scope.clone(),
            state,
            started_at,
            trigger,
        )
        .await;
        let (mut rows, error) = match result {
            Ok(rows) => (rows, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        let mut counts = std::collections::BTreeMap::new();
        for row in &mut rows {
            row.error = row.error.as_deref().map(diagnostic);
            *counts.entry(row.outcome.clone()).or_insert(0_u32) += 1;
            if row.outcome == "removed" {
                service.report("auto-cleanup removed", json!({"run":id, "row":row}));
            } else if row.outcome == "failed" {
                service.report(
                    "auto-cleanup inspection failed",
                    json!({"run":id,"error":row.error}),
                );
            }
        }
        let removed = !preview && counts.contains_key("removed");
        if removed {
            disk::invalidate_usage();
        }
        let freed_bytes = baseline.finish(service, removed, false).await;
        disk::tree::live(&service.scope)?;
        rows.sort_by_key(|row| row.outcome == "kept");
        let failed = counts.contains_key("failed");
        let summary = if failed && counts.len() == 1 {
            // A report containing only inspection failures cannot open the preview gate.
            Some("Could not inspect any workspaces".to_owned())
        } else {
            error.as_ref().map(|err| diagnostic(&err.message))
        };
        let run = Run {
            id,
            trigger: trigger.to_owned(),
            started_at,
            finished_at: now_ms(),
            preview,
            counts,
            freed_bytes,
            rows,
            error: summary,
        };
        service.report(
            "auto-cleanup run",
            json!({
                "run":run.id, "trigger":trigger, "preview":preview,
                "counts":run.counts, "freedBytes":freed_bytes, "error":run.error
            }),
        );
        // Preserve settings/preview changes made while the pool was scanning, and never
        // transplant a preview into a replacement state file.
        on_pool(
            move || {
                update(&file, now_ms(), |latest| {
                    if latest.upgrade_at == upgrade_at {
                        latest.record(run);
                    }
                })
            },
            "Cleanup history failed",
        )
        .await??;
        error.map_or(Ok(failed), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_cleanup_backoff_is_bounded_and_a_settings_change_survives_the_run() {
        let mut schedule = Schedule::default();
        assert_eq!(schedule.finished(true, 10), (60_010, "hourly"));
        assert_eq!(schedule.finished(true, 10), (120_010, "hourly"));
        for _ in 0..20 {
            assert!(schedule.finished(true, 10).0 <= 15 * 60_000 + 10);
        }
        assert_eq!(
            schedule.finished(false, 10),
            (disk::HOURLY_MS + 10, "hourly")
        );
        assert_eq!(schedule.finished(true, 10), (60_010, "hourly"));
        schedule.next = Some((SETTINGS_MS, "settings"));
        assert_eq!(schedule.finished(false, 10), (SETTINGS_MS, "settings"));
    }

    #[tokio::test]
    async fn native_cleanup_joins_requests_and_refuses_a_failed_preview() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let _timer = crate::clock::TEST_CLOCK.lock().await;
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("disk-care/cleanup.json");
        static ENTERED: tokio::sync::Notify = tokio::sync::Notify::const_new();
        static PROCEED: tokio::sync::Notify = tokio::sync::Notify::const_new();
        bind_desktop(|_, _, state, _, _| {
            Box::pin(async move {
                ENTERED.notify_one();
                PROCEED.notified().await;
                match state.runs.len() {
                    0 => Err(Fault::internal("Cannot inspect workspaces")),
                    1 => Ok(vec![
                        serde_json::from_value(json!({
                            "path":"/bad", "outcome":"failed",
                            "error":"cannot inspect\nprivate details"
                        }))
                        .unwrap(),
                    ]),
                    _ => Ok(Vec::new()),
                }
            })
        });
        crate::clock::set_manual(1_000);
        // Arm only this runner. A real automatic disk-care timer must never run in this fixture.
        disk::open_desktop(profile.path(), false, false, |_| {}).unwrap();
        {
            let mut owner = disk::CARE.relock();
            let Some(Care::Desktop(service)) = owner.as_mut() else {
                panic!("missing test desktop");
            };
            Arc::get_mut(service).unwrap().cleanup = DesktopCleanup::new(true);
            start_desktop(service);
        }
        let service = local(profile.path()).unwrap().unwrap();
        assert_eq!(service.status(), (false, Some(21_000), true));
        crate::clock::advance(19_999).await;
        assert!(!file.exists());
        crate::clock::advance(1).await;
        ENTERED.notified().await;
        assert_eq!(service.status(), (true, None, true));
        let request = service.begin(None).unwrap();
        let second = service.begin(None).unwrap();
        assert!(request.same_channel(&second));
        super::super::set_policy(&file, None, Some(("/repo", &json!({"mode":"off"})))).unwrap();
        service.settings_changed();
        PROCEED.notify_one();
        service.run_now().await.unwrap_err();
        assert_eq!(service.status(), (false, Some(31_000), true));
        let state = read_state(&file, now_ms()).unwrap();
        assert_eq!(state.runs.len(), 1);
        assert_eq!(state.runs[0].trigger, "startup");
        assert!(state.resolve(Some("/repo")).project_off);
        assert!(state.runs[0].error.is_some());
        assert!(
            !super::super::preview_seen(&file, &state.runs[0].id)
                .unwrap()
                .may_remove()
        );
        crate::clock::advance(10_000).await;
        ENTERED.notified().await;
        PROCEED.notify_one();
        service.run_now().await.unwrap();
        assert_eq!(service.status(), (false, Some(151_000), true));
        let state = read_state(&file, now_ms()).unwrap();
        assert_eq!(state.runs[0].trigger, "settings");
        assert!(state.runs[0].preview);
        assert_eq!(
            state.runs[0].rows[0].error.as_deref(),
            Some("cannot inspect")
        );
        assert!(state.runs[0].error.is_some());
        crate::clock::advance(120_000).await;
        ENTERED.notified().await;
        PROCEED.notify_one();
        service.run_now().await.unwrap();
        assert_eq!(service.status(), (false, Some(3_751_000), true));
        let state = read_state(&file, now_ms()).unwrap();
        assert_eq!(state.runs[0].trigger, "hourly");
        assert!(state.runs[0].preview && state.runs[0].error.is_none());
        disk::close_desktop().await;
        crate::clock::set_real();
        assert!(service.run_now().await.is_err());
    }
}
