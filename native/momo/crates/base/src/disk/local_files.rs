//! Ignored files a worktree's removal would lose. `git worktree remove` deletes what `.gitignore` hides (`.env.local`,
//! a local database) without a word, forced or not. Regenerable build and dependency caches (`node_modules/`,
//! `target/`, `.cache/`, `out/`, `dist/`, `.vite/`, `__pycache__/`, `.pytest_cache/`, `CACHEDIR.TAG`-tagged folders,
//! etc.) are excluded so clean merged worktrees are never kept for gigabytes of build output, while unique user
//! ignored files (such as `.env` or local secrets) stay protected: one is safe only when it is a link (removal unlinks
//! it, its target stays) or the main checkout holds the same bytes at the same path (worktree seeding copies `.env`
//! files from there). One the budget does not reach counts as unchecked, never as safe.
//! Idea from Orca's `worktree-at-risk-local-files.ts:89-149,213-300` (MIT), re-implemented.

use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use crate::git::read::blocking;
use crate::git::run::Git;
use crate::server::Fault;

/// Files compared before the rest counts as unchecked.
const MAX_FILES: usize = 1_000;
/// Bytes read for comparisons (both copies) before the rest counts as unchecked.
const MAX_BYTES: u64 = 32 * 1024 * 1024;
/// A file larger than this is not read: it counts as unchecked.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Paths a refusal names.
/// Cap on collapsed `git status --ignored=traditional` output.
const STATUS_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Cache Directory Tagging Specification signature (`CACHEDIR.TAG`).
const CACHEDIR_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Ignored directory names that hold regenerable build output or dependency caches.
const REGENERABLE_CACHE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".cache",
    "out",
    "dist",
    ".vite",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".turbo",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".parcel-cache",
    ".gradle",
    "coverage",
    ".nyc_output",
    "build",
    ".godot",
];

/// Ignored cache files that tools regenerate on the next run.
const REGENERABLE_CACHE_FILES: &[&str] = &[".eslintcache", ".stylelintcache"];
const REGENERABLE_CACHE_SUFFIXES: &[&str] = &[".tsbuildinfo", ".pyc", ".pyo"];

fn is_cache_dir_name(segment: &str) -> bool {
    REGENERABLE_CACHE_DIRS.contains(&segment)
}

fn is_cache_file_name(name: &str) -> bool {
    REGENERABLE_CACHE_FILES.contains(&name)
        || REGENERABLE_CACHE_SUFFIXES
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

/// Whether an ignored relative path belongs to a regenerable build or dependency cache.
pub fn is_regenerable_cache_path(path: &str) -> bool {
    let is_dir = path.ends_with('/');
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let mut parts = trimmed.split('/').peekable();
    while let Some(part) = parts.next() {
        let is_last = parts.peek().is_none();
        if (!is_last || is_dir) && is_cache_dir_name(part) {
            return true;
        }
        if is_last && !is_dir && is_cache_file_name(part) {
            return true;
        }
    }
    false
}

/// Whether an ignored directory at `worktree/<entry>` has a standard `CACHEDIR.TAG` marker.
fn has_cachedir_tag(worktree: &Path, entry: &str) -> bool {
    if !entry.ends_with('/') {
        return false;
    }
    let tag = worktree
        .join(entry.trim_end_matches('/'))
        .join("CACHEDIR.TAG");
    let Ok(mut file) = std::fs::File::open(tag) else {
        return false;
    };
    let mut buf = [0u8; 43];
    file.read_exact(&mut buf).is_ok() && buf.as_slice() == CACHEDIR_SIGNATURE
}

/// Whether a collapsed ignored entry from `git status --ignored=traditional` is a regenerable cache.
fn is_regenerable_cache_entry(worktree: &Path, entry: &str) -> bool {
    is_regenerable_cache_path(entry) || has_cachedir_tag(worktree, entry)
}

// Require the Python environment marker. A directory named .venv alone
// is not evidence that its contents can be rebuilt.
fn virtual_environment(root: &Path, entry: &str) -> bool {
    // A trailing slash would make lstat follow a directory link.
    if !entry.ends_with('/') || !Path::new(entry).ends_with(".venv") {
        return false;
    }
    let dir = root.join(entry.trim_end_matches('/'));
    dir.symlink_metadata()
        .is_ok_and(|m| !crate::fs::disk::linked(&m) && m.is_dir())
        && dir
            .join("pyvenv.cfg")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
}

/// What removing a worktree would lose of the files git ignores.
#[derive(Debug, Default, PartialEq)]
pub struct LocalFiles {
    /// The lost files, `.env` files first, then shallow before deep.
    pub paths: Vec<String>,
    /// Every file was listed and judged.
    pub complete: bool,
}

enum Verdict {
    Saved,
    Lost,
    Unchecked,
}

/// Lists the ignored files of `worktree` excluding regenerable build and dependency caches.
/// First runs a collapsed `git status --ignored=traditional` so git never walks huge ignored trees like
/// `node_modules/` or `target/` when listing non-cache ignored files (`private_files`).
/// Returns `None` when either git listing failed or truncated (fail closed).
pub async fn list_non_cache_ignored(
    git: &Git,
    worktree: &str,
) -> Result<Option<Vec<String>>, Fault> {
    ignored_except_caches(git, worktree, false).await
}

pub(super) async fn ignored_except_caches(
    git: &Git,
    worktree: &str,
    worker: bool,
) -> Result<Option<Vec<String>>, Fault> {
    let status = git
        .capped(
            worktree,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
                "--ignored=traditional",
            ],
            STATUS_MAX_BYTES,
        )
        .await?;
    if status.code != 0 || status.truncated {
        return Ok(None);
    }
    let ignored_entries: Vec<String> = status
        .text()
        .split_terminator('\0')
        .filter_map(|entry| entry.strip_prefix("!! "))
        .map(str::to_owned)
        .collect();
    if ignored_entries.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let root = PathBuf::from(worktree);
    let excluded: Vec<String> = blocking(move || {
        ignored_entries
            .into_iter()
            .filter(|entry| {
                is_regenerable_cache_entry(&root, entry)
                    || (worker && virtual_environment(&root, entry))
            })
            .collect()
    })
    .await?;
    let Some(listed) = super::saved::private_files(git, worktree, &excluded).await? else {
        return Ok(None);
    };
    let names: Vec<String> = String::from_utf8_lossy(&listed)
        .split_terminator('\0')
        .filter(|name| !name.is_empty() && !is_regenerable_cache_path(name))
        .map(str::to_owned)
        .collect();
    Ok(Some(names))
}

