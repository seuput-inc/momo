//! Azure DevOps Services and Server over the project's `_apis/git` (Orca `azure-devops/client.ts`,
//! `azure-devops-api-request.ts`, `pull-request-mappers.ts`). A Server older than the newest API version refuses it
//! with a 400; the request goes again at 6.0, then 5.1. A pull request's statuses keep every post, a retried
//! pipeline's included: the newest of each `genre/name` stays. The REST API has no unified diff, so a file's diff is
//! refused (`pr_host_unsupported`) and the page links to the web.

use futures_util::future::join_all;
use serde_json::Value;

use super::{
    Check, Ctx, ListState, Pr, PrFile, Remote, Target, latest, number, rows, segment, text,
};
use crate::server::Fault;

const VERSIONS: [&str; 3] = ["7.1", "6.0", "5.1"];

fn git_api(remote: &Remote) -> String {
    match remote {
        Remote::Azure {
            api, repository, ..
        } => {
            format!("{api}/_apis/git/repositories/{}", segment(repository))
        }
        _ => String::new(),
    }
}

/// A GET at the newest API version the server takes.
async fn read(ctx: &Ctx, url: &str, target: Target) -> Result<Value, Fault> {
    let joint = if url.contains('?') { '&' } else { '?' };
    let mut last = None;
    for version in VERSIONS {
        match ctx
            .json(&format!("{url}{joint}api-version={version}"), target)
            .await
        {
            Err(fault) if fault.code == "host_failed" && fault.message.contains("HTTP 400") => {
                last = Some(fault)
            }
            other => return other,
        }
    }
    Err(last.unwrap_or_else(|| Fault::new("host_failed", "Azure DevOps refused every API version")))
}

pub(super) async fn default_branch(ctx: &Ctx, remote: &Remote) -> Result<Option<String>, Fault> {
    let repo = read(ctx, &git_api(remote), Target::Repo).await?;
    let branch = text(&repo, "/defaultBranch");
    Ok(Some(
        branch
            .strip_prefix("refs/heads/")
            .unwrap_or(&branch)
            .to_owned(),
    )
    .filter(|branch| !branch.is_empty()))
}

/// A status state in GitHub's words.
fn check_state(state: &str) -> (&'static str, Option<&'static str>) {
    match state.to_ascii_lowercase().as_str() {
        "succeeded" => Check::finished("SUCCESS"),
        "failed" | "error" => Check::finished("FAILURE"),
        "notapplicable" => Check::finished("SKIPPED"),
        "partiallysucceeded" => Check::finished("NEUTRAL"),
        "pending" => ("IN_PROGRESS", None),
        // `notSet`: posted without a state yet.
        _ => ("PENDING", None),
    }
}

pub(super) fn checks(statuses: &Value) -> Vec<Check> {
    latest(
        rows(statuses.get("value").unwrap_or(statuses))
            .iter()
            .map(|status| {
                let (status_word, conclusion) = check_state(&text(status, "/state"));
                let genre = text(status, "/context/genre");
                let name = text(status, "/context/name");
                let updated = {
                    let updated = text(status, "/updatedDate");
                    if updated.is_empty() {
                        text(status, "/creationDate")
                    } else {
                        updated
                    }
                };
                let label = if genre.is_empty() {
                    name.clone()
                } else {
                    format!("{genre}/{name}")
                };
                let description = text(status, "/description");
                Check {
                    name: if description.is_empty() {
                        label.clone()
                    } else {
                        description
                    },
                    status: status_word,
                    conclusion,
                    url: Some(text(status, "/targetUrl")),
                    workflow: (!genre.is_empty()).then(|| genre.clone()),
                    started_at: Some(text(status, "/creationDate")),
                    completed_at: conclusion.map(|_| updated.clone()),
                    context: label,
                    rank: (updated, number(status, "/id")),
                }
            })
            .collect(),
    )
}

fn state(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "completed" => "MERGED",
        "abandoned" => "CLOSED",
        _ => "OPEN",
    }
}

fn branch(reference: &str) -> String {
    reference
        .strip_prefix("refs/heads/")
        .unwrap_or(reference)
        .to_owned()
}

