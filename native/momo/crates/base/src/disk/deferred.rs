//! Main's synchronous atomic writes. A deferred write owns its staged file until
//! rename succeeds or its hub instance closes. Only the first attempt holds the caller.
//! While a deferred write waits for space its file is held in the disk-full list (`full.rs`) until it lands, fails
//! otherwise or is called off.
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;
use tokio::sync::oneshot;

use super::{full, saves, tree};
use crate::hub::{Kind, Out, Outcome, params, spawn};
use crate::server::Fault;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Write {
    pub(super) file: PathBuf,
    pub(super) text: String,
    pub(super) mode: Option<u32>,
    pub(super) dir_mode: Option<u32>,
}

impl Write {
    fn dir_mode(&self) -> u32 {
        self.dir_mode.unwrap_or(0o777)
    }
}

#[derive(Default)]
struct Retry {
    rename: usize,
    full: usize,
}

impl Retry {
    fn wait(&mut self, blocked: bool, fault: Fault) -> Result<Duration, Fault> {
        let ms = if saves::disk_full(&fault) {
            let ms = saves::RETRY_MS[self.full];
            self.full = (self.full + 1).min(saves::RETRY_MS.len() - 1);
            ms
        } else if let Some(ms) = tree::RENAME_RETRY_MS.get(self.rename).filter(|_| blocked) {
            self.rename += 1;
            *ms
        } else {
            return Err(tree::write_fault(fault));
        };
        Ok(Duration::from_millis(ms))
    }
}

struct Pending {
    write: Write,
    staged: Option<tree::Staged>,
    retry: Retry,
    /// The file's place in the disk-full list, from its first full disk until this write ends.
    full: Option<full::Hold>,
}

impl Pending {
    fn attempt(&mut self) -> Result<Option<Duration>, Fault> {
        let w = &self.write;
        let mut blocked = false;
        let result = (|| {
            if self.staged.is_none() {
                self.staged = Some(tree::stage(
                    &w.file,
                    w.text.as_bytes(),
                    w.mode,
                    w.dir_mode(),
                )?);
            }
            let staged = self.staged.as_mut().expect("file staged");
            staged.replace(&w.file).map_err(|e| {
                blocked = tree::rename_blocked(&e);
                staged.rename_fault(&w.file, &e)
            })
        })();
        match result {
            Ok(()) => Ok(None),
            Err(fault) => self.after_error(blocked, fault).map(Some),
        }
    }

    fn after_error(&mut self, blocked: bool, fault: Fault) -> Result<Duration, Fault> {
        if saves::disk_full(&fault) {
            self.staged.take();
            if self.full.is_none() {
                self.full = Some(full::WATCH.hold(&self.write.file));
            }
        }
        self.retry.wait(blocked, fault)
    }
}

struct Instance {
    out: Out,
    // Dropping the sender cancels the timer and drops the pending write.
    cancel: Option<oneshot::Sender<()>>,
}

thread_local! {
    static INSTANCES: RefCell<HashMap<u64, Instance>> = RefCell::default();
}

pub const KIND: Kind = Kind {
    name: "atomic",
    open: |id, _, out| {
        INSTANCES.with_borrow_mut(|instances| instances.insert(id, Instance { out, cancel: None }));
        Ok(())
    },
    close: |id| {
        INSTANCES.with_borrow_mut(|instances| instances.remove(&id));
    },
    call,
};

