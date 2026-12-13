//! Keep the account's removal journal entry until all profile users have released it.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::sync::watch;

use super::{AccountRegistry, RemoveAccountResponse, verify_no_symlink_escape};
use crate::disk::tree::SYNC_RETRY_MS;

/// Leases are acquired under the registry lock while the account is still registered.
/// A removal snapshots them under the same lock, then waits without holding it.
#[derive(Clone, Default)]
pub(super) struct ProfileUsers {
    readers: Weak<()>,
    pub removing: bool,
    pub servers: Vec<watch::Receiver<bool>>,
}

impl ProfileUsers {
    pub fn acquire(&mut self) -> Arc<()> {
        self.readers.upgrade().unwrap_or_else(|| {
            let lease = Arc::new(());
            self.readers = Arc::downgrade(&lease);
            lease
        })
    }

    pub fn busy(&self) -> bool {
        self.readers.strong_count() != 0 || self.servers.iter().any(|exit| !*exit.borrow())
    }

    pub fn wait(&self, sleep: &mut impl FnMut(Duration)) -> bool {
        for ms in SYNC_RETRY_MS {
            if !self.busy() {
                return true;
            }
            sleep(Duration::from_millis(ms));
        }
        !self.busy()
    }
}

impl AccountRegistry {
    /// Keep Tokio free to reap the processes and finish outstanding reads during the grace period.
    pub(super) async fn remove_after_release(
        self: &Arc<Self>,
        id: String,
    ) -> RemoveAccountResponse {
        let registry = self.clone();
        tokio::task::spawn_blocking(move || registry.remove(&id))
            .await
            .unwrap_or_else(|_| RemoveAccountResponse::refused("Account cleanup interrupted."))
    }
}

/// Both the initial delete and the startup sweep use the same bounded Windows sharing,
/// lock-violation and access-denied retry. Verify the path again after every wait.
pub(super) fn remove_dir(
    root: &Path,
    dir: &Path,
    mut delete: impl FnMut(&Path) -> io::Result<()>,
    mut sleep: impl FnMut(Duration),
) -> Result<(), String> {
    let mut delays = SYNC_RETRY_MS.into_iter();
    loop {
        verify_no_symlink_escape(root, dir)?;
        match delete(dir) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                if (cfg!(windows) || cfg!(test))
                    && matches!(err.raw_os_error(), Some(5 | 32 | 33))
                    && let Some(ms) = delays.next()
                {
                    sleep(Duration::from_millis(ms));
                    continue;
                }
                return Err(format!(
                    "failed to delete isolated account directory: {err}"
                ));
            }
        }
    }
}

pub(super) fn remove_profile(root: &Path, dir: &Path) -> Result<(), String> {
    remove_dir(root, dir, |dir| fs::remove_dir_all(dir), std::thread::sleep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::{AddOmpRequest, OmpAddMode, tests::isolated_registry};
    use std::path::PathBuf;

    fn isolated_account(reg: &AccountRegistry) -> (String, PathBuf) {
        let id = reg
            .add_omp(AddOmpRequest {
                label: "fixture".into(),
                mode: OmpAddMode::Isolated,
            })
            .account
            .unwrap()
            .id;
        let dir = reg.user_data().join("accounts/omp").join(&id);
        assert!(dir.is_dir());
        (id, dir)
    }

    #[test]
    fn waits_for_profile_users_then_retries_transient_windows_locks() {
        let profile = tempfile::tempdir().unwrap();
        let reg = isolated_registry(profile.path());
        let (id, dir) = isolated_account(&reg);
        let mut reader = reg.use_profile(&id);
        assert!(reader.is_some());
        let mut delays = Vec::new();
        let mut errors = [32, 5, 33].into_iter();
        let result = reg.remove_with(
            &id,
            None,
            |path| {
                assert_eq!(path, dir);
                match errors.next() {
                    Some(code) => Err(io::Error::from_raw_os_error(code)),
                    None => fs::remove_dir_all(path),
                }
            },
            |duration| {
                // No registry lock is held while waiting. A stale probe cannot restart.
                assert!(reg.use_profile(&id).is_none());
                drop(reader.take());
                delays.push(duration.as_millis());
            },
        );
        assert!(result.ok, "{:?}", result.error);
        assert_eq!(delays, [10, 10, 20, 40]);
        assert!(!dir.exists());
        assert!(!reg.pending_cleanup_file().exists());
    }

    #[test]
    fn repeated_sharing_violation_leaves_durable_entry_for_next_startup() {
        let profile = tempfile::tempdir().unwrap();
        let reg = isolated_registry(profile.path());
        let (id, dir) = isolated_account(&reg);
        let mut attempts = 0;
        let result = reg.remove_with(
            &id,
            None,
            |_| {
                attempts += 1;
                Err(io::Error::from_raw_os_error(32))
            },
            |_| {},
        );
        assert!(!result.ok);
        assert_eq!(attempts, 1 + SYNC_RETRY_MS.len());
        assert!(dir.exists());
        assert!(reg.get_account(&id).is_none());
        let queue: serde_json::Value =
            serde_json::from_slice(&fs::read(reg.pending_cleanup_file()).unwrap()).unwrap();
        assert_eq!(queue[0]["accountId"], id);
        assert_eq!(queue[0]["relativeDir"], format!("omp/{id}"));
        drop(reg);

        let restarted = isolated_registry(profile.path());
        assert!(restarted.list().unwrap().accounts.is_empty());
        assert!(!dir.exists());
        assert!(!restarted.pending_cleanup_file().exists());
    }

    #[test]
    fn a_busy_profile_is_not_touched_by_concurrent_sweeps() {
        let profile = tempfile::tempdir().unwrap();
        let reg = isolated_registry(profile.path());
        let (id, dir) = isolated_account(&reg);
        let reader = reg.use_profile(&id).unwrap();
        let result = reg.remove_with(
            &id,
            None,
            |_| panic!("busy profile"),
            |_| {
                assert_eq!(reg.sweep_pending_cleanups(), 0);
            },
        );
        assert!(!result.ok);
        assert_eq!(reg.sweep_pending_cleanups(), 0);
        assert!(dir.is_dir());
        drop(reader);
        assert_eq!(reg.sweep_pending_cleanups(), 1);
        assert!(!dir.exists());
    }

    #[test]
    fn every_server_must_confirm_exit() {
        let (tx, rx) = watch::channel(false);
        let (last, other) = watch::channel(false);
        let users = ProfileUsers {
            servers: vec![rx, other],
            ..Default::default()
        };
        tx.send(true).unwrap();
        assert!(!users.wait(&mut |_| {}));
        assert!(users.wait(&mut |_| last.send(true).unwrap()));
    }
}
