use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;

use super::{Timing, wait};
use crate::gh::Gh;
use crate::routines::{
    GhApi,
    github::{self, Filters, Kind, State},
};
use crate::run::Runner;
use crate::schedules::rules;
use crate::schedules::triggers::Context;
use crate::server::Scope;

#[derive(Deserialize)]
struct Tool {
    runner: Option<Runner>,
    home: String,
}

/// Effective sleep duration after one GitHub polling cycle.
///
/// CI events (`workflow_finished`, `ci_passed`, `ci_failure`) poll faster (30s by default) than
/// general events (60s by default). When rate-limited (low `X-RateLimit-Remaining` or 403/429),
/// backs off to `timing.github_backoff_ms` (5 min by default).
pub fn poll_interval_ms(timing: Timing, kinds: &[Kind], rate_limited: bool) -> u64 {
    let base = timing.github_poll(kinds.iter().any(|kind| kind.is_ci()));
    if rate_limited {
        base.max(timing.github_backoff_ms)
    } else {
        base
    }
}

pub(super) async fn run(
    event: &Value,
    mark: Option<Value>,
    context: &Context,
    scope: &Scope,
    timing: Timing,
) {
    let repo = event["repo"].as_str().unwrap_or_default();
    // The schedule validator accepts dot-only repository names, but they are URL path segments, never API targets.
    if repo
        .split('/')
        .any(|part| part.bytes().all(|byte| byte == b'.'))
    {
        context.failure(
            &format!("github {repo}"),
            Some("not an owner/name repository"),
        );
        return;
    }
    let kinds: Vec<_> = Kind::ALL
        .into_iter()
        .filter(|kind| {
            event["events"]
                .as_array()
                .is_some_and(|events| events.iter().any(|event| event == kind.name()))
        })
        .collect();
    let filters = Filters::of(event);
    let mut state = State::restore(mark.as_ref());
    loop {
        let mut rate_limited = false;
        for &kind in &kinds {
            if scope.cancelled() {
                return;
            }
            state.clear_rate_limit();
            let key = format!("github {repo}: {}", kind.name());
            let result = match context.ask::<Tool>("github", None).await {
                Ok(tool) => {
                    // A trigger's read is never the person's own: it waits behind the GitHub gate (`gh/gate.rs`).
                    let gh = Gh::paced(tool.runner, scope.clone(), true).await;
                    github::read_with(
                        &GhApi {
                            gh: &gh,
                            home: &tool.home,
                            timeout_ms: 30_000,
                        },
                        repo,
                        kind,
                        &mut state,
                        &filters,
                    )
                    .await
                }
                Err(error) => Err(error.message),
            };
            if scope.cancelled() {
                return;
            }
            if state.rate_limit_low() {
                rate_limited = true;
            }
            match result {
                Ok(lines) => {
                    context.failure(&key, None);
                    if !context.publish(state.mark(), &lines) {
                        return;
                    }
                    context.access_asked(&filters.take_refused());
                }
                Err(error) => {
                    if github::is_rate_limit_error(&error) {
                        rate_limited = true;
                    }
                    context.failure(&key, Some(&error));
                }
            }
        }
        let sleep_ms = poll_interval_ms(timing, &kinds, rate_limited);
        if !wait(scope, sleep_ms).await {
            return;
        }
    }
}

/// A GitHub run wait (`run {id, repoId?}`): reads that one run every poll and fires once per attempt that finished as
/// the wait wants (the first read included: the run may have finished before the wait was made); a finish it does not
/// want, or a run still going, fires nothing, so a rerun can still match before the deadline. A deadline's check
/// (`checks`, the engine's `Out::Verify`) is the same read, answered with whether the run finished as wanted by then.
pub(super) async fn run_wait(
    event: &Value,
    mark: Option<Value>,
    context: &Context,
    scope: &Scope,
    timing: Timing,
    mut checks: mpsc::UnboundedReceiver<(u64, i64)>,
) {
    let Some(wait) = github::RunWait::of(event) else {
        context.failure("github run", Some("not a run of an owner/name repository"));
        return;
    };
    if wait
        .repo
        .split('/')
        .any(|part| part.bytes().all(|byte| byte == b'.'))
    {
        context.failure(
            &format!("github {}", wait.repo),
            Some("not an owner/name repository"),
        );
        return;
    }
    let key = format!("github {}: run {}", wait.repo, wait.run_id);
    let mut state = github::RunMark::restore(mark.as_ref());
    let mut cache = github::RunCache::default();
    let mut check: Option<(u64, i64)> = None;
    loop {
        if scope.cancelled() {
            return;
        }
        cache.clear_rate_limit();
        let result = read_run(context, scope, &wait, &mut state, &mut cache).await;
        if scope.cancelled() {
            return;
        }
        let rate_limited = cache.rate_limit_low()
            || result
                .as_ref()
                .err()
                .is_some_and(|error| github::is_rate_limit_error(error));
        if let Some((ask, by)) = check.take() {
            let (matched, note) = match &result {
                Ok(seen) if seen.matched && concluded_by(seen, by) => {
                    state.fired_attempt = Some(seen.attempt);
                    (Some(seen.line.clone()), String::new())
                }
                Ok(seen) if seen.matched => (
                    None,
                    format!(
                        "run {} (attempt {}) concluded {} only after the deadline",
                        wait.run_id,
                        seen.attempt,
                        seen.conclusion.as_deref().unwrap_or_default()
                    ),
                ),
                Ok(seen) => (None, seen.why_not(&wait)),
                Err(error) => (None, format!("could not read run {}: {error}", wait.run_id)),
            };
            if !context.verified(ask, state.mark(), matched, &note) {
                return;
            }
        } else {
            match result {
                Ok(seen) => {
                    context.failure(&key, None);
                    let fresh = seen.matched && state.fired_attempt != Some(seen.attempt);
                    if fresh {
                        state.fired_attempt = Some(seen.attempt);
                    }
                    let lines = if fresh { vec![seen.line] } else { Vec::new() };
                    if !context.publish(state.mark(), &lines) {
                        return;
                    }
                }
                Err(error) => context.failure(&key, Some(&error)),
            }
        }
        let sleep_ms = poll_interval_ms(timing, &[Kind::WorkflowFinished], rate_limited);
        tokio::select! {
            biased;
            _ = scope.on_cancel() => return,
            asked = checks.recv() => match asked {
                Some(asked) => check = Some(asked),
                None => return,
            },
            _ = tokio::time::sleep(Duration::from_millis(sleep_ms.max(1))) => {}
        }
    }
}

