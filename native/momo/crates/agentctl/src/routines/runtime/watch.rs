//! A files trigger's watch. What the system reports is judged on the watch's own thread before anything is queued: a
//! name in a skipped folder (`files::skipped_folders`: a build writes thousands) or, when the path is a file, any other
//! name never reaches the trigger's loop, and what is left waits in an `Inbox` of bounded size.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

use crate::routines::files;
use crate::server::{Fault, Scope};

/// The most distinct names the inbox holds between two takes of the loop. A build or a checkout that changes more in
/// one go loses the rest and sets `Pending::overflowed`; the loop then lists the whole path again once, and the
/// listing, not the names, is what the trigger keeps.
pub(super) const INBOX_MAX: usize = 1_000;

enum Event {
    Names(Vec<String>),
    Lost(String),
}

/// What the watch's thread hands the trigger's loop, which takes all of it at once.
#[derive(Default)]
pub(super) struct Inbox {
    pending: Mutex<Pending>,
    ready: Notify,
}

#[derive(Default)]
pub(super) struct Pending {
    /// Distinct names (`/` between segments) in the order they came; `""` when anything under the path may have
    /// changed.
    pub(super) names: Vec<String>,
    seen: HashSet<String>,
    /// Names were dropped at `INBOX_MAX`: anything under the path may have changed.
    pub(super) overflowed: bool,
    /// The watch ended, and why.
    pub(super) lost: Option<String>,
}

