//! What git says about a folder's checkout, for the project it belongs to (was `readOriginFacts` of
//! `src/main/local/git/origin.ts`): the common git dir, the git dir, the branch, the top level, HEAD's commit, and the
//! first listed checkout when the common dir is not `<main>/.git`. One git reads them all (a process start costs most
//! on Windows, where the sidebar asked three per folder); a checkout that git cannot read whole asks only what it
//! lacks, and an answer whose every line cannot be placed is read a git per fact. Every git gets main's short timeout, and any that fails counts as git not knowing. `project` caches the
//! checkout identity; image discovery separately requires a non-bare root.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

use super::parse;
use super::read::{is_absolute, resolve};
use super::run::Git;
use crate::fs::disk::real;
use crate::fs::order::js_trim;
use crate::run::Opts;
use crate::server::Fault;

/// Only fixed labels and the failed step's duration can reach a project diagnostic.
/// In particular, a spawn fault's message can contain both the executable and the cwd.
#[derive(Clone, Copy, Debug)]
pub struct ProjectFailure {
    stage: &'static str,
    kind: &'static str,
    elapsed_ms: u128,
    times: Option<crate::run::TimeoutTimes>,
}

impl ProjectFailure {
    pub fn new(stage: &'static str, kind: &'static str, started: Instant) -> Self {
        Self {
            stage,
            kind,
            elapsed_ms: started.elapsed().as_millis(),
            times: None,
        }
    }

    pub fn with_times(mut self, times: Option<crate::run::TimeoutTimes>) -> Self {
        self.times = times;
        self
    }

    pub fn git(stage: &'static str, fault: &Fault, started: Instant) -> Self {
        let kind = match fault.code.as_ref() {
            "git_timeout" => "timeout",
            "spawn_failed" => "spawn_failed",
            "cancelled" => "cancelled",
            _ => "internal",
        };
        Self::new(stage, kind, started)
    }
}

impl std::fmt::Display for ProjectFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "stage={} kind={} elapsed_ms={}",
            self.stage, self.kind, self.elapsed_ms
        )?;
        if let Some(t) = self.times {
            write!(
                f,
                " queue_ms={} start_ms={} run_ms={} stop_ms={} drain_ms={}",
                t.queue_ms, t.start_ms, t.run_ms, t.stop_ms, t.drain_ms
            )?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    pub(super) common_dir: String,
    pub(super) git_dir: String,
    pub(super) branch: Option<String>,
    pub(super) toplevel: Option<String>,
    pub(super) primary: Option<String>,
    // Listing runs during discovery, before project_root can tell the caller why it failed.
    #[serde(skip)]
    pub(super) listing_failure: Option<ProjectFailure>,
    /// HEAD's commit when the one git read it; none when HEAD names no commit yet or a git per fact read the rest.
    #[serde(skip)]
    pub(super) commit: Option<String>,
}

impl Facts {
    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub fn toplevel(&self) -> Option<&str> {
        self.toplevel.as_deref()
    }

    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    /// Use mainRoot's candidate, but require Git to identify a relocated checkout rather than its storage.
    pub async fn project_root(&self, git: &Git, timeout_ms: u64) -> Option<PathBuf> {
        self.try_project_root(git, timeout_ms).await.ok()
    }

    pub async fn try_project_root(
        &self,
        git: &Git,
        timeout_ms: u64,
    ) -> Result<PathBuf, ProjectFailure> {
        let started = Instant::now();
        let common = Path::new(&self.common_dir);
        if common.file_name() == Some(std::ffi::OsStr::new(".git")) {
            let missing = || ProjectFailure::new("project_root", "path_error", started);
            return real(common.parent().ok_or_else(missing)?)
                .await
                .ok_or_else(missing);
        }
        if let Some(failure) = self.listing_failure {
            return Err(failure);
        }
        let primary = self
            .primary
            .as_deref()
            .ok_or_else(|| ProjectFailure::new("git_worktrees", "primary_missing", started))?;
        let checkout = root_output(git, primary, TOPLEVEL, timeout_ms, "git_toplevel").await?;
        let started = Instant::now();
        let checkout = real(resolve(primary, &checkout))
            .await
            .ok_or_else(|| ProjectFailure::new("project_root", "checkout_path", started))?;
        let storage = real(common)
            .await
            .ok_or_else(|| ProjectFailure::new("project_root", "storage_path", started))?;
        if checkout == storage {
            return Err(ProjectFailure::new(
                "project_root",
                "same_as_storage",
                started,
            ));
        }
        Ok(checkout)
    }
}

