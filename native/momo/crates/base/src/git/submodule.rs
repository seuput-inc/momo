//! Submodules inside a checkout's changes (Orca `git/source-control/submodules/*` and the source-control listing's
//! `submodule-expansion.ts`, MIT, re-implemented): a changed gitlink in the Changes panel says whether its pointer moved
//! (the commit the parent records against the one checked out) or files inside it are dirty, and opens into both: the
//! files the pointer move changes (`from..to` in the submodule's own objects) and the submodule's own uncommitted ones,
//! each with its diff. A submodule that is not checked out (never initialized, or its folder emptied) lists nothing and
//! says so; a pointer to a commit the submodule has not fetched says that instead of failing.
//!
//! A submodule is named by its path relative to the checkout's root as git prints it (`/`-separated); a page on Windows
//! may send `\`, which reads the same. Nothing leaves the checkout: no absolute path, no `..`, no `.git` component, and
//! the folder's real path must stay inside the root's.

use std::path::Path;

use serde::Serialize;

use super::parse::{self, GITLINK_MODE, Gitlink, MAX_FILES};
use super::read::{self, ChangedFile, Diff, blocking, native};
use super::run::Git;
use crate::fs::disk;
use crate::server::Fault;

/// A changed path that is a submodule, as the Changes list carries it.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    /// The commit the base (HEAD's tree) points it at; none when the base has no gitlink there (newly added).
    pub from: Option<String>,
    /// The commit it points at now: the submodule's checked-out HEAD, else the index's gitlink; none when removed.
    pub to: Option<String>,
    /// Tracked files inside it are modified.
    pub modified: bool,
    /// Untracked files inside it.
    pub untracked: bool,
    /// Its folder is a checkout of its own; an uninitialized one has no files to list.
    pub initialized: bool,
}

/// `path` as a submodule path under the root: `\` read as `/`, nothing absolute, empty, `..` or `.git`.
pub(super) fn clean(path: &str) -> Result<String, Fault> {
    let path = path.replace('\\', "/");
    let trimmed = path.trim_matches('/');
    let valid = !trimmed.is_empty()
        && !path.contains('\0')
        && !read::is_absolute(&path)
        && !crate::control::js::is_absolute_win32(&path)
        && trimmed
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != ".." && part != ".git");
    if !valid {
        return Err(Fault::new("invalid_path", "Invalid submodule path"));
    }
    Ok(trimmed.to_owned())
}

/// The submodule's folder, refused when its real path leaves the root's (a link out of the checkout).
async fn folder(root: &str, rel: &str) -> Result<String, Fault> {
    let inner = native(&Path::new(root).join(rel).to_string_lossy());
    let (root_owned, inner_owned) = (root.to_owned(), inner.clone());
    let inside = blocking(move || {
        match (disk::realpath(&root_owned), disk::realpath(&inner_owned)) {
            (Ok(real_root), Ok(real_inner)) => {
                real_inner != real_root && Path::new(&real_inner).starts_with(&real_root)
            }
            // A folder that is not there escapes nothing; it is an uninitialized submodule.
            (Ok(_), Err(_)) => true,
            _ => false,
        }
    })
    .await?;
    if !inside {
        return Err(Fault::new(
            "outside",
            "Submodule resolves outside this checkout",
        ));
    }
    Ok(inner)
}

/// Whether `inner` is a checkout of its own: it has a `.git` and git's top level there is the folder itself (an
/// emptied submodule folder reads as the parent's).
async fn checked_out(git: &Git, inner: &str) -> Result<bool, Fault> {
    let marker = Path::new(inner).join(".git").to_string_lossy().into_owned();
    if !blocking(move || disk::lstat(&marker).is_ok()).await? {
        return Ok(false);
    }
    let Some(top) = read::repo_root(git, inner).await? else {
        return Ok(false);
    };
    if top == inner {
        return Ok(true);
    }
    let inner = inner.to_owned();
    blocking(
        move || match (disk::realpath(&top), disk::realpath(&inner)) {
            (Ok(top), Ok(inner)) => top == inner,
            _ => false,
        },
    )
    .await
}

