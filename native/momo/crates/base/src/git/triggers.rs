use serde::Serialize;
use serde_json::Value;

use super::run::Git;
use crate::fs::order::js_trim;
use crate::routines::text::describe_commits;
use crate::server::Fault;

#[derive(Serialize)]
pub struct HeadMark {
    head: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HeadRead<'a> {
    Missing {
        mark: Option<HeadMark>,
    },
    Unchanged,
    Changed {
        mark: HeadMark,
        from: Option<&'a str>,
    },
}

pub async fn routine_head<'a>(
    git: &Git,
    repo: &str,
    branch: &str,
    mark: &'a Value,
) -> Result<HeadRead<'a>, Fault> {
    let reference = format!("refs/heads/{branch}");
    let output = git
        .raw(repo, &["rev-parse", "--verify", "--quiet", &reference])
        .await?;
    let baseline = mark.get("head");
    match output.code {
        0 => {
            let text = String::from_utf8_lossy(&output.stdout);
            let head = js_trim(&text);
            let before = baseline.and_then(Value::as_str);
            if before == Some(head) {
                return Ok(HeadRead::Unchanged);
            }
            Ok(HeadRead::Changed {
                mark: HeadMark {
                    head: Some(head.to_owned()),
                },
                from: before.filter(|s| !s.is_empty()),
            })
        }
        1 => Ok(HeadRead::Missing {
            mark: (!matches!(baseline, Some(Value::Null | Value::String(_))))
                .then_some(HeadMark { head: None }),
        }),
        code => {
            let stderr = js_trim(&output.stderr);
            Err(Fault::new(
                "git_exit",
                if stderr.is_empty() {
                    format!("git rev-parse exited with code {code}")
                } else {
                    stderr.to_owned()
                },
            ))
        }
    }
}

/// The line a git trigger fires with for the commits in `from..to` (`git log --oneline` of the newest ten), `None`
/// when there are none.
pub async fn routine_commits(
    git: &Git,
    repo: &str,
    branch: &str,
    from: &str,
    to: &str,
) -> Result<Option<String>, Fault> {
    let range = format!("{from}..{to}");
    let total = git
        .text(repo, &["rev-list", "--count", &range, "--"])
        .await?;
    let total = js_trim(&total)
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    let log = git
        .text(
            repo,
            &[
                "log",
                "--oneline",
                "--no-decorate",
                "-n",
                "10",
                &range,
                "--",
            ],
        )
        .await?;
    if total == 0.0 {
        return Ok(None);
    }
    let lines: Vec<String> = log
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Some(describe_commits(branch, total, &lines)))
}
