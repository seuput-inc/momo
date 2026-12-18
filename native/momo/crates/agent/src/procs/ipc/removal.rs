//! The two confirmations for a person's Delete. Only a target from this computer's
//! catalog may reach git. A second confirmation is about the exact checkout and
//! work the first one listed. The final removal still verifies the sealed work.
use momo_base::disk::{
    cleanup::{Blocker, Candidate},
    removal::{self, Identity, Work},
};
use momo_base::git::run::Git;
use serde_json::{Value, json};

use crate::server::Fault;

#[derive(PartialEq, Eq)]
enum Protection {
    Always,
    Confirm,
    Automatic,
    Hook,
}

// src/shared/cleanup-blocker-sets.ts. Exhaustive so a new protection cannot be
// silently skipped by either the first check or the check inside the claim.
fn protection(blocker: Blocker) -> Protection {
    use Blocker::*;
    match blocker {
        MainWorktree
        | FolderRepo
        | HostDisconnected
        | LiveAgent
        | RunningTerminal
        | TerminalLivenessUnknown
        | ActiveWorkspace
        | DirtyEditorBuffer
        | OpenTab
        | ProcessInside
        | OperationInProgress
        | Locked
        | Submodules
        | GitStatusError
        | SavedRef => Protection::Always,
        DirtyFiles | UnpushedCommits | UnknownBase | IgnoredFiles | ProcessUnknown
        | SessionsUnknown => Protection::Confirm,
        Pinned | RecentVisibleContext | Dismissed => Protection::Automatic,
        ArchiveHook => Protection::Hook,
    }
}

fn approved(action: &Value, blocker: Blocker) -> bool {
    action["approved"]
        .as_array()
        .is_some_and(|list| list.contains(&json!(blocker)))
}

pub(super) fn recheck(candidate: Option<&Candidate>, action: &Value) -> Vec<Blocker> {
    let Some(candidate) = candidate else {
        return vec![Blocker::GitStatusError];
    };
    candidate
        .blockers
        .iter()
        .copied()
        .filter(|&blocker| match protection(blocker) {
            Protection::Always => true,
            Protection::Confirm => !approved(action, blocker),
            Protection::Hook | Protection::Automatic => false,
        })
        .collect()
}

/// The returned request is constructed here, never deserialized from a page's
/// choice of path, branch deletion, saved-record directory or ignore policy.
pub(super) async fn plan(
    git: &Git,
    candidate: Option<&Candidate>,
    action: &Value,
) -> Result<Value, Fault> {
    let path = &action["path"];
    let Some(candidate) = candidate else {
        return Ok(
            json!({"kind":"kept","path":path,"blockers":[],"reason":"not a workspace Momo knows"}),
        );
    };
    if candidate.target.repo.is_none() {
        return Ok(json!({"kind":"kept","path":path,"blockers":["folder-repo"]}));
    }
    let hard: Vec<_> = candidate
        .blockers
        .iter()
        .copied()
        .filter(|&blocker| protection(blocker) == Protection::Always)
        .collect();
    if !hard.is_empty() {
        return Ok(json!({"kind":"kept","path":path,"blockers":hard}));
    }
    let identity = removal::identity(git, &candidate.target.path).await?;
    let merged = candidate.retire_branch() && identity.branch == candidate.target.branch;
    let work = removal::work(git, &identity, !merged).await?;
    let risky: Vec<_> = candidate
        .blockers
        .iter()
        .copied()
        .filter(|&blocker| protection(blocker) == Protection::Confirm)
        .collect();
    Ok(decide(action, &risky, merged, &identity, &work))
}

fn decide(
    action: &Value,
    risky: &[Blocker],
    merged: bool,
    identity: &Identity,
    work: &Work,
) -> Value {
    let preview = || {
        json!({
            "kind":"kept", "path":action["path"], "blockers":risky, "needsApproval":risky,
            "identity":identity, "work":work, "branchKept": !merged || identity.branch.is_none(),
        })
    };
    let listed = action.get("approvedWork");
    if (action.get("approvedIdentity").is_some() || listed.is_some())
        && action["approvedIdentity"] != json!(identity)
    {
        let mut result = preview();
        result["reason"] =
            json!("approval_changed: it is not the workspace the confirm listed any more");
        return result;
    }
    let has_work =
        !work.dirty.is_empty() || !work.ignored.is_empty() || (!merged && !work.commits.is_empty());
    let consent = listed.filter(|w| {
        w.is_object() && work.ignored_complete && risky.iter().all(|&b| approved(action, b))
    });
    if (!risky.is_empty() || has_work || !work.ignored_complete) && consent.is_none() {
        return preview();
    }
    let mut request = json!({"expect":identity,"deleteBranch":merged});
    if let Some(listed) = consent {
        request["approved"] = json!({
            "dirty":listed["dirty"], "ignored":listed["ignored"], "commits":listed["commits"],
        });
    }
    json!({"kind":"claim","request":request})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_and_confirmation_guards_match_the_page_sets() {
        let sets = include_str!("../../../../../../../src/shared/cleanup-blocker-sets.ts");
        let (hard, confirm) = sets
            .split_once("export const NEEDS_FORCE_APPROVAL")
            .unwrap();
        for (part, expected) in [(hard, Protection::Always), (confirm, Protection::Confirm)] {
            let entries: Vec<Blocker> = part
                .lines()
                .filter_map(|l| l.trim().strip_suffix(','))
                .filter_map(|s| serde_json::from_str(s).ok())
                .collect();
            assert_eq!(
                entries.len(),
                if expected == Protection::Always {
                    15
                } else {
                    6
                }
            );
            for entry in entries {
                assert!(protection(entry) == expected, "{entry:?}");
            }
        }
    }

    #[test]
    fn an_approval_cannot_move_to_another_checkout_or_pick_up_new_work() {
        let identity: Identity = serde_json::from_value(json!({
            "path":"/w", "primary":"/r", "admin":"/r/.git/worktrees/w", "head":"abc", "branch":"b"
        }))
        .unwrap();
        let work = Work {
            ignored_complete: true,
            commits: vec!["abc".into()],
            ..Default::default()
        };
        let mut action = json!({"path":"/w","deleteBranch":true,"ignoredOk":true});
        let risky = [Blocker::SessionsUnknown];
        let preview = decide(&action, &risky, false, &identity, &work);
        assert_eq!(preview["needsApproval"], json!(["sessions-unknown"]));
        action["approvedWork"] = preview["work"].clone();
        action["approvedIdentity"] = preview["identity"].clone();
        assert_eq!(
            decide(&action, &risky, false, &identity, &work)["kind"],
            "kept"
        );
        action["approved"] = preview["needsApproval"].clone();
        let mut changed = work;
        changed.commits.push("new".into());
        let claim = decide(&action, &risky, false, &identity, &changed);
        assert_eq!(claim["request"]["approved"]["commits"], json!(["abc"]));
        assert_eq!(claim["request"]["deleteBranch"], false);
        assert!(claim["request"].get("ignoredOk").is_none());
        action["approvedIdentity"]["branch"] = json!("a");
        changed.commits.clear();
        assert_eq!(
            decide(&action, &[], true, &identity, &changed)["kind"],
            "kept"
        );
    }
}