/// The mark of a changed gitlink `rel` the status listed.
pub(super) async fn mark(git: &Git, root: &str, rel: &str, link: &Gitlink) -> Result<Mark, Fault> {
    let inner = folder(root, rel).await?;
    let initialized = checked_out(git, &inner).await?;
    let to = if initialized {
        read::head_sha(git, &inner).await?
    } else {
        None
    };
    Ok(Mark {
        from: link.head.clone(),
        to: to.or_else(|| link.index.clone()),
        modified: link.tracked,
        untracked: link.untracked,
        initialized,
    })
}

/// The commit a gitlink at `rel` names in `tree` (`ls-tree`) or the index (`ls-files -s`).
async fn gitlink_in(
    git: &Git,
    root: &str,
    rel: &str,
    tree: Option<&str>,
) -> Result<Option<String>, Fault> {
    let spec = parse::literal(rel);
    let output = match tree {
        Some(tree) => git.raw(root, &["ls-tree", "-z", tree, "--", &spec]).await?,
        None => {
            git.raw(root, &["ls-files", "-s", "-z", "--", &spec])
                .await?
        }
    };
    if output.code != 0 {
        return Ok(None);
    }
    let text = output.text();
    Ok(text.split('\0').find_map(|record| {
        let (meta, path) = record.split_once('\t')?;
        let mut fields = meta.split(' ');
        let mode = fields.next()?;
        // `ls-tree`: mode type oid; `ls-files -s`: mode oid stage.
        let oid = if tree.is_some() {
            fields.nth(1)?
        } else {
            fields.next()?
        };
        (mode == GITLINK_MODE && path == rel).then(|| oid.to_owned())
    }))
}

async fn has_commit(git: &Git, inner: &str, oid: &str) -> Result<bool, Fault> {
    let object = format!("{oid}^{{commit}}");
    Ok(git.raw(inner, &["cat-file", "-e", &object]).await?.code == 0)
}

/// Where a submodule stands: the checkout root, its folder, and the pointer's two ends.
struct Place {
    rel: String,
    inner: String,
    initialized: bool,
    from: Option<String>,
    to: Option<String>,
}

/// `against`: the base range's merge-base (the pointer's start is the gitlink in that commit's tree); else HEAD's tree.
async fn place(git: &Git, cwd: &str, path: &str, against: Option<&str>) -> Result<Place, Fault> {
    if against.is_some_and(|against| against.is_empty() || against.starts_with('-')) {
        return Err(Fault::new("invalid_params", "Invalid base commit"));
    }
    let Some(root) = read::repo_root(git, cwd).await? else {
        return Err(Fault::new(
            "not_a_repo",
            format!("Not a git repository: {cwd}"),
        ));
    };
    let rel = clean(path)?;
    let base = against.unwrap_or("HEAD");
    let (from, index) = tokio::try_join!(
        gitlink_in(git, &root, &rel, Some(base)),
        gitlink_in(git, &root, &rel, None),
    )?;
    if from.is_none() && index.is_none() {
        return Err(Fault::new(
            "not_submodule",
            format!("{rel} is not a submodule of this checkout"),
        ));
    }
    let inner = folder(&root, &rel).await?;
    let initialized = checked_out(git, &inner).await?;
    let head = if initialized {
        read::head_sha(git, &inner).await?
    } else {
        None
    };
    Ok(Place {
        rel,
        inner,
        initialized,
        from,
        to: head.or(index),
    })
}

/// A submodule opened in the Changes panel.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Expansion {
    path: String,
    initialized: bool,
    from: Option<String>,
    to: Option<String>,
    /// The files the pointer move changes inside the submodule (`from..to`), empty when it did not move.
    pointer: Vec<ChangedFile>,
    /// The pointer moved to or from a commit the submodule does not have (not fetched, or not checked out): its files
    /// cannot be listed.
    pointer_unavailable: bool,
    /// The submodule's own uncommitted changes against its HEAD.
    files: Vec<ChangedFile>,
    truncated: bool,
}