fn call(id: u64, method: &str, raw: &RawValue) -> Outcome {
    if method == "cancel" {
        INSTANCES.with_borrow_mut(|instances| instances.get_mut(&id).and_then(|i| i.cancel.take()));
        return Outcome::done();
    }
    let w: Write = match params(raw) {
        Ok(w) => w,
        Err(e) => return Outcome::Now(Err(e)),
    };
    match method {
        "write" => {
            let result = tree::write_atomic_with_retries(
                &w.file,
                w.text.as_bytes(),
                w.mode,
                w.dir_mode(),
                &|| true,
                &tree::SYNC_RETRY_MS,
            );
            Outcome::Now(
                result
                    .map(|_| serde_json::Value::Null)
                    .map_err(tree::write_fault),
            )
        }
        "defer" => {
            let out = INSTANCES.with_borrow(|instances| instances[&id].out);
            let result = defer(w, move |result| match result {
                Ok(()) => out.push(&json!({"k": "saved"})),
                Err(e) => out.push(&json!({"k": "failure", "message": e.message, "code": e.code})),
            });
            match result {
                Ok(cancel) => {
                    let pending = cancel.is_some();
                    INSTANCES.with_borrow_mut(|instances| {
                        instances.get_mut(&id).unwrap().cancel = cancel
                    });
                    Outcome::ok(&pending)
                }
                Err(e) => Outcome::Now(Err(e)),
            }
        }
        _ => Outcome::fault("no_method", method.to_owned()),
    }
}

/// Try once on the hub. Dropping the returned sender cancels the staged write
/// before a newer journal can be overwritten, including while a rename is held on Windows.
pub(super) fn defer(
    write: Write,
    complete: impl FnOnce(Result<(), Fault>) + 'static,
) -> Result<Option<oneshot::Sender<()>>, Fault> {
    let mut pending = Pending {
        write,
        staged: None,
        retry: Retry::default(),
        full: None,
    };
    let Some(mut delay) = pending.attempt()? else {
        return Ok(None);
    };
    let (cancel, mut cancelled) = oneshot::channel();
    spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = &mut cancelled => return,
                _ = crate::clock::sleep(delay) => {}
            }
            match pending.attempt() {
                Ok(Some(next)) => delay = next,
                result => {
                    complete(result.map(|_| ()));
                    return;
                }
            }
        }
    });
    Ok(Some(cancel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_renames_are_bounded_and_quota_or_space_retries_keep_their_own_backoff() {
        let mut retry = Retry::default();
        let full = || Fault::new("io", "EDQUOT: write");
        for ms in [5_000, 10_000, 20_000, 40_000, 60_000, 60_000] {
            assert_eq!(
                retry.wait(false, full()).unwrap(),
                Duration::from_millis(ms)
            );
        }
        let busy = || Fault::new("io", "EBUSY: rename");
        for ms in [20, 40, 80, 160, 320, 640, 1_280, 2_560] {
            assert_eq!(retry.wait(true, busy()).unwrap(), Duration::from_millis(ms));
        }
        assert_eq!(retry.wait(true, busy()).unwrap_err().code, "EBUSY");
        assert_eq!(
            Retry::default()
                .wait(false, Fault::new("io", "EACCES: open"))
                .unwrap_err()
                .code,
            "EACCES"
        );
    }

    #[test]
    fn a_full_disk_releases_the_stage_then_recovers_or_cancels_without_overwriting_new_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state");
        std::fs::write(&file, "old").unwrap();
        let pending = |text: &str| Pending {
            write: Write {
                file: file.clone(),
                text: text.into(),
                mode: None,
                dir_mode: None,
            },
            staged: Some(tree::stage(&file, text.as_bytes(), None, 0o777).unwrap()),
            retry: Retry::default(),
            full: None,
        };
        let mut cancelled = pending("obsolete");
        let full = || Fault::new("io", "ENOSPC: rename");
        cancelled.after_error(false, full()).unwrap();
        cancelled.after_error(false, full()).unwrap();
        assert_eq!(full::WATCH.holders(&file), 1, "one hold per write");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        drop(cancelled);
        assert_eq!(full::WATCH.holders(&file), 0);
        let mut latest = pending("latest");
        latest.after_error(false, full()).unwrap();
        assert_eq!(latest.attempt().unwrap(), None);
        assert_eq!(std::fs::read(&file).unwrap(), b"latest");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
