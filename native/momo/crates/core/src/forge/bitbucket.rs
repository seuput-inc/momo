//! Bitbucket Cloud over `https://api.bitbucket.org/2.0` (Orca `bitbucket/client.ts`, `bitbucket/pull-request-mappers.ts`).
//! A pull request's checks are its commits' build statuses (`…/pullrequests/<id>/statuses`), one per `key`; a rerun
//! updates or re-reports the key, and its newest report stays.

use futures_util::future::join_all;
use serde_json::Value;

use super::{
    Check, Ctx, ListState, Pr, PrFile, Remote, Target, latest, number, rows, segment, text,
};
use crate::server::Fault;

pub(super) const API_HOST: &str = "api.bitbucket.org";

fn api(remote: &Remote) -> String {
    match remote {
        Remote::Bitbucket { workspace, slug } => format!(
            "https://{API_HOST}/2.0/repositories/{}/{}",
            segment(workspace),
            segment(slug)
        ),
        _ => String::new(),
    }
}

pub(super) async fn default_branch(ctx: &Ctx, remote: &Remote) -> Result<Option<String>, Fault> {
    let repo = ctx.json(&api(remote), Target::Repo).await?;
    Ok(Some(text(&repo, "/mainbranch/name")).filter(|branch| !branch.is_empty()))
}

/// A build status in GitHub's words; a stopped build is cancelled.
fn check_state(state: &str) -> (&'static str, Option<&'static str>) {
    match state.to_ascii_uppercase().as_str() {
        "SUCCESSFUL" => Check::finished("SUCCESS"),
        "FAILED" | "ERROR" => Check::finished("FAILURE"),
        "STOPPED" => Check::finished("CANCELLED"),
        "INPROGRESS" => ("IN_PROGRESS", None),
        "PENDING" => ("PENDING", None),
        _ => Check::finished("NEUTRAL"),
    }
}

pub(super) fn checks(statuses: &Value) -> Vec<Check> {
    latest(
        rows(statuses.get("values").unwrap_or(&Value::Null))
            .iter()
            .map(|status| {
                let (status_word, conclusion) = check_state(&text(status, "/state"));
                let key = text(status, "/key");
                let name = text(status, "/name");
                let updated = text(status, "/updated_on");
                Check {
                    name: if name.is_empty() { key.clone() } else { name },
                    status: status_word,
                    conclusion,
                    url: Some(text(status, "/url")),
                    workflow: None,
                    started_at: Some(text(status, "/created_on")),
                    completed_at: conclusion.map(|_| updated.clone()),
                    context: key,
                    rank: (updated, 0),
                }
            })
            .collect(),
    )
}

fn state(raw: &str) -> &'static str {
    match raw.to_ascii_uppercase().as_str() {
        "MERGED" => "MERGED",
        "DECLINED" | "SUPERSEDED" => "CLOSED",
        _ => "OPEN",
    }
}

pub(super) fn pr(row: &Value) -> Pr {
    Pr {
        number: number(row, "/id"),
        title: text(row, "/title"),
        url: text(row, "/links/html/href"),
        draft: row.get("draft").and_then(Value::as_bool).unwrap_or(false),
        author: {
            let nickname = text(row, "/author/nickname");
            if nickname.is_empty() {
                text(row, "/author/display_name")
            } else {
                nickname
            }
        },
        head: text(row, "/source/branch/name"),
        base: text(row, "/destination/branch/name"),
        additions: 0,
        deletions: 0,
        updated_at: text(row, "/updated_on"),
        state: state(&text(row, "/state")),
        body: text(row, "/description"),
        head_sha: text(row, "/source/commit/hash"),
        merge_state: "UNKNOWN".into(),
        files: Vec::new(),
        checks: Vec::new(),
    }
}

async fn with_checks(ctx: &Ctx, remote: &Remote, mut pr: Pr) -> Result<Pr, Fault> {
    let url = format!(
        "{}/pullrequests/{}/statuses?pagelen=100",
        api(remote),
        pr.number
    );
    if let Ok(statuses) = ctx.json(&url, Target::Other).await {
        pr.checks = checks(&statuses);
    }
    Ok(pr)
}

pub(super) async fn list(
    ctx: &Ctx,
    remote: &Remote,
    state: ListState,
    limit: u64,
) -> Result<Vec<Pr>, Fault> {
    let states: &[&str] = match state {
        ListState::Open => &["OPEN"],
        ListState::Closed => &["MERGED", "DECLINED", "SUPERSEDED"],
        ListState::Merged => &["MERGED"],
        ListState::All => &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
    };
    let query: String = states
        .iter()
        .map(|state| format!("&state={state}"))
        .collect();
    let url = format!(
        "{}/pullrequests?pagelen={limit}&sort=-updated_on{query}",
        api(remote)
    );
    let page = ctx.json(&url, Target::Repo).await?;
    let prs: Vec<Pr> = rows(page.get("values").unwrap_or(&Value::Null))
        .iter()
        .map(pr)
        .collect();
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
        "removed" => "DELETED",
        "renamed" => "RENAMED",
        _ => "MODIFIED",
    }
}

pub(super) async fn detail(ctx: &Ctx, remote: &Remote, wanted: u64) -> Result<Pr, Fault> {
    let base = api(remote);
    let row = ctx
        .json(&format!("{base}/pullrequests/{wanted}"), Target::Pr(wanted))
        .await?;
    let mut found = with_checks(ctx, remote, pr(&row)).await?;
    let stat = ctx
        .json(
            &format!("{base}/pullrequests/{wanted}/diffstat?pagelen=500"),
            Target::Pr(wanted),
        )
        .await?;
    found.files = rows(stat.get("values").unwrap_or(&Value::Null))
        .iter()
        .map(|file| {
            let status = text(file, "/status");
            let new_path = text(file, "/new/path");
            PrFile {
                path: if new_path.is_empty() {
                    text(file, "/old/path")
                } else {
                    new_path
                },
                change_type: change_type(&status),
                additions: number(file, "/lines_added"),
                deletions: number(file, "/lines_removed"),
            }
        })
        .collect();
    found.additions = found.files.iter().map(|file| file.additions).sum();
    found.deletions = found.files.iter().map(|file| file.deletions).sum();
    Ok(found)
}

pub(super) async fn diff(ctx: &Ctx, remote: &Remote, wanted: u64) -> Result<String, Fault> {
    Ok(ctx
        .get(
            &format!("{}/pullrequests/{wanted}/diff", api(remote)),
            Target::Pr(wanted),
        )
        .await?
        .text())
}
