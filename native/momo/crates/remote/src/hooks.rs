//! What this crate asks of the layer above it (`momo-core`), which installs it once at its start
//! (`server::registry`): the sidecar pool takes a remote tab's events, and the tombstones of deleted sessions.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use serde_json::Value;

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
    /// Whether main reads the tab's whole stream (`pool::main_reads_whole`).
    pub main_reads_whole: fn(pool: u64, tab: &str) -> bool,
    /// A session handed back to a path this computer once left from is listed again (`sessions::deleted::clear`).
    pub clear_deleted: fn(path: &str),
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

/// [`Hooks::main_reads_whole`]; without hooks no pool holds the tab, so main is its only reader.
pub fn main_reads_whole(pool: u64, tab: &str) -> bool {
    HOOKS
        .get()
        .is_none_or(|hooks| (hooks.main_reads_whole)(pool, tab))
}

/// [`Hooks::clear_deleted`]; this crate's own tests keep the tombstones in [`deleted`].
pub fn clear_deleted(path: &str) {
    #[cfg(test)]
    deleted::clear(path);
    if let Some(hooks) = HOOKS.get() {
        (hooks.clear_deleted)(path);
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

    pub(super) fn clear(path: &str) {
        PATHS.lock().unwrap().remove(path);
    }
}
