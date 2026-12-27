//! A private, ordinary Git repository holds only Markdown. Search state is
//! disposable. The publication journal and proposal receipts are durable.

pub mod curator;
mod firewall;
mod git;
mod inbox;
mod index;
mod repository;
mod service;
mod storage;
mod sync;
mod templates;
mod watch;

pub use service::{Authority, Changes, Channel, HomeRepo};

/// Recheck metadata decoded from a skill before exposing it to another lane.
pub fn validate_skill_text(text: &str) -> Result<()> {
    firewall::validate_text(text)
}

use serde::{Deserialize, Serialize};
use storage::open_database;

pub type Result<T> = std::result::Result<T, Error>;

/// The only errors that cross the page or agent boundary. Raw stderr,
/// filesystem paths, credentials and rejected content never cross it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    NotConnected,
    AuthRequired,
    Forbidden,
    Offline,
    IndexRebuilding,
    RevisionConflict,
    InvalidPath,
    SecretDetected,
    TooLarge,
    RemoteRejected,
    DiskFull,
    CuratorBusy,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotConnected => "not_connected",
            Self::AuthRequired => "auth_required",
            Self::Forbidden => "forbidden",
            Self::Offline => "offline",
            Self::IndexRebuilding => "index_rebuilding",
            Self::RevisionConflict => "revision_conflict",
            Self::InvalidPath => "invalid_path",
            Self::SecretDetected => "secret_detected",
            Self::TooLarge => "too_large",
            Self::RemoteRejected => "remote_rejected",
            Self::DiskFull => "disk_full",
            Self::CuratorBusy => "curator_busy",
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            ErrorKind::AlreadyExists => Self::RevisionConflict,
            ErrorKind::PermissionDenied => Self::Forbidden,
            _ => Self::InvalidPath,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode;
        match error.sqlite_error_code() {
            Some(ErrorCode::DiskFull) => Self::DiskFull,
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::CuratorBusy,
            Some(ErrorCode::ConstraintViolation) => Self::RevisionConflict,
            _ => Self::IndexRebuilding,
        }
    }
}
