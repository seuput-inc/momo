//! A worker owns its setup task from checkout until the hook exits or the
//! tab closes. The hook and the sidecar can start together. The first turn
//! waits, including a prompt entered directly in the worker's tab.

pub(super) mod builds;

use super::state::{Ctx, R};
use super::{desktop_control, desktop_gui, spawn};
use crate::agentctl::service;
use crate::agentctl::service::types::WorktreeSetupReport;
use crate::pool::checkout;
use crate::server::Fault;
use serde_json::Value;
use tokio::sync::watch;

fn setup_failure(report: Value) -> Option<String> {
    let hook = match serde_json::from_value::<WorktreeSetupReport>(report) {
        Ok(hook) if hook.ok => return None,
        Ok(hook) => hook,
        Err(error) => return Some(format!("Invalid setup report: {error}")),
    };
    let reason = if hook.timed_out || hook.exit_code.is_some() {
        service::text::hook_failure(&hook)
    } else {
        format!("{} ended without an exit status", hook.script)
    };
    Some(format!(
        "{reason}. Log: {}\n{}",
        hook.log_path, hook.output_tail
    ))
}

impl Ctx {
    pub(super) fn begin_worker_setup(&self, tab: &str, cwd: &str) {
        self.start_worker_setup(tab, cwd, None);
    }

    fn start_worker_setup(&self, tab: &str, cwd: &str, restore: Option<builds::Resume>) {
        let Some((seq, tree, mut closed)) = self.with(|pool| {
            let entry = pool.entry_mut(tab)?;
            let tree = entry.worktree.as_ref()?;
            if entry.worker_setup.is_some()
                || (restore.is_none() && tree["setupPending"] != true)
                || tree["path"].as_str() != Some(cwd)
            {
                return None;
            }
            let (gate, closed) = watch::channel(());
            entry.worker_setup = Some(gate);
            Some((entry.seq, tree.clone(), closed))
        }) else {
            return;
        };
        let ctx = self.clone();
        let tab = tab.to_owned();
        let cwd = cwd.to_owned();
        spawn(async move {
            // Closing drops the setup future. Its supervisor loses stdin and
            // ends the install's process tree even if the hook is hung.
            let result = tokio::select! {
                biased;
                _ = closed.changed() => return,
                result = async {
                    let primary = desktop_gui::repository::checkout_primary(&cwd, &tree).await?;
                    if let Some(restore) = restore {
                        // Hold through completion: a second tab must see the consumed
                        // receipt, and the hook can come from the primary checkout.
                        // The supervisor bounds this section with its 120 s deadline.
                        let _lock = checkout::lock(&primary).await;
                        let branch = tree["branch"].as_str().unwrap_or_default();
                        if !restore.authorized(&primary, &cwd, branch).await {
                            return Ok(None);
                        }
                        let status = checkout::worker_setup(&primary, &cwd).await?;
                        if status.as_ref().is_some_and(|report| report["ok"] == true)
                            && let Err(error) = restore.done() {
                            crate::disk::report_degraded("worker-builds.json", &error.message);
                        }
                        Ok(status)
                    } else {
                        checkout::worker_setup(&primary, &cwd).await
                    }
                } => result,
            };
            let Some((win, path)) = ctx.with(|pool| {
                let entry = pool.entry_mut(&tab).filter(|e| e.seq == seq)?;
                if let Some(tree) = entry.worktree.as_mut().and_then(Value::as_object_mut) {
                    tree.remove("setupPending");
                }
                entry.worker_setup = None;
                Some((entry.win_id, entry.session_file.clone()))
            }) else {
                return;
            };
            let _ = ctx.notify_window_tabs_changed(win).await;
            let _ = ctx.forward_status(&tab).await;
            if desktop_control::refresh(&ctx).await.is_err() {
                return;
            }
            let Ok(control) = service::instance(desktop_control::PORT) else {
                return;
            };
            let failure = match result {
                Ok(Some(report)) => setup_failure(report),
                Ok(None) => None,
                Err(error) => Some(error.message),
            };
            if let Some(message) = failure {
                let control = control.clone();
                tokio::spawn(async move {
                    control.worker_setup_failed(&tab, &message).await;
                });
            }
            if let Some(path) = path {
                tokio::spawn(async move {
                    control.deliver_to(&path, None).await;
                });
            }
        });
    }

    pub(super) async fn wait_worker_setup(&self, tab: &str) -> R<()> {
        if let Some((cwd, restore)) = builds::Resume::pending(self, tab) {
            self.start_worker_setup(tab, &cwd, Some(restore));
        }
        let gate = self.with(|pool| {
            let entry = pool.entry(tab)?;
            Some((entry.seq, entry.worker_setup.as_ref()?.subscribe()))
        });
        if let Some((seq, mut gate)) = gate {
            let _ = gate.changed().await;
            if !self.with(|pool| pool.live(seq)) {
                return Err(Fault::new("tab_closed", service::TAB_GONE));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_wait_line_never_hides_how_setup_ended() {
        let mut report = serde_json::json!({
            "ok":false, "script":".momo/worktree-setup", "timedOut":true,
            "exitCode":null, "durationMs":120000, "logPath":"setup.log",
            "outputTail":"waiting for a heavy slot"
        });
        let timeout = setup_failure(report.clone()).unwrap();
        assert!(timeout.contains("timed out after 120s"));
        assert!(timeout.contains("setup.log"));
        assert!(timeout.contains("waiting for a heavy slot"));
        report["timedOut"] = false.into();
        assert!(
            setup_failure(report.clone())
                .unwrap()
                .contains("without an exit status")
        );
        report["exitCode"] = 7.into();
        report["outputTail"] = "".into();
        assert!(setup_failure(report.clone()).unwrap().contains("exit 7"));
        report["ok"] = true.into();
        assert_eq!(setup_failure(report), None);
    }

    #[tokio::test]
    async fn a_worker_turn_waits_for_setup_and_cannot_move_to_a_reused_id() {
        let (_dir, ctx) = super::super::desktop_resume::test_desktop();
        for closed in [false, true] {
            ctx.with(|pool| pool.entries[0].worker_setup = Some(watch::Sender::new(())));
            let wait = ctx.wait_worker_setup("held");
            tokio::pin!(wait);
            tokio::select! {
                biased;
                result = &mut wait => panic!("setup still running: {result:?}"),
                () = std::future::ready(()) => {}
            }
            ctx.with(|pool| {
                pool.entries[0].worker_setup = None;
                if closed {
                    pool.entries[0].seq += 1;
                }
            });
            assert_eq!(wait.await.is_err(), closed);
        }
    }
}
