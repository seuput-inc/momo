//! One driver for every attachment that crosses devices: a session message, a report and, later, a
//! room post or the composer. It knows neither the link nor the folder. A Source reads the packed
//! archive and a Sink carries one request to the receiving store.
//!
//! The receiver's receipt is the only truth about what arrived. After a lost link or a lost reply
//! the driver asks again under the same id and goes on from the offset it is told. It never
//! assumes, never starts another transfer beside a live one and never goes back to the source folder.
use super::{Command, Offer, Omissions, PART_BYTES, Packed, Refusal, Reply, Request, Totals};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use momo_base::relock::Relock;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    future::Future,
    io::SeekFrom,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::OwnedMutexGuard;
use tokio::time::Instant;

/// A receiver's answer. Its own folder is named only with Complete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Answer {
    pub reply: Reply,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

impl From<Reply> for Answer {
    fn from(reply: Reply) -> Self {
        Self {
            reply,
            directory: None,
        }
    }
}

impl From<Refusal> for Answer {
    fn from(error: Refusal) -> Self {
        Reply::Refused { error }.into()
    }
}

pub trait Source: Send {
    fn offer(&self) -> &Offer;
    /// Exactly `bytes` of the archive from `offset`. Disconnected is retried, all else ends the transfer.
    fn read(
        &mut self,
        offset: u64,
        bytes: usize,
    ) -> impl Future<Output = Result<Vec<u8>, Refusal>> + Send;
}

/// Every call checks again that the receiver is still the one the transfer was made for.
pub trait Sink: Clone + Send + Sync + 'static {
    fn ask(&self, request: Request) -> impl Future<Output = Result<Answer, Refusal>> + Send;
}

impl Source for Packed {
    fn offer(&self) -> &Offer {
        &self.offer
    }

    async fn read(&mut self, offset: u64, bytes: usize) -> Result<Vec<u8>, Refusal> {
        self.archive.seek(SeekFrom::Start(offset)).await?;
        let mut data = vec![0; bytes];
        self.archive.read_exact(&mut data).await?;
        Ok(data)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum Progress {
    /// Reading and packing the folder on the sending device.
    Packing,
    Sending {
        sent: u64,
        total: u64,
    },
    /// Every byte arrived. The receiver checks and unpacks it.
    Unpacking {
        written: u64,
        total: u64,
    },
    /// The link is down. The same transfer goes on when it is back.
    Reconnecting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivered {
    /// Names the receiver's permanent copy with the same sender and destination.
    pub id: String,
    pub directory: String,
    pub sha256: String,
    pub totals: Totals,
    pub omitted: Omissions,
}

#[derive(Clone, Copy)]
pub struct Timing {
    /// How long a lost link may stay away before the call gives up. The receiver keeps its part.
    pub reconnect: Duration,
    pub retry: Duration,
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            reconnect: Duration::from_secs(180),
            retry: Duration::from_secs(2),
            poll: Duration::from_secs(1),
        }
    }
}

/// Transfers the receiver discarded (cancelled, deleted by its owner, damaged) keep their id as a
/// fence. A new explicit send of the same content goes to the next id, in the same order each time.
const ATTEMPTS: u32 = 16;
/// Replies in a row that moved nothing.
const STALLED: u32 = 4;

/// The same sender, destination and content always give the same id, so a repeated call finds its
/// own transfer after a lost reply or a restart. The whole offer counts, including what it leaves out.
pub fn transfer_id(sender: &str, destination: &str, offer: &Offer, attempt: u32) -> String {
    let scope = serde_json::to_vec(&(sender, destination, offer, attempt)).unwrap_or_default();
    crate::sha256_hex(&scope)[..40].to_owned()
}

type Turn = tokio::sync::Mutex<()>;
/// Two calls for the same transfer (a repeated tool call beside its first) take turns. The second
/// then finds the finished copy.
static TURNS: LazyLock<Mutex<HashMap<String, Weak<Turn>>>> = LazyLock::new(Default::default);

async fn turn(id: &str) -> OwnedMutexGuard<()> {
    let turn = {
        let mut turns = TURNS.relock();
        turns.retain(|_, held| held.strong_count() > 0);
        let slot = turns.entry(id.to_owned()).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let turn = Arc::new(Turn::default());
            *slot = Arc::downgrade(&turn);
            turn
        })
    };
    turn.lock_owned().await
}

/// Dropping the call (a stop, a closed session) discards the receiver's partial copy. A lost link
/// does not. The turn ends only after the receiver heard of it.
struct Abandoned<S: Sink> {
    sink: S,
    id: String,
    turn: Option<OwnedMutexGuard<()>>,
}

impl<S: Sink> Drop for Abandoned<S> {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let sink = self.sink.clone();
            let id = std::mem::take(&mut self.id);
            runtime.spawn(async move {
                cancel(&sink, id).await;
                drop(turn);
            });
        }
    }
}

async fn cancel(sink: &impl Sink, id: String) {
    let _ = sink
        .ask(Request {
            id,
            command: Command::Cancel,
        })
        .await;
}