/// The one git of a read, a line per answer: both git dirs, the top level, HEAD's commit, HEAD's full name and that
/// name as `symbolic-ref --short` names it (both shorten with git's `shorten_unambiguous_ref`, loosely: a branch a
/// tag shares is `heads/<name>`). A detached HEAD's names are both `HEAD`; while HEAD names no commit yet, a ref named
/// `HEAD` (`refs/tags/HEAD`) answers in its place under its own full name. Git stops at the first answer it cannot
/// give, after the lines of those before it; a HEAD that names nothing is echoed back before it stops.
const WHOLE: &[&str] = &[
    "rev-parse",
    "--git-common-dir",
    "--git-dir",
    "--show-toplevel",
    "HEAD",
    "--symbolic-full-name",
    "HEAD",
    "--abbrev-ref=loose",
    "HEAD",
];
const TOPLEVEL: &[&str] = &["rev-parse", "--show-toplevel"];
const BRANCH: &[&str] = &["symbolic-ref", "--short", "-q", "HEAD"];

/// Trimmed text, none when nothing is left.
fn trimmed(text: &str) -> Option<String> {
    let text = js_trim(text);
    (!text.is_empty()).then(|| text.to_owned())
}

/// Trimmed stdout of a git that succeeded with some, else none.
async fn out(git: &Git, cwd: &str, args: &[&str], timeout_ms: u64) -> Option<String> {
    root_output(git, cwd, args, timeout_ms, "git_discovery")
        .await
        .ok()
}

async fn root_output(
    git: &Git,
    cwd: &str,
    args: &[&str],
    timeout_ms: u64,
    stage: &'static str,
) -> Result<String, ProjectFailure> {
    let started = Instant::now();
    let opts = Opts {
        timeout_ms: Some(timeout_ms),
        ..Opts::default()
    };
    let output = git
        .run(cwd, args, opts)
        .await
        .map_err(|fault| ProjectFailure::git(stage, &fault, started))?;
    if output.code != 0 {
        return Err(ProjectFailure::new(stage, "nonzero_exit", started));
    }
    trimmed(&output.text()).ok_or_else(|| ProjectFailure::new(stage, "empty_output", started))
}

/// The common git dir and the git dir of `cwd` from what `rev-parse --git-common-dir --git-dir` printed.
fn dirs(cwd: &str, printed: &str) -> Option<(String, String)> {
    let printed = js_trim(printed);
    let mut lines = printed
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let (Some(common), Some(own)) = (lines.next(), lines.next()) else {
        return None;
    };
    if common.is_empty() || own.is_empty() {
        return None;
    }
    Some((resolve(cwd, common), resolve(cwd, own)))
}

/// What the one git (`WHOLE`) answered.
#[derive(Debug, PartialEq)]
enum Answer {
    /// No repository: git stopped before both dirs.
    Outside,
    /// An answer whose lines cannot all be placed (a path holding a newline, an empty or cut line, a ref named `HEAD`
    /// answering in HEAD's place, a HEAD naming no branch): read a git per fact.
    Unknown,
    Read(Answered),
}

#[derive(Debug, PartialEq)]
struct Answered {
    common_dir: String,
    git_dir: String,
    /// The top level when git answered it (`Some(None)`: there is no work tree); none: ask it alone.
    toplevel: Option<Option<String>>,
    /// HEAD's commit and branch (none: detached) when git read HEAD whole; none: ask the branch.
    head: Option<(String, Option<String>)>,
}

