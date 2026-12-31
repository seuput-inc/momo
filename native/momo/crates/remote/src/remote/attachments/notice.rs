//! What the sending session reads about a transfer. Names of files belong only in text that stays
//! on the sending device.
use super::{Excluded, Omissions, Progress, Refusal, Skip, Unsent};

/// Names listed one by one before the rest is only counted.
const LISTED: usize = 40;

fn amount(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{} KiB", bytes.div_ceil(1024)),
        1_048_576..1_073_741_824 => format!("{} MiB", bytes.div_ceil(1 << 20)),
        _ => format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64),
    }
}

/// For the sender only: every name left out and why.
pub fn left_out(excluded: &[Excluded]) -> Option<String> {
    if excluded.is_empty() {
        return None;
    }
    let mut lines = vec![format!(
        "Left out ({}; only these counts reached the receiver):",
        counts(excluded.iter().map(|item| item.reason))
    )];
    lines.extend(excluded.iter().take(LISTED).map(|item| {
        let why = match item.reason {
            Skip::Secret => "may hold a secret, only the user can send it",
            Skip::Regenerable => "can be generated again",
            Skip::Link => "is a link",
        };
        format!("- {} ({why})", item.source)
    }));
    if excluded.len() > LISTED {
        lines.push(format!("- and {} more", excluded.len() - LISTED));
    }
    Some(lines.join("\n"))
}

fn counts(reasons: impl Iterator<Item = Skip>) -> String {
    let mut omitted = Omissions::default();
    reasons.for_each(|reason| omitted.count(reason));
    omitted.summary()
}

impl Omissions {
    pub(super) fn count(&mut self, reason: Skip) {
        match reason {
            Skip::Secret => self.secrets += 1,
            Skip::Regenerable => self.regenerable += 1,
            Skip::Link => self.links += 1,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Counts alone, for both sides.
    pub fn summary(&self) -> String {
        let count = |n: u64, one: &str, many: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {many}")),
        };
        [
            count(self.secrets, "possible secret", "possible secrets"),
            count(
                self.regenerable,
                "regenerable folder",
                "regenerable folders",
            ),
            count(self.links, "link", "links"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
    }
}

impl Refusal {
    /// Why nothing was sent, without a name or a path.
    pub fn reason(&self) -> String {
        match self {
            Self::UpdateRequired => {
                "Momo on both computers must be updated before a folder or a large file can be sent".into()
            }
            Self::Disconnected => "the connection to that computer was lost. It keeps the part that arrived, and sending the same again continues from there".into(),
            Self::AccessDenied => {
                "a folder or a large file must be inside the working folder of the session that sends it, and the receiving session must still be open to it".into()
            }
            Self::InvalidManifest => "its list of files could not be made or read".into(),
            Self::LimitExceeded { totals } => format!(
                "one send holds at most 10 GiB and 100,000 files and folders, and this has {} in {} or more",
                amount(totals.bytes),
                totals.entries
            ),
            Self::UnsafePath => "it is not a plain file or folder".into(),
            Self::UnsupportedName => {
                "a file name in it does not work on both macOS and Windows".into()
            }
            Self::NameCollision => {
                "two names in it would be the same file on the other computer".into()
            }
            Self::Link => "it is a link or is reached through one".into(),
            Self::FileInUse => "a file is in use. Close it and try again".into(),
            Self::SourceChanged => "a file in it changed while it was read".into(),
            Self::InsufficientSpace {
                required,
                available,
            } => format!(
                "there is not enough disk space ({} needed, {} available)",
                amount(*required),
                amount(*available)
            ),
            Self::SpaceUnknown | Self::TemporarySpaceUnknown { .. } => {
                "the free disk space could not be read".into()
            }
            Self::NothingToSend { omitted } => {
                format!("what was named may not be sent ({})", omitted.summary())
            }
            Self::OutOfOrder { .. } | Self::Integrity => {
                "what arrived did not match what was sent, so it was discarded".into()
            }
            Self::RestartRequired => {
                "the receiving computer no longer has the part that arrived. Send it again".into()
            }
            Self::Cancelled => "the transfer was cancelled".into(),
            Self::Io => "a file could not be read or written".into(),
        }
    }
}

impl Progress {
    /// One line for the running tool call. It names no file.
    pub fn text(&self) -> String {
        match self {
            Self::Packing => "Reading and packing the attachment".into(),
            Self::Sending { sent, total } => format!(
                "Sending the attachment: {} of {}",
                amount(*sent),
                amount(*total)
            ),
            Self::Unpacking { written, total } => format!(
                "The other computer checks and unpacks the attachment: {} of {}",
                amount(*written),
                amount(*total)
            ),
            Self::Reconnecting => {
                "The connection was lost. The transfer goes on once it is back".into()
            }
        }
    }
}

impl Unsent {
    /// The same with the names concerned, for the sending session only.
    pub fn local_reason(&self) -> String {
        let mut text = self.error.reason();
        for problem in self.problems.iter().take(LISTED) {
            text.push_str(&format!("\n- {}", problem.source));
        }
        if self.problems.len() > LISTED {
            text.push_str(&format!("\n- and {} more", self.problems.len() - LISTED));
        }
        if let Some(left) = left_out(&self.excluded) {
            text.push('\n');
            text.push_str(&left);
        }
        text
    }
}