enum Step {
    Open,
    Part(u64),
    Finish,
}

pub async fn deliver<S: Sink>(
    source: &mut impl Source,
    sink: &S,
    sender: &str,
    destination: &str,
    timing: Timing,
    progress: impl Fn(Progress) + Send + Sync,
) -> Result<Delivered, Refusal> {
    let offer = source.offer().clone();
    offer.required_bytes()?;
    for attempt in 0..ATTEMPTS {
        let id = transfer_id(sender, destination, &offer, attempt);
        if let Some(done) = attempt_one(source, sink, &offer, id, timing, &progress).await? {
            return Ok(done);
        }
    }
    Err(Refusal::RestartRequired)
}

/// None: the receiver holds this id as a fence and nothing of this call crossed under it.
async fn attempt_one<S: Sink>(
    source: &mut impl Source,
    sink: &S,
    offer: &Offer,
    id: String,
    timing: Timing,
    progress: &(impl Fn(Progress) + Send + Sync),
) -> Result<Option<Delivered>, Refusal> {
    let mut abandoned = Abandoned {
        sink: sink.clone(),
        turn: Some(turn(&id).await),
        id: id.clone(),
    };
    let mut step = Step::Open;
    let mut accepted = false;
    // Since when nothing moved. An answering receiver alone does not end it: the source may be the
    // side that is away.
    let mut lost: Option<Instant> = None;
    let mut best = 0;
    let mut stalled = 0;
    let result = loop {
        let command = match step {
            Step::Open if accepted => Ok(Command::Resume {
                offer: offer.clone(),
            }),
            Step::Open => Ok(Command::Begin {
                offer: offer.clone(),
            }),
            Step::Finish => Ok(Command::Finish),
            Step::Part(offset) => {
                let bytes = PART_BYTES.min(offer.archive_bytes - offset) as usize;
                source.read(offset, bytes).await.map(|data| Command::Part {
                    offset,
                    sha256: crate::sha256_hex(&data),
                    data_base64: STANDARD.encode(data),
                })
            }
        };
        let answer = match command {
            Ok(command) => {
                sink.ask(Request {
                    id: id.clone(),
                    command,
                })
                .await
            }
            Err(error) => Err(error),
        };
        let (reply, directory) = match answer {
            Ok(Answer { reply, directory }) => (reply, directory),
            Err(error) => (Reply::Refused { error }, None),
        };
        let next = match reply {
            Reply::Refused {
                error: Refusal::Disconnected,
            } => {
                let since = *lost.get_or_insert_with(Instant::now);
                if since.elapsed() >= timing.reconnect {
                    break Err(Refusal::Disconnected);
                }
                progress(Progress::Reconnecting);
                tokio::time::sleep(timing.retry).await;
                step = Step::Open;
                continue;
            }
            Reply::Refused {
                error: Refusal::OutOfOrder { expected },
            } if accepted => expected,
            // Only the very first answer can name an earlier, closed transfer. Later on it means
            // that the receiver just discarded this one, which must not start it over.
            Reply::Cancelled
            | Reply::Refused {
                error: Refusal::Cancelled | Refusal::RestartRequired | Refusal::Integrity,
            } if !accepted => {
                abandoned.turn = None;
                return Ok(None);
            }
            Reply::Extracting { written } => {
                accepted = true;
                lost = None;
                progress(Progress::Unpacking {
                    written,
                    total: offer.totals.bytes,
                });
                tokio::time::sleep(timing.poll).await;
                step = Step::Finish;
                continue;
            }
            reply => match reply.resume_offset(offer) {
                Err(error) => break Err(error),
                Ok(Some(received)) => received,
                Ok(None) => {
                    let Some(directory) = directory.filter(|path| !path.is_empty()) else {
                        break Err(Refusal::Integrity);
                    };
                    break Ok(Delivered {
                        id: id.clone(),
                        directory,
                        sha256: offer.sha256.clone(),
                        totals: offer.totals,
                        omitted: offer.omitted,
                    });
                }
            },
        };
        if next > offer.archive_bytes {
            break Err(Refusal::Integrity);
        }
        accepted = true;
        if next > best {
            best = next;
            stalled = 0;
            lost = None;
        } else if !matches!(step, Step::Open) {
            stalled += 1;
            if stalled > STALLED {
                break Err(Refusal::Integrity);
            }
        }
        progress(Progress::Sending {
            sent: next,
            total: offer.archive_bytes,
        });
        step = if next == offer.archive_bytes {
            Step::Finish
        } else {
            Step::Part(next)
        };
    };
    // Nothing can go on from here. Every other refusal (no room, a lost link) leaves the part that
    // arrived, and the same send continues from it.
    if accepted && matches!(result, Err(Refusal::SourceChanged | Refusal::Integrity)) {
        cancel(sink, id).await;
    }
    abandoned.turn = None;
    result.map(Some)
}

#[cfg(test)]
#[path = "transfer_tests.rs"]
mod tests;
