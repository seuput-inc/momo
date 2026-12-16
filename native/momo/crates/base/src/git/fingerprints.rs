//! One Changes-panel watch per requested folder. Readers of the same generation share a cell;
//! invalidation detaches it, so an older read can finish but cannot replace its successor.
//!
//! What a change invalidates: the repository's state (`HEAD`, the index, refs, logs, config, `info/`), every
//! `.gitignore` and every worktree path, at once. What never moves this checkout's status does not: the object store,
//! another linked worktree's folder (`worktrees/<other>/`), the fsmonitor daemon's cookies, and build output
//! (`target/`, `node_modules/`, `dist/`, …) once git said that folder is ignored and holds no tracked file. Such a
//! verdict lasts until a change to the repository's state or ignore rules, or 30 s.
//!
//! One read of a watched folder runs at a time (`Entry::read`): the changes that come while it runs make one read after
//! it, however many they were. A watch the system overflowed (a build writing thousands of files) reads git at once,
//! and again only once [`OVERFLOW_COOLDOWN`] passed, so a build that overflows it every few seconds is not a full status
//! every poll. The watch thread looks at the disk before it takes the lock readers wait on.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::OnceCell;
use tokio::time::{Instant, sleep_until};

use super::checkout;
use super::read::{self, Fingerprint};
use super::run::{Git, failure};
use crate::run::Opts;
use crate::server::{Fault, Reply};
use crate::sessions::source::{self, Raw};

const IDLE: Duration = Duration::from_secs(15);
const MAX_AGE: Duration = Duration::from_secs(30);
/// How long after an overflow dropped the sample another overflow waits before it drops it again.
const OVERFLOW_COOLDOWN: Duration = Duration::from_secs(15);
/// Folder names builds and package managers rewrite. A change under one is quiet only once git said the folder is
/// ignored and holds no tracked file (`quiet_folders`), so a project that tracks its `dist/` still sees every change.
const OUTPUT: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "out",
    "build",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".cache",
    ".gradle",
    "coverage",
    "__pycache__",
    ".pytest_cache",
    ".venv",
    "obj",
];
/// Folders asked about in one check (one `check-ignore`, one `ls-files`); the rest wait for the next read.
const CHECKED_AT_ONCE: usize = 64;
/// An `ls-files` answer past this counts as "holds tracked files".
const TRACKED_BYTES: usize = 64 * 1024;

type Sample = OnceCell<(Instant, Result<Fingerprint, Fault>)>;

/// What a watched folder is to the checkout.
#[derive(Clone, Copy)]
enum Place {
    /// The worktree; a main checkout's `.git` folder sits in it.
    Tree,
    /// A git directory outside the worktree: a linked worktree's own one, or the common one its siblings share.
    Git,
}

/// What one changed name means for the sample.
#[derive(Debug, PartialEq)]
enum Change {
    /// Never moves this checkout's status.
    Quiet,
    /// Under a folder of build output (`/` between its segments): quiet once git said so of the folder.
    Output(String),
    /// The build output folder itself: quiet while it is still a folder or gone, as a file or a link it may be listed.
    Folder(String),
    /// The repository's state or ignore rules: moves the sample, and no verdict on a folder holds any more.
    Rules,
    /// A worktree path: moves the sample.
    Tree,
}

