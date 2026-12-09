//! Live PTY identities from the worker that owns their portable-pty handles. Each stdout
//! reader owns one generation, so its EOF cannot erase a replacement worker's registrations.
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

type Handles = Arc<Mutex<HashMap<String, PtyUse>>>;
static HOSTS: LazyLock<Mutex<HashMap<String, Handles>>> = LazyLock::new(Default::default);
pub(super) struct Reader {
    host: String,
    handles: Handles,
}
impl Reader {
    pub(super) fn new(host: String) -> Self {
        let handles = Handles::default();
        HOSTS.relock().insert(host.clone(), Arc::clone(&handles));
        Self { host, handles }
    }
    pub(super) fn apply(&self, line: &[u8]) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Update {
            id: String,
            pty_handle: Option<PtyUse>,
        }
        if let Ok(update) = serde_json::from_slice::<Update>(line) {
            let mut handles = self.handles.relock();
            if let Some(handle) = update.pty_handle {
                if handle.id == update.id {
                    handles.insert(update.id, handle);
                }
            } else {
                handles.remove(&update.id);
            }
        }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        let mut hosts = HOSTS.relock();
        if hosts
            .get(&self.host)
            .is_some_and(|h| Arc::ptr_eq(h, &self.handles))
        {
            hosts.remove(&self.host);
        }
    }
}
pub fn list(host: &str) -> Vec<PtyUse> {
    HOSTS
        .relock()
        .get(host)
        .map(|h| h.relock().values().cloned().collect())
        .unwrap_or_default()
}
pub fn matches(host: &str, id: &str, incarnation: &str) -> bool {
    HOSTS.relock().get(host).is_some_and(|h| {
        h.relock()
            .get(id)
            .is_some_and(|p| p.incarnation == incarnation)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_worker_restart_retires_old_handles_and_old_eof_keeps_the_new_worker() {
        let host = "pty-registry-test";
        let old = Reader::new(host.into());
        let registration = br#"{"ptyHandle":{"id":"t","pid":92,"incarnation":"run","owner":"tab","shell":"user-shell","title":"build","cwd":"."},"id":"t"}"#;
        old.apply(registration);
        assert!(matches(host, "t", "run"));
        let next = Reader::new(host.into());
        assert!(list(host).is_empty());
        next.apply(registration);
        drop(old);
        assert_eq!(list(host).len(), 1);
        next.apply(br#"{"ptyHandle":null,"id":"t"}"#);
        assert!(!matches(host, "t", "run"));
    }
}

/// A terminal the stock helper runs, as `procs.workspaces` lists it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PtyUse {
    pub id: String,
    pub incarnation: String,
    pub owner: String,
    pub session: Option<String>,
    pub pid: u32,
    pub title: String,
    pub shell: String,
    pub cwd: String,
    pub workspace: Option<String>,
    pub owner_label: Option<String>,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub cpu_percent: Option<f64>,
    #[serde(default)]
    pub attached: bool,
    #[serde(default)]
    pub process_count: usize,
}
