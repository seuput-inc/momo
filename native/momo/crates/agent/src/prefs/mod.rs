//! The preference files (`<userData>/prefs.json` and `sidebar-device-order.json`; was
//! `src/main/safe-store.ts` over `electron-store`): the core is their one owner. Main reads and changes them through
//! the hub (`src/main/prefs-store.ts`), so a read in the same tick as a change sees it, as conf's did.
//!
//! - **Memory first.** A file is read once and held; every call answers from what is held. A file that changed on
//!   disk since the core last read or wrote it (a person's edit while Momo runs, as conf read the file on every
//!   call) is read again before the call, unless a change of the core's own is still on its way to disk.
//! - **Writes leave the caller's thread.** A change marks the file and hands it to one writer thread, which writes
//!   the newest whole content (`JSON.stringify(store, undefined, "\t")`, conf's format) through
//!   `disk::saves::write_kept_with`: a full disk or quota keeps the content and tries again, and the file is held
//!   in the disk-full list (`base/src/disk/full.rs`). A rename Windows holds back never holds main's thread or the
//!   hub's. Another failure is logged; the next change writes the whole content again.
//! - **Exit.** `flush` waits for the writer before the core exits, so a change main made before it closed the core's
//!   stdin is on disk.
//! - **Migrations.** `prefs.json` is migrated each time it is read from disk (`retired.rs`), before any caller sees
//!   it; a migration that changed something is written like any change.
//!
//! Hub kind `prefs` (no state per instance): `get {file, key}` → `{value}` or `{}` when nothing is there, `has`,
//! `set {file, key, value}` (prefs.json's `terminalCommands` only as a list the page reads whole,
//! `terminal_commands.rs`), `delete {file, key}`, `store {file}` → the whole store, `replace {file, value}`,
//! `recovered {}` → the files `recover` repaired since the last ask.
//! The owners of single keys, each a read, change and write under the file's one lock (`launch_profile.rs`,
//! `sidebar.rs`): `launchProfile {file, cwd}` → the profile, `updateLaunchProfile {file, cwd, patch}` → the profile
//! stored, `launchFlags {file, cwd}` → a spawn's flags, `updateSidebar {file, change, from}` → `{change, log}` (both
//! null when nothing moved). The session-links file's rules
//! (`session_links.rs`): `sessionLinks {file, sessionPath?}`, `sessionLinkAdd {file, sessionPath, link}` → the link,
//! `sessionLinkRemove {file, sessionPath, url}` → the session's links left.
//!
//! On a connection of its own (not the hub): `prefs.update {file, key, value}` (below) and `prefs.watch {file, keys}`
//! (`watch.rs`: the values now, then `prefs.changed` on that connection whenever one of them changes), the shell's.

pub mod ipc;
mod launch_profile;
mod page;
mod path;
pub mod powers;
mod retired;
pub mod session_links;
pub mod sidebar;
mod terminal_commands;
#[cfg(test)]
mod tests;
mod theme;
mod watch;

use crate::relock::Relock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use crate::disk::saves::{disk_full, waiting_content, write_kept_with};
use crate::disk::tree::{quarantine, read_backup, read_optional, write_json};
use crate::hub::{Kind, Out, Outcome, params, post};
use crate::server::{Fault, Registry, Reply};

pub use path::{Part, parts_of};

pub fn register(registry: &mut Registry) {
    ipc::register(registry);
    watch::register(registry);
    registry.add("prefs.update", |call| {
        let set = call
            .params::<Write>()
            .and_then(|Write { file, key, value }| set_if_changed(&file, &key, value));
        Box::pin(async move { Reply::json(&json!({ "value": set? })) })
    });
}

/// `prefs.update {file, key, value}` (the shell's `client: "shell"` connection, `tauri-shell/src/native_sink.rs`):
/// stores `value` at `key` through [`update`], so main's open prefs instances hear `changed` and drop their copies, as
/// they do for any change main did not make. A value already held is left alone (no write, nothing told). Answers the
/// value now held.
fn set_if_changed(file: &str, key: &str, value: Value) -> Result<Option<Value>, Fault> {
    update(file, key, |current| {
        (current != Some(&value)).then_some(value)
    })
}

/// A file's length and change time, to tell that someone else wrote it.
type Stamp = (u64, Option<SystemTime>);

