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
        for &kind in &kinds {
            if scope.cancelled() {
                return;
            }
            let key = format!("github {repo}: {}", kind.name());
            let result = match context.ask::<Tool>("github", None).await {
                Ok(tool) => {
                    // A trigger's read is never the person's own: it waits behind the GitHub gate (`gh/gate.rs`).
                    let gh = Gh::paced(tool.runner, scope.clone(), true);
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
            match result {
                Ok(lines) => {
                    context.failure(&key, None);
                    if !context.publish(state.mark(), &lines) {
                        return;
                    }
                    context.access_asked(&filters.take_refused());
                }
                Err(error) => context.failure(&key, Some(&error)),
            }
        }
        if !wait(scope, timing.github_poll_ms).await {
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
    let mut check: Option<(u64, i64)> = None;
    loop {
        if scope.cancelled() {
            return;
        }
        let result = read_run(context, scope, &wait, &mut state).await;
        if scope.cancelled() {
            return;
        }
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
                Err(error) => (
                    None,
                    format!("could not read run {}: {error}", wait.run_id),
                ),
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
        tokio::select! {
            biased;
            _ = scope.on_cancel() => return,
            asked = checks.recv() => match asked {
                Some(asked) => check = Some(asked),
                None => return,
            },
            _ = tokio::time::sleep(Duration::from_millis(timing.github_poll_ms.max(1))) => {}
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
) -> Result<github::RunSeen, String> {
    let tool = context
        .ask::<Tool>("github", None)
        .await
        .map_err(|error| error.message)?;
    let gh = Gh::paced(tool.runner, scope.clone(), true);
    github::read_run(
        &GhApi {
            gh: &gh,
            home: &tool.home,
            timeout_ms: 30_000,
        },
        wait,
        state,
    )
    .await
}
