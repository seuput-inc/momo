//! Read-only Git facts for board rows. Never pass these to dispatch, close or cleanup.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use futures_util::StreamExt;
use serde_json::{Value, json};

use super::super::AgentControl;
use super::review::{CheckoutStamp, RECHECK, REVIEW_PARALLEL, checkout_stamp};
use crate::git::{
    branches::{self, WorktreeRef},
    project::default_git_runner,
    run::Git,
};
use crate::relock::Relock;
use crate::server::Scope;

#[derive(Clone, PartialEq)]
struct Checkout {
    bot: String,
    path: String,
    branch: String,
}

#[derive(Default)]
pub(super) struct Landings {
    rows: BTreeMap<String, Observation>,
    pub pending: BTreeSet<String>,
}

#[derive(Clone)]
struct Observation {
    source: Checkout,
    at: Instant,
    tree: Option<WorktreeRef>,
    stamp: Option<CheckoutStamp>,
    verdict: &'static str,
}

impl Landings {
    pub fn observed(&self) -> bool {
        !self.rows.is_empty()
    }

    pub fn decorate(&self, row: &mut Value) {
        if let Some(observation) = row["id"].as_str().and_then(|id| self.rows.get(id)) {
            row["landing"] = json!(observation.verdict);
        } else if row["stage"] == "merge" {
            row["landing"] = json!("unknown");
        }
    }
}

impl AgentControl {
    /// Look up only workers with a branch, including closed tabs still in the bot's roster.
    /// A reviewer or an earlier generation cannot speak for the current holder.
    fn board_checkouts(&self) -> BTreeMap<String, Checkout> {
        let state = self.host.state();
        let bots = self.bots();
        let items = self.items();
        let mut sources = BTreeMap::new();
        let mut add = |bot: Option<&str>, session: &str, path: &str, branch: &str| {
            let Some(item) = items.session_owner(None, session) else {
                return;
            };
            if !matches!(item.status.as_str(), "working" | "done")
                || bot.is_some_and(|id| id != item.bot)
                || items.get(&item.id).is_none()
                || item
                    .work
                    .as_ref()
                    .is_some_and(|work| work.device.is_some() || !work.names(session))
            {
                return;
            }
            let checkout = Checkout {
                bot: item.bot.clone(),
                path: path.to_owned(),
                branch: branch.to_owned(),
            };
            sources
                .entry(item.id.clone())
                .and_modify(|prev: &mut Checkout| {
                    if prev != &checkout {
                        // Ambiguous legacy links give no single tip to judge.
                        prev.path.clear();
                    }
                })
                .or_insert(checkout);
        };
        for tab in &state.tabs {
            if tab.device.is_none()
                && let Some(tree) = &tab.worktree
            {
                for name in tab
                    .session_path
                    .iter()
                    .chain([&tab.tab_id])
                    .chain(&tab.former_ids)
                {
                    add(None, name, &tree.path, &tree.branch);
                }
            }
        }
        for bot in bots.all() {
            for worker in &bot.workers {
                if worker.device.is_none()
                    && super::bots::worker_tab(worker, &state.tabs)
                        .is_none_or(|tab| tab.worktree.is_none() && tab.cwd == worker.cwd)
                    && let Some(branch) = &worker.branch
                {
                    add(Some(&bot.id), &worker.session, &worker.cwd, branch);
                }
            }
        }
        sources
    }

    async fn observe_board_checkout(
        &self,
        source: Checkout,
        old: Option<&Observation>,
    ) -> Observation {
        let cached = old.filter(|row| row.source == source && row.at.elapsed() < RECHECK);
        if let Some(old) = cached.filter(|row| row.tree.is_none()) {
            // Do not repeatedly spawn Git for a retired checkout on every feed delta.
            return old.clone();
        }
        if let Some(old) = cached
            && let Some(tree) = old.tree.clone()
            && let Some(stamp) = &old.stamp
            && tokio::task::spawn_blocking(move || checkout_stamp(&tree))
                .await
                .ok()
                .flatten()
                .as_ref()
                == Some(stamp)
        {
            return old.clone();
        }
        let mut row = Observation {
            source,
            at: Instant::now(),
            tree: None,
            stamp: None,
            verdict: "unknown",
        };
        if let Some(tree) = self.host.linked_checkout(&row.source.path, None).await
            && tree.branch == row.source.branch
            && let Some(runner) = default_git_runner().await
        {
            let git = Git::new(
                crate::git::worktree::local_runner(runner),
                Scope::detached(),
            );
            let t = tree.clone();
            let before = tokio::task::spawn_blocking(move || checkout_stamp(&t))
                .await
                .ok()
                .flatten();
            let verdict = verdict(&git, &tree).await;
            let t = tree.clone();
            let after = tokio::task::spawn_blocking(move || checkout_stamp(&t))
                .await
                .ok()
                .flatten();
            if before.is_some() && before == after {
                row.tree = Some(tree);
                row.stamp = after;
                row.verdict = verdict.unwrap_or("unknown");
            }
        }
        row
    }