/// The ignored files of `worktree` its removal would lose, judged against the main checkout at `main`.
pub async fn unsaved(git: &Git, worktree: &str, main: &str) -> Result<LocalFiles, Fault> {
    unsaved_except_caches(git, worktree, main, false).await
}

pub(super) async fn unsaved_except_caches(
    git: &Git,
    worktree: &str,
    main: &str,
    worker: bool,
) -> Result<LocalFiles, Fault> {
    let Some(names) = ignored_except_caches(git, worktree, worker).await? else {
        // The listing failed: nothing was judged, which is not the same as nothing at risk.
        return Ok(LocalFiles {
            paths: Vec::new(),
            complete: false,
        });
    };
    let (worktree, main) = (PathBuf::from(worktree), PathBuf::from(main));
    blocking(move || judge(&worktree, &main, names)).await
}

fn judge(worktree: &Path, main: &Path, names: Vec<String>) -> LocalFiles {
    let own = std::fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_owned());
    let (mut files, mut bytes) = (MAX_FILES, MAX_BYTES);
    let mut lost = Vec::new();
    let mut complete = true;
    for name in names {
        if is_regenerable_cache_path(&name) {
            continue;
        }
        if files == 0 {
            complete = false;
            break;
        }
        files -= 1;
        match verdict(&worktree.join(&name), &main.join(&name), &own, &mut bytes) {
            Verdict::Saved => {}
            Verdict::Lost => lost.push(name),
            Verdict::Unchecked => complete = false,
        }
    }
    let rank = |path: &str| {
        let name = path.rsplit('/').next().unwrap_or(path);
        u8::from(!name.starts_with(".env"))
    };
    lost.sort_by(|a, b| {
        rank(a.as_str())
            .cmp(&rank(b.as_str()))
            .then(a.split('/').count().cmp(&b.split('/').count()))
            .then(a.cmp(b))
    });
    LocalFiles {
        paths: lost,
        complete,
    }
}

