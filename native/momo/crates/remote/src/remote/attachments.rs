//! V1 of the cross-device attachment contract. Local references never enter this protocol.
//! A send, report or room post has one offer for the whole selection, scoped by the authenticated
//! sender and destination. The receiver must accept it before any bytes cross. Never retry a
//! refused offer as a text-only post or as a legacy upload.
//!
//! The ZIP64 archive contains manifest.ndjson (one Entry per line) and payload/ followed by the
//! relative paths. The manifest itself and archive scaffolding do not count as user entries.
//! Include directories, even empty ones. Stream the manifest inside the hashed archive so 100,000
//! paths never have to fit a link frame. Only the sender sees excluded names or owner approval.

use crate::remotebytes::artifact::{ARTIFACT_CHUNK_BYTES, is_sha256, relative_parts};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod archive;
mod export;
mod files;
mod folders;
mod notice;
mod receiver;
mod selection;
mod store;
mod transfer;
pub use archive::Packed;
pub use export::{ExportCommand, ExportReply, ExportRequest, Exported, Exports};
pub use folders::{Folders, Unsent, in_place, is_folder, sendable};
pub use notice::left_out;
pub use selection::{Excluded, Problem, Selection, Skip, sensitive};
pub use store::{Received, Store, StoredItem, StoredStatus};
pub use transfer::{Answer, Delivered, Progress, Sink, Source, Timing, deliver, transfer_id};

impl From<std::io::Error> for Refusal {
    fn from(_: std::io::Error) -> Self {
        Self::Io
    }
}

/// Leave the same volume headroom as web uploads on both sides of a transfer.
fn check_space((free, total): (u64, u64), reserved: u64, required: u64) -> Result<(), Refusal> {
    let keep = (total / 100).clamp(512 * 1024 * 1024, 2 * 1024 * 1024 * 1024);
    let available = free.saturating_sub(keep).saturating_sub(reserved);
    if required > available {
        return Err(Refusal::InsufficientSpace {
            required,
            available,
        });
    }
    Ok(())
}

fn owner(caller: &crate::ipc::Caller) -> Result<(), Refusal> {
    caller
        .desktop_window()
        .map(|_| ())
        .ok_or(Refusal::AccessDenied)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Refusal::Io)?
}

/// For a private staging directory. Only publish on success.
pub async fn unpack(
    file: std::fs::File,
    offer: Offer,
    root: std::path::PathBuf,
) -> Result<(), Refusal> {
    blocking(move || archive::extract(file, &offer, &root, &Default::default()).map(drop)).await
}

pub(super) const CAPABILITY: &str = "attachmentManifestV1";
pub const MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub const MAX_ENTRIES: u64 = 100_000;
pub const PART_BYTES: u64 = ARTIFACT_CHUNK_BYTES;

pub(super) fn advertised(hello: &Value) -> bool {
    hello.get(CAPABILITY) == Some(&Value::Bool(true))
}