struct State {
    store: Map<String, Value>,
    /// What the file was when the core last read or wrote it; `None` before the first read.
    seen: Option<Option<Stamp>>,
    /// A change not yet handed to the disk.
    dirty: bool,
    writing: bool,
}

struct Prefs {
    file: PathBuf,
    state: Mutex<State>,
    written: Condvar,
}

fn stamp(file: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

type Store = Map<String, Value>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Backup {
    store: Store,
    saved_at: Option<i64>,
}

fn parse(bytes: &[u8]) -> Option<Store> {
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()
}

fn backup(file: &Path) -> Result<Option<Backup>, Fault> {
    read_backup(&file.with_added_extension("bak"))
}

fn back_up(file: &Path, store: &Store) -> Result<(), Fault> {
    let copy = json!({ "savedAt": crate::clock::wall_ms() as i64, "store": store });
    write_json::<Backup>(
        &file.with_added_extension("bak"),
        copy.to_string().as_bytes(),
        |_| Ok(()),
    )
}

fn read(file: &Path) -> Result<Store, Fault> {
    let Some(bytes) = read_optional(file)? else {
        return Ok(Store::new());
    };
    let Some(store) = parse(&bytes) else {
        return recover(file, &bytes);
    };
    // Seed an existing profile that predates backups. A failed attempt must never
    // suppress the next save's backup or make a healthy profile unreadable.
    if matches!(backup(file), Ok(None))
        && let Err(err) = back_up(file, &store)
    {
        eprintln!(
            "momo-core: no backup of {}: {}",
            file.display(),
            err.message
        );
    }
    Ok(store)
}

fn preserve(file: &Path, bytes: &[u8]) -> Result<PathBuf, Fault> {
    quarantine(file, bytes, |stamp| format!("corrupt-{stamp}"))
}

fn save(file: &Path, bytes: &[u8]) -> Result<(), Fault> {
    write_json::<Store>(file, bytes, |next| {
        if let Some(old) = read_optional(file)? {
            match parse(&old) {
                Some(previous) if !previous.is_empty() => return back_up(file, &previous),
                Some(_) => {}
                None => {
                    preserve(file, &old)?;
                }
            }
        }
        // A new store has no previous revision. Never rotate an empty or
        // damaged primary over an existing good copy.
        if backup(file)?.is_none_or(|copy| copy.store.is_empty()) {
            back_up(file, &next)?;
        }
        Ok(())
    })
}

/// Files put back from their backup (or emptied) since main last asked (`recovered`).
static RECOVERED: LazyLock<Mutex<Vec<Value>>> = LazyLock::new(Mutex::default);

fn recover(file: &Path, bytes: &[u8]) -> Result<Store, Fault> {
    let copy = backup(file)?;
    let restored = copy.is_some();
    let backup_at = copy.as_ref().and_then(|copy| copy.saved_at);
    let mut store = copy.map(|copy| copy.store).unwrap_or_default();
    let aside = preserve(file, bytes)?;
    // A repaired prefs.json is no fresh profile: chats on a backend other than omp ask before acting until the person
    // picks a mode again, never the yolo a fresh profile starts with (`powers::momo_approval_mode`).
    if file.file_name() == Some(std::ffi::OsStr::new("prefs.json")) {
        store
            .entry(crate::paths::APPROVAL_MODE_PREF)
            .or_insert_with(|| Value::String(powers::APPROVAL_MODE_STRICT.to_owned()));
    }
    // The damaged primary is already quarantined. Do not rotate it on a disk-full retry.
    write_kept_with(file, document(&store).as_bytes(), |path, bytes| {
        write_json::<Store>(path, bytes, |next| {
            if backup(path)?.is_none() {
                back_up(path, &next)?;
            }
            Ok(())
        })
    })?;
    record_recovery(file, &aside, restored, backup_at);
    Ok(store)
}

/// One recovery report for the profile's stores. Registry backups and older
/// preferences without a savedAt field use the backup file's modification time.
pub(crate) fn record_recovery(file: &Path, aside: &Path, restored: bool, backup_at: Option<i64>) {
    let action = if restored {
        "restored from backup"
    } else {
        "reset to defaults"
    };
    eprintln!(
        "momo-core: {} {action}, damaged file preserved as {}",
        file.file_name().unwrap_or_default().to_string_lossy(),
        aside.file_name().unwrap_or_default().to_string_lossy()
    );
    let backup_at = backup_at.or_else(|| {
        if !restored {
            return None;
        }
        let meta = std::fs::metadata(file.with_added_extension("bak")).ok()?;
        Some(crate::fs::disk::mtime_ms(&meta) as i64)
    });
    RECOVERED.relock().push(json!({
        "file": file.file_name().map(|name| name.to_string_lossy().into_owned()),
        "quarantined": aside.file_name().map(|name| name.to_string_lossy()),
        "restored": restored,
        "backupAt": backup_at,
    }));
}

/// The files repaired since the last call, each once: `[{file, quarantined, restored, backupAt}]`.
pub fn recovered() -> Vec<Value> {
    std::mem::take(&mut *RECOVERED.relock())
}

impl Prefs {
    /// The held store, read again when the file changed under the core.
    fn current(self: &Arc<Self>) -> Result<MutexGuard<'_, State>, Fault> {
        let mut state = self.state.relock();
        let now = stamp(&self.file);
        let settled = !state.dirty && !state.writing && waiting_content(&self.file).is_none();
        if state.seen.is_none() || (settled && state.seen != Some(now)) {
            state.store = read(&self.file)?;
            state.seen = Some(now);
            let migrated = self.file.file_name() == Some(std::ffi::OsStr::new("prefs.json"))
                && self
                    .file
                    .parent()
                    .is_some_and(|dir| retired::migrate(&mut state.store, dir));
            if migrated && !state.dirty {
                state.dirty = true;
                hand_to_writer(Arc::clone(self));
            }
            watch::changed(self, &state.store);
        }
        Ok(state)
    }

    fn changed(self: &Arc<Self>, mut state: MutexGuard<'_, State>) {
        watch::changed(self, &state.store);
        if state.dirty {
            return;
        }
        state.dirty = true;
        drop(state);
        hand_to_writer(Arc::clone(self));
    }

    fn save(&self) {
        let mut state = self.state.relock();
        if !state.dirty {
            return;
        }
        let text = document(&state.store);
        state.dirty = false;
        state.writing = true;
        drop(state);
        let result = write_kept_with(&self.file, text.as_bytes(), save);
        let mut state = self.state.relock();
        state.writing = false;
        state.seen = Some(stamp(&self.file));
        self.written.notify_all();
        drop(state);
        if let Err(fault) = result
            && !disk_full(&fault)
        {
            eprintln!(
                "momo-core: {} could not be saved: {}",
                self.file.display(),
                fault.message
            );
        }
    }
}

