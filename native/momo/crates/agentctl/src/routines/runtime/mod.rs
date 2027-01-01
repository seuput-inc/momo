//! Sources owned by the live schedules service. Dropping a poll cancels its I/O. Its completion keeps
//! the service's close pending until the watcher, IMAP connection and any git/gh children are gone.

mod calendar;
mod email;
mod files;
mod git;
mod github;
mod google;
mod linear;
mod messenger;
pub mod sessions;
mod slack;
mod watch;

pub use slack::wake as wake_sockets;

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch as signal};

use crate::schedules::triggers::Context;
use crate::server::Scope;

/// Default polling interval for general GitHub events (`pull_request`, `issue`, `comment`, `push`, etc.).
pub const GITHUB_POLL_MS: u64 = 60_000;
/// Faster polling interval for GitHub CI events (`workflow_finished`, `ci_passed`, `ci_failure`, and run waits).
pub const GITHUB_CI_POLL_MS: u64 = 30_000;
/// Temporary backoff when GitHub rate limit is low or a 403/429 rate-limit response is received.
pub const GITHUB_RATE_LIMIT_BACKOFF_MS: u64 = 5 * 60_000;

#[derive(Clone, Copy, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Timing {
    pub github_poll_ms: u64,
    pub github_ci_poll_ms: Option<u64>,
    pub github_backoff_ms: u64,
    pub git_poll_ms: u64,
    pub email_poll_ms: u64,
    pub file_debounce_ms: u64,
    pub file_max_wait_ms: u64,
    pub file_retry_ms: u64,
    pub quiet_ms: i64,
    /// A bot's Linear connector reads its workspace this often.
    pub connector_poll_ms: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            github_poll_ms: GITHUB_POLL_MS,
            github_ci_poll_ms: None,
            github_backoff_ms: GITHUB_RATE_LIMIT_BACKOFF_MS,
            git_poll_ms: 30_000,
            email_poll_ms: 2 * 60_000,
            file_debounce_ms: 2_000,
            file_max_wait_ms: 10_000,
            file_retry_ms: 60_000,
            quiet_ms: 3_000,
            connector_poll_ms: 60_000,
        }
    }
}

impl Timing {
    /// Effective GitHub polling interval in milliseconds.
    ///
    /// With default settings, CI events poll every 30s and general events every 60s.
    /// When a test overrides `github_poll_ms` without setting `github_ci_poll_ms`,
    /// that override applies to both so fixture timings stay respected.
    pub fn github_poll(&self, ci: bool) -> u64 {
        if !ci {
            return self.github_poll_ms;
        }
        if let Some(ms) = self.github_ci_poll_ms {
            return ms;
        }
        if self.github_poll_ms == GITHUB_POLL_MS {
            GITHUB_CI_POLL_MS
        } else {
            self.github_poll_ms
        }
    }
}

pub struct Poll {
    scope: Scope,
    stopped: Option<oneshot::Receiver<()>>,
    ended: Option<signal::Sender<u64>>,
    /// A GitHub run wait's deadline checks (`Out::Verify`): the ask and the deadline.
    verify: Option<mpsc::UnboundedSender<(u64, i64)>>,
}

impl Poll {
    /// A folder operation can wait for just this source's watch, outstanding listing
    /// and child processes, without shutting down unrelated schedules.
    pub(crate) fn stop(mut self) -> oneshot::Receiver<()> {
        self.stopped.take().expect("one owner of the poll")
    }

    /// Asks a GitHub run wait for its deadline's check; false when this source checks no run.
    pub fn verify(&self, ask: u64, by: i64) -> bool {
        self.verify
            .as_ref()
            .is_some_and(|verify| verify.send((ask, by)).is_ok())
    }

    pub fn run_ended(&self) {
        if let Some(ended) = &self.ended {
            ended.send_modify(|sequence| *sequence = sequence.wrapping_add(1));
        }
    }

    pub fn git_revision(&self) -> Option<u64> {
        self.ended.as_ref().map(|ended| *ended.borrow())
    }
}

impl Drop for Poll {
    fn drop(&mut self) {
        self.scope.cancel();
    }
}

pub enum Source {
    Poll(Poll),
    Session(sessions::Session),
}

impl Source {
    pub fn start(
        event: Arc<Value>,
        mark: Option<Value>,
        context: Context,
        timing: Timing,
        drained: mpsc::Sender<()>,
    ) -> Self {
        if event["source"] == "session" {
            return Self::Session(sessions::Session::new(&event));
        }
        let (scope, gone) = Scope::watched();
        let (ended, revision) = if event["source"] == "git" {
            let (tx, rx) = signal::channel(0);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let (verify, checks) = if event["source"] == "github" && event["run"].is_object() {
            let (tx, rx) = mpsc::unbounded_channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let working = scope.clone();
        let (complete, stopped) = oneshot::channel();
        tokio::spawn(async move {
            let get = |name: &str| event[name].as_str().unwrap_or_default();
            match get("source") {
                "github" => match checks {
                    Some(checks) => {
                        github::run_wait(&event, mark, &context, &working, timing, checks).await
                    }
                    None => github::run(&event, mark, &context, &working, timing).await,
                },
                "git" => {
                    git::run(
                        &event,
                        mark,
                        &context,
                        &working,
                        revision.expect("git run-end signal"),
                        timing,
                    )
                    .await
                }
                "files" => files::run(get("path").into(), mark, context, &working, timing).await,
                "email" => email::run(&event, mark, &context, &working, timing).await,
                "calendar" => calendar::run(&event, mark, &context, &working, timing).await,
                "slack" => slack::run(&event, &context, &working).await,
                "google" => google::run(&event, mark, &context, &working).await,
                "linear" => linear::run(&event, mark, &context, &working, timing).await,
                "telegram" | "discord" => {
                    messenger::run(&event, mark, &context, &working, timing).await
                }
                _ => context.failure("could not start its trigger", Some("unknown source")),
            }
            drop(working);
            gone.wait().await;
            let _ = complete.send(());
            drop(drained);
        });
        Self::Poll(Poll {
            scope,
            stopped: Some(stopped),
            ended,
            verify,
        })
    }
}

async fn wait(scope: &Scope, ms: u64) -> bool {
    tokio::select! { biased; _ = scope.on_cancel() => false, _ = tokio::time::sleep(Duration::from_millis(ms.max(1))) => true }
}