    pub(super) async fn refresh_board_landings(&self) {
        if !self.host.native_services() {
            return;
        }
        let lock = self.items_feed.relock().refresh.clone();
        let Ok(_refresh) = lock.try_lock() else {
            return;
        };
        let sources = self.board_checkouts();
        let previous = self.items_feed.relock().landings.clone();
        if sources.is_empty() && previous.rows.is_empty() {
            return;
        }
        let read = futures_util::stream::iter(sources.clone()).map(|(id, source)| {
            let old = previous.rows.get(&id);
            async move { (id, self.observe_board_checkout(source, old).await) }
        });
        let rows: BTreeMap<_, _> = read.buffer_unordered(REVIEW_PARALLEL).collect().await;
        let mut views = self.items_feed.relock();
        if sources != self.board_checkouts() {
            return;
        }
        let mut changed = BTreeSet::new();
        for (id, row) in previous.rows.iter().chain(&rows) {
            if previous.rows.get(id).map(|o| o.verdict) != rows.get(id).map(|o| o.verdict) {
                changed.insert(row.source.bot.clone());
            }
        }
        let pending = rows
            .iter()
            .filter(|(_, row)| row.verdict == "pending")
            .map(|(id, _)| id.clone())
            .collect();
        views.landings = Arc::new(Landings { rows, pending });
        if changed.is_empty() {
            return;
        }
        let mut items = self.items();
        for bot in changed {
            items.board_archive_changed(&bot);
        }
        drop(items);
        views.local.stamp = None;
        views.peer.stamp = None;
        drop(views);
        self.items_v2_changed(false, true);
        self.legacy_bots_changed();
    }
}