/// `JSON.stringify(store, undefined, "\t")`.
fn document(store: &Map<String, Value>) -> String {
    let mut bytes = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, formatter);
    store
        .serialize(&mut serializer)
        .expect("a JSON map always serializes");
    String::from_utf8(bytes).expect("serde_json writes UTF-8")
}

static FILES: LazyLock<Mutex<HashMap<PathBuf, Arc<Prefs>>>> = LazyLock::new(Mutex::default);

/// Lexically resolves `.` and `..` components without touching the filesystem.
pub(super) fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Canonicalizes the deepest existing ancestor of an already-cleaned directory path so equivalent
/// spellings (symlinks, Windows `\\?\` or case differences) map to the same key even before a new
/// profile directory exists on disk.
fn canonicalize_existing_ancestor(lexical: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cursor = lexical;
    loop {
        if let Ok(canon) = std::fs::canonicalize(cursor) {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cursor = parent;
            }
            _ => return lexical.to_path_buf(),
        }
    }
}

/// Canonical `FILES` key so equivalent spellings (`.`/`..`, symlinks, Windows `\\?\` or case differences) share one
/// `Prefs` instance and lock.
///
/// Given the lexically cleaned path (matching Node's `path.resolve` on `symlink/..`),
/// canonicalizes only the parent directory (never opening the leaf file itself, which would race
/// with `prefs-writer`'s atomic rename on Windows).
fn file_key(lexical: &Path) -> PathBuf {
    let normalized = match (lexical.parent(), lexical.file_name()) {
        (Some(parent), Some(name)) => canonicalize_existing_ancestor(parent).join(name),
        _ => canonicalize_existing_ancestor(lexical),
    };
    #[cfg(windows)]
    {
        let s = normalized.to_string_lossy();
        let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
        };
        PathBuf::from(stripped.to_lowercase())
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

fn prefs(file: &str) -> Result<Arc<Prefs>, Fault> {
    let file = PathBuf::from(file);
    if !file.is_absolute() {
        return Err(Fault::new(
            "invalid_params",
            "a preference file is named by its absolute path",
        ));
    }
    let file = clean_path(&file);
    let key = file_key(&file);
    let mut files = FILES.relock();
    Ok(Arc::clone(files.entry(key).or_insert_with(|| {
        Arc::new(Prefs {
            file,
            written: Condvar::new(),
            state: Mutex::new(State {
                store: Map::new(),
                seen: None,
                dirty: false,
                writing: false,
            }),
        })
    })))
}

/// Files handed to the writer and not yet saved, to wait for at exit.
static OWED: LazyLock<(Mutex<usize>, Condvar)> = LazyLock::new(Default::default);

static WRITER: LazyLock<Mutex<mpsc::Sender<Arc<Prefs>>>> = LazyLock::new(|| {
    let (send, receive) = mpsc::channel::<Arc<Prefs>>();
    std::thread::Builder::new()
        .name("prefs-writer".into())
        .spawn(move || {
            for prefs in receive {
                prefs.save();
                let (owed, settled) = &*OWED;
                *owed.relock() -= 1;
                settled.notify_all();
            }
        })
        .expect("the prefs writer thread starts");
    Mutex::new(send)
});

fn hand_to_writer(prefs: Arc<Prefs>) {
    *OWED.0.relock() += 1;
    if WRITER.relock().send(prefs).is_err() {
        *OWED.0.relock() -= 1;
    }
}

/// Waits until every change handed to the writer is saved (or kept for a full disk), at most `limit`.
pub fn flush(limit: Duration) {
    let deadline = Instant::now() + limit;
    let (owed, settled) = &*OWED;
    let mut owed = owed.relock();
    while *owed > 0 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        owed = settled
            .wait_timeout(owed, left)
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .0;
    }
}

