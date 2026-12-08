//! GitLab merge requests for the PR Center through the person's glab (`glab/`: its slots, its token rule and its
//! scrubbing). A list's checks are each merge request's newest pipeline (the project's pipelines, newest first, by the
//! head commit: a retried pipeline is the newer one); a detail's are its head pipeline's jobs, which GitLab lists
//! without the runs a retry replaced.

use std::collections::HashMap;

use serde_json::Value;

use super::{Check, ListState, Pr, PrFile, line_counts, number, rows, text};
use crate::glab::{Glab, parse_json, project_path};
use crate::server::Fault;

/// glab's refusals in the PR Center's words; its message is already free of tokens.
pub(super) fn mapped(fault: Fault, target_pr: Option<u64>) -> Fault {
    let code = match (fault.code.as_ref(), target_pr) {
        ("glab_unauthenticated", _) => "host_unauthenticated",
        ("gitlab_forbidden", _) => "host_forbidden",
        ("gitlab_not_found", Some(_)) => "pr_not_found",
        ("gitlab_not_found", None) => "host_not_found",
        ("gitlab_rate_limited", _) => "host_rate_limited",
        ("glab_missing", _) => "glab_missing",
        ("gitlab_untrusted_host", _) => "host_forbidden",
        _ => return fault,
    };
    Fault::new(code, fault.message)
}

async fn get(glab: &Glab, host: &str, path: &str, target_pr: Option<u64>) -> Result<Value, Fault> {
    let answer = glab
        .api(host, "GET", path, &[])
        .await
        .map_err(|fault| mapped(fault, target_pr))?;
    parse_json(&answer.body).map_err(|fault| mapped(fault, target_pr))
}

fn base(host: &str, project: &str) -> String {
    project_path(&format!("{host}/{project}")).1
}

pub(super) async fn default_branch(
    glab: &Glab,
    host: &str,
    project: &str,
) -> Result<Option<String>, Fault> {
    let found = get(glab, host, &base(host, project), None).await?;
    Ok(Some(text(&found, "/default_branch")).filter(|branch| !branch.is_empty()))
}

/// A pipeline's or a job's status in GitHub's words; a failed job allowed to fail is neutral.
fn check_state(status: &str, allowed_to_fail: bool) -> (&'static str, Option<&'static str>) {
    match status {
        "success" => Check::finished("SUCCESS"),
        "failed" if allowed_to_fail => Check::finished("NEUTRAL"),
        "failed" => Check::finished("FAILURE"),
        "canceled" | "canceling" => Check::finished("CANCELLED"),
        "skipped" | "manual" => Check::finished("SKIPPED"),
        "running" => ("IN_PROGRESS", None),
        "created" | "pending" | "waiting_for_resource" | "preparing" | "scheduled" => {
            ("QUEUED", None)
        }
        _ => ("PENDING", None),
    }
}

pub(super) fn job_checks(jobs: &Value) -> Vec<Check> {
    super::latest(
        rows(jobs)
            .iter()
            .map(|job| {
                let allowed = job.get("allow_failure").and_then(Value::as_bool) == Some(true);
                let (status, conclusion) = check_state(&text(job, "/status"), allowed);
                let name = text(job, "/name");
                let stage = text(job, "/stage");
                Check {
                    context: format!("{stage}/{name}"),
                    name,
                    status,
                    conclusion,
                    url: Some(text(job, "/web_url")),
                    workflow: (!stage.is_empty()).then_some(stage),
                    started_at: Some(text(job, "/started_at")),
                    completed_at: Some(text(job, "/finished_at")),
                    rank: (text(job, "/created_at"), number(job, "/id")),
                }
            })
            .collect(),
    )
}

/// A merge request's newest pipeline as one check.
fn pipeline_check(pipeline: &Value) -> Check {
    let (status, conclusion) = check_state(&text(pipeline, "/status"), false);
    Check {
        name: "pipeline".into(),
        status,
        conclusion,
        url: Some(text(pipeline, "/web_url")),
        workflow: None,
        started_at: Some(text(pipeline, "/created_at")),
        completed_at: None,
        context: "pipeline".into(),
        rank: (text(pipeline, "/updated_at"), number(pipeline, "/id")),
    }
}

fn state(raw: &str) -> &'static str {
    match raw {
        "merged" => "MERGED",
        "closed" => "CLOSED",
        _ => "OPEN",
    }
}

pub(super) fn pr(row: &Value) -> Pr {
    Pr {
        number: number(row, "/iid"),
        title: text(row, "/title"),
        url: text(row, "/web_url"),
        draft: row.get("draft").and_then(Value::as_bool).unwrap_or(false)
            || row
                .get("work_in_progress")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        author: text(row, "/author/username"),
        head: text(row, "/source_branch"),
        base: text(row, "/target_branch"),
        additions: 0,
        deletions: 0,
        updated_at: text(row, "/updated_at"),
        state: state(&text(row, "/state")),
        body: text(row, "/description"),
        head_sha: text(row, "/sha"),
        merge_state: match text(row, "/detailed_merge_status").as_str() {
            "mergeable" => "CLEAN".into(),
            "conflict" | "broken_status" => "DIRTY".into(),
            "draft_status" => "DRAFT".into(),
            "ci_still_running" | "ci_must_pass" => "BLOCKED".into(),
            _ => "UNKNOWN".into(),
        },
        files: Vec::new(),
        checks: Vec::new(),
    }
}

