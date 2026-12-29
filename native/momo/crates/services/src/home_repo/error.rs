use serde::{Deserialize, Serialize};

use super::firewall::Blocked;

pub type Result<T> = std::result::Result<T, Error>;

/// Only the native Home tool may explain a refusal. The page, peers and
/// durable journal still receive the same generic denial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDenial {
    PeerWindow,
    SignIn,
    Repository,
    FirstSync,
    Project,
    Arguments,
}

impl From<AgentDenial> for Error {
    fn from(reason: AgentDenial) -> Self {
        Self::AgentDenied(reason)
    }
}

/// The wire and durable journal use the original code. Only authorized page
/// mutations and snapshots can additionally receive sanitized diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    NotConnected,
    AuthRequired,
    Forbidden,
    #[serde(skip)]
    AgentDenied(AgentDenial),
    /// Native tool outcomes. Never misrepresent failed evidence as a denied grant.
    NoVerifiedCheck,
    FailedCheck,
    EvidenceExpired,
    Offline,
    IndexRebuilding,
    RevisionConflict,
    InvalidPath,
    SecretDetected,
    TooLarge,
    RemoteRejected,
    DiskFull,
    CuratorBusy,
    #[serde(skip)]
    Firewall(Box<Blocked>),
}

impl Error {
    pub fn blocked(&self) -> Option<&Blocked> {
        match self {
            Self::Firewall(blocked) => Some(blocked),
            _ => None,
        }
    }

    /// Keep document reads and agent tools on the original code-only contract.
    pub(super) fn plain(self) -> Self {
        match self {
            Self::Firewall(blocked) => blocked.error(),
            other => other,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConnected => "not_connected",
            Self::AuthRequired => "auth_required",
            Self::Forbidden | Self::AgentDenied(_) => "forbidden",
            Self::NoVerifiedCheck => "no_verified_check",
            Self::FailedCheck => "failed_check",
            Self::EvidenceExpired => "evidence_expired",
            Self::Offline => "offline",
            Self::IndexRebuilding => "index_rebuilding",
            Self::RevisionConflict => "revision_conflict",
            Self::InvalidPath => "invalid_path",
            Self::SecretDetected => "secret_detected",
            Self::TooLarge => "too_large",
            Self::RemoteRejected => "remote_rejected",
            Self::DiskFull => "disk_full",
            Self::CuratorBusy => "curator_busy",
            Self::Firewall(blocked) => blocked.error().code(),
        }
    }
}

impl Serialize for Error {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.code())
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
