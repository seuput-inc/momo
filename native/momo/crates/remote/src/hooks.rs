//! What this crate asks of the layer above it (`momo-core`), which installs it once at its start
//! (`server::registry`): the sidecar pool takes a remote tab's events, the tombstones of deleted sessions, and the
//! preference files (`prefs`) computer sharing keeps its own keys in.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use serde_json::Value;

use crate::server::Fault;

/// The pool `pool` takes `event` of its remote tab `tab` (`pool::feed_remote`); runs on the hub thread.
pub type FeedRemote = for<'a> fn(
    pool: u64,
    tab: &'a str,
    event: &'a str,
    payload: &'a Value,
    from_link: bool,
) -> Pin<Box<dyn Future<Output = ()> + 'a>>;

/// What `momo-core` does for this crate.
pub struct Hooks {
    /// [`FeedRemote`].
    pub feed_remote: FeedRemote,
    /// The session paths held on a host, read on the hub thread.
    pub device_session_files: fn(device: &str) -> Value,
    /// Whether main reads the tab's whole stream (`pool::main_reads_whole`).
    pub main_reads_whole: fn(pool: u64, tab: &str) -> bool,
    /// A session handed back to a path this computer once left from is listed again (`sessions::deleted::forget`).
    /// Fails when the disk still holds the tombstone, which is back after a restart.
    pub clear_deleted: fn(path: &str) -> Result<(), Fault>,
    /// The value at `key` in the preference file `file` (`prefs::get`).
    pub pref: fn(file: &str, key: &str) -> Option<Value>,
    /// Writes `value` at `key` in `file`, main's copy told (`prefs::update`).
    pub set_pref: fn(file: &str, key: &str, value: Value) -> Result<(), Fault>,
    /// Blocks until every preference write handed to the core's writer is on disk, at most a moment (`prefs::flush`).
    pub flush_prefs: fn(),
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Installs the hooks (once; a later call keeps the first).
pub fn install(hooks: Hooks) {
    let _ = HOOKS.set(hooks);
}

/// [`Hooks::feed_remote`]; nothing without hooks.
pub async fn feed_remote(pool: u64, tab: &str, event: &str, payload: &Value, from_link: bool) {
    if let Some(hooks) = HOOKS.get() {
        (hooks.feed_remote)(pool, tab, event, payload, from_link).await;
    }
}

/// A reconnect runs on the link task. The pool lives on the hub and must be read there.
pub async fn device_session_files(device: String) -> Option<Value> {
    let hooks = HOOKS.get()?;
    let (answer, answered) = tokio::sync::oneshot::channel();
    crate::hub::post(move || {
        let _ = answer.send((hooks.device_session_files)(&device));
    });
    answered.await.ok()
}

/// [`Hooks::main_reads_whole`]; without hooks no pool holds the tab, so main is its only reader.
pub fn main_reads_whole(pool: u64, tab: &str) -> bool {
    HOOKS
        .get()
        .is_none_or(|hooks| (hooks.main_reads_whole)(pool, tab))
}

/// [`Hooks::clear_deleted`]; this crate's own tests keep the tombstones in [`deleted`].
pub fn clear_deleted(path: &str) -> Result<(), Fault> {
    #[cfg(test)]
    deleted::clear(path)?;
    match HOOKS.get() {
        Some(hooks) => (hooks.clear_deleted)(path),
        None => Ok(()),
    }
}

/// [`Hooks::pref`]; this crate's own tests read [`prefs`], nothing else without hooks.
pub fn pref(file: &str, key: &str) -> Option<Value> {
    #[cfg(test)]
    if HOOKS.get().is_none() {
        return prefs::get(file, key);
    }
    HOOKS.get().and_then(|hooks| (hooks.pref)(file, key))
}

/// [`Hooks::set_pref`]; this crate's own tests write [`prefs`], nothing else without hooks.
pub fn set_pref(file: &str, key: &str, value: Value) -> Result<(), Fault> {
    #[cfg(test)]
    if HOOKS.get().is_none() {
        prefs::set(file, key, value);
        return Ok(());
    }
    match HOOKS.get() {
        Some(hooks) => (hooks.set_pref)(file, key, value),
        None => Ok(()),
    }
}

/// [`Hooks::flush_prefs`], off the async threads; this crate's own tests keep [`prefs`] in memory, nothing to wait for.
pub async fn flush_prefs() {
    if let Some(hooks) = HOOKS.get() {
        let flush = hooks.flush_prefs;
        let _ = tokio::task::spawn_blocking(flush).await;
    }
}

/// The preference files this crate's tests see without `momo-core`'s.
#[cfg(test)]
pub mod prefs {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    use serde_json::Value;

    static VALUES: LazyLock<Mutex<HashMap<(String, String), Value>>> =
        LazyLock::new(Mutex::default);

    pub fn get(file: &str, key: &str) -> Option<Value> {
        VALUES
            .lock()
            .unwrap()
            .get(&(file.to_owned(), key.to_owned()))
            .cloned()
    }

    pub fn set(file: &str, key: &str, value: Value) {
        VALUES
            .lock()
            .unwrap()
            .insert((file.to_owned(), key.to_owned()), value);
    }
}

/// The tombstones this crate's tests see without `momo-core`'s.
#[cfg(test)]
pub mod deleted {
    use std::collections::HashSet;
    use std::sync::{LazyLock, Mutex};

    static PATHS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

    pub fn add(path: &str) {
        PATHS.lock().unwrap().insert(path.to_owned());
    }

    pub fn has(path: &str) -> bool {
        PATHS.lock().unwrap().contains(path)
    }

    /// Paths whose tombstone the disk keeps: a full disk refuses the save that forgets them.
    static KEPT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

    pub fn disk_full(path: &str, full: bool) {
        let mut kept = KEPT.lock().unwrap();
        if full {
            kept.insert(path.to_owned());
        } else {
            kept.remove(path);
        }
    }

    pub(super) fn clear(path: &str) -> Result<(), super::Fault> {
        PATHS.lock().unwrap().remove(path);
        if KEPT.lock().unwrap().contains(path) {
            return Err(super::Fault::new("io", "ENOSPC: no space left on device"));
        }
        Ok(())
    }
}