/// Check the actual link again on reconnect. Contract negotiation does not register a receiver:
/// only an explicit Ready reply authorizes parts. An unknown begin method requires an update.
pub fn require_contract(link: u64) -> Result<(), Refusal> {
    match super::state().links.get(&link) {
        None => Err(Refusal::Disconnected),
        Some(peer) if peer.attachment_manifest => Ok(()),
        Some(_) => Err(Refusal::UpdateRequired),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "reason",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Refusal {
    UpdateRequired,
    Disconnected,
    AccessDenied,
    InvalidManifest,
    LimitExceeded { totals: Totals },
    UnsafePath,
    UnsupportedName,
    NameCollision,
    Link,
    FileInUse,
    SourceChanged,
    InsufficientSpace { required: u64, available: u64 },
    SpaceUnknown,
    TemporarySpaceUnknown { required: u64 },
    NothingToSend { omitted: Omissions },
    OutOfOrder { expected: u64 },
    Integrity,
    RestartRequired,
    Cancelled,
    Io,
}

impl Refusal {
    /// A peer with only the manifest contract may still lack the receiving service.
    pub fn from_peer_code(code: &str) -> Self {
        match code {
            "unsupported" => Self::UpdateRequired,
            // A reconnected host reopens its tabs only after the link is up.
            "remote_offline" | "remote_timeout" | "timeout" | "unknown_tab" => Self::Disconnected,
            "access_denied" | "remote_blocked" => Self::AccessDenied,
            _ => Self::Io,
        }
    }

    /// Only an explicit lack of support is an update request. A dropped link can be retried.
    pub fn update_notice(&self) -> Option<&'static str> {
        matches!(self, Self::UpdateRequired)
            .then_some("Update Momo on both computers before sending these attachments.")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Entry {
    Directory {
        path: String,
    },
    File {
        path: String,
        bytes: u64,
        sha256: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Totals {
    pub entries: u64,
    pub bytes: u64,
}

impl Totals {
    /// Count the whole batch, including repeated file contents at distinct paths. Lexical checks
    /// here do not replace target filesystem collision checks or opening each component without links.
    pub fn add(&mut self, entry: &Entry) -> Result<(), Refusal> {
        let (path, bytes) = match entry {
            Entry::Directory { path } => (path, 0),
            Entry::File {
                path,
                bytes,
                sha256,
            } => {
                if !is_sha256(sha256) {
                    return Err(Refusal::InvalidManifest);
                }
                (path, *bytes)
            }
        };
        if relative_parts(path).is_none() {
            return Err(Refusal::UnsafePath);
        }
        let next = Self {
            entries: self.entries.saturating_add(1),
            bytes: self.bytes.saturating_add(bytes),
        };
        next.check()?;
        *self = next;
        Ok(())
    }

    pub fn check(self) -> Result<(), Refusal> {
        if self.entries > MAX_ENTRIES || self.bytes > MAX_BYTES {
            Err(Refusal::LimitExceeded { totals: self })
        } else if self.entries == 0 {
            Err(Refusal::InvalidManifest)
        } else {
            Ok(())
        }
    }
}

/// Both sides display this summary with the message. No sender-supplied flag grants access to secrets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Omissions {
    pub secrets: u64,
    pub regenerable: u64,
    pub links: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Offer {
    pub totals: Totals,
    pub omitted: Omissions,
    pub archive_bytes: u64,
    pub sha256: String,
}

impl Offer {
    /// Reserve both representations before accepting. The store also charges allocated space,
    /// other outstanding reservations and filesystem overhead on the destination volume.
    pub fn required_bytes(&self) -> Result<u64, Refusal> {
        self.totals.check()?;
        if !is_sha256(&self.sha256) || self.archive_bytes == 0 {
            return Err(Refusal::InvalidManifest);
        }
        self.archive_bytes
            .checked_add(self.totals.bytes)
            .ok_or(Refusal::InvalidManifest)
    }

    /// Check the compressed stream before opening the archive.
    pub fn verify_archive(&self, received: u64, digest: &str) -> Result<(), Refusal> {
        self.required_bytes()?;
        if received != self.archive_bytes || digest != self.sha256 {
            return Err(Refusal::Integrity);
        }
        Ok(())
    }

    /// Only publish after checking each file and re-counting actual output.
    pub fn verify_output(&self, extracted: Totals) -> Result<(), Refusal> {
        extracted.check()?;
        if extracted != self.totals {
            return Err(Refusal::Integrity);
        }
        Ok(())
    }
}

/// An immutable id belongs to exactly one offer on that sender and destination.
/// A repeated Begin returns its existing offset or receipt. Resume must match the original
/// offer exactly. A missing partial returns RestartRequired. Cancel only discards partials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub command: Command,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "op",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Command {
    Begin {
        offer: Offer,
    },
    Resume {
        offer: Offer,
    },
    Part {
        offset: u64,
        data_base64: String,
        sha256: String,
    },
    Finish,
    Cancel,
}

impl Request {
    /// Reject incompatible peers before preparing a new transfer or resuming one.
    pub fn begin(link: u64, id: String, offer: Offer, resume: bool) -> Result<Self, Refusal> {
        require_contract(link)?;
        let command = if resume {
            Command::Resume { offer }
        } else {
            Command::Begin { offer }
        };
        let request = Self { id, command };
        request.validate()?;
        Ok(request)
    }

    pub fn validate(&self) -> Result<(), Refusal> {
        if !super::handoff::valid_id(&self.id) {
            return Err(Refusal::InvalidManifest);
        }
        match &self.command {
            Command::Begin { offer } | Command::Resume { offer } => {
                offer.required_bytes()?;
            }
            Command::Part {
                data_base64,
                sha256,
                ..
            } => {
                if data_base64.is_empty()
                    || data_base64.len() as u64 > PART_BYTES.div_ceil(3) * 4
                    || !is_sha256(sha256)
                {
                    return Err(Refusal::Integrity);
                }
            }
            Command::Finish | Command::Cancel => {}
        }
        Ok(())
    }

    /// Decode only the next bounded part. Acknowledge the new offset after its write succeeds.
    pub fn part_bytes(&self, offer: &Offer, expected: u64) -> Result<Vec<u8>, Refusal> {
        self.validate()?;
        let Command::Part {
            offset,
            data_base64,
            sha256,
        } = &self.command
        else {
            return Err(Refusal::InvalidManifest);
        };
        if *offset != expected {
            return Err(Refusal::OutOfOrder { expected });
        }
        let bytes = STANDARD
            .decode(data_base64)
            .map_err(|_| Refusal::Integrity)?;
        let len = bytes.len() as u64;
        if len > PART_BYTES
            || expected
                .checked_add(len)
                .is_none_or(|end| end > offer.archive_bytes)
            || crate::sha256_hex(&bytes) != *sha256
        {
            return Err(Refusal::Integrity);
        }
        Ok(bytes)
    }
}

/// The request id on the link correlates the reply. Received offsets count compressed bytes.
/// Extracting answers any request while the receiver still unpacks. The sender asks Finish again.
/// Complete identifies the durable receipt by the transfer id, including on a lost final reply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum Reply {
    Ready { received: u64 },
    Extracting { written: u64 },
    Complete { sha256: String, omitted: Omissions },
    Cancelled,
    Refused { error: Refusal },
}

impl Reply {
    /// Validate a begin/resume acknowledgement before seeking or reporting a prior delivery.
    /// A completed retry also has to acknowledge the same omissions as the original.
    pub fn resume_offset(&self, offer: &Offer) -> Result<Option<u64>, Refusal> {
        offer.required_bytes()?;
        match self {
            Self::Ready { received } if *received <= offer.archive_bytes => Ok(Some(*received)),
            Self::Complete { sha256, omitted }
                if sha256 == &offer.sha256 && *omitted == offer.omitted =>
            {
                Ok(None)
            }
            Self::Cancelled => Err(Refusal::Cancelled),
            Self::Refused { error } => Err(error.clone()),
            _ => Err(Refusal::Integrity),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod folder_tests;