/// What `WHOLE` tells from its exit `code` and what it `printed` in `cwd`, `cut` when its output was cut off.
fn answer(cwd: &str, code: i32, printed: &str, cut: bool) -> Answer {
    let lines: Vec<&str> = printed.split_inclusive('\n').collect();
    if cut
        || lines
            .iter()
            .any(|line| !line.ends_with('\n') || js_trim(line).is_empty())
    {
        return Answer::Unknown;
    }
    let whole = code == 0;
    match (whole, lines.len()) {
        (false, 0 | 1) => return Answer::Outside,
        (true, 6) | (false, 2..=4) => {}
        _ => return Answer::Unknown,
    }
    let Some((common_dir, git_dir)) = dirs(cwd, &lines[..2].concat()) else {
        return Answer::Unknown;
    };
    let field = |n: usize| js_trim(lines[n]);
    let (toplevel, head) = match lines.len() {
        // Git stopped at the top level: no work tree (bare, inside the git dir).
        2 => (Some(None), None),
        // An older git's silent `--show-toplevel` before HEAD's echo cannot be told from a top level.
        3 => (None, None),
        // HEAD echoed back after the top level: HEAD names no commit yet.
        4 if field(3) == "HEAD" => (Some(Some(field(2).to_owned())), None),
        4 => return Answer::Unknown,
        _ => {
            let commit = field(3);
            let hex =
                matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit());
            let Some(branch) = branch(field(4), field(5)).filter(|_| hex && is_absolute(field(2)))
            else {
                return Answer::Unknown;
            };
            (
                Some(Some(field(2).to_owned())),
                Some((commit.to_owned(), branch)),
            )
        }
    };
    Answer::Read(Answered {
        common_dir,
        git_dir,
        toplevel,
        head,
    })
}

/// HEAD's branch from its `full` and `short` names: `Some(None)` when detached; none when the full name is not a
/// branch HEAD names (a ref named `HEAD` answering in its place, a HEAD naming a remote ref) or the short name is not
/// a shortening of it.
fn branch(full: &str, short: &str) -> Option<Option<String>> {
    if full == "HEAD" {
        return (short == "HEAD").then_some(None);
    }
    let name = full.strip_prefix("refs/heads/")?;
    let shortened = matches!(full.strip_suffix(short), Some("refs/heads/" | "refs/" | ""));
    (name != "HEAD" && shortened).then(|| Some(short.to_owned()))
}

/// The facts of `cwd` (absolute), none outside a repository or when git could not tell.
pub async fn facts(git: &Git, cwd: &str, timeout_ms: u64) -> Option<Facts> {
    read(git, cwd, timeout_ms).await.ok().flatten()
}

/// The facts of `cwd` (absolute): none outside a repository, a fault when the git that reads them could not run, ran
/// past its time or was called off.
pub async fn read(git: &Git, cwd: &str, timeout_ms: u64) -> Result<Option<Facts>, Fault> {
    let opts = Opts {
        timeout_ms: Some(timeout_ms),
        ..Opts::default()
    };
    let output = git.run(cwd, WHOLE, opts).await?;
    let answered = answer(cwd, output.code, &output.text(), output.truncated);
    let Answered {
        common_dir,
        git_dir,
        toplevel,
        head,
    } = match answered {
        Answer::Outside => return Ok(None),
        Answer::Unknown => return Ok(apart(git, cwd, timeout_ms).await),
        Answer::Read(answered) => answered,
    };
    let listed = Path::new(&common_dir)
        .file_name()
        .is_some_and(|name| name == ".git");
    let (branch, toplevel, (primary, listing_failure)) = tokio::join!(
        async {
            match &head {
                Some((_, branch)) => branch.clone(),
                None => out(git, cwd, BRANCH, timeout_ms).await,
            }
        },
        async {
            match toplevel {
                Some(toplevel) => toplevel,
                None => out(git, cwd, TOPLEVEL, timeout_ms).await,
            }
        },
        listing(git, cwd, listed, timeout_ms),
    );
    Ok(Some(Facts {
        common_dir,
        git_dir,
        branch,
        toplevel: toplevel.map(|toplevel| resolve("", &toplevel)),
        primary,
        listing_failure,
        commit: head.map(|(commit, _)| commit),
    }))
}