pub(super) fn pr(row: &Value, remote: &Remote) -> Pr {
    let id = number(row, "/pullRequestId");
    let web = match remote {
        Remote::Azure { web, .. } => format!("{web}/pullrequest/{id}"),
        _ => String::new(),
    };
    let link = text(row, "/_links/web/href");
    let closed = text(row, "/closedDate");
    Pr {
        number: id,
        title: text(row, "/title"),
        url: if link.is_empty() { web } else { link },
        draft: row.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
        author: {
            let unique = text(row, "/createdBy/uniqueName");
            if unique.is_empty() {
                text(row, "/createdBy/displayName")
            } else {
                unique
            }
        },
        head: branch(&text(row, "/sourceRefName")),
        base: branch(&text(row, "/targetRefName")),
        additions: 0,
        deletions: 0,
        updated_at: if closed.is_empty() {
            text(row, "/creationDate")
        } else {
            closed
        },
        state: state(&text(row, "/status")),
        body: text(row, "/description"),
        head_sha: text(row, "/lastMergeSourceCommit/commitId"),
        merge_state: match text(row, "/mergeStatus").to_ascii_lowercase().as_str() {
            "succeeded" => "CLEAN".into(),
            "conflicts" => "DIRTY".into(),
            _ => "UNKNOWN".into(),
        },
        files: Vec::new(),
        checks: Vec::new(),
    }
}

async fn with_checks(ctx: &Ctx, remote: &Remote, mut pr: Pr) -> Result<Pr, Fault> {
    let url = format!("{}/pullRequests/{}/statuses", git_api(remote), pr.number);
    if let Ok(statuses) = read(ctx, &url, Target::Other).await {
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
    let status = match state {
        ListState::Open => "active",
        ListState::Merged => "completed",
        ListState::Closed | ListState::All => "all",
    };
    let url = format!(
        "{}/pullrequests?searchCriteria.status={status}&$top={limit}",
        git_api(remote)
    );
    let page = read(ctx, &url, Target::Repo).await?;
    let prs: Vec<Pr> = rows(page.get("value").unwrap_or(&Value::Null))
        .iter()
        .map(|row| pr(row, remote))
        .collect();
    join_all(
        prs.into_iter()
            .map(|pr| super::within(with_checks(ctx, remote, pr.clone()), pr)),
    )
    .await
    .into_iter()
    .collect()
}

fn change_type(kind: &str) -> &'static str {
    let kind = kind.to_ascii_lowercase();
    if kind.contains("rename") {
        "RENAMED"
    } else if kind.contains("add") {
        "ADDED"
    } else if kind.contains("delete") {
        "DELETED"
    } else {
        "MODIFIED"
    }
}

pub(super) async fn detail(ctx: &Ctx, remote: &Remote, wanted: u64) -> Result<Pr, Fault> {
    let base = git_api(remote);
    let row = read(
        ctx,
        &format!("{base}/pullRequests/{wanted}"),
        Target::Pr(wanted),
    )
    .await?;
    let mut found = with_checks(ctx, remote, pr(&row, remote)).await?;
    let iterations = read(
        ctx,
        &format!("{base}/pullRequests/{wanted}/iterations"),
        Target::Pr(wanted),
    )
    .await?;
    let last = rows(iterations.get("value").unwrap_or(&Value::Null))
        .iter()
        .map(|iteration| number(iteration, "/id"))
        .max();
    if let Some(last) = last {
        let changes = read(
            ctx,
            &format!("{base}/pullRequests/{wanted}/iterations/{last}/changes?$top=1000"),
            Target::Pr(wanted),
        )
        .await?;
        found.files = rows(changes.get("changeEntries").unwrap_or(&Value::Null))
            .iter()
            .filter(|entry| text(entry, "/item/gitObjectType") != "tree")
            .map(|entry| PrFile {
                path: text(entry, "/item/path").trim_start_matches('/').to_owned(),
                change_type: change_type(&text(entry, "/changeType")),
                additions: 0,
                deletions: 0,
            })
            .filter(|file| !file.path.is_empty())
            .collect();
    }
    Ok(found)
}