/// Whether a run that finished as wanted did so by `by`: GitHub's `updated_at` is the moment it finished; a run that
/// names none counts as finished in time.
fn concluded_by(seen: &github::RunSeen, by: i64) -> bool {
    seen.updated_at
        .as_deref()
        .and_then(|at| rules::date_parse(at, &rules::Local))
        .is_none_or(|at| at <= by)
}

async fn read_run(
    context: &Context,
    scope: &Scope,
    wait: &github::RunWait,
    state: &mut github::RunMark,
    cache: &mut github::RunCache,
) -> Result<github::RunSeen, String> {
    let tool = context
        .ask::<Tool>("github", None)
        .await
        .map_err(|error| error.message)?;
    let gh = Gh::paced(tool.runner, scope.clone(), true).await;
    github::read_run_cached(
        &GhApi {
            gh: &gh,
            home: &tool.home,
            timeout_ms: 30_000,
        },
        wait,
        state,
        cache,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::runtime::{
        GITHUB_CI_POLL_MS, GITHUB_POLL_MS, GITHUB_RATE_LIMIT_BACKOFF_MS,
    };

    #[test]
    fn ci_events_poll_at_30s_and_general_events_at_60s() {
        let timing = Timing::default();
        assert_eq!(GITHUB_CI_POLL_MS, 30_000);
        assert_eq!(GITHUB_POLL_MS, 60_000);
        assert_eq!(GITHUB_RATE_LIMIT_BACKOFF_MS, 300_000);

        for ci_kind in [Kind::WorkflowFinished, Kind::CiPassed, Kind::CiFailure] {
            assert_eq!(poll_interval_ms(timing, &[ci_kind], false), 30_000);
        }
        // Mixed CI + general events use the faster CI interval.
        assert_eq!(
            poll_interval_ms(timing, &[Kind::PullRequest, Kind::WorkflowFinished], false),
            30_000
        );
        for general_kind in [
            Kind::PullRequest,
            Kind::PrMerged,
            Kind::PrClosed,
            Kind::Issue,
            Kind::IssueClosed,
            Kind::Comment,
            Kind::Labeled,
            Kind::Release,
            Kind::Push,
        ] {
            assert_eq!(poll_interval_ms(timing, &[general_kind], false), 60_000);
        }
    }

    #[test]
    fn rate_limit_backs_off_to_5_minutes() {
        let timing = Timing::default();
        assert_eq!(
            poll_interval_ms(timing, &[Kind::WorkflowFinished], true),
            300_000
        );
        assert_eq!(
            poll_interval_ms(timing, &[Kind::PullRequest], true),
            300_000
        );
    }

    #[test]
    fn test_timing_overrides_are_respected() {
        let custom = Timing {
            github_poll_ms: 15,
            ..Timing::default()
        };
        assert_eq!(
            poll_interval_ms(custom, &[Kind::WorkflowFinished], false),
            15
        );
        assert_eq!(poll_interval_ms(custom, &[Kind::PullRequest], false), 15);

        let explicit_ci = Timing {
            github_poll_ms: 90_000,
            github_ci_poll_ms: Some(10_000),
            ..Timing::default()
        };
        assert_eq!(
            poll_interval_ms(explicit_ci, &[Kind::CiPassed], false),
            10_000
        );
        assert_eq!(poll_interval_ms(explicit_ci, &[Kind::Issue], false), 90_000);
    }
}
