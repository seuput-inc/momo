//! The other direction: a session on this computer hands its folder to the paired computer that
//! runs its call. Only that computer can ask over the link, so it fetches the packed archive part
//! by part and feeds its own store (or another device's) with it.
//!
//! The caller of `Exports` has checked that the live call of this very session names these
//! folders. The archive is an anonymous file that ends with the export. The names left out never cross.
use super::{
    Offer, PART_BYTES, Refusal, Source,
    folders::{Folders, Unsent},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

const ANSWER_WITHIN: Duration = Duration::from_secs(8);
/// Longer than a sender waits for a lost link. The same folder can be packed again later.
const IDLE: Duration = Duration::from_secs(10 * 60);

/// `id` is the asking computer's own name for this read. It says nothing to anyone else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    pub id: String,
    pub command: ExportCommand,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExportCommand {
    /// Whether the session may hand over these paths as folders. Packs nothing.
    Check {
        paths: Vec<String>,
    },
    Prepare {
        paths: Vec<String>,
    },
    Read {
        offset: u64,
    },
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum ExportReply {
    /// The absolute paths on the exporting computer, for a receiver on that same computer.
    Folders {
        paths: Vec<String>,
        /// Those of `paths` that are one file each.
        files: Vec<String>,
    },
    Packing,
    Ready {
        offer: Offer,
        names: Vec<String>,
        /// Those of `names` that are one file each.
        files: Vec<String>,
    },
    Part {
        #[serde(rename = "dataBase64")]
        data_base64: String,
        sha256: String,
    },
    Released,
    Refused {
        error: Refusal,
    },
}

/// What a finished pack left for the session that asked, to be shown only there.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Exported {
    pub unsent: Option<Unsent>,
    pub excluded: Vec<super::Excluded>,
}

struct Ready {
    folders: tokio::sync::Mutex<Folders>,
    offer: Offer,
    names: Vec<String>,
    files: Vec<String>,
}

type Outcome = watch::Receiver<Option<Result<Arc<Ready>, Refusal>>>;

struct Export {
    paths: Vec<String>,
    outcome: Outcome,
    used: Instant,
}

/// Keyed by the authenticated peer's view of a session and the request id.
#[derive(Clone, Default)]
pub struct Exports(Arc<Mutex<HashMap<(String, String), Export>>>);

impl Exports {
    fn sweep(held: &mut HashMap<(String, String), Export>) {
        held.retain(|_, export| export.used.elapsed() < IDLE);
    }

    /// The folders a read is for, so that its caller can check again that they are still asked for.
    pub fn paths(&self, scope: &str, id: &str) -> Option<Vec<String>> {
        let held = self.0.relock();
        let export = held.get(&(scope.to_owned(), id.to_owned()))?;
        Some(export.paths.clone())
    }

    /// The bytes of a packed archive, for progress.
    pub fn size(&self, scope: &str, id: &str) -> Option<u64> {
        let held = self.0.relock();
        let export = held.get(&(scope.to_owned(), id.to_owned()))?;
        let outcome = export.outcome.borrow();
        let ready = outcome.as_ref()?.as_ref().ok()?;
        Some(ready.offer.archive_bytes)
    }

    pub fn release(&self, scope: &str, id: &str) {
        self.0.relock().remove(&(scope.to_owned(), id.to_owned()));
    }

    /// `packed` hears once what stays on this computer, when packing ends.
    pub async fn prepare(
        &self,
        scope: &str,
        id: &str,
        cwd: PathBuf,
        paths: Vec<String>,
        packed: impl FnOnce(Exported) + Send + 'static,
    ) -> ExportReply {
        if !super::super::handoff::valid_id(id) || paths.is_empty() {
            return Refusal::InvalidManifest.into();
        }
        let key = (scope.to_owned(), id.to_owned());
        let mut outcome = {
            let mut held = self.0.relock();
            Self::sweep(&mut held);
            match held.get_mut(&key) {
                Some(export) if export.paths != paths => return Refusal::AccessDenied.into(),
                Some(export) => {
                    export.used = Instant::now();
                    export.outcome.clone()
                }
                None => {
                    let (done, outcome) = watch::channel(None);
                    held.insert(
                        key.clone(),
                        Export {
                            paths: paths.clone(),
                            outcome: outcome.clone(),
                            used: Instant::now(),
                        },
                    );
                    let all = self.clone();
                    tokio::spawn(async move {
                        let (result, left) = match Folders::pack(cwd, paths).await {
                            Ok(mut folders) => {
                                let excluded = std::mem::take(&mut folders.excluded);
                                let ready = Ready {
                                    offer: folders.packed.offer.clone(),
                                    names: folders.names.clone(),
                                    files: folders.files.clone(),
                                    folders: folders.into(),
                                };
                                let left = Exported {
                                    unsent: None,
                                    excluded,
                                };
                                (Ok(Arc::new(ready)), left)
                            }
                            Err(unsent) => {
                                let left = Exported {
                                    unsent: Some(unsent),
                                    excluded: vec![],
                                };
                                let error = left.unsent.as_ref().map(|u| u.error.clone());
                                (Err(error.unwrap_or(Refusal::Io)), left)
                            }
                        };
                        packed(left);
                        let _ = done.send(Some(result));
                        // An archive nobody fetches any more gives its disk space back by itself.
                        loop {
                            let idle = all.0.relock().get(&key).map(|export| export.used.elapsed());
                            match idle {
                                None => break,
                                Some(idle) if idle < IDLE => {
                                    tokio::time::sleep(IDLE - idle).await;
                                }
                                Some(_) => {
                                    all.0.relock().remove(&key);
                                    break;
                                }
                            }
                        }
                    });
                    outcome
                }
            }
        };
        match tokio::time::timeout(ANSWER_WITHIN, outcome.wait_for(Option::is_some)).await {
            Err(_) => ExportReply::Packing,
            Ok(Err(_)) => Refusal::Io.into(),
            Ok(Ok(result)) => match result.as_ref() {
                Some(Ok(ready)) => ExportReply::Ready {
                    offer: ready.offer.clone(),
                    names: ready.names.clone(),
                    files: ready.files.clone(),
                },
                Some(Err(error)) => {
                    let error = error.clone();
                    drop(result);
                    self.release(scope, id);
                    error.into()
                }
                None => Refusal::Io.into(),
            },
        }
    }

    pub async fn read(&self, scope: &str, id: &str, offset: u64) -> ExportReply {
        let ready = {
            let mut held = self.0.relock();
            Self::sweep(&mut held);
            let Some(export) = held.get_mut(&(scope.to_owned(), id.to_owned())) else {
                return Refusal::RestartRequired.into();
            };
            export.used = Instant::now();
            let outcome = export.outcome.borrow();
            match outcome.as_ref() {
                Some(Ok(ready)) => Arc::clone(ready),
                _ => return Refusal::RestartRequired.into(),
            }
        };
        let left = ready.offer.archive_bytes.saturating_sub(offset);
        if left == 0 {
            return Refusal::OutOfOrder {
                expected: ready.offer.archive_bytes,
            }
            .into();
        }
        let read = ready
            .folders
            .lock()
            .await
            .packed
            .read(offset, left.min(PART_BYTES) as usize)
            .await;
        match read {
            Ok(data) => ExportReply::Part {
                sha256: crate::sha256_hex(&data),
                data_base64: STANDARD.encode(data),
            },
            Err(error) => error.into(),
        }
    }
}

impl From<Refusal> for ExportReply {
    fn from(error: Refusal) -> Self {
        Self::Refused { error }
    }
}

impl ExportReply {
    /// The part at the requested offset, checked before it goes on to a receiver.
    pub fn part(self, bytes: usize) -> Result<Vec<u8>, Refusal> {
        match self {
            Self::Part {
                data_base64,
                sha256,
            } => STANDARD
                .decode(data_base64)
                .ok()
                .filter(|data| data.len() == bytes && crate::sha256_hex(data) == sha256)
                .ok_or(Refusal::Integrity),
            Self::Refused { error } => Err(error),
            _ => Err(Refusal::Integrity),
        }
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
