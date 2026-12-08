//! Gitea and Forgejo over `<web>/api/v1` (Orca `gitea/client.ts`, `gitea/pull-request-mappers.ts`). A list's checks
//! come from each head commit's combined status, which holds one status per context; a context reported again (a
//! retried run) keeps its newest.

use futures_util::future::join_all;
use serde_json::Value;

use super::{
    Check, Ctx, ListState, Pr, PrFile, Remote, Target, draft_title, latest, number, rows, segment,
    text,
};
use crate::server::Fault;

fn api(remote: &Remote) -> String {
    match remote {
        Remote::Gitea {
            web, owner, repo, ..
        } => {
            format!("{web}/api/v1/repos/{}/{}", segment(owner), segment(repo))
        }
        _ => String::new(),
    }
}

pub(super) async fn is_gitea(ctx: &Ctx, remote: &Remote) -> bool {
    let Remote::Gitea { web, .. } = remote else {
        return false;
    };
    ctx.json(&format!("{web}/api/v1/version"), Target::Other)
        .await
        .is_ok_and(|answer| answer.get("version").and_then(Value::as_str).is_some())
}

pub(super) async fn default_branch(ctx: &Ctx, remote: &Remote) -> Result<Option<String>, Fault> {
    let repo = ctx.json(&api(remote), Target::Repo).await?;
    Ok(Some(text(&repo, "/default_branch")).filter(|branch| !branch.is_empty()))
}

/// Gitea's commit state in GitHub's words; `warning` fails, as Orca reads it.
fn check_state(state: &str) -> (&'static str, Option<&'static str>) {
    match state.to_ascii_lowercase().as_str() {
        "success" => Check::finished("SUCCESS"),
        "failure" | "error" | "warning" => Check::finished("FAILURE"),
        "skipped" => Check::finished("SKIPPED"),
        "pending" | "running" => ("PENDING", None),
        _ => Check::finished("NEUTRAL"),
    }
}

pub(super) fn checks(combined: &Value) -> Vec<Check> {
    latest(
        rows(combined.get("statuses").unwrap_or(&Value::Null))
            .iter()
            .map(|status| {
                let state = status
                    .get("status")
                    .or_else(|| status.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (status_word, conclusion) = check_state(state);
                let context = text(status, "/context");
                let updated = text(status, "/updated_at");
                Check {
                    name: if context.is_empty() {
                        "check".into()
                    } else {
                        context.clone()
                    },
                    status: status_word,
                    conclusion,
                    url: Some(text(status, "/target_url")),
                    workflow: None,
                    started_at: Some(text(status, "/created_at")),
                    completed_at: conclusion.map(|_| updated.clone()),
                    context,
                    rank: (updated, number(status, "/id")),
                }
            })
            .collect(),
    )
}

fn state(row: &Value) -> &'static str {
    if row.get("merged").and_then(Value::as_bool) == Some(true) {
        "MERGED"
    } else if text(row, "/state").eq_ignore_ascii_case("closed") {
        "CLOSED"
    } else {
        "OPEN"
    }
}

pub(super) fn pr(row: &Value) -> Pr {
    let title = text(row, "/title");
    Pr {
        number: number(row, "/number"),
        draft: row.get("draft").and_then(Value::as_bool).unwrap_or(false) || draft_title(&title),
        title,
        url: text(row, "/html_url"),
        author: text(row, "/user/login"),
        head: text(row, "/head/ref"),
        base: text(row, "/base/ref"),
        additions: number(row, "/additions"),
        deletions: number(row, "/deletions"),
        updated_at: text(row, "/updated_at"),
        state: state(row),
        body: text(row, "/body"),
        head_sha: text(row, "/head/sha"),
        merge_state: match row.get("mergeable").and_then(Value::as_bool) {
            Some(true) => "CLEAN".into(),
            Some(false) => "DIRTY".into(),
            None => "UNKNOWN".into(),
        },
        files: Vec::new(),
        checks: Vec::new(),
    }
}

async fn with_checks(ctx: &Ctx, remote: &Remote, mut pr: Pr) -> Result<Pr, Fault> {
    if pr.head_sha.is_empty() {
        return Ok(pr);
    }
    let status = format!("{}/commits/{}/status", api(remote), pr.head_sha);
    // A commit without statuses (or one the token may not read) shows no checks rather than failing the list.
    if let Ok(combined) = ctx.json(&status, Target::Other).await {
        pr.checks = checks(&combined);
    }
    Ok(pr)
}

pub(super) async fn list(
    ctx: &Ctx,
    remote: &Remote,
    state: ListState,
    limit: u64,
) -> Result<Vec<Pr>, Fault> {
    let wanted = match state {
        ListState::Open => "open",
        ListState::Closed | ListState::Merged => "closed",
        ListState::All => "all",
    };
    let url = format!(
        "{}/pulls?state={wanted}&sort=recentupdate&limit={limit}&page=1",
        api(remote)
    );
    let rows_value = ctx.json(&url, Target::Repo).await?;
    let prs: Vec<Pr> = rows(&rows_value).iter().map(pr).collect();
    join_all(
        prs.into_iter()
            .map(|pr| super::within(with_checks(ctx, remote, pr.clone()), pr)),
    )
    .await
    .into_iter()
    .collect()
}

fn change_type(status: &str) -> &'static str {
    match status {
        "added" => "ADDED",
        "deleted" | "removed" => "DELETED",
        "renamed" => "RENAMED",
        _ => "MODIFIED",
    }
}

pub(super) async fn detail(ctx: &Ctx, remote: &Remote, wanted: u64) -> Result<Pr, Fault> {
    let base = api(remote);
    let row = ctx
        .json(&format!("{base}/pulls/{wanted}"), Target::Pr(wanted))
        .await?;
    let mut found = with_checks(ctx, remote, pr(&row)).await?;
    let files = ctx
        .json(
            &format!("{base}/pulls/{wanted}/files?limit=100"),
            Target::Pr(wanted),
        )
        .await?;
    found.files = rows(&files)
        .iter()
        .map(|file| PrFile {
            path: text(file, "/filename"),
            change_type: change_type(&text(file, "/status")),
            additions: number(file, "/additions"),
            deletions: number(file, "/deletions"),
        })
        .collect();
    Ok(found)
}

pub(super) async fn diff(ctx: &Ctx, remote: &Remote, wanted: u64) -> Result<String, Fault> {
    Ok(ctx
        .get(
            &format!("{}/pulls/{wanted}.diff", api(remote)),
            Target::Pr(wanted),
        )
        .await?
        .text())
}