fn is_sep(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// What a change a source of `place` named (relative to its folder) means.
fn change(place: Place, name: &str) -> Change {
    let segments: Vec<&str> = name.split(is_sep).filter(|s| !s.is_empty()).collect();
    if let Place::Git = place {
        return git_change(&segments);
    }
    if let Some((&".git", rest)) = segments.split_first() {
        return git_change(rest);
    }
    if let Some(at) = segments.iter().position(|segment| OUTPUT.contains(segment)) {
        let folder = segments[..=at].join("/");
        return if at + 1 == segments.len() {
            Change::Folder(folder)
        } else {
            Change::Output(folder)
        };
    }
    if segments.last() == Some(&".gitignore") {
        Change::Rules
    } else {
        Change::Tree
    }
}

/// A name in a git directory, relative to it. Objects never change what a status prints (refs and the index name them),
/// `worktrees/<name>/` is a linked worktree's own state (a linked worktree's is watched as a folder of its own), and the
/// fsmonitor daemon writes a cookie for every status that asks it.
fn git_change(segments: &[&str]) -> Change {
    match segments {
        ["objects", "info", ..] => Change::Rules,
        ["objects", _, ..] | ["worktrees", _, ..] => Change::Quiet,
        ["fsmonitor--daemon" | "fsmonitor--daemon.ipc", ..] => Change::Quiet,
        _ => Change::Rules,
    }
}

/// Whether `name` under `folder` is still a folder, or gone: anything else there may be listed by a status.
fn folder_or_gone(folder: &Path, name: &str) -> bool {
    match std::fs::symlink_metadata(folder.join(name)) {
        Ok(meta) => meta.is_dir(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

/// What git said of the build output folders changes named. Every verdict was made under the same repository state and
/// ignore rules (`epoch`); a check that began under older ones is dropped.
#[derive(Default)]
struct Folders {
    epoch: u64,
    /// When the oldest verdict was made.
    since: Option<Instant>,
    /// Ignored and holding no tracked file: changes under them never move the status.
    quiet: HashSet<String>,
    /// Anything else: their changes move the sample, and git is not asked again until the rules may have changed.
    moving: HashSet<String>,
    /// Named by a change, not asked about yet.
    pending: HashSet<String>,
}

impl Folders {
    /// No verdict holds. A quiet folder is asked about again at the next read, the others once a change names them.
    fn stale(&mut self) {
        self.epoch += 1;
        self.since = None;
        let quiet = std::mem::take(&mut self.quiet);
        self.pending.extend(quiet);
        self.moving.clear();
    }

    fn aged(&mut self) {
        if self.since.is_some_and(|at| at.elapsed() >= MAX_AGE) {
            self.stale();
        }
    }

    /// Whether a change under `folder` moves the sample.
    fn moves(&mut self, folder: String) -> bool {
        if self.quiet.contains(&folder) {
            return false;
        }
        if !self.moving.contains(&folder) {
            self.pending.insert(folder);
        }
        true
    }

    /// The folders to ask git about now, under this epoch.
    fn asked(&mut self) -> Option<(u64, Vec<String>)> {
        self.aged();
        let asked: Vec<String> = self.pending.iter().take(CHECKED_AT_ONCE).cloned().collect();
        (!asked.is_empty()).then_some((self.epoch, asked))
    }

    /// Takes git's answer for `asked`, unless the rules may have changed since it was asked.
    fn settle(&mut self, epoch: u64, asked: Vec<String>, quiet: &HashSet<String>) {
        if epoch != self.epoch {
            return;
        }
        self.since.get_or_insert_with(Instant::now);
        for folder in asked {
            if !self.pending.remove(&folder) {
                continue;
            }
            if quiet.contains(&folder) {
                self.quiet.insert(folder);
            } else {
                self.moving.insert(folder);
            }
        }
    }
}

#[derive(Default)]
struct Watch {
    sources: Vec<source::Source>,
    sample: Option<Arc<Sample>>,
    folders: Folders,
    /// When an overflow last dropped the sample.
    overflowed: Option<Instant>,
    /// An overflow came in the cooldown of the last one: the sample is dropped once the cooldown passed, unless a read
    /// that started after it came first.
    overflow_waits: bool,
}

impl Watch {
    /// Takes the names a source of `place` reported; drops the sample when one may move the status.
    fn note(&mut self, place: Place, names: &[String], still: impl Fn(&str) -> bool) {
        self.folders.aged();
        let mut moved = false;
        for name in names {
            moved |= match change(place, name) {
                Change::Quiet => false,
                Change::Output(folder) => self.folders.moves(folder),
                Change::Folder(folder) if still(name) => self.folders.moves(folder),
                Change::Folder(_) | Change::Rules => {
                    self.folders.stale();
                    true
                }
                Change::Tree => true,
            };
        }
        if moved {
            self.sample = None;
        }
    }

    /// Nothing kept holds: the next read runs git and asks about the quiet folders again.
    fn forget(&mut self) {
        self.sample = None;
        self.overflow_waits = false;
        self.folders.stale();
    }

    /// The system dropped changes: the first overflow in [`OVERFLOW_COOLDOWN`] forgets at once, a later one once the
    /// cooldown passed (`settle_overflow`).
    fn overflow(&mut self) {
        if self
            .overflowed
            .is_some_and(|at| at.elapsed() < OVERFLOW_COOLDOWN)
        {
            self.overflow_waits = true;
        } else {
            self.overflowed = Some(Instant::now());
            self.forget();
        }
    }

    /// An overflow that waited for the cooldown forgets once it passed.
    fn settle_overflow(&mut self) {
        if self.overflow_waits
            && self
                .overflowed
                .is_none_or(|at| at.elapsed() >= OVERFLOW_COOLDOWN)
        {
            self.overflowed = Some(Instant::now());
            self.forget();
        }
    }
}

struct Entry {
    root: OnceCell<Option<String>>,
    watch: Mutex<Option<Watch>>,
    /// Held by the one read of the folder that runs git (`read`).
    turn: tokio::sync::Mutex<()>,
    /// Every name the sources reported, for the tests to wait on.
    #[cfg(test)]
    seen: tokio::sync::watch::Sender<Vec<String>>,
}

impl Entry {
    fn new() -> Self {
        Self {
            root: OnceCell::new(),
            watch: Mutex::new(Some(Watch::default())),
            turn: tokio::sync::Mutex::new(()),
            #[cfg(test)]
            seen: tokio::sync::watch::Sender::new(Vec::new()),
        }
    }

    fn event(&self, place: Place, folder: &Path, event: Raw, runtime: &Handle) {
        match event {
            Raw::Ended(_) => self.close(runtime),
            Raw::Anything => {
                if let Some(watch) = self.watch.lock().unwrap().as_mut() {
                    watch.overflow();
                }
            }
            Raw::Names(names) => self.names(place, &names, |name| folder_or_gone(folder, name)),
        }
    }

    /// Takes the names a source of `place` reported. Whether a build output folder that changed is still a folder is
    /// read (`still`) before the watch is locked: a slow disk never holds a reader behind the watch thread.
    fn names(&self, place: Place, names: &[String], still: impl Fn(&str) -> bool) {
        let folders: HashSet<&str> = names
            .iter()
            .filter(|name| matches!(change(place, name), Change::Folder(_)) && still(name))
            .map(String::as_str)
            .collect();
        if let Some(watch) = self.watch.lock().unwrap().as_mut() {
            watch.note(place, names, |name| folders.contains(name));
        }
        #[cfg(test)]
        self.seen
            .send_modify(|seen| seen.extend(names.iter().cloned()));
    }

    fn forget(&self) {
        if let Some(watch) = self.watch.lock().unwrap().as_mut() {
            watch.forget();
        }
    }

    fn close(&self, runtime: &Handle) {
        let watch = self.watch.lock().unwrap().take();
        if let Some(watch) = watch
            && !watch.sources.is_empty()
        {
            // The Windows source joins its thread on drop. Never drop it from its own error callback.
            runtime.spawn_blocking(move || drop(watch));
        }
    }

    async fn open(self: &Arc<Self>, git: &Git, cwd: &str) -> Option<String> {
        let mut dirs = checkout::dirs(git, cwd).await.ok()??;
        let entry = Arc::clone(self);
        read::blocking(move || {
            if entry.watch.lock().unwrap().is_none() {
                return None;
            }
            let mut sources = Vec::new();
            for (index, dir) in dirs.iter().enumerate() {
                let dir = Path::new(dir);
                if dirs[..index].iter().any(|prior| dir.starts_with(prior)) {
                    continue;
                }
                let place = if index == 0 { Place::Tree } else { Place::Git };
                let folder = PathBuf::from(dir);
                let entry = Arc::downgrade(&entry);
                let runtime = Handle::current();
                let source = source::start(dir, move |event| {
                    if let Some(entry) = entry.upgrade() {
                        entry.event(place, &folder, event, &runtime);
                    }
                })
                .ok()?;
                sources.push(source);
            }
            entry.replace_sources(sources)?;
            Some(dirs.swap_remove(0))
        })
        .await
        .ok()?
    }

    fn replace_sources(&self, sources: Vec<source::Source>) -> Option<()> {
        // A cancelled OnceCell initializer can still finish on the blocking pool beside its retry.
        // Dropping its sources may join a callback that needs this same lock.
        let previous = {
            let mut watch = self.watch.lock().unwrap();
            std::mem::replace(&mut watch.as_mut()?.sources, sources)
        };
        drop(previous);
        Some(())
    }

    fn sample(&self) -> Option<Arc<Sample>> {
        let mut watch = self.watch.lock().unwrap();
        let watch = watch.as_mut()?;
        watch.settle_overflow();
        if let Some(sample) = &watch.sample
            && sample
                .get()
                .is_none_or(|(at, value)| value.is_ok() && at.elapsed() < MAX_AGE)
        {
            return Some(Arc::clone(sample));
        }
        // A read that starts from now sees whatever an overflow dropped. What it dropped may have changed the ignore
        // rules or the repository's state (a `.gitignore`, a checkout), so no verdict on a build output folder holds:
        // the read asks git about them again, and until then a change under one moves the sample.
        if std::mem::take(&mut watch.overflow_waits) {
            watch.folders.stale();
        }
        Some(Arc::clone(watch.sample.insert(Arc::new(Sample::new()))))
    }

    /// Whether `sample` is still the folder's newest generation.
    fn current(&self, sample: &Arc<Sample>) -> bool {
        self.watch
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|watch| watch.sample.as_ref())
            .is_some_and(|current| Arc::ptr_eq(current, sample))
    }

    /// The newest generation's fingerprint, `load` running git for it: one load of the folder at a time. A generation
    /// that a change replaced while it waited for its turn is never loaded; its readers take the newest one's, so the
    /// changes that came during a load make one load after it. None once the watch closed.
    async fn read<F>(&self, load: impl Fn() -> F) -> Option<Result<Reply, Fault>>
    where
        F: Future<Output = Result<Fingerprint, Fault>>,
    {
        loop {
            let sample = self.sample()?;
            if sample.get().is_some() {
                return Some(sampled(&sample, load()).await);
            }
            let _turn = self.turn.lock().await;
            if sample.get().is_none() && !self.current(&sample) {
                continue;
            }
            return Some(sampled(&sample, load()).await);
        }
    }

    /// Asks git about the build output folders changes named since, beside a read of the status that runs anyway.
    async fn check(&self, git: &Git, root: &str) {
        let asked = match self.watch.lock().unwrap().as_mut() {
            Some(watch) => watch.folders.asked(),
            None => None,
        };
        let Some((epoch, asked)) = asked else {
            return;
        };
        // A folder git could not judge moves the sample until the rules change or 30 s pass.
        let quiet = quiet_folders(git, root, &asked).await.unwrap_or_default();
        if let Some(watch) = self.watch.lock().unwrap().as_mut() {
            watch.folders.settle(epoch, asked, &quiet);
        }
    }
}

/// Which of `folders` (relative to `root`, `/` between segments) git ignores whole while no tracked file lies in them:
/// nothing that changes there shows in the status, as git never looks into an ignored folder.
async fn quiet_folders(
    git: &Git,
    root: &str,
    folders: &[String],
) -> Result<HashSet<String>, Fault> {
    let mut input = Vec::new();
    for folder in folders {
        input.extend_from_slice(folder.as_bytes());
        input.push(0);
    }
    let args = ["check-ignore", "-z", "--stdin"];
    let opts = Opts {
        input: Some(&input),
        ..Opts::default()
    };
    let ignored = git.run(root, &args, opts).await?;
    // 0: some are ignored; 1: none is.
    if !matches!(ignored.code, 0 | 1) {
        return Err(failure(&args, &ignored));
    }
    let ignored = ignored.text();
    let ignored: Vec<&str> = ignored
        .split('\0')
        .filter(|path| folders.iter().any(|folder| folder == path))
        .collect();
    if ignored.is_empty() {
        return Ok(HashSet::new());
    }
    let specs: Vec<String> = ignored
        .iter()
        .map(|folder| format!(":(literal){folder}"))
        .collect();
    let mut args = vec!["ls-files", "-z", "--cached", "--"];
    args.extend(specs.iter().map(String::as_str));
    let tracked = git.capped(root, &args, TRACKED_BYTES).await?;
    if tracked.code != 0 {
        return Err(failure(&args, &tracked));
    }
    if tracked.truncated {
        return Ok(HashSet::new());
    }
    let tracked = tracked.text();
    let holds = |folder: &str| {
        tracked.split('\0').any(|path| {
            path.strip_prefix(folder)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    };
    Ok(ignored
        .into_iter()
        .filter(|folder| !holds(folder))
        .map(String::from)
        .collect())
}

type Entries = HashMap<Arc<str>, (Instant, Arc<Entry>)>;
static ENTRIES: LazyLock<Mutex<Entries>> = LazyLock::new(Mutex::default);

fn entry(cwd: &str) -> Arc<Entry> {
    let mut entries = ENTRIES.lock().unwrap();
    let now = Instant::now();
    let mut deadline = now + IDLE;
    if let Some((expires, entry)) = entries.get_mut(cwd) {
        if *expires > now {
            *expires = deadline;
            return Arc::clone(entry);
        }
        entry.close(&Handle::current());
    }
    let key: Arc<str> = Arc::from(cwd);
    let entry = Arc::new(Entry::new());
    entries.insert(Arc::clone(&key), (deadline, Arc::clone(&entry)));
    let opened = Arc::clone(&entry);
    tokio::spawn(async move {
        loop {
            sleep_until(deadline).await;
            let mut entries = ENTRIES.lock().unwrap();
            let Some((expires, current)) = entries.get(&key) else {
                return;
            };
            if !Arc::ptr_eq(current, &opened) {
                return;
            }
            if *expires <= Instant::now() {
                entries.remove(&key);
                opened.close(&Handle::current());
                return;
            }
            deadline = *expires;
        }
    });
    entry
}

/// Drops what is kept for every watched folder at or below `path` and every checkout that holds `path`: the next read
/// runs git. A change made through the app (stage, commit, checkout, stash, …) calls it once done, so no read after it
/// answers from before it while its file events are still on their way.
pub fn forget(path: &str) {
    let path = Path::new(path);
    let touched = |folder: &str| {
        let folder = Path::new(folder);
        folder.starts_with(path) || path.starts_with(folder)
    };
    let entries: Vec<Arc<Entry>> = ENTRIES
        .lock()
        .unwrap()
        .iter()
        .filter(|(key, (_, entry))| {
            Path::new(&***key).starts_with(path)
                || entry
                    .root
                    .get()
                    .and_then(Option::as_deref)
                    .is_some_and(touched)
        })
        .map(|(_, (_, entry))| Arc::clone(entry))
        .collect();
    for entry in entries {
        entry.forget();
    }
}

async fn sampled(
    cell: &Sample,
    load: impl Future<Output = Result<Fingerprint, Fault>>,
) -> Result<Reply, Fault> {
    let (_, value) = cell
        .get_or_init(|| async {
            let value = load.await;
            (Instant::now(), value)
        })
        .await;
    Reply::json(value.as_ref().map_err(Clone::clone)?)
}

/// The fingerprint of `cwd`, from the watch of `key` while nothing that moves it changed. `force` reads git now and
/// keeps that answer for the readers after it.
pub(super) async fn read(
    git: &Git,
    cwd: &str,
    key: &str,
    known: Option<&str>,
    force: bool,
) -> Result<Reply, Fault> {
    if cfg!(any(windows, target_os = "macos")) {
        let held = entry(key);
        let entry = &*held;
        if let Some(root) = held.root.get_or_init(|| held.open(git, key)).await {
            if force {
                entry.forget();
            }
            let root = root.as_str();
            let load = move || async move {
                let (value, ()) = tokio::join!(
                    read::fingerprint(git, cwd, known.or(Some(root))),
                    entry.check(git, root),
                );
                value
            };
            if let Some(reply) = entry.read(load).await {
                return reply;
            }
        }
    }
    Reply::json(&read::fingerprint(git, cwd, known).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{repo_at, sh};

    fn answer(n: &str) -> Fingerprint {
        Fingerprint {
            fingerprint: n.into(),
        }
    }

    fn names(names: &[&str]) -> Vec<String> {
        let native = |name: &str| {
            if cfg!(windows) {
                name.replace('/', "\\")
            } else {
                name.to_owned()
            }
        };
        names.iter().map(|name| native(name)).collect()
    }

    fn anything(entry: &Entry) {
        entry.event(
            Place::Tree,
            Path::new(""),
            Raw::Anything,
            &Handle::current(),
        );
    }

    #[tokio::test(start_paused = true)]
    async fn shares_a_read_but_an_event_starts_a_new_generation_before_the_old_one_finishes() {
        let entry = Entry::new();
        let first = entry.sample().unwrap();
        let (release, gate) = tokio::sync::oneshot::channel();
        let reading = sampled(&first, async {
            gate.await.unwrap();
            Ok(answer("first"))
        });
        tokio::pin!(reading);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(reading.as_mut().poll(&mut cx).is_pending());
        let second = entry.sample().unwrap();
        let joining = sampled(&second, async { panic!("read twice") });
        tokio::pin!(joining);
        assert!(joining.as_mut().poll(&mut cx).is_pending());
        anything(&entry);
        let later = entry.sample().unwrap();
        let fresh = sampled(&later, async { Ok(answer("new")) }).await.unwrap();
        release.send(()).unwrap();
        let expected = r#"{"fingerprint":"first"}"#;
        assert_eq!(reading.await.unwrap().result.get(), expected);
        assert_eq!(joining.await.unwrap().result.get(), expected);
        tokio::time::advance(Duration::from_millis(29_999)).await;
        let kept = entry.sample().unwrap();
        let result = sampled(&kept, async { panic!("lost fresh answer") })
            .await
            .unwrap();
        assert_eq!(result.result.get(), fresh.result.get());
    }

    #[tokio::test(start_paused = true)]
    async fn expires_at_thirty_seconds_retries_a_failed_read_and_distrusts_a_broken_watch() {
        let entry = Entry::new();
        let first = entry.sample().unwrap();
        sampled(&first, async { Ok(answer("initial")) })
            .await
            .unwrap();
        tokio::time::advance(Duration::from_secs(30)).await;
        let stale = entry.sample().unwrap();
        let failure = sampled(&stale, async { Err(Fault::new("git_exit", "failed")) }).await;
        assert!(matches!(failure, Err(fault) if fault.code == "git_exit"));
        let retry = entry.sample().unwrap();
        let recovered = sampled(&retry, async { Ok(answer("recovered")) })
            .await
            .unwrap();
        assert_eq!(recovered.result.get(), r#"{"fingerprint":"recovered"}"#);
        entry.event(
            Place::Tree,
            Path::new(""),
            Raw::Ended("watch failed".into()),
            &Handle::current(),
        );
        assert!(entry.sample().is_none());
    }

    #[test]
    fn a_retried_open_drops_the_previous_source_with_the_watch_unlocked() {
        // The watcher owns this callback until its thread stops. Probe the lock without hanging on a regression.
        struct Callback(std::sync::Weak<Entry>, std::sync::mpsc::Sender<bool>);
        impl Drop for Callback {
            fn drop(&mut self) {
                let unlocked = self
                    .0
                    .upgrade()
                    .is_some_and(|entry| entry.watch.try_lock().is_ok());
                let _ = self.1.send(unlocked);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let entry = Arc::new(Entry::new());
        let (tx, rx) = std::sync::mpsc::channel();
        let callback = Callback(Arc::downgrade(&entry), tx);
        let old = source::start(dir.path(), move |_| {
            let _ = &callback;
        })
        .unwrap();
        entry.replace_sources(vec![old]).unwrap();
        let retry = source::start(dir.path(), |_| {}).unwrap();
        entry.replace_sources(vec![retry]).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        assert_eq!(
            entry.watch.lock().unwrap().as_ref().unwrap().sources.len(),
            1
        );
    }

    /// The watch thread looks at the disk (is a build output folder still a folder?) before it takes the lock every
    /// reader waits on, and only for the folders themselves.
    #[test]
    fn looks_at_the_disk_with_the_watch_unlocked() {
        let entry = Entry::new();
        let looked = std::cell::RefCell::new(Vec::new());
        let changed = names(&["target", "src/main.rs", "node_modules/x/index.js"]);
        entry.names(Place::Tree, &changed, |name| {
            assert!(
                entry.watch.try_lock().is_ok(),
                "{name} was looked at with the watch locked"
            );
            looked.borrow_mut().push(name.replace('\\', "/"));
            true
        });
        assert_eq!(*looked.borrow(), ["target"]);
        let watch = entry.watch.lock().unwrap();
        assert!(watch.as_ref().unwrap().folders.pending.contains("target"));
    }

    /// One load of a folder at a time: a reader after a change waits for the load under way, and however many changes
    /// came meanwhile, one load follows it, which every reader after them shares.
    #[tokio::test]
    async fn changes_during_a_load_make_one_load_after_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let entry = Entry::new();
        let (loads, running, most) = (
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        );
        let gate = tokio::sync::Semaphore::new(0);
        let (loads, running, most, gate) = (&loads, &running, &most, &gate);
        let load = move || async move {
            let n = loads.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            if n == 1 {
                gate.acquire().await.unwrap().forget();
            }
            running.fetch_sub(1, Ordering::SeqCst);
            Ok(answer(&n.to_string()))
        };
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut first = Box::pin(entry.read(load));
        assert!(first.as_mut().poll(&mut cx).is_pending());
        let mut later = Vec::new();
        for _ in 0..3 {
            entry.names(Place::Tree, &names(&["src/main.rs"]), |_| true);
            let mut reader = Box::pin(entry.read(load));
            assert!(reader.as_mut().poll(&mut cx).is_pending());
            later.push(reader);
        }
        assert_eq!(
            loads.load(Ordering::SeqCst),
            1,
            "a load started beside the one under way"
        );
        gate.add_permits(1);
        let fingerprint =
            |reply: Option<Result<Reply, Fault>>| reply.unwrap().unwrap().result.get().to_owned();
        assert_eq!(fingerprint(first.await), r#"{"fingerprint":"1"}"#);
        for reply in crate::run::join_all(later).await {
            assert_eq!(fingerprint(reply), r#"{"fingerprint":"2"}"#);
        }
        assert_eq!(loads.load(Ordering::SeqCst), 2);
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    /// A build overflows the watch again and again: the first overflow reads git at once, the ones in its cooldown make
    /// one read once it passed, and a change made through the app still reads at once.
    #[tokio::test(start_paused = true)]
    async fn overflows_in_a_cooldown_make_one_read_once_it_passed() {
        let entry = Entry::new();
        let loaded = async |n: &str| {
            let sample = entry.sample().unwrap();
            sampled(&sample, async { Ok(answer(n)) }).await.unwrap();
            sample
        };
        let first = loaded("first").await;
        anything(&entry);
        let second = loaded("second").await;
        assert!(
            !Arc::ptr_eq(&second, &first),
            "the first overflow kept the sample"
        );
        for _ in 0..4 {
            tokio::time::advance(Duration::from_secs(3)).await;
            anything(&entry);
            let kept = entry.sample().unwrap();
            assert!(
                Arc::ptr_eq(&kept, &second),
                "an overflow in the cooldown read git"
            );
        }
        tokio::time::advance(Duration::from_secs(3)).await;
        let third = loaded("third").await;
        assert!(
            !Arc::ptr_eq(&third, &second),
            "the overflows in the cooldown were never read"
        );
        assert!(Arc::ptr_eq(&entry.sample().unwrap(), &third));
        anything(&entry);
        assert!(Arc::ptr_eq(&entry.sample().unwrap(), &third));
        entry.forget();
        let fourth = loaded("fourth").await;
        assert!(
            !Arc::ptr_eq(&fourth, &third),
            "a change made here waited for the cooldown"
        );
        // That read came after the overflow: it is not read again once the cooldown passed.
        tokio::time::advance(OVERFLOW_COOLDOWN).await;
        assert!(Arc::ptr_eq(&entry.sample().unwrap(), &fourth));
    }

    /// An overflow in the cooldown may have dropped a change to the ignore rules: a read a change of the worktree starts
    /// before the cooldown passed takes the overflow up, and with it every verdict that a build output folder is quiet.
    #[tokio::test(start_paused = true)]
    async fn a_read_that_takes_up_an_overflow_trusts_no_quiet_folder() {
        let entry = Entry::new();
        let loaded = async |n: &str| {
            let sample = entry.sample().unwrap();
            sampled(&sample, async { Ok(answer(n)) }).await.unwrap();
            sample
        };
        loaded("first").await;
        anything(&entry);
        let second = loaded("second").await;
        {
            let mut watch = entry.watch.lock().unwrap();
            let folders = &mut watch.as_mut().unwrap().folders;
            folders.pending.insert("target".into());
            let (epoch, asked) = folders.asked().unwrap();
            folders.settle(epoch, asked, &HashSet::from(["target".to_owned()]));
            assert!(folders.quiet.contains("target"));
        }
        tokio::time::advance(Duration::from_secs(3)).await;
        anything(&entry);
        entry.names(Place::Tree, &names(&["src/main.rs"]), |_| true);
        let third = loaded("third").await;
        assert!(!Arc::ptr_eq(&third, &second));
        {
            let watch = entry.watch.lock().unwrap();
            let folders = &watch.as_ref().unwrap().folders;
            assert!(
                !folders.quiet.contains("target") && folders.pending.contains("target"),
                "a verdict the overflow may have outdated held"
            );
        }
        entry.names(Place::Tree, &names(&["target/debug/app"]), |_| true);
        assert!(
            !Arc::ptr_eq(&entry.sample().unwrap(), &third),
            "a change under a folder the dropped rules may track stayed quiet"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn closes_an_idle_entry_even_without_another_request() {
        let key = "fingerprint-idle-fixture";
        let first = entry(key);
        tokio::time::advance(Duration::from_secs(14)).await;
        assert!(Arc::ptr_eq(&entry(key), &first));
        tokio::time::advance(Duration::from_secs(14)).await;
        assert!(first.sample().is_some());
        tokio::time::advance(Duration::from_millis(1_001)).await;
        tokio::task::yield_now().await;
        assert!(first.sample().is_none());
        assert!(!ENTRIES.lock().unwrap().contains_key(key));
    }

    #[test]
    fn the_repository_state_and_the_worktree_move_the_status_but_build_output_and_objects_never() {
        let output = |folder: &str| Change::Output(folder.into());
        let folder = |folder: &str| Change::Folder(folder.into());
        let tree = [
            (".git/HEAD", Change::Rules),
            (".git/index", Change::Rules),
            (".git/index.lock", Change::Rules),
            (".git/refs/heads/main", Change::Rules),
            (".git/refs/heads/dist", Change::Rules),
            (".git/refs/heads/feature/target", Change::Rules),
            (".git/refs/remotes/origin/main", Change::Rules),
            (".git/refs/stash", Change::Rules),
            (".git/logs/refs/stash", Change::Rules),
            (".git/packed-refs", Change::Rules),
            (".git/info/exclude", Change::Rules),
            (".git/config", Change::Rules),
            (".git/MERGE_HEAD", Change::Rules),
            (".git/modules/sub/index", Change::Rules),
            (".git/modules/sub/objects/ab/cdef", Change::Rules),
            (".git", Change::Rules),
            (".git/objects", Change::Rules),
            (".git/objects/info/alternates", Change::Rules),
            (".git/objects/ab/cdef", Change::Quiet),
            (".git/objects/pack/pack-1.pack", Change::Quiet),
            (".git/worktrees/sibling/index", Change::Quiet),
            (".git/fsmonitor--daemon/cookies/1-2", Change::Quiet),
            (".git/fsmonitor--daemon.ipc", Change::Quiet),
            ("", Change::Tree),
            ("README.md", Change::Tree),
            ("src/main.rs", Change::Tree),
            ("src/out.rs", Change::Tree),
            ("targets/x", Change::Tree),
            (".gitignore", Change::Rules),
            ("packages/app/.gitignore", Change::Rules),
            ("target/debug/app", output("target")),
            ("node_modules/react/index.js", output("node_modules")),
            ("node_modules/pkg/.gitignore", output("node_modules")),
            ("node_modules/pkg/.git/index", output("node_modules")),
            (
                "native/momo/target/debug/build/x/out/y.o",
                output("native/momo/target"),
            ),
            ("packages/app/dist/index.js", output("packages/app/dist")),
            (".next/cache/x", output(".next")),
            ("out/main/index.js", output("out")),
            ("dist", folder("dist")),
            (
                "packages/app/node_modules",
                folder("packages/app/node_modules"),
            ),
        ];
        for (name, expected) in tree {
            assert_eq!(change(Place::Tree, &names(&[name])[0]), expected, "{name}");
        }
        let git = [
            ("HEAD", Change::Rules),
            ("index", Change::Rules),
            ("refs/heads/main", Change::Rules),
            ("logs/HEAD", Change::Rules),
            ("commondir", Change::Rules),
            ("objects/12/3456", Change::Quiet),
            ("worktrees/sibling/index", Change::Quiet),
            ("worktrees/sibling/HEAD", Change::Quiet),
            ("fsmonitor--daemon/cookies/9", Change::Quiet),
            ("target/x", Change::Rules),
        ];
        for (name, expected) in git {
            assert_eq!(change(Place::Git, &names(&[name])[0]), expected, "{name}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn build_output_is_quiet_only_while_git_says_it_is_ignored_and_untracked() {
        let mut watch = Watch::default();
        let kept = |watch: &mut Watch| watch.sample.is_some();
        let fresh = |watch: &mut Watch| {
            watch.sample = Some(Arc::new(Sample::new()));
        };
        let folder = |_: &str| true;
        fresh(&mut watch);
        // Not judged yet: the change moves the sample and the folder waits for git.
        watch.note(Place::Tree, &names(&["target/probe"]), folder);
        assert!(!kept(&mut watch));
        let (epoch, asked) = watch.folders.asked().unwrap();
        assert_eq!(asked, ["target"]);
        // Windows can report the file again and its parent in later batches while git is still deciding.
        for late in ["target/probe", "target"] {
            fresh(&mut watch);
            watch.note(Place::Tree, &names(&[late]), folder);
            assert!(!kept(&mut watch), "{late} kept a sample before the verdict");
        }
        let quiet = HashSet::from(["target".to_owned()]);
        watch.folders.settle(epoch, asked, &quiet);
        assert!(watch.folders.asked().is_none());
        fresh(&mut watch);
        watch.note(
            Place::Tree,
            &names(&["target/debug/a", "target/debug/b", "target"]),
            folder,
        );
        assert!(kept(&mut watch), "build output moved the sample");
        // Not quiet: every change moves the sample, and git is not asked again.
        watch.note(Place::Tree, &names(&["dist/app.js"]), folder);
        assert!(!kept(&mut watch));
        let (epoch, asked) = watch.folders.asked().unwrap();
        watch.folders.settle(epoch, asked, &HashSet::new());
        fresh(&mut watch);
        watch.note(Place::Tree, &names(&["dist/app.js"]), folder);
        assert!(!kept(&mut watch));
        assert!(watch.folders.asked().is_none());
        // The repository's state and every source file move the sample at once, mixed with quiet output or not.
        for change in [
            ".git/index",
            ".git/HEAD",
            ".git/refs/heads/main",
            "src/main.rs",
        ] {
            fresh(&mut watch);
            watch.note(Place::Tree, &names(&["target/x", change]), folder);
            assert!(!kept(&mut watch), "{change}");
        }
        fresh(&mut watch);
        watch.note(Place::Git, &names(&["index"]), folder);
        assert!(!kept(&mut watch));
        // The index or the rules changed: the quiet folder is asked again, and an answer from before is dropped.
        let (old, asked) = watch.folders.asked().unwrap();
        assert_eq!(asked, ["target"]);
        watch.note(Place::Tree, &names(&[".gitignore"]), folder);
        watch.folders.settle(old, asked, &quiet);
        fresh(&mut watch);
        watch.note(Place::Tree, &names(&["target/y"]), folder);
        assert!(!kept(&mut watch), "a verdict from before the rules changed");
        let (epoch, asked) = watch.folders.asked().unwrap();
        watch.folders.settle(epoch, asked, &quiet);
        // The folder replaced by a file or a link may be listed.
        fresh(&mut watch);
        watch.note(Place::Tree, &names(&["target"]), |_| false);
        assert!(!kept(&mut watch));
        let (epoch, asked) = watch.folders.asked().unwrap();
        watch.folders.settle(epoch, asked, &quiet);
        // A verdict lasts 30 s.
        tokio::time::advance(MAX_AGE).await;
        fresh(&mut watch);
        watch.note(Place::Tree, &names(&["target/z"]), folder);
        assert!(!kept(&mut watch));
        // Dropped changes and a forced read trust nothing.
        let (epoch, asked) = watch.folders.asked().unwrap();
        watch.folders.settle(epoch, asked, &quiet);
        watch.forget();
        assert!(watch.folders.quiet.is_empty());
        assert_eq!(watch.folders.asked().unwrap().1, ["target"]);
    }

    /// A runner no host config or global ignore file shapes, whose gits log their starts to `dir/trace.json` (git's
    /// trace2), so a test counts the processes it ran.
    fn isolated(dir: &Path) -> (Git, PathBuf) {
        let slashed = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let (config, excludes) = (dir.join("gitconfig"), dir.join("no-excludes"));
        std::fs::write(&excludes, "").unwrap();
        let text = format!("[core]\n\texcludesFile = {}\n", slashed(&excludes));
        std::fs::write(&config, text).unwrap();
        let trace = dir.join("trace.json");
        let mut runner = crate::git::run::test_support::runner();
        for (name, value) in [
            ("GIT_CONFIG_GLOBAL", slashed(&config)),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_TRACE2_EVENT", trace.to_string_lossy().into_owned()),
        ] {
            runner.env.insert(name.into(), value);
        }
        (Git::new(runner, crate::server::Scope::detached()), trace)
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn statuses(trace: &Path) -> usize {
        std::fs::read_to_string(trace)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(r#""event":"start""#) && line.contains(r#""status""#))
            .count()
    }

    fn real(path: &Path) -> String {
        read::native(&crate::fs::disk::spelled(
            &crate::fs::disk::realpath(&path.to_string_lossy()).unwrap(),
        ))
    }

    #[tokio::test]
    async fn judges_build_output_by_its_ignore_rule_and_its_tracked_files() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        repo_at(&repo);
        std::fs::write(
            repo.join(".gitignore"),
            "target/\nnode_modules\ndist/\nbuild/*\n",
        )
        .unwrap();
        for file in [
            "target/debug/app",
            "node_modules/x/index.js",
            "dist/kept.js",
            "build/a/b",
            "out/c",
            "sub/target/d",
        ] {
            let file = repo.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        sh(&repo, &["add", "-f", ".gitignore", "dist/kept.js"]);
        let (git, _) = isolated(dir.path());
        let asked: Vec<String> = [
            "target",
            "node_modules",
            "dist",
            "build",
            "out",
            "sub/target",
            "gone/target",
        ]
        .map(String::from)
        .to_vec();
        let quiet = quiet_folders(&git, &real(&repo), &asked).await.unwrap();
        let expected = HashSet::from(["target", "node_modules", "sub/target"].map(String::from));
        assert_eq!(quiet, expected);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn reads_git_once_until_a_change_the_app_made_or_a_forced_read() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        repo_at(&repo);
        let (git, trace) = isolated(dir.path());
        let root = real(&repo);
        // A watch that never reports: only the app's own calls can move the sample.
        let key = format!("{root}-unwatched");
        let entry = entry(&key);
        entry.root.set(Some(root.clone())).unwrap();
        let fingerprint = async |force: bool| {
            let reply = read(&git, &root, &key, None, force).await.unwrap();
            reply.result.get().to_owned()
        };
        let first = fingerprint(false).await;
        assert_eq!(statuses(&trace), 1);
        for _ in 0..5 {
            assert_eq!(fingerprint(false).await, first);
        }
        assert_eq!(statuses(&trace), 1, "a kept sample ran git again");
        std::fs::write(repo.join("README.md"), "changed\n").unwrap();
        sh(&repo, &["add", "README.md"]);
        assert_eq!(fingerprint(false).await, first);
        forget(&root);
        let staged = fingerprint(false).await;
        assert_ne!(staged, first);
        assert_eq!(statuses(&trace), 2);
        assert_eq!(fingerprint(true).await, staged);
        assert_eq!(statuses(&trace), 3);
        assert_eq!(fingerprint(false).await, staged);
        assert_eq!(statuses(&trace), 3);
        // A change made in a folder of the checkout forgets the checkout.
        forget(&Path::new(&root).join("sub").to_string_lossy());
        let (a, b, c) = tokio::join!(fingerprint(false), fingerprint(false), fingerprint(false));
        assert_eq!((a.as_str(), b.as_str()), (c.as_str(), c.as_str()));
        assert_eq!(
            statuses(&trace),
            4,
            "concurrent readers did not share one git"
        );
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn build_output_leaves_the_sample_while_the_index_and_sources_move_it_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        repo_at(&repo);
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(repo.join("target/debug")).unwrap();
        sh(&repo, &["add", ".gitignore"]);
        sh(&repo, &["commit", "-qm", "ignore"]);
        let (git, trace) = isolated(dir.path());
        let key = repo.to_string_lossy().into_owned();
        let fingerprint = async || {
            let reply = read(&git, &key, &key, None, false).await.unwrap();
            reply.result.get().to_owned()
        };
        let first = fingerprint().await;
        let entry = entry(&key);
        let mut seen = entry.seen.subscribe();
        // Whether the watch reported `name` (`/` between segments) within `limit`: a guard against a hang, never a pace.
        let mut wait = async |name: &str, limit: u64| {
            let reported = |seen: &Vec<String>| seen.iter().any(|it| it.replace('\\', "/") == name);
            let seen = seen.wait_for(reported);
            tokio::time::timeout(Duration::from_secs(limit), seen)
                .await
                .is_ok_and(|seen| seen.is_ok())
        };
        let kept = || {
            let watch = entry.watch.lock().unwrap();
            watch.as_ref().unwrap().sample.is_some()
        };
        // A stream can miss changes as it starts. Seeing the probe means at least one batch reached the watch.
        let mut started = false;
        for probe in 0..20 {
            let name = format!("target/probe-{probe}");
            std::fs::write(repo.join(&name), "x").unwrap();
            if wait(&name, 3).await {
                started = true;
                break;
            }
        }
        assert!(started, "the watch never reported");
        assert!(!kept());
        // This read waits for git's verdict, but ReadDirectoryChangesW can deliver another batch for the
        // probe before then and invalidate the read. Take the baseline only once all such events are quiet.
        assert_eq!(fingerprint().await, first);
        {
            let watch = entry.watch.lock().unwrap();
            assert!(
                watch.as_ref().unwrap().folders.quiet.contains("target"),
                "git did not mark target as quiet"
            );
        }
        let before = fingerprint().await;
        assert_eq!(before, first);
        assert!(kept(), "missing sample before the build");
        let reads = statuses(&trace);
        for (at, name) in ["target/debug/a", "target/debug/b", "target/c"]
            .iter()
            .enumerate()
        {
            std::fs::write(repo.join(name), at.to_string()).unwrap();
            assert!(wait(name, 30).await, "the watch never reported {name}");
            assert!(kept(), "{name} moved the sample");
        }
        assert_eq!(fingerprint().await, before);
        assert_eq!(statuses(&trace), reads, "build output ran git");
        std::fs::write(repo.join("README.md"), "edited\n").unwrap();
        assert!(wait("README.md", 30).await);
        assert!(!kept(), "a source edit kept the sample");
        // Drain the edit through a later, quiet name so a second README event cannot stand in for the index.
        let marker = "target/after-edit";
        std::fs::write(repo.join(marker), "").unwrap();
        assert!(wait(marker, 30).await, "the watch never reported {marker}");
        let edited = fingerprint().await;
        assert_ne!(edited, before);
        assert!(kept(), "missing sample before staging");
        sh(&repo, &["add", "README.md"]);
        assert!(wait(".git/index", 30).await);
        assert!(!kept(), "the index kept the sample");
        assert_ne!(fingerprint().await, edited);
    }
}