/// The worktree list, which only a git dir that is not `<main>/.git` (bare, relocated) needs.
async fn listing(
    git: &Git,
    cwd: &str,
    listed: bool,
    timeout_ms: u64,
) -> (Option<String>, Option<ProjectFailure>) {
    if listed {
        return (None, None);
    }
    let started = Instant::now();
    let args = &["worktree", "list", "--porcelain"];
    match root_output(git, cwd, args, timeout_ms, "git_worktrees").await {
        Ok(text) => match parse::first_worktree(&text) {
            Some(path) => (Some(path.to_owned()), None),
            None => (
                None,
                Some(ProjectFailure::new(
                    "git_worktrees",
                    "primary_missing",
                    started,
                )),
            ),
        },
        Err(failure) => (None, Some(failure)),
    }
}

/// The facts read a git per fact, as before one git read them whole.
async fn apart(git: &Git, cwd: &str, timeout_ms: u64) -> Option<Facts> {
    let printed = out(
        git,
        cwd,
        &["rev-parse", "--git-common-dir", "--git-dir"],
        timeout_ms,
    )
    .await?;
    let (common_dir, git_dir) = dirs(cwd, &printed)?;
    let listed = Path::new(&common_dir)
        .file_name()
        .is_some_and(|name| name == ".git");
    let (branch, toplevel, (primary, listing_failure)) = tokio::join!(
        out(git, cwd, BRANCH, timeout_ms),
        out(git, cwd, TOPLEVEL, timeout_ms),
        listing(git, cwd, listed, timeout_ms),
    );
    Some(Facts {
        common_dir,
        git_dir,
        branch,
        toplevel: toplevel.map(|toplevel| resolve("", &toplevel)),
        primary,
        listing_failure,
        commit: None,
    })
}

/// A git that notes each run before it runs this machine's git, for tests that count the gits a read starts.
#[cfg(all(test, unix))]
pub(crate) mod test_support {
    use std::path::PathBuf;

    use crate::run::Runner;

    pub(crate) struct Counted {
        dir: PathBuf,
        pub(crate) runner: Runner,
    }

    impl Counted {
        pub(crate) fn new() -> Self {
            let dir = crate::fs::disk::make_temp_dir("momo-counted-git-").unwrap();
            let bin = dir.join("counted-git");
            crate::test_script::write_script(
                &dir,
                "counted-git",
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$0.log\"\nexec git \"$@\"\n",
            );
            let mut runner = crate::git::run::test_support::runner();
            runner.bin = bin.to_string_lossy().into_owned();
            Self { dir, runner }
        }

        /// The gits run since the last call, each as its arguments.
        pub(crate) fn take(&self) -> Vec<String> {
            let log = self.dir.join("counted-git.log");
            let runs = std::fs::read_to_string(&log).unwrap_or_default();
            let _ = std::fs::remove_file(&log);
            runs.lines().map(str::to_owned).collect()
        }
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::{Value, json};

    use super::*;
    use crate::git::{repo_at, sh};