/// The files the pointer move changes, or none when either end is not in the submodule's objects.
async fn pointer_files(git: &Git, place: &Place) -> Result<Option<Vec<ChangedFile>>, Fault> {
    let (Some(from), Some(to)) = (&place.from, &place.to) else {
        return Ok(Some(Vec::new()));
    };
    if from == to {
        return Ok(Some(Vec::new()));
    }
    if !place.initialized {
        return Ok(None);
    }
    let (has_from, has_to) = tokio::try_join!(
        has_commit(git, &place.inner, from),
        has_commit(git, &place.inner, to)
    )?;
    if !has_from || !has_to {
        return Ok(None);
    }
    let range = ["--find-renames", "--no-ext-diff", "-z", from, to];
    let names = [&["diff", "--name-status"][..], &range].concat();
    let counts = [&["diff", "--numstat"][..], &range].concat();
    let (names, counts) = tokio::try_join!(
        git.text(&place.inner, &names),
        git.text(&place.inner, &counts)
    )?;
    Ok(Some(
        parse::landing_files(&names, &counts)
            .into_iter()
            .map(ChangedFile::from)
            .collect(),
    ))
}

pub async fn expand(
    git: &Git,
    cwd: &str,
    path: &str,
    against: Option<&str>,
) -> Result<Expansion, Fault> {
    let place = place(git, cwd, path, against).await?;
    let (pointer, files) = if place.initialized {
        tokio::try_join!(pointer_files(git, &place), read::changes(git, &place.inner))
            .map(|(pointer, changes)| (pointer, Some(changes)))?
    } else {
        (pointer_files(git, &place).await?, None)
    };
    let mut truncated = files.as_ref().is_some_and(|changes| changes.truncated);
    let pointer_unavailable = pointer.is_none();
    let mut pointer = pointer.unwrap_or_default();
    truncated |= pointer.len() > MAX_FILES;
    pointer.truncate(MAX_FILES);
    Ok(Expansion {
        path: place.rel,
        initialized: place.initialized,
        from: place.from,
        to: place.to,
        pointer,
        pointer_unavailable,
        files: files.map(|changes| changes.files).unwrap_or_default(),
        truncated,
    })
}

/// One file's diff inside a submodule: `pointer` reads it across the pointer move (`from..to`), else against the
/// submodule's HEAD as its own Changes list does.
pub async fn diff(
    git: &Git,
    cwd: &str,
    submodule: &str,
    file_path: &str,
    pointer: bool,
    against: Option<&str>,
) -> Result<Diff, Fault> {
    let place = place(git, cwd, submodule, against).await?;
    if !place.initialized {
        return Err(Fault::new(
            "submodule_uninitialized",
            format!("{} is not checked out", place.rel),
        ));
    }
    if !pointer {
        return read::diff(git, &place.inner, file_path, None).await;
    }
    let (Some(from), Some(to)) = (&place.from, &place.to) else {
        return Err(not_in_range());
    };
    let (has_from, has_to) = tokio::try_join!(
        has_commit(git, &place.inner, from),
        has_commit(git, &place.inner, to)
    )?;
    if from == to || !has_from || !has_to {
        return Err(not_in_range());
    }
    let spec = parse::literal(file_path);
    let args = [
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--find-renames",
        "-U3",
        from,
        to,
        "--",
        &spec,
    ];
    let raw = git
        .capped(&place.inner, &args, read::MAX_DIFF_BYTES as usize)
        .await?;
    if raw.code != 0 {
        return Err(Fault::new("git_failed", "git diff failed"));
    }
    let text = raw.text();
    if text.is_empty() {
        return Err(not_in_range());
    }
    Ok(Diff::text(
        file_path,
        &text,
        raw.stdout.len() >= read::MAX_DIFF_BYTES as usize,
    ))
}

fn not_in_range() -> Fault {
    Fault::new(
        "not_changed",
        "This file is no longer in the submodule's changes. Refresh to continue.",
    )
}

