//! Only run Git on a home binding or its private staging clone. The user's
//! index is never used to assemble a commit. Pin both ends of a push.
mod history;
pub(super) use history::learning_message;
mod stage;
mod tree;
pub(super) use stage::{Prepared, Stage};

use std::path::{Path, PathBuf};

use momo_base::gh::{auth, repositories::Identity};
use momo_base::git::{project, run::Git as Runner};
use momo_base::run::{Opts, Output, without_selectors};
use momo_base::server::Scope;
use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::{Error, Result, firewall, storage};

pub(super) struct Git {
    run: Runner,
    pub root: PathBuf,
    branch: String,
    url: String,
    scope: Scope,
}

pub(super) fn valid_oid(id: &str) -> bool {
    id.len() == 40
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn checked_oid(id: &str) -> Result<String> {
    valid_oid(id)
        .then(|| id.to_owned())
        .ok_or(Error::RemoteRejected)
}

fn output(result: Output) -> Result<String> {
    if result.truncated {
        return Err(Error::TooLarge);
    }
    if result.code != 0 {
        return Err(failure(&result));
    }
    String::from_utf8(result.stdout).map_err(|_| Error::InvalidPath)
}

fn failure(result: &Output) -> Error {
    let message = result.stderr.to_ascii_lowercase();
    if message.contains("no space left")
        || message.contains("disk quota")
        || message.contains("disk is full")
    {
        Error::DiskFull
    } else if [
        "authentication failed",
        "could not read username",
        "permission denied",
        "repository not found",
        "http 403",
        "http 401",
    ]
    .iter()
    .any(|s| message.contains(s))
    {
        Error::Forbidden
    } else if [
        "could not resolve",
        "failed to connect",
        "unable to access",
        "timed out",
        "connection reset",
    ]
    .iter()
    .any(|s| message.contains(s))
    {
        Error::Offline
    } else {
        Error::RemoteRejected
    }
}

fn directory(path: &Path) -> Result<&str> {
    path.to_str().ok_or(Error::InvalidPath)
}

impl Git {
    pub fn new(root: PathBuf, identity: &Identity, scope: Scope, url: String) -> Result<Self> {
        #[cfg(not(any(test, feature = "test-support")))]
        if url != format!("https://github.com/{}.git", identity.repo.repository) {
            return Err(Error::Forbidden);
        }
        let runtime = Handle::current();
        let mut runner = runtime
            .block_on(project::default_git_runner())
            .ok_or(Error::Offline)?;
        runner.env = without_selectors(runner.env);
        // Never let ambient git config, hooks, aliases, filters, signing,
        // URL rewrites or an inherited transport select the publication target.
        runner
            .env
            .retain(|name, _| !name.to_ascii_uppercase().starts_with("GIT_"));
        for (k, v) in [
            ("GIT_CONFIG_NOSYSTEM", "1"),
            (
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            ),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_LITERAL_PATHSPECS", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_OPTIONAL_LOCKS", "0"),
            ("GIT_PAGER", "cat"),
            ("GIT_EDITOR", "true"),
            ("GIT_SEQUENCE_EDITOR", "true"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GCM_INTERACTIVE", "never"),
            ("GH_PROMPT_DISABLED", "1"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
            ("GH_TELEMETRY", "false"),
            ("GH_HOST", "github.com"),
            ("LC_ALL", "C"),
        ] {
            runner.env.insert(k.into(), v.into());
        }
        for config in [
            "user.name=Knowledge editor",
            "user.email=editor@localhost",
            "commit.gpgSign=false",
            "core.autocrlf=false",
            "core.fsmonitor=false",
            "core.hooksPath=/dev/null",
            "core.symlinks=false",
            "core.protectHFS=true",
            "core.protectNTFS=true",
            "credential.helper=",
            "http.followRedirects=false",
            "protocol.allow=never",
            "protocol.https.allow=always",
            "protocol.file.allow=always",
            "maintenance.auto=false",
            "gc.auto=0",
            "fetch.recurseSubmodules=false",
            "push.recurseSubmodules=no",
            "push.followTags=false",
            "push.gpgSign=false",
            "rebase.autoStash=false",
            "rebase.updateRefs=false",
            "submodule.recurse=false",
        ] {
            runner.args.extend(["-c".into(), config.into()]);
        }
        if url.starts_with("https://github.com/") {
            let gh = runtime
                .block_on(auth::natives::default_runner())
                .ok_or(Error::AuthRequired)?;
            // Git's credential helper is a shell command. Quote the native
            // executable only. Neither the repo name nor a credential is interpolated.
            let exe = gh.bin.replace('\\', "/").replace('\'', "'\\''");
            runner.args.extend([
                "-c".into(),
                format!("credential.helper=!'{exe}' auth git-credential"),
            ]);
        }
        let repo = Self {
            run: Runner::new(runner, scope.clone()),
            root,
            branch: format!("refs/heads/{}", identity.repo.branch),
            url,
            scope,
        };
        if identity.repo.branch.starts_with('-')
            || identity.repo.branch.is_empty()
            || identity.repo.branch.len() > 255
            || identity.repo.branch.chars().any(char::is_control)
        {
            return Err(Error::InvalidPath);
        }
        Ok(repo)
    }

    pub fn initialize(&self) -> Result<()> {
        let branch = self.branch.trim_start_matches("refs/heads/");
        storage::directory(&self.root)?;
        let dot = self.root.join(".git");
        match dot.symlink_metadata() {
            Ok(_) => {
                storage::directory(&dot)?;
                self.check_destination()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::read_dir(&self.root)?.next().is_some() {
                    return Err(Error::RevisionConflict);
                }
                self.cmd(&["check-ref-format", &self.branch])?;
                self.cmd(&[
                    "init",
                    "--quiet",
                    "--template=",
                    "--object-format=sha1",
                    "--initial-branch",
                    branch,
                    ".",
                ])?;
                self.cmd(&["remote", "add", "origin", &self.url])?;
            }
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    pub fn check_destination(&self) -> Result<()> {
        let meta = self.root.join(".git").symlink_metadata()?;
        if !meta.is_dir() || momo_base::fs::disk::linked(&meta) {
            return Err(Error::InvalidPath);
        }
        for entry in ["config", "HEAD", "index", "objects/info/alternates"] {
            let exists = storage::regular(&self.root.join(".git").join(entry))?;
            if entry == "objects/info/alternates" && exists {
                return Err(Error::Forbidden);
            }
        }
        // No local includes, credential or transport overrides may redirect
        // an otherwise correct explicit refspec or execute a conversion filter.
        let names = self.cmd(&[
            "config",
            "--local",
            "--no-includes",
            "--name-only",
            "--list",
            "-z",
        ])?;
        for key in names.split_terminator('\0') {
            let key = key.to_ascii_lowercase();
            if [
                "url.",
                "http.",
                "credential.",
                "filter.",
                "include.",
                "includeif.",
                "protocol.",
                "alias.",
                "gpg.",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
                || matches!(
                    key.as_str(),
                    "core.worktree"
                        | "core.sshcommand"
                        | "core.gitproxy"
                        | "core.attributesfile"
                        | "core.hookspath"
                )
                || key.starts_with("remote.")
                    && !matches!(key.as_str(), "remote.origin.url" | "remote.origin.fetch")
            {
                return Err(Error::Forbidden);
            }
        }
        for flags in [
            &["remote", "get-url", "--all", "origin"][..],
            &["remote", "get-url", "--push", "--all", "origin"][..],
            &["ls-remote", "--get-url", &self.url][..],
        ] {
            if self.cmd(flags)?.trim_end() != self.url {
                return Err(Error::Forbidden);
            }
        }
        if self.cmd(&["symbolic-ref", "HEAD"])?.trim_end() != self.branch {
            return Err(Error::RevisionConflict);
        }
        Ok(())
    }

    pub fn raw_at(&self, cwd: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Output> {
        if self.scope.cancelled() {
            return Err(Error::Forbidden);
        }
        let opts = Opts {
            input,
            ..Opts::default()
        };
        let result = Handle::current()
            .block_on(self.run.run(directory(cwd)?, args, opts))
            .map_err(|_| {
                if self.scope.cancelled() {
                    Error::Forbidden
                } else {
                    Error::Offline
                }
            })?;
        if result.truncated {
            return Err(Error::TooLarge);
        }
        Ok(result)
    }

    fn at(&self, cwd: &Path, args: &[&str]) -> Result<String> {
        output(self.raw_at(cwd, args, None)?)
    }

    pub fn cmd(&self, args: &[&str]) -> Result<String> {
        self.at(&self.root, args)
    }

    pub fn head(&self) -> Result<Option<String>> {
        let rev = self.raw_at(
            &self.root,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            None,
        )?;
        if rev.code == 1 {
            return Ok(None);
        }
        checked_oid(output(rev)?.trim_end()).map(Some)
    }

    pub fn remote_head(&self) -> Result<Option<String>> {
        let remote = self.cmd(&["ls-remote", "--refs", "--heads", &self.url, &self.branch])?;
        if remote.is_empty() {
            // A missing default branch is not proof of an empty repository.
            if !self.cmd(&["ls-remote", "--refs", &self.url])?.is_empty() {
                return Err(Error::RevisionConflict);
            }
            return Ok(None);
        }
        let (id, name) = remote
            .trim_end()
            .split_once('\t')
            .ok_or(Error::RemoteRejected)?;
        if name != self.branch {
            return Err(Error::RemoteRejected);
        }
        checked_oid(id).map(Some)
    }

    pub fn fetch(&self, expected: &str) -> Result<()> {
        let _ = checked_oid(expected)?;
        self.cmd(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            &self.url,
            &self.branch,
        ])?;
        if self
            .cmd(&["rev-parse", "--verify", "FETCH_HEAD"])?
            .trim_end()
            != expected
        {
            return Err(Error::RevisionConflict);
        }
        Ok(())
    }

    /// A different device may have recorded an OID but never sent it.
    pub fn has_object(&self, oid: &str) -> Result<bool> {
        let object = format!("{}^{{commit}}", checked_oid(oid)?);
        let result = self.raw_at(
            &self.root,
            &["rev-parse", "--verify", "--quiet", &object],
            None,
        )?;
        match result.code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(failure(&result)),
        }
    }

    pub fn contains(&self, head: &str, oid: &str) -> Result<bool> {
        checked_oid(head)?;
        checked_oid(oid)?;
        let result = self.raw_at(
            &self.root,
            &["merge-base", "--is-ancestor", oid, head],
            None,
        )?;
        match result.code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(failure(&result)),
        }
    }

    /// Never use '+' or any force option. A competing push can only reject
    /// this exact fast-forward, even if it races the last ls-remote.
    pub fn push(&self, oid: &str) -> Result<()> {
        let target = format!("{}:{}", checked_oid(oid)?, self.branch);
        self.cmd(&[
            "push",
            "--porcelain",
            "--no-follow-tags",
            &self.url,
            &target,
        ])?;
        Ok(())
    }

    pub fn history(
        &self,
        head: &str,
        path: Option<&str>,
        limit: usize,
        offset: u64,
    ) -> Result<Value> {
        checked_oid(head)?;
        let limit = limit.clamp(1, 100);
        let count = format!("-{}", limit + 1);
        let skip = format!("--skip={}", offset.min(i64::MAX as u64));
        let mut args = vec![
            "log",
            "--no-show-signature",
            "-z",
            "--format=%H%x00%ct%x00%s%x00%b",
            &count,
            &skip,
            head,
            "--",
        ];
        if let Some(path) = path {
            firewall::validate_path(path)?;
            args.push(path);
        }
        // The body is optional. Old repositories may include large imported
        // messages. A page of subjects remains usable without those bodies.
        let log = match self.cmd(&args) {
            Err(Error::TooLarge) => {
                args[3] = "--format=%H%x00%ct%x00%s%x00";
                self.cmd(&args)?
            }
            output => output?,
        };
        let mut fields = log.split_terminator('\0');
        let mut commits = Vec::new();
        let mut size = 0;
        let mut more = false;
        while let Some(oid) = fields.next() {
            if commits.len() == limit {
                more = true;
                break;
            }
            let oid = checked_oid(oid)?;
            let timestamp = fields
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or(Error::RemoteRejected)?;
            let subject = fields.next().ok_or(Error::RemoteRejected)?;
            let body = fields.next().ok_or(Error::RemoteRejected)?;
            firewall::validate_text(subject)?;
            // Imported subjects can predate the contribution privacy
            // filter. Withhold private text without rewriting Git history.
            let subject = if firewall::private_report(subject) {
                "[redacted]"
            } else {
                subject
            };
            let mut row =
                json!({"oid":oid, "subject":subject, "timestamp":timestamp.saturating_mul(1000)});
            if let Some(knowledge) = history::knowledge(subject, body) {
                row["knowledge"] = json!(knowledge);
            }
            size += row.to_string().len() + 1;
            if firewall::validate_batch(size).is_err() {
                if commits.is_empty() {
                    return Err(Error::TooLarge);
                }
                more = true;
                break;
            }
            commits.push(row);
        }
        let mut result = json!({"op":"history","commits":commits,"truncated":more});
        if more {
            result["nextOffset"] = json!(offset.saturating_add(commits.len() as u64));
        }
        // Include the entire change even for path-limited history. Resolve
        // all names together. A missing optional list never hides a commit.
        let _ = self.changed_documents(&mut result, "commits", "oid");
        Ok(result)
    }

    pub fn diff(&self, head: &str, oid: &str) -> Result<Value> {
        if !self.contains(head, oid)? {
            return Err(Error::Forbidden);
        }
        // A deleted file is still visible in a patch. Validate both sides
        // against the content policy even if HEAD itself is clean.
        let parents = self.cmd(&["rev-list", "--parents", "-n", "1", oid])?;
        let after = self.tree(Some(oid))?;
        let mut parts = parents.split_ascii_whitespace();
        if parts.next() != Some(oid) {
            return Err(Error::RemoteRejected);
        }
        let before = self.tree(parts.next())?;
        if parts.next().is_some() {
            return Err(Error::RemoteRejected);
        }
        self.inspect(&before, &after, true)?;
        self.inspect(&after, &before, true)?;
        let diff = self.cmd(&[
            "show",
            "--no-ext-diff",
            "--no-textconv",
            "--format=",
            "--no-renames",
            oid,
            "--",
        ])?;
        firewall::validate_patch(&diff)?;
        Ok(json!({"op":"diff","oid":oid,"diff":diff}))
    }

    /// The journal holds confirmed commit IDs, including historical receipts
    /// and publications made by another device. Read all names in one local
    /// Git operation. Never accept a revision or a path from the request.
    pub fn changed_documents(&self, history: &mut Value, entries: &str, key: &str) -> Result<()> {
        let commits: std::collections::BTreeSet<_> = history[entries]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| key == "oid" || row["state"] == "published")
            .filter_map(|row| row[key].as_str().filter(|id| valid_oid(id)))
            .collect();
        if commits.is_empty() {
            return Ok(());
        }
        let mut args = vec![
            "log",
            "--no-walk=unsorted",
            "--no-show-signature",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--name-only",
            "-z",
            "--format=%x00%H",
        ];
        args.extend(commits.iter().copied());
        args.push("--");
        let log = self.cmd(&args)?;
        let mut changed = std::collections::BTreeMap::new();
        for record in log.trim_start_matches('\0').split("\0\0") {
            let Some((oid, paths)) = record.split_once('\0') else {
                continue;
            };
            if !commits.contains(oid) {
                continue;
            }
            let paths = paths.strip_prefix('\n').unwrap_or(paths);
            let files: Vec<_> = paths
                .split_terminator('\0')
                .filter(|path| {
                    *path != ".gitignore"
                        && firewall::validate_path(path).is_ok()
                        && !firewall::private_report(path)
                })
                .collect();
            if !files.is_empty() {
                changed.insert(oid, json!(files));
            }
        }
        let mut size = history.to_string().len();
        for row in history[entries].as_array_mut().into_iter().flatten() {
            if (key == "oid" || row["state"] == "published")
                && let Some(files) = row[key].as_str().and_then(|id| changed.get(id))
            {
                size = size.saturating_add(files.to_string().len() + 16);
                firewall::validate_batch(size)?;
                row["documents"] = files.clone();
            }
        }
        Ok(())
    }
}