    struct Temp(PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp() -> Temp {
        let dir = crate::fs::disk::make_temp_dir("momo-origin-facts-").unwrap();
        Temp(PathBuf::from(crate::fs::disk::spelled(
            &dir.canonicalize().unwrap(),
        )))
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn project_root_keeps_the_failed_step_without_exposing_it_in_facts() {
        let dir = temp();
        let cwd = text(&dir.0);
        let mut runner = crate::git::run::test_support::runner();
        runner.bin = text(&dir.0.join("missing-private-git"));
        let git = Git::new(runner, crate::server::Scope::detached());
        let (primary, listing_failure) = listing(&git, &cwd, false, 10_000).await;
        let mut facts = Facts {
            common_dir: text(&dir.0.join("storage")),
            git_dir: cwd.clone(),
            primary,
            listing_failure,
            toplevel: None,
            branch: None,
            commit: None,
        };
        let error = facts.try_project_root(&git, 10_000).await.unwrap_err();
        assert_eq!((error.stage, error.kind), ("git_worktrees", "spawn_failed"));
        assert!(facts.project_root(&git, 10_000).await.is_none());
        assert_eq!(
            serde_json::to_value(&facts).unwrap(),
            expected(&dir.0.join("storage"), &dir.0, None, None, None),
        );
        facts.listing_failure = None;
        facts.primary = Some(cwd);
        let error = facts.try_project_root(&git, 10_000).await.unwrap_err();
        assert_eq!((error.stage, error.kind), ("git_toplevel", "spawn_failed"));
        facts.common_dir = text(&dir.0.join("missing-private-folder/.git"));
        let error = facts.try_project_root(&git, 10_000).await.unwrap_err();
        assert_eq!((error.stage, error.kind), ("project_root", "path_error"));
        assert!(facts.project_root(&git, 10_000).await.is_none());
    }

    fn expected(
        common: &Path,
        own: &Path,
        branch: Option<&str>,
        toplevel: Option<&Path>,
        primary: Option<&str>,
    ) -> Value {
        json!({
            "commonDir": text(common),
            "gitDir": text(own),
            "branch": branch,
            "toplevel": toplevel.map(text),
            "primary": primary,
        })
    }

    /// Every line of the one git's answer has its place, else the facts are read a git per fact.
    #[test]
    fn places_every_line_of_the_one_git_or_reads_apart() {
        let top = "/w/r";
        let sha = "a".repeat(40);
        let printed =
            |lines: &[&str]| -> String { lines.iter().map(|line| format!("{line}\n")).collect() };
        let read = |toplevel: Option<Option<&str>>, head: Option<Option<&str>>| {
            Answer::Read(Answered {
                common_dir: resolve(top, ".git"),
                git_dir: resolve(top, ".git"),
                toplevel: toplevel.map(|toplevel| toplevel.map(str::to_owned)),
                head: head.map(|branch| (sha.clone(), branch.map(str::to_owned))),
            })
        };
        let whole = |full: &str, short: &str| printed(&[".git", ".git", top, &sha, full, short]);
        for (full, short, branch) in [
            ("refs/heads/feature/x", "feature/x", Some(Some("feature/x"))),
            ("refs/heads/main", "heads/main", Some(Some("heads/main"))),
            (
                "refs/heads/main",
                "refs/heads/main",
                Some(Some("refs/heads/main")),
            ),
            ("HEAD", "HEAD", Some(None)),
            // HEAD names no commit yet and a ref named `HEAD` answers in its place; HEAD names a remote ref; names
            // that do not belong together.
            ("refs/tags/HEAD", "HEAD", None),
            ("refs/heads/HEAD", "HEAD", None),
            ("refs/remotes/HEAD", "HEAD", None),
            ("refs/remotes/origin/main", "origin/main", None),
            ("refs/heads/main", "other", None),
            ("HEAD", "main", None),
        ] {
            let want = match branch {
                Some(branch) => read(Some(Some(top)), Some(branch)),
                None => Answer::Unknown,
            };
            assert_eq!(
                answer(top, 0, &whole(full, short), false),
                want,
                "{full} {short}"
            );
        }

        // A top level whose path holds a newline beside `refs/heads/HEAD`: the commit lands where the branch was read.
        let split = printed(&[".git", ".git", "/w/nl", "wt", &sha]);
        let shifted = printed(&[".git", ".git", "/w/nl", "wt", &sha, "refs/heads/main"]);
        // An empty field, a cut line, a relative top level, a commit that is no commit.
        let empty = printed(&[".git", "", top, &sha, "HEAD", "HEAD"]);
        let mut cut = whole("HEAD", "HEAD");
        cut.pop();
        let relative = printed(&[".git", ".git", "w/r", &sha, "HEAD", "HEAD"]);
        let no_commit = printed(&[".git", ".git", top, "wt", "HEAD", "HEAD"]);
        for printed in [split, shifted, empty, cut, relative, no_commit] {
            assert_eq!(
                answer(top, 0, &printed, false),
                Answer::Unknown,
                "{printed:?}"
            );
        }
        assert_eq!(
            answer(top, 0, &whole("HEAD", "HEAD"), true),
            Answer::Unknown
        );

        // A git that stopped: before both dirs, at the top level, at HEAD (echoed back), or after lines out of place.
        assert_eq!(answer(top, 128, "", false), Answer::Outside);
        assert_eq!(
            answer(top, 128, &printed(&[".git"]), false),
            Answer::Outside
        );
        let stopped = |lines: &[&str]| answer(top, 128, &printed(lines), false);
        assert_eq!(stopped(&[".git", ".git"]), read(Some(None), None));
        assert_eq!(stopped(&[".git", ".git", top]), read(None, None));
        assert_eq!(
            stopped(&[".git", ".git", top, "HEAD"]),
            read(Some(Some(top)), None)
        );
        assert_eq!(stopped(&[".git", ".git", "/w/nl", "wt"]), Answer::Unknown);
        assert_eq!(
            stopped(&[".git", ".git", top, "HEAD", "x"]),
            Answer::Unknown
        );
    }

    /// One read per checkout shape: what `facts` answers (as the three gits before it answered) and how many gits it
    /// started. A plain checkout is one git, not three; a shape that one git cannot read whole asks only what it lacks.
    #[tokio::test]
    async fn reads_every_checkout_shape_as_before_with_fewer_gits() {
        let temp = temp();
        let root = temp.0.join("r 한글");
        repo_at(&root);
        std::fs::create_dir(root.join("sub")).unwrap();
        let dot_git = root.join(".git");
        #[cfg(unix)]
        let counted = test_support::Counted::new();
        #[cfg(unix)]
        let git = Git::new(counted.runner.clone(), crate::server::Scope::detached());
        #[cfg(not(unix))]
        let git = crate::git::run::test_support::git();
        let mut wrong = Vec::new();
        let mut check = async |name: &str, cwd: &Path, want: Value, gits: usize| {
            let read = facts(&git, &text(cwd), 10_000).await;
            let got = serde_json::to_value(&read).unwrap();
            if got != want {
                wrong.push(format!("{name}: answered {got}, before {want}"));
            }
            #[cfg(unix)]
            {
                let runs = counted.take();
                if runs.len() != gits {
                    wrong.push(format!("{name}: {} gits, not {gits}: {runs:?}", runs.len()));
                }
            }
            #[cfg(not(unix))]
            let _ = gits;
            let before = serde_json::to_value(apart(&git, &text(cwd), 10_000).await).unwrap();
            if before != want {
                wrong.push(format!(
                    "{name}: a git per fact answered {before}, not {want}"
                ));
            }
            #[cfg(unix)]
            counted.take();
            let commit = read.as_ref().and_then(|read| read.commit.clone());
            let head = std::process::Command::new("git")
                .args(["rev-parse", "--verify", "--quiet", "HEAD"])
                .current_dir(cwd)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .output()
                .unwrap();
            let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();
            // HEAD's commit comes only from the one git: none where it could not read HEAD whole.
            let whole = gits == 1 || name == "relocated git dir";
            let wanted = (whole && read.is_some() && !head.is_empty()).then_some(head);
            if commit != wanted {
                wrong.push(format!("{name}: commit {commit:?}, not {wanted:?}"));
            }
        };

        let main = expected(&dot_git, &dot_git, Some("main"), Some(&root), None);
        check("plain", &root, main.clone(), 1).await;
        check("subfolder", &root.join("sub"), main, 1).await;
        sh(&root, &["checkout", "-qb", "feature/x/y"]);
        let slash = expected(&dot_git, &dot_git, Some("feature/x/y"), Some(&root), None);
        check("slash branch", &root, slash, 1).await;
        sh(&root, &["tag", "feature/x/y"]);
        let tagged = expected(
            &dot_git,
            &dot_git,
            Some("heads/feature/x/y"),
            Some(&root),
            None,
        );
        check("branch a tag shares", &root, tagged, 1).await;
        sh(&root, &["checkout", "-q", "--detach"]);
        let detached = expected(&dot_git, &dot_git, None, Some(&root), None);
        check("detached", &root, detached, 1).await;
        sh(&root, &["checkout", "-q", "main"]);

        let linked = temp.0.join("linked 한글 wt");
        sh(&root, &["worktree", "add", "-qb", "wt/b", &text(&linked)]);
        let own = PathBuf::from(crate::git::read::resolve(
            "",
            &sh(&linked, &["rev-parse", "--absolute-git-dir"]),
        ));
        let worktree = expected(&dot_git, &own, Some("wt/b"), Some(&linked), None);
        check("linked worktree", &linked, worktree, 1).await;

        let unborn = temp.0.join("unborn");
        std::fs::create_dir(&unborn).unwrap();
        sh(&unborn, &["init", "-qb", "unborn/x"]);
        let unborn_git = unborn.join(".git");
        let fresh = expected(
            &unborn_git,
            &unborn_git,
            Some("unborn/x"),
            Some(&unborn),
            None,
        );
        check("unborn branch", &unborn, fresh, 2).await;

        let inside = expected(&dot_git, &dot_git, Some("main"), None, None);
        check("inside .git", &dot_git, inside, 2).await;

        // The first checkout git lists, spelled as git prints it (`C:/…` on Windows), as both reads answer it.
        let first_listed = |dir: &Path| {
            parse::first_worktree(&sh(dir, &["worktree", "list", "--porcelain"])).map(str::to_owned)
        };

        let bare = temp.0.join("bare.git");
        sh(
            &temp.0,
            &["init", "-q", "--bare", "-b", "main", &text(&bare)],
        );
        let primary = first_listed(&bare);
        // A bare repository lists itself first.
        assert_eq!(
            primary
                .as_deref()
                .map(|path| Path::new(path).canonicalize().unwrap()),
            Some(bare.canonicalize().unwrap())
        );
        let stored = expected(&bare, &bare, Some("main"), None, primary.as_deref());
        check("bare", &bare, stored, 3).await;

        let relocated = temp.0.join("relocated");
        let storage = temp.0.join("storage");
        repo_at(&relocated);
        sh(
            &relocated,
            &["init", "-q", "--separate-git-dir", &text(&storage)],
        );
        let first = first_listed(&relocated);
        let moved = expected(
            &storage,
            &storage,
            Some("main"),
            Some(&relocated),
            first.as_deref(),
        );
        check("relocated git dir", &relocated, moved, 2).await;

        // HEAD names no commit yet while a ref named `HEAD` does: git answers that ref in HEAD's place, which is no
        // detached HEAD. A git per fact reads the branch.
        for (name, refname) in [
            ("unborn beside refs/tags/HEAD", "refs/tags/HEAD"),
            ("unborn beside refs/heads/HEAD", "refs/heads/HEAD"),
            ("unborn beside refs/remotes/HEAD", "refs/remotes/HEAD"),
        ] {
            let shadowed = temp.0.join(refname.replace('/', "-"));
            repo_at(&shadowed);
            sh(&shadowed, &["update-ref", refname, "main"]);
            sh(&shadowed, &["checkout", "-q", "--orphan", "unborn/y"]);
            let git_dir = shadowed.join(".git");
            let unborn = expected(&git_dir, &git_dir, Some("unborn/y"), Some(&shadowed), None);
            check(name, &shadowed, unborn, 4).await;
        }

        // A path holding a newline adds a line and an ambiguous `HEAD` drops two: no field is read from the wrong line.
        #[cfg(unix)]
        {
            let split = temp.0.join("split\nname");
            repo_at(&split);
            sh(&split, &["update-ref", "refs/heads/HEAD", "main"]);
            let git_dir = split.join(".git");
            let main = expected(&git_dir, &git_dir, Some("main"), Some(&split), None);
            check("newline path beside refs/heads/HEAD", &split, main, 4).await;
        }

        let plain = temp.0.join("plain");
        std::fs::create_dir(&plain).unwrap();
        check("no repository", &plain, Value::Null, 1).await;

        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