// ---- operations ---------------------------------------------------------------------------------------------------

/// `conf.get(key)` on `store`: the value, `None` when nothing is there.
fn read_key(store: &Map<String, Value>, key: &str) -> Result<Option<Value>, Fault> {
    Ok(parts_of(key)?.and_then(|parts| {
        if path::is_reserved(&parts) {
            return None;
        }
        path::get(store, &parts).cloned()
    }))
}

/// `conf.set(key, value)` on `store`.
fn write_key(store: &mut Map<String, Value>, key: &str, value: Value) -> Result<(), Fault> {
    match path::writable_parts(key)? {
        Some(parts) => path::set(store, key, &parts, value),
        None => Ok(()),
    }
}

/// `conf.delete(key)` on `store`.
fn remove_key(store: &mut Map<String, Value>, key: &str) -> Result<(), Fault> {
    if let Some(parts) = path::writable_parts(key)? {
        path::delete(store, &parts);
    }
    Ok(())
}

pub fn get(file: &str, key: &str) -> Result<Option<Value>, Fault> {
    read_key(&prefs(file)?.current()?.store, key)
}

pub fn set(file: &str, key: &str, value: Value) -> Result<(), Fault> {
    let prefs_json = Path::new(file).file_name() == Some(std::ffi::OsStr::new("prefs.json"));
    if key == terminal_commands::KEY && prefs_json {
        terminal_commands::check(&value)?;
    }
    let prefs = prefs(file)?;
    let mut state = prefs.current()?;
    write_key(&mut state.store, key, value)?;
    prefs.changed(state);
    Ok(())
}

pub fn delete(file: &str, key: &str) -> Result<(), Fault> {
    let prefs = prefs(file)?;
    let mut state = prefs.current()?;
    remove_key(&mut state.store, key)?;
    prefs.changed(state);
    Ok(())
}

/// Reads the value at `key`, lets `change` decide the next one (`None`: leave it), writes it and answers the value now
/// held, all under the file's one lock: no other change of this file lands between the read and the write. For a
/// native caller that patches a stored blob (the sidebar's changes).
/// Main's own patches already read and write in one tick of its thread, which nothing else writes in.
pub fn update(
    file: &str,
    key: &str,
    change: impl FnOnce(Option<&Value>) -> Option<Value>,
) -> Result<Option<Value>, Fault> {
    let prefs = prefs(file)?;
    let mut state = prefs.current()?;
    let current = read_key(&state.store, key)?;
    let Some(next) = change(current.as_ref()) else {
        return Ok(current);
    };
    write_key(&mut state.store, key, next.clone())?;
    prefs.changed(state);
    notify_change(file, key);
    Ok(Some(next))
}

