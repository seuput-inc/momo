//! The only place a rejected path can enter diagnostics. Even a path rejected
//! for its mode or size can itself contain a credential or personal data.
use icu_normalizer::ComposingNormalizerBorrowed;
use serde::Serialize;

use super::{Error, Result, content};

const DISPLAY_LIMIT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::home_repo) enum Reason {
    NotMarkdown,
    Hidden,
    InvalidPath,
    TooLarge,
    BatchTooLarge,
    PrivatePath,
    Personal,
    Secret,
    Symlink,
    Hardlink,
    Protected,
    OwnerOnly,
    ReadOnly,
    InvalidText,
    Collision,
    Unsupported,
}

impl Reason {
    pub fn error(self) -> Error {
        match self {
            Self::TooLarge | Self::BatchTooLarge => Error::TooLarge,
            Self::PrivatePath | Self::Personal | Self::Secret => Error::SecretDetected,
            Self::ReadOnly | Self::OwnerOnly => Error::Forbidden,
            _ => Error::InvalidPath,
        }
    }

    pub fn at(self, path: &str) -> Error {
        let mut blocked = Blocked::default();
        blocked.add(path, self);
        Error::Firewall(Box::new(blocked))
    }
}

pub(in crate::home_repo) fn display_path(path: &str) -> &str {
    if path.is_empty() || path.len() > 4096 {
        return "…";
    }
    let plain = ComposingNormalizerBorrowed::new_nfkc().normalize(path);
    if plain
        .chars()
        .any(|c| c.is_control() || content::invisible(c) || matches!(c, '\u{2028}' | '\u{2029}'))
        || plain.contains(['\\', ':', '@', '=', '%'])
        || plain
            .split('/')
            .any(|part| matches!(part.trim(), "" | "." | ".." | "~"))
        || plain.split_once('/').is_some_and(|(dir, _)| {
            dir.eq_ignore_ascii_case("users") || dir.eq_ignore_ascii_case("home")
        })
        || content::validate_text(&plain).is_err()
    {
        return "…";
    }
    path
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct File {
    path: String,
    reason: Reason,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Blocked {
    files: Vec<File>,
    total: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

impl Blocked {
    pub(in crate::home_repo) fn error(&self) -> Error {
        self.files
            .first()
            .map_or(Error::InvalidPath, |file| file.reason.error())
    }

    pub(in crate::home_repo) fn add(&mut self, path: &str, reason: Reason) {
        self.insert(File {
            path: display_path(path).to_owned(),
            reason,
        });
    }

    fn insert(&mut self, file: File) {
        self.total += 1;
        // The same order across filesystems and across the metadata and content passes.
        let at = self.files.partition_point(|entry| entry.path <= file.path);
        if at < DISPLAY_LIMIT {
            self.files.insert(at, file);
            self.files.truncate(DISPLAY_LIMIT);
        }
    }

    /// Keep scanning only policy refusals. Propagate authority changes, races,
    /// disk errors and corrupt Git responses immediately.
    pub(in crate::home_repo) fn collect(&mut self, error: Error) -> Result<()> {
        let Error::Firewall(report) = error else {
            return Err(error);
        };
        self.total += report.total - report.files.len();
        self.truncated |= report.truncated;
        for file in report.files {
            self.insert(file);
        }
        Ok(())
    }

    pub(in crate::home_repo) fn is_empty(&self) -> bool {
        self.total == 0
    }

    pub(in crate::home_repo) fn truncate(&mut self) {
        self.truncated = true;
    }

    pub(in crate::home_repo) fn finish(self) -> Result<()> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(Error::Firewall(Box::new(self)))
        }
    }
}