/// Only recognized integration refs count. A worker tracking a public copy of
/// its own branch still needs a merge. A failed read never proves absence.
async fn verdict(git: &Git, tree: &WorktreeRef) -> Option<&'static str> {
    let repo = &tree.base_cwd;
    let reference = format!("refs/heads/{}", tree.branch);
    let tip = branches::branch_tip(git, repo, &tree.branch).await.ok()??;
    let history = git
        .raw(
            repo,
            &[
                "reflog",
                "show",
                "-1",
                "--grep-reflog=^branch: Created from ",
                "--format=%H",
                &reference,
            ],
        )
        .await
        .ok()?;
    if history.code != 0 || history.truncated {
        return None;
    }
    let start = history.text();
    if start.trim() == tip {
        let status = git
            .raw(
                &tree.path,
                &["status", "--porcelain=v1", "--untracked-files=normal"],
            )
            .await
            .ok()?;
        return (status.code == 0 && !status.truncated && status.stdout.is_empty())
            .then_some("none");
    }
    let refs = git
        .raw(
            repo,
            &[
                "--no-replace-objects",
                "for-each-ref",
                "--format=%(refname)%00%(HEAD)%00%(upstream)",
                "refs/heads",
                "refs/remotes",
                "refs/tags/v*",
            ],
        )
        .await
        .ok()?;
    if refs.code != 0 || refs.truncated {
        return None;
    }
    let text = refs.text();
    let mut names = BTreeMap::new();
    let mut head = None;
    for line in text.lines() {
        let (name, rest) = line.split_once('\0')?;
        let (current, upstream) = rest.split_once('\0')?;
        if current == "*" {
            head = Some(name);
        }
        names.insert(name, upstream);
    }
    let current = head.filter(|name| {
        name.strip_prefix("refs/heads/").is_some_and(|branch| {
            !crate::git::agent_branch(branch) && !crate::disk::saved_branch(branch)
        })
    });
    let tag = names
        .keys()
        .copied()
        .filter(|name| release_tag(name))
        .max_by(|a, b| {
            momo_base::tailscale::compare_versions(&a[10..], &b[10..])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    let shallow = git
        .text(repo, &["rev-parse", "--is-shallow-repository"])
        .await
        .ok()?;
    let complete = shallow.trim() == "false";
    // The parent checkout can lag a fetched merge or even the release. Use the
    // same verified remote refspecs as Git cleanup, never the worker's own upstream.
    let bases = branches::worker_bases(git, repo).await.ok()?;
    if bases.contains(&reference) || current == Some(reference.as_str()) {
        return None;
    }
    let mut targets = BTreeSet::new();
    let mut certain = complete && !start.trim().is_empty();
    let mut integrated = None;
    let dev = bases
        .iter()
        .find(|name| *name == "refs/heads/dev")
        .map(String::as_str);
    for base in dev
        .into_iter()
        .chain(current)
        .chain(bases.iter().map(String::as_str))
    {
        if !targets.insert(base) {
            continue;
        }
        match contains_work(git, repo, &tip, base, complete).await {
            Some(true) => {
                integrated = Some(base);
                break;
            }
            Some(false) => {}
            None => certain = false,
        }
    }
    let Some(base) = integrated else {
        if let Some(tag) = tag {
            match contains_work(git, repo, &tip, tag, complete).await {
                Some(true) => return Some("published"),
                Some(false) => {}
                None => certain = false,
            }
            // A maintenance release can be outside the newest tag's history.
            let released = git
                .raw(
                    repo,
                    &[
                        "for-each-ref",
                        "--contains",
                        &tip,
                        "--format=%(refname)",
                        "refs/tags/v*",
                    ],
                )
                .await
                .ok()?;
            if released.code != 0 || released.truncated {
                return None;
            }
            if released.text().lines().any(release_tag) {
                return Some("published");
            }
        }
        return (certain && !targets.is_empty()).then_some("pending");
    };
    let public = tag
        .or_else(|| {
            (base != "refs/heads/main")
                .then(|| {
                    ["refs/remotes/origin/main", "refs/heads/main"]
                        .into_iter()
                        .find(|name| names.contains_key(name))
                })
                .flatten()
        })
        .or_else(|| {
            names
                .get(base)
                .copied()
                .filter(|name| name.starts_with("refs/remotes/") && names.contains_key(name))
        });
    Some(match public {
        Some(name) => match contains_work(git, repo, &tip, name, complete).await {
            Some(true) => "published",
            Some(false) => "unpublished",
            _ => "merged",
        },
        None => "merged",
    })
}

fn release_tag(name: &str) -> bool {
    let Some(version) = name.strip_prefix("refs/tags/v") else {
        return false;
    };
    let core = version.split(['-', '+']).next().unwrap_or_default();
    core.split('.').count() == 3
        && core.split('.').all(|n| n == "0" || !n.starts_with('0'))
        && momo_base::tailscale::compare_versions(version, "0").is_some()
}

/// The tree cache takes immutable commit IDs, including for annotated tags.
/// A negative tree check can also mean a conflict or unsupported merge-tree.
/// Only an actual predecessor proves that the worker is ahead in that case.
async fn contains_work(
    git: &Git,
    repo: &str,
    tip: &str,
    name: &str,
    complete: bool,
) -> Option<bool> {
    let commit = git
        .text(
            repo,
            &["rev-parse", "--verify", &format!("{name}^{{commit}}")],
        )
        .await
        .ok()?;
    let target = commit.trim();
    if target == tip || ancestor(git, repo, tip, target).await? {
        return Some(true);
    }
    if !complete {
        return None;
    }
    if ancestor(git, repo, target, tip).await? {
        return Some(false);
    }
    branches::merged_by_tree(git, repo, target, tip)
        .await
        .ok()?
        .then_some(true)
}

async fn ancestor(git: &Git, repo: &str, tip: &str, base: &str) -> Option<bool> {
    let result = git
        .raw(
            repo,
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                tip,
                base,
            ],
        )
        .await
        .ok()?;
    match result.code {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}
