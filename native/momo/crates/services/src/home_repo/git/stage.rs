//! Rebase on a disposable working tree using only previously inspected,
//! locally fetched objects. Never stash, switch or resolve in the owner's tree.
use std::fs;
use std::path::{Path, PathBuf};

use super::{Error, Git, Result, checked_oid, directory, failure, firewall, output};
use crate::home_repo::inbox::{Conflict, Edit};

pub(in crate::home_repo) struct Stage(PathBuf);

impl Stage {
    pub fn create(parent: &Path) -> Result<Self> {
        let mut random = [0; 16];
        momo_base::sys::random(&mut random)?;
        let path = parent.join(format!("stage-{}", momo_base::hex(&random)));
        crate::home_repo::storage::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // Only the random folder created below, never the user's checkout.
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(in crate::home_repo) enum Prepared {
    Unchanged,
    Commit(String),
    Conflicts(Vec<Conflict>),
}

impl Git {
    fn stage(&self, start: Option<&str>) -> Result<Stage> {
        let parent = self.root.parent().ok_or(Error::InvalidPath)?;
        let stage = Stage::create(parent)?;
        self.at(
            &stage.0,
            &[
                "init",
                "-q",
                "--template=",
                "--object-format=sha1",
                "--initial-branch=stage",
                ".",
            ],
        )?;
        if let Some(start) = start {
            self.at(
                &stage.0,
                &[
                    "fetch",
                    "-q",
                    "--no-tags",
                    directory(&self.root)?,
                    &checked_oid(start)?,
                ],
            )?;
            self.at(&stage.0, &["checkout", "-q", "-B", "stage", start])?;
        }
        Ok(stage)
    }

    fn stage_edits(&self, stage: &Path, edits: &[&Edit]) -> Result<()> {
        for edit in edits {
            let current = firewall::read(stage, &edit.path)?;
            if current == edit.text {
                continue;
            }
            let expected = current.map(|text| firewall::blob(text.as_bytes()));
            firewall::write(stage, &edit.path, expected.as_deref(), edit.text.as_deref())?;
        }
        // No user index, no hooks and no unvalidated paths or implicit filters.
        for path in firewall::staged_files(stage)? {
            firewall::read(stage, &path)?.ok_or(Error::RevisionConflict)?;
        }
        self.at(stage, &["add", "-f", "-A", "--", "."])?;
        Ok(())
    }

    fn conflicts(
        &self,
        paths: &[&str],
        base: Option<&str>,
        latest: &str,
        edits: &[Edit],
    ) -> Result<Prepared> {
        let from = self.tree(base)?;
        let to = self.tree(Some(latest))?;
        let mut conflicts = Vec::new();
        for path in paths {
            firewall::check_path(path)?;
            let edit = edits
                .iter()
                .find(|e| e.path == *path)
                .ok_or(Error::RevisionConflict)?;
            let old = match &edit.resolved {
                Some(at) => self.document(path, self.tree(Some(at))?.get(*path))?,
                None => self.document(path, from.get(*path))?,
            };
            conflicts.push(Conflict {
                path: (*path).into(),
                base: old,
                local: edit.text.clone(),
                remote: self.document(path, to.get(*path))?,
                remote_head: latest.into(),
                working_tree: false,
            });
        }
        if conflicts.is_empty() {
            return Err(Error::RevisionConflict);
        }
        Ok(Prepared::Conflicts(conflicts))
    }

    pub fn prepare(
        &self,
        base: Option<&str>,
        latest: Option<&str>,
        edits: &[Edit],
        revert: Option<&str>,
        subject: &str,
    ) -> Result<Prepared> {
        firewall::validate_text(subject)?;
        let mut total = 0usize;
        for edit in edits {
            edit.check()?;
            total = total.saturating_add(edit.text.as_ref().map_or(0, String::len));
            firewall::check_batch(&edit.path, total)?;
        }
        let stage = self.stage(base.or(latest))?;
        let root = &stage.0;
        if let Some(revert) = revert {
            if !edits.is_empty()
                || base != latest
                || !self.contains(latest.ok_or(Error::NotConnected)?, revert)?
            {
                return Err(Error::RevisionConflict);
            }
            // Git can only restore validated objects from the selected parent.
            let commit = self.cmd(&["rev-list", "--parents", "-n", "1", revert])?;
            let ids: Vec<_> = commit.split_ascii_whitespace().collect();
            if ids.len() != 2 {
                return Err(Error::RevisionConflict);
            }
            self.inspect(&self.tree(latest)?, &self.tree(Some(ids[1]))?, false)?;
            let result = self.raw_at(root, &["revert", "--no-commit", revert], None)?;
            if result.code != 0 {
                return Err(Error::RevisionConflict);
            }
        } else {
            let (resolved, regular): (Vec<_>, Vec<_>) =
                edits.iter().partition(|edit| edit.resolved.is_some());
            if let Some(latest) = latest {
                // A resolution is valid only against the exact version shown.
                let moved: Vec<_> = resolved
                    .iter()
                    .filter(|edit| edit.resolved.as_deref() != Some(latest))
                    .map(|edit| edit.path.as_str())
                    .collect();
                if !moved.is_empty() {
                    return self.conflicts(&moved, base, latest, edits);
                }
                if base.is_none() {
                    let to = self.tree(Some(latest))?;
                    let both: Vec<_> = regular
                        .iter()
                        .filter(|edit| {
                            to.contains_key(&edit.path)
                                && edit.blob().as_ref() != to.get(&edit.path)
                        })
                        .map(|edit| edit.path.as_str())
                        .collect();
                    if !both.is_empty() {
                        return self.conflicts(&both, base, latest, edits);
                    }
                }
            }
            if !regular.is_empty() {
                self.stage_edits(root, &regular)?;
            }
            if let (Some(base), Some(latest)) = (base, latest)
                && base != latest
            {
                let differences =
                    self.raw_at(root, &["diff", "--quiet", "--cached", "--"], None)?;
                let local = match differences.code {
                    0 => None,
                    1 => {
                        self.at(root, &["commit", "-q", "-m", subject])?;
                        Some(checked_oid(
                            self.at(root, &["rev-parse", "HEAD"])?.trim_end(),
                        )?)
                    }
                    _ => return Err(failure(&differences)),
                };
                // The source is the exact snapshot fetched from GitHub. A second
                // network fetch here would race validation of the remote tree.
                let mut pull = self.raw_at(
                    root,
                    &[
                        "pull",
                        "--rebase",
                        "--no-autostash",
                        "--no-tags",
                        "--no-recurse-submodules",
                        directory(&self.root)?,
                        latest,
                    ],
                    None,
                )?;
                // Git drops a patch that occurred anywhere upstream, even if
                // it was later reverted. If the one local commit disappeared,
                // three-way apply it against the actual tip. A change already
                // present there leaves the index unchanged and earns no commit.
                if pull.code == 0
                    && let Some(local) = local
                    && self.at(root, &["rev-parse", "HEAD"])?.trim_end() == latest
                {
                    pull = self.raw_at(root, &["cherry-pick", "--no-commit", &local], None)?;
                }
                if pull.code != 0 {
                    let list = self.at(
                        root,
                        &["diff", "--name-only", "--diff-filter=U", "-z", "--"],
                    )?;
                    if list.is_empty() {
                        return Err(failure(&pull));
                    }
                    return self.conflicts(
                        &list.split_terminator('\0').collect::<Vec<_>>(),
                        Some(base),
                        latest,
                        edits,
                    );
                }
            }
            if !resolved.is_empty() {
                self.stage_edits(root, &resolved)?;
            }
        }

        // Seal the actual tree, not the attempted edits. One exact parent and
        // one commit per batch even after a rebase with manual resolutions.
        let tree = checked_oid(self.at(root, &["write-tree"])?.trim_end())?;
        let files = self.tree_at(root, &tree)?;
        let original = self.tree(latest)?;
        if original == files {
            return Ok(Prepared::Unchanged);
        }
        let mut size = 0usize;
        for (path, blob) in &files {
            if original.get(path) != Some(blob) {
                let content = firewall::read(root, path)?.ok_or(Error::RevisionConflict)?;
                if &firewall::blob(content.as_bytes()) != blob {
                    return Err(Error::RevisionConflict);
                }
                size += content.len();
                firewall::check_batch(path, size)?;
            }
        }
        let mut args = vec!["commit-tree", &tree, "-m", subject];
        if let Some(latest) = latest {
            args.extend(["-p", latest]);
        }
        let oid = checked_oid(output(self.raw_at(root, &args, None)?)?.trim_end())?;
        self.cmd(&[
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            directory(root)?,
            &oid,
        ])?;
        self.publication(latest, &oid)?;
        // Keep an unconfirmed object reachable across restart and local GC.
        // This private ref is never included in a push.
        self.cmd(&["update-ref", "refs/home-repo/pending", &oid])?;
        Ok(Prepared::Commit(oid))
    }
}