impl Inbox {
    fn pending(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn push(&self, names: impl IntoIterator<Item = String>) {
        let mut pending = self.pending();
        let before = (pending.names.len(), pending.overflowed);
        for name in names {
            if pending.seen.contains(&name) {
                continue;
            }
            if pending.names.len() >= INBOX_MAX {
                pending.overflowed = true;
                break;
            }
            pending.seen.insert(name.clone());
            pending.names.push(name);
        }
        let grew = (pending.names.len(), pending.overflowed) != before;
        drop(pending);
        if grew {
            self.ready.notify_one();
        }
    }

    fn lose(&self, error: String) {
        self.pending().lost = Some(error);
        self.ready.notify_one();
    }

    /// Waits until something is pending and takes all of it. Dropped while it waits, it takes nothing.
    pub(super) async fn take(&self) -> Pending {
        loop {
            {
                let mut pending = self.pending();
                if !pending.names.is_empty() || pending.overflowed || pending.lost.is_some() {
                    return std::mem::take(&mut *pending);
                }
            }
            self.ready.notified().await;
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
type Watch = crate::sessions::source::Source;
#[cfg(not(any(windows, target_os = "macos")))]
type Watch = notify::RecommendedWatcher;

pub(super) async fn start(path: PathBuf, inbox: Arc<Inbox>, scope: Scope) -> Result<Watch, Fault> {
    tokio::task::spawn_blocking(move || {
        let fault = |error: std::io::Error| crate::disk::tree::fault(&error, "watch", &path);
        let root = std::fs::canonicalize(&path).map_err(fault)?;
        let is_file = !std::fs::metadata(&root).map_err(fault)?.is_dir();
        let file = is_file.then(|| {
            root.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
        let directory = if is_file {
            root.parent().unwrap_or(&root)
        } else {
            &root
        };
        let sort = sorter(
            directory.to_owned(),
            file,
            files::skipped_folders(&path),
            inbox,
        );
        open(directory, is_file, move |event| {
            // The callback holds a scope receipt: even a backend whose Drop only signals its thread must finish before close.
            if scope.cancelled() {
                return;
            }
            sort(event);
        })
        .map_err(fault)
    })
    .await
    .map_err(|error| Fault::new("watch_failed", error.to_string()))?
}

/// Judges what the watch says before it is queued. `watched` is the folder the system watches (the file's own folder
/// when `file` names the watched file); `skipped` is what `files::skipped_folders` passes over, which a watched file
/// does not need.
fn sorter(
    watched: PathBuf,
    file: Option<String>,
    skipped: Vec<String>,
    inbox: Arc<Inbox>,
) -> impl Fn(Event) + Send + 'static {
    move |event| match event {
        Event::Lost(error) => inbox.lose(error),
        Event::Names(names) => {
            if names.iter().any(String::is_empty)
                && watched.try_exists().is_ok_and(|exists| !exists)
            {
                inbox.lose("the watched path no longer exists".into());
                return;
            }
            inbox.push(names.into_iter().filter_map(|name| {
                let kept = match &file {
                    Some(file) => {
                        name.is_empty()
                            || name == *file
                            || (cfg!(windows) && name.eq_ignore_ascii_case(file))
                    }
                    // A name the system no longer has may have been a skipped folder (`rm -rf dist`): passed over.
                    None => !files::in_skipped(&name, &skipped, || {
                        !std::fs::symlink_metadata(watched.join(&name))
                            .is_ok_and(|meta| !meta.is_dir())
                    }),
                };
                kept.then(|| {
                    if name.contains('\\') {
                        name.replace('\\', "/")
                    } else {
                        name
                    }
                })
            }));
        }
    }
}

// The packaged hosts already own recursive FSEvents/ReadDirectoryChangesW watches with joined shutdown;
// in particular, their Windows source reports a lost directory instead of silently dropping its handle.
#[cfg(any(windows, target_os = "macos"))]
fn open(directory: &Path, _file: bool, send: impl Fn(Event) + Send + 'static) -> io::Result<Watch> {
    use crate::sessions::source::{self, Raw};
    source::start(directory, move |raw| {
        send(match raw {
            Raw::Names(names) => Event::Names(names),
            Raw::Anything => Event::Names(vec![String::new()]),
            Raw::Ended(error) => Event::Lost(error),
        })
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
fn open(directory: &Path, file: bool, send: impl Fn(Event) + Send + 'static) -> io::Result<Watch> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let root = directory.to_owned();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(event) if event.need_rescan() => send(Event::Names(vec![String::new()])),
            Ok(event) if !matches!(event.kind, EventKind::Access(_)) => {
                let names: Vec<_> = event
                    .paths
                    .iter()
                    .filter_map(|path| {
                        path.strip_prefix(&root)
                            .ok()
                            .map(|name| name.to_string_lossy().into_owned())
                    })
                    .collect();
                if !names.is_empty() {
                    send(Event::Names(names));
                }
            }
            Err(error) => send(Event::Lost(error.to_string())),
            _ => {}
        })
        .map_err(io::Error::other)?;
    watcher
        .watch(
            directory,
            if file {
                RecursiveMode::NonRecursive
            } else {
                RecursiveMode::Recursive
            },
        )
        .map_err(|error| match error.kind {
            notify::ErrorKind::Io(error) => error,
            notify::ErrorKind::PathNotFound => io::ErrorKind::NotFound.into(),
            other => io::Error::other(format!("{other:?}")),
        })?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// What a trigger on a project passes over, from a path no system has, so the test's temp folder never decides it.
    fn project_skips() -> Vec<String> {
        files::skipped_folders(Path::new("/momo-no-such-root/project"))
    }

    fn queued(inbox: &Inbox) -> Pending {
        std::mem::take(&mut *inbox.pending())
    }

    #[test]
    fn a_build_storm_is_passed_over_before_anything_is_queued() {
        let project = tempfile::tempdir().unwrap();
        for folder in ["src", "target/debug", "dist"] {
            fs::create_dir_all(project.path().join(folder)).unwrap();
        }
        fs::write(project.path().join("out"), "a file named out").unwrap();
        let inbox = Arc::new(Inbox::default());
        let sort = sorter(
            project.path().to_owned(),
            None,
            project_skips(),
            inbox.clone(),
        );
        // `cargo build` as ReadDirectoryChangesW names it, `vite build` as FSEvents does, and the folders themselves.
        let mut storm: Vec<String> = (0..5_000)
            .map(|n| format!(r"target\debug\deps\libmomo-{n}.rlib"))
            .collect();
        storm.extend((0..5_000).map(|n| format!("dist/assets/chunk-{n}.js")));
        storm.extend(
            [
                "target",
                "dist",
                r"node_modules\.vite\deps\react.js",
                ".git/index.lock",
                r"web\.next\cache\webpack\a.pack",
                "build/obj.o",
            ]
            .map(String::from),
        );
        sort(Event::Names(storm));
        let pending = queued(&inbox);
        assert!(pending.names.is_empty(), "{:?}", pending.names);
        assert!(!pending.overflowed);

        sort(Event::Names(
            [
                r"src\main.rs",
                "src/main.rs",
                "out",
                r"target\debug\x",
                "src/lib.rs",
            ]
            .map(String::from)
            .into(),
        ));
        assert_eq!(queued(&inbox).names, ["src/main.rs", "out", "src/lib.rs"]);
    }

    #[test]
    fn a_path_named_inside_build_output_is_watched_as_named() {
        let root = tempfile::tempdir().unwrap();
        let dist = root.path().join("project/dist");
        let release = root.path().join("project/target/release");
        fs::create_dir_all(dist.join("assets")).unwrap();
        fs::create_dir_all(release.join("build")).unwrap();
        fs::write(dist.join("output.json"), "{}").unwrap();
        let cases = [
            (
                dist.clone(),
                None,
                vec!["output.json", r"assets\app.js", "node_modules/a/index.js"],
                vec!["output.json", "assets/app.js"],
            ),
            (
                release.clone(),
                None,
                vec![
                    "momo-core",
                    r"build\momo-1f2e\out\bindings.rs",
                    "deps/momo.d",
                ],
                vec![
                    "momo-core",
                    "build/momo-1f2e/out/bindings.rs",
                    "deps/momo.d",
                ],
            ),
            // `<project>/dist/output.json`: the watch is on `dist`, and only the file counts.
            (
                dist.clone(),
                Some("output.json".to_owned()),
                vec!["output.json", "assets/app.js", "index.html"],
                vec!["output.json"],
            ),
        ];
        for (watched, file, names, expected) in cases {
            let inbox = Arc::new(Inbox::default());
            let skipped = match &file {
                Some(file) => files::skipped_folders(&watched.join(file)),
                None => files::skipped_folders(&watched),
            };
            let sort = sorter(watched.clone(), file, skipped, inbox.clone());
            sort(Event::Names(names.into_iter().map(String::from).collect()));
            assert_eq!(queued(&inbox).names, expected, "{}", watched.display());
        }
    }

    #[tokio::test]
    async fn past_its_cap_the_inbox_drops_names_and_says_so_until_taken() {
        let project = tempfile::tempdir().unwrap();
        let inbox = Arc::new(Inbox::default());
        let sort = Arc::new(sorter(
            project.path().to_owned(),
            None,
            project_skips(),
            inbox.clone(),
        ));
        let waiting = tokio::spawn({
            let inbox = inbox.clone();
            async move { inbox.take().await }
        });
        tokio::task::yield_now().await;
        // The watch's own thread hands them on, as the system's does.
        let storm = sort.clone();
        std::thread::spawn(move || {
            storm(Event::Names(
                (0..INBOX_MAX + 500)
                    .map(|n| format!(r"src\file-{n}.rs"))
                    .collect(),
            ));
        })
        .join()
        .unwrap();
        let pending = waiting.await.unwrap();
        assert_eq!(pending.names.len(), INBOX_MAX);
        assert_eq!(
            pending.names[INBOX_MAX - 1],
            format!("src/file-{}.rs", INBOX_MAX - 1)
        );
        assert!(pending.overflowed);
        // Taken, the inbox starts over, and a name already waiting is queued once.
        sort(Event::Names(vec![
            "src/after.rs".into(),
            r"src\after.rs".into(),
        ]));
        sort(Event::Names(vec!["src/after.rs".into()]));
        let next = inbox.take().await;
        assert_eq!(next.names, ["src/after.rs"]);
        assert!(!next.overflowed);
    }

    #[tokio::test]
    async fn a_watched_folder_gone_or_a_watch_that_ended_is_told_as_lost() {
        let root = tempfile::tempdir().unwrap();
        let watched = root.path().join("project");
        fs::create_dir_all(&watched).unwrap();
        let inbox = Arc::new(Inbox::default());
        let sort = sorter(watched.clone(), None, project_skips(), inbox.clone());
        sort(Event::Names(vec![String::new()]));
        assert_eq!(inbox.take().await.names, [""]);
        fs::remove_dir(&watched).unwrap();
        sort(Event::Names(vec![String::new()]));
        let gone = inbox.take().await;
        assert_eq!(
            gone.lost.as_deref(),
            Some("the watched path no longer exists")
        );
        assert!(gone.names.is_empty());
        sort(Event::Lost("the system stopped".into()));
        assert_eq!(
            inbox.take().await.lost.as_deref(),
            Some("the system stopped")
        );
    }
}