/// The pointer's own diff for a gitlink path of the parent (`Subproject commit` lines, `-dirty` when its files
/// changed), as `git diff --submodule=short` prints it whatever `diff.submodule` the person set.
pub(super) async fn pointer_diff(
    git: &Git,
    root: &str,
    rel: &str,
    base: Option<&str>,
) -> Result<Option<Diff>, Fault> {
    let index = gitlink_in(git, root, rel, None).await?;
    let in_base = match base {
        Some(base) => gitlink_in(git, root, rel, Some(base)).await?,
        None => None,
    };
    if index.is_none() && in_base.is_none() {
        return Ok(None);
    }
    let spec = parse::literal(rel);
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--submodule=short"];
    if let Some(base) = base {
        args.push(base);
    } else {
        // No commit yet: what the index adds.
        args.push("--cached");
    }
    args.extend(["--", &spec]);
    let output = git.raw(root, &args).await?;
    if output.code != 0 {
        return Ok(None);
    }
    Ok(Some(Diff::text(rel, &output.text(), false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::run::test_support::git;
    use crate::git::scm::test_support::{repo_at, sh};
    use std::path::PathBuf;

    #[test]
    fn a_submodule_path_stays_inside_the_checkout() {
        assert_eq!(clean("libs\\lib").unwrap(), "libs/lib");
        assert_eq!(clean("libs/lib/").unwrap(), "libs/lib");
        for bad in [
            "", "/", "..", "a/../b", "/etc", "C:\\x", "a/.git", ".", "a//b", "a\0b",
        ] {
            assert!(clean(bad).is_err(), "{bad:?}");
        }
    }

    /// A parent with two submodules of one library: `libs/lib` moved back a commit, `other` dirty inside.
    fn superproject(name: &str) -> (PathBuf, String, String) {
        let base =
            std::env::temp_dir().join(format!("momo-core-sub-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lib = base.join("lib");
        repo_at(&lib);
        std::fs::write(lib.join("b.txt"), "b\n").unwrap();
        sh(&lib, &["add", "-A"]);
        sh(&lib, &["commit", "-qm", "two"]);
        let old = sh(&lib, &["rev-parse", "HEAD~1"]);
        let new = sh(&lib, &["rev-parse", "HEAD"]);
        let parent = base.join("super");
        repo_at(&parent);
        let url = lib.to_string_lossy().replace('\\', "/");
        for at in ["libs/lib", "other"] {
            sh(
                &parent,
                &[
                    "-c",
                    "protocol.file.allow=always",
                    "submodule",
                    "add",
                    "-q",
                    &url,
                    at,
                ],
            );
        }
        sh(&parent, &["commit", "-qm", "subs"]);
        (parent, old, new)
    }

    fn changed(changes: &read::Changes) -> Vec<(String, Option<Mark>)> {
        let value = serde_json::to_value(changes).unwrap();
        value["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                (
                    file["path"].as_str().unwrap().to_owned(),
                    file.get("submodule").map(|mark| Mark {
                        from: mark["from"].as_str().map(str::to_owned),
                        to: mark["to"].as_str().map(str::to_owned),
                        modified: mark["modified"].as_bool().unwrap(),
                        untracked: mark["untracked"].as_bool().unwrap(),
                        initialized: mark["initialized"].as_bool().unwrap(),
                    }),
                )
            })
            .collect()
    }

    /// A submodule whose only change is a new file inside is still a change: `git diff HEAD` names no such gitlink, so
    /// the net-change filter must not drop it.
    #[tokio::test]
    async fn lists_a_submodule_whose_only_change_is_a_new_file_inside() {
        let (parent, _, new) = superproject("untracked");
        let cwd = parent.to_str().unwrap();
        let git = git();
        std::fs::write(parent.join("other/brand-new.txt"), "hello\n").unwrap();
        let listed = changed(&read::changes(&git, cwd).await.unwrap());
        assert_eq!(
            listed,
            [(
                "other".to_owned(),
                Some(Mark {
                    from: Some(new.clone()),
                    to: Some(new.clone()),
                    modified: false,
                    untracked: true,
                    initialized: true,
                })
            )]
        );
        let inside = serde_json::to_value(expand(&git, cwd, "other", None).await.unwrap()).unwrap();
        assert_eq!(inside["pointer"], serde_json::json!([]));
        assert_eq!(inside["files"][0]["path"], "brand-new.txt");
        assert_eq!(inside["files"][0]["status"], "??");
        let _ = std::fs::remove_dir_all(parent.parent().unwrap());
    }

    #[tokio::test]
    async fn tells_a_moved_pointer_from_dirty_files_and_an_uninitialized_submodule() {
        let (parent, old, new) = superproject("states");
        let cwd = parent.to_str().unwrap();
        let git = git();
        assert!(changed(&read::changes(&git, cwd).await.unwrap()).is_empty());

        // The pointer moves: `libs/lib` checks out the older commit.
        sh(&parent.join("libs/lib"), &["checkout", "-q", &old]);
        // Dirty files inside `other`: one edited, one new.
        std::fs::write(parent.join("other/README.md"), "edited\n").unwrap();
        std::fs::write(parent.join("other/new.txt"), "new\n").unwrap();
        let listed = changed(&read::changes(&git, cwd).await.unwrap());
        assert_eq!(
            listed,
            [
                (
                    "libs/lib".to_owned(),
                    Some(Mark {
                        from: Some(new.clone()),
                        to: Some(old.clone()),
                        modified: false,
                        untracked: false,
                        initialized: true,
                    })
                ),
                (
                    "other".to_owned(),
                    Some(Mark {
                        from: Some(new.clone()),
                        to: Some(new.clone()),
                        modified: true,
                        untracked: true,
                        initialized: true,
                    })
                ),
            ]
        );

        // The pointer's files: `b.txt` goes away in the move; nothing is dirty there.
        let moved =
            serde_json::to_value(expand(&git, cwd, "libs\\lib", None).await.unwrap()).unwrap();
        assert_eq!(moved["path"], "libs/lib");
        assert_eq!(moved["pointer"][0]["path"], "b.txt");
        assert_eq!(moved["pointer"][0]["status"], "D");
        assert_eq!(moved["files"], serde_json::json!([]));
        assert_eq!(moved["pointerUnavailable"], false);
        let range = diff(&git, cwd, "libs/lib", "b.txt", true, None)
            .await
            .unwrap();
        let range = serde_json::to_value(range).unwrap();
        assert!(range["diff"].as_str().unwrap().contains("-b"), "{range}");

        // The dirty files: no pointer move, two changes against the submodule's HEAD.
        let dirty = serde_json::to_value(expand(&git, cwd, "other", None).await.unwrap()).unwrap();
        assert_eq!(dirty["pointer"], serde_json::json!([]));
        let paths: Vec<&str> = dirty["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["README.md", "new.txt"]);
        let edited = serde_json::to_value(
            diff(&git, cwd, "other", "README.md", false, None)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            edited["diff"].as_str().unwrap().contains("+edited"),
            "{edited}"
        );

        // The parent's own diff of each is the pointer's lines.
        let pointer =
            serde_json::to_value(read::diff(&git, cwd, "libs/lib", None).await.unwrap()).unwrap();
        let text = pointer["diff"].as_str().unwrap();
        assert!(
            text.contains(&format!("-Subproject commit {new}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("+Subproject commit {old}")),
            "{text}"
        );
        let dirty_pointer =
            serde_json::to_value(read::diff(&git, cwd, "other", None).await.unwrap()).unwrap();
        assert!(
            dirty_pointer["diff"]
                .as_str()
                .unwrap()
                .contains(&format!("+Subproject commit {new}-dirty"))
        );

        // Uninitialized: `other` deinitialized, then its gitlink moved in the index alone.
        sh(&parent, &["submodule", "deinit", "-q", "-f", "other"]);
        sh(
            &parent,
            &[
                "update-index",
                "--cacheinfo",
                &format!("160000,{old},other"),
            ],
        );
        let listed = changed(&read::changes(&git, cwd).await.unwrap());
        assert_eq!(
            listed[1],
            (
                "other".to_owned(),
                Some(Mark {
                    from: Some(new.clone()),
                    to: Some(old.clone()),
                    modified: false,
                    untracked: false,
                    initialized: false,
                })
            )
        );
        let uninitialized =
            serde_json::to_value(expand(&git, cwd, "other", None).await.unwrap()).unwrap();
        assert_eq!(uninitialized["initialized"], false);
        assert_eq!(uninitialized["pointerUnavailable"], true);
        assert_eq!(uninitialized["files"], serde_json::json!([]));
        assert_eq!(
            diff(&git, cwd, "other", "README.md", false, None)
                .await
                .err()
                .unwrap()
                .code,
            "submodule_uninitialized"
        );

        // Not a submodule, and a path out of the checkout.
        assert_eq!(
            expand(&git, cwd, "README.md", None)
                .await
                .err()
                .unwrap()
                .code,
            "not_submodule"
        );
        assert_eq!(
            expand(&git, cwd, "../lib", None).await.err().unwrap().code,
            "invalid_path"
        );
        assert_eq!(
            expand(&git, cwd, "libs/lib", Some("--output=x"))
                .await
                .err()
                .unwrap()
                .code,
            "invalid_params"
        );
        let _ = std::fs::remove_dir_all(parent.parent().unwrap());
    }
}