pub(super) async fn list(
    glab: &Glab,
    host: &str,
    project: &str,
    state: ListState,
    limit: u64,
) -> Result<Vec<Pr>, Fault> {
    let at = base(host, project);
    let wanted = match state {
        ListState::Open => "opened",
        ListState::Merged => "merged",
        ListState::Closed | ListState::All => "all",
    };
    let rows_value = get(
        glab,
        host,
        &format!(
            "{at}/merge_requests?state={wanted}&per_page={limit}&order_by=updated_at&sort=desc"
        ),
        None,
    )
    .await?;
    // The newest pipeline of each commit: pipelines newest first, the first one of a commit wins.
    let pipelines = get(
        glab,
        host,
        &format!("{at}/pipelines?per_page=100&order_by=id&sort=desc"),
        None,
    )
    .await
    .unwrap_or(Value::Null);
    let mut by_sha: HashMap<String, &Value> = HashMap::new();
    for pipeline in rows(&pipelines) {
        by_sha.entry(text(pipeline, "/sha")).or_insert(pipeline);
    }
    Ok(rows(&rows_value)
        .iter()
        .map(|row| {
            let mut found = pr(row);
            if let Some(pipeline) = by_sha.get(&found.head_sha) {
                found.checks = vec![pipeline_check(pipeline)];
            }
            found
        })
        .collect())
}

/// A merge request's changed files with their diff text: `diffs` (GitLab 15.7+), else the older `changes`.
async fn diffs(glab: &Glab, host: &str, project: &str, iid: u64) -> Result<Vec<Value>, Fault> {
    let at = format!("{}/merge_requests/{iid}", base(host, project));
    match get(glab, host, &format!("{at}/diffs?per_page=100"), Some(iid)).await {
        Ok(listed) => Ok(rows(&listed).to_vec()),
        Err(_) => {
            let changes = get(glab, host, &format!("{at}/changes"), Some(iid)).await?;
            Ok(rows(changes.get("changes").unwrap_or(&Value::Null)).to_vec())
        }
    }
}

fn change_type(entry: &Value) -> &'static str {
    let flag = |key: &str| entry.get(key).and_then(Value::as_bool) == Some(true);
    if flag("new_file") {
        "ADDED"
    } else if flag("deleted_file") {
        "DELETED"
    } else if flag("renamed_file") {
        "RENAMED"
    } else {
        "MODIFIED"
    }
}

fn entry_path(entry: &Value) -> String {
    if change_type(entry) == "DELETED" {
        text(entry, "/old_path")
    } else {
        text(entry, "/new_path")
    }
}

pub(super) async fn detail(glab: &Glab, host: &str, project: &str, iid: u64) -> Result<Pr, Fault> {
    let at = base(host, project);
    let row = get(glab, host, &format!("{at}/merge_requests/{iid}"), Some(iid)).await?;
    let mut found = pr(&row);
    let pipeline = row
        .get("head_pipeline")
        .filter(|pipeline| pipeline.is_object());
    if let Some(id) = pipeline
        .map(|pipeline| number(pipeline, "/id"))
        .filter(|id| *id > 0)
    {
        found.checks = match get(
            glab,
            host,
            &format!("{at}/pipelines/{id}/jobs?per_page=100"),
            None,
        )
        .await
        {
            Ok(jobs) => job_checks(&jobs),
            Err(_) => pipeline.map(pipeline_check).into_iter().collect(),
        };
    }
    found.files = diffs(glab, host, project, iid)
        .await?
        .iter()
        .map(|entry| {
            let (additions, deletions) = line_counts(&text(entry, "/diff"));
            PrFile {
                path: entry_path(entry),
                change_type: change_type(entry),
                additions,
                deletions,
            }
        })
        .collect();
    found.additions = found.files.iter().map(|file| file.additions).sum();
    found.deletions = found.files.iter().map(|file| file.deletions).sum();
    Ok(found)
}

/// One file's diff as a unified diff with its `diff --git` header, as gh's slices read.
pub(super) fn unified(entry: &Value) -> String {
    let old = text(entry, "/old_path");
    let new = text(entry, "/new_path");
    let kind = change_type(entry);
    let mut out = format!("diff --git a/{old} b/{new}\n");
    match kind {
        "ADDED" => out.push_str("new file mode 100644\n--- /dev/null\n"),
        "DELETED" => out.push_str(&format!("deleted file mode 100644\n--- a/{old}\n")),
        _ => out.push_str(&format!("--- a/{old}\n")),
    }
    if kind == "RENAMED" {
        out = out.replacen(
            "--- ",
            &format!("rename from {old}\nrename to {new}\n--- "),
            1,
        );
    }
    out.push_str(&if kind == "DELETED" {
        "+++ /dev/null\n".to_owned()
    } else {
        format!("+++ b/{new}\n")
    });
    out.push_str(&text(entry, "/diff"));
    out
}

pub(super) async fn file_diff(
    glab: &Glab,
    host: &str,
    project: &str,
    iid: u64,
    path: &str,
) -> Result<String, Fault> {
    diffs(glab, host, project, iid)
        .await?
        .iter()
        .find(|entry| entry_path(entry) == path)
        .map(unified)
        .ok_or_else(|| Fault::new("pr_not_found", format!("MR !{iid} has no file {path}")))
}