fn verdict(file: &Path, copy: &Path, own: &Path, bytes: &mut u64) -> Verdict {
    let Ok(meta) = std::fs::symlink_metadata(file) else {
        return Verdict::Unchecked;
    };
    // Removing a link deletes no content. Anything else that is no regular file (an ignored nested repository or a
    // folder git lists as one entry, a file replaced by a folder since the listing) may hold the only copy of its
    // contents, which this check does not walk: unchecked, never saved.
    if meta.file_type().is_symlink() {
        return Verdict::Saved;
    }
    if !meta.is_file() {
        return Verdict::Unchecked;
    }
    let resolved = match std::fs::canonicalize(copy) {
        Ok(resolved) => resolved,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Verdict::Lost;
        }
        Err(_) => return Verdict::Unchecked,
    };
    // A main-checkout link into this worktree is no copy: the removal deletes what it points at.
    if resolved.starts_with(own) {
        return Verdict::Lost;
    }
    let Ok(other) = std::fs::metadata(&resolved) else {
        return Verdict::Unchecked;
    };
    let size = meta.len();
    if !other.is_file() || other.len() != size {
        return Verdict::Lost;
    }
    if size > MAX_FILE_BYTES || size * 2 > *bytes {
        return Verdict::Unchecked;
    }
    *bytes -= size * 2;
    match (std::fs::read(file), std::fs::read(&resolved)) {
        (Ok(mine), Ok(theirs)) if mine == theirs => Verdict::Saved,
        (Ok(_), Ok(_)) => Verdict::Lost,
        _ => Verdict::Unchecked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn a_link_to_a_python_environment_is_not_a_regenerable_directory() {
        let worktree = tree(&[("real/.venv/pyvenv.cfg", "home = python")]);
        let root = worktree.path();
        let target = root.join("real/.venv");
        let link = root.join(".venv");
        #[cfg(windows)]
        crate::sys::junction(&target, &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(virtual_environment(root, "real/.venv/"));
        assert!(link.join("pyvenv.cfg").is_file());
        assert!(!virtual_environment(root, ".venv/"));
    }

    #[test]
    fn a_file_counts_as_lost_unless_the_main_checkout_has_the_same_bytes() {
        let worktree = tree(&[
            (".env.local", "SECRET=1"),
            ("data/dev.db", "rows"),
            ("copied.env", "same"),
            ("changed.txt", "mine"),
        ]);
        let main = tree(&[("copied.env", "same"), ("changed.txt", "main")]);
        let names = ["copied.env", "data/dev.db", "changed.txt", ".env.local"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let judged = judge(worktree.path(), main.path(), names);
        assert_eq!(
            judged,
            LocalFiles {
                paths: vec![
                    ".env.local".into(),
                    "changed.txt".into(),
                    "data/dev.db".into()
                ],
                complete: true,
            }
        );
    }

    #[test]
    fn a_file_past_the_budget_is_unchecked_never_safe() {
        let worktree = tree(&[("a", "x")]);
        let main = tree(&[("a", "x")]);
        let names: Vec<String> = std::iter::repeat_n("a".to_owned(), MAX_FILES + 1).collect();
        let judged = judge(worktree.path(), main.path(), names);
        assert!(judged.paths.is_empty());
        assert!(!judged.complete);
    }

    #[test]
    fn an_ignored_folder_is_unchecked_never_safe() {
        let worktree = tree(&[
            ("nested/.git/HEAD", "ref"),
            ("nested/only-here.txt", "mine"),
        ]);
        let main = tree(&[]);
        let judged = judge(worktree.path(), main.path(), vec!["nested/".into()]);
        assert!(judged.paths.is_empty());
        assert!(!judged.complete);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_saved_its_target_stays() {
        let worktree = tree(&[("target.txt", "mine")]);
        std::os::unix::fs::symlink("/nowhere/else", worktree.path().join("link")).unwrap();
        let main = tree(&[]);
        let judged = judge(worktree.path(), main.path(), vec!["link".into()]);
        assert_eq!(
            judged,
            LocalFiles {
                paths: vec![],
                complete: true,
            }
        );
    }

    #[test]
    fn regenerable_build_and_dependency_caches_are_skipped_while_env_stays_protected() {
        let worktree = tree(&[
            ("node_modules/pkg/index.js", "module.exports = 1"),
            ("packages/app/node_modules/a/b.js", "x"),
            ("target/debug/momo-core", "bin"),
            ("native/momo/target/release/momo", "bin"),
            (".cache/vite/dep.js", "cached"),
            ("out/main/index.js", "built"),
            ("dist/bundle.js", "built"),
            (".vite/deps/chunk.js", "built"),
            ("__pycache__/mod.cpython-312.pyc", "pyc"),
            (".pytest_cache/v/cache/nodeids", "[]"),
            ("tsconfig.tsbuildinfo", "{}"),
            (".env", "SECRET=1"),
            ("apps/web/.env.local", "API_KEY=2"),
            ("target.txt", "user note"),
        ]);
        let main = tree(&[]);
        let names = [
            "node_modules/pkg/index.js",
            "packages/app/node_modules/a/b.js",
            "target/debug/momo-core",
            "native/momo/target/release/momo",
            ".cache/vite/dep.js",
            "out/main/index.js",
            "dist/bundle.js",
            ".vite/deps/chunk.js",
            "__pycache__/mod.cpython-312.pyc",
            ".pytest_cache/v/cache/nodeids",
            "tsconfig.tsbuildinfo",
            ".env",
            "apps/web/.env.local",
            "target.txt",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let judged = judge(worktree.path(), main.path(), names);
        assert_eq!(
            judged,
            LocalFiles {
                paths: vec![
                    ".env".into(),
                    "apps/web/.env.local".into(),
                    "target.txt".into(),
                ],
                complete: true,
            }
        );
        assert!(is_regenerable_cache_path("node_modules/"));
        assert!(is_regenerable_cache_path("native/momo/target/"));
        assert!(is_regenerable_cache_path(".cache/"));
        assert!(is_regenerable_cache_path(".pytest_cache/"));
        assert!(!is_regenerable_cache_path(".env"));
        assert!(!is_regenerable_cache_path("target.txt"));
        assert!(!is_regenerable_cache_path("secrets.json"));
    }
}