/// A host operation whose next step depends on these edits being durable. Change only
/// existing keys, together, under the same lock and writer as ordinary preference edits.
pub fn edit_existing_checked(
    file: &str,
    keys: &[&str],
    edit: impl Fn(&str, &mut Value) -> Result<(), Fault>,
) -> Result<(), Fault> {
    let prefs = prefs(file)?;
    let mut state = prefs.current()?;
    while state.writing {
        state = prefs.written.wait(state).unwrap_or_else(|e| e.into_inner());
    }
    let mut next = state.store.clone();
    let mut changed = Vec::new();
    for &key in keys {
        if let Some(mut value) = read_key(&state.store, key)? {
            edit(key, &mut value)?;
            if read_key(&state.store, key)?.as_ref() != Some(&value) {
                write_key(&mut next, key, value)?;
                changed.push(key);
            }
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    if let Err(error) = write_kept_with(&prefs.file, document(&next).as_bytes(), save) {
        if disk_full(&error) {
            // A deferred retry of the rejected edit must not outlive the rollback.
            let _ = write_kept_with(&prefs.file, document(&state.store).as_bytes(), save);
        }
        return Err(error);
    }
    state.store = next;
    state.dirty = false;
    state.seen = Some(stamp(&prefs.file));
    watch::changed(&prefs, &state.store);
    drop(state);
    for key in changed {
        notify_change(file, key);
    }
    Ok(())
}

/// Drop every main-side cached answer touched by a native write.
fn notify_change(file: &str, key: &str) {
    let (file, key) = (file.to_owned(), key.to_owned());
    post(move || tell_changed(&file, &key));
}

pub fn delete_and_notify(file: &str, key: &str) -> Result<(), Fault> {
    delete(file, key)?;
    notify_change(file, key);
    Ok(())
}

/// The whole store, without conf's bookkeeping.
pub fn store(file: &str) -> Result<Map<String, Value>, Fault> {
    let prefs = prefs(file)?;
    let mut store = prefs.current()?.store.clone();
    store.shift_remove(path::INTERNAL_KEY);
    Ok(store)
}

/// Replaces the whole store; conf's bookkeeping, if the file has any, stays.
pub fn replace(file: &str, mut value: Map<String, Value>) -> Result<(), Fault> {
    let prefs = prefs(file)?;
    let mut state = prefs.current()?;
    value.shift_remove(path::INTERNAL_KEY);
    if let Some(internal) = state.store.get(path::INTERNAL_KEY).cloned() {
        value.insert(path::INTERNAL_KEY.into(), internal);
    }
    state.store = value;
    prefs.changed(state);
    Ok(())
}

/// The agent-power migration (`powers.rs`) on `file`, once per profile; its report, or `None` when it had run. Without
/// omp's agent folder only the prefs part runs.
pub fn migrate_powers(
    file: &str,
    agent_dir: Option<&Path>,
) -> Result<Option<powers::Report>, Fault> {
    let prefs = prefs(file)?;
    let mut state = prefs.current()?;
    let report = powers::migrate(&mut state.store, agent_dir)?;
    if report.is_some() {
        prefs.changed(state);
    }
    Ok(report)
}

// ---- the hub kind -------------------------------------------------------------------------------------------------

thread_local! {
    /// Main's open prefs instances (on the hub thread): told of a change main did not make, so its copies of the core's
    /// answers (`prefs-store.ts`) drop what the change reached.
    static LISTENERS: std::cell::RefCell<Vec<Out>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn tell_changed(file: &str, key: &str) {
    LISTENERS.with(|listeners| {
        for out in listeners.borrow().iter() {
            out.push(&json!({ "k": "changed", "file": file, "key": key }));
        }
    });
}

pub const KIND: Kind = Kind {
    name: "prefs",
    open: |_, _, out| {
        LISTENERS.with(|listeners| listeners.borrow_mut().push(out));
        Ok(())
    },
    call,
    close: |id| LISTENERS.with(|listeners| listeners.borrow_mut().retain(|out| out.id() != id)),
};

#[derive(Deserialize)]
struct Of {
    file: String,
    #[serde(default)]
    key: String,
}

#[derive(Deserialize)]
struct Write {
    file: String,
    key: String,
    value: Value,
}

#[derive(Deserialize)]
struct Replace {
    file: String,
    value: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Powers {
    file: String,
    /// omp's agent folder, absent when omp is not there: its `config.yml` is then left alone.
    agent_dir: Option<PathBuf>,
}

/// A key owner's call: what the page or a peer sent stays raw, for its owner to check.
#[derive(Deserialize)]
struct Owned {
    file: String,
    #[serde(default)]
    cwd: Value,
    #[serde(default)]
    patch: Value,
    #[serde(default)]
    change: Value,
    #[serde(default)]
    from: String,
}

/// A sidebar layout call from main's project list (`sidebar/layout.rs`): what main sees, and the change a peer sent.
#[derive(Deserialize)]
struct Scoped {
    file: String,
    #[serde(default)]
    sight: sidebar::layout::Sight,
    #[serde(default)]
    change: Value,
}

/// A session-links call (`session_links.rs`): the link and the URL as main's parser read them.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Links {
    file: String,
    #[serde(default)]
    session_path: Option<String>,
    #[serde(default)]
    link: Value,
    #[serde(default)]
    url: String,
}

fn call(_: u64, method: &str, raw: &RawValue) -> Outcome {
    let done = match method {
        "get" => params::<Of>(raw).and_then(|of| {
            get(&of.file, &of.key).map(|value| match value {
                Some(value) => json!({ "value": value }),
                None => json!({}),
            })
        }),
        "has" => {
            params::<Of>(raw).and_then(|of| get(&of.file, &of.key).map(|v| json!(v.is_some())))
        }
        "set" => {
            params::<Write>(raw).and_then(|w| set(&w.file, &w.key, w.value).map(|()| Value::Null))
        }
        "delete" => {
            params::<Of>(raw).and_then(|of| delete(&of.file, &of.key).map(|()| Value::Null))
        }
        "store" => params::<Of>(raw).and_then(|of| store(&of.file).map(Value::Object)),
        "replace" => {
            params::<Replace>(raw).and_then(|r| replace(&r.file, r.value).map(|()| Value::Null))
        }
        "migratePowers" => params::<Powers>(raw).and_then(|p| {
            migrate_powers(&p.file, p.agent_dir.as_deref()).map(|report| json!(report))
        }),
        "launchProfile" => params::<Owned>(raw)
            .and_then(|o| launch_profile::get(&o.file, &o.cwd).map(Value::Object)),
        "updateLaunchProfile" => params::<Owned>(raw)
            .and_then(|o| launch_profile::update(&o.file, &o.cwd, &o.patch).map(Value::Object)),
        "launchFlags" => params::<Owned>(raw).and_then(|o| {
            launch_profile::flags(&o.file, o.cwd.as_str().unwrap_or_default())
                .map(|flags| json!(flags))
        }),
        "updateSidebar" => params::<Owned>(raw).and_then(|o| {
            sidebar::update(&o.file, &o.change, &o.from).map(|applied| json!(applied))
        }),
        "sidebarLayout" => {
            params::<Scoped>(raw).and_then(|s| sidebar::layout::layout(&s.file, &s.sight))
        }
        "updateSidebarLayout" => params::<Scoped>(raw).and_then(|s| {
            sidebar::layout::update(&s.file, &s.sight, &s.change, "host")
                .map(|applied| json!(applied))
        }),
        "sessionLinks" => params::<Links>(raw)
            .and_then(|l| session_links::list(&l.file, l.session_path.as_deref())),
        "sessionLinkAdd" => params::<Links>(raw)
            .and_then(|l| session_links::add(&l.file, &l.session_path.unwrap_or_default(), l.link)),
        "sessionLinkRemove" => params::<Links>(raw).and_then(|l| {
            session_links::remove(&l.file, &l.session_path.unwrap_or_default(), &l.url)
        }),
        "themeSource" => {
            params::<Of>(raw).and_then(|of| theme::stored(&of.file).map(|source| json!(source)))
        }
        "recovered" => Ok(json!(recovered())),
        _ => Err(Fault::new("no_method", format!("prefs has no {method}"))),
    };
    Outcome::Now(done)
}
