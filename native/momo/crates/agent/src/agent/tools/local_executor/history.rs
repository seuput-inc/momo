//! Bounded read receipts. Store a content fingerprint, never file contents.
use crate::relock::Relock;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default)]
pub(super) struct History(Arc<Mutex<VecDeque<Receipt>>>);

#[derive(Debug)]
struct Receipt {
    scope: String,
    path: PathBuf,
    digest: String,
}

pub(super) struct Reads {
    pub(super) history: History,
    pub(super) scope: String,
}

const NEED_READ: &str = "Use read_file on the current file before writing or editing it";

impl Reads {
    pub(super) fn remember(&self, path: &Path, bytes: &[u8]) {
        let digest = crate::sha256_hex(bytes);
        let mut receipts = self.history.0.relock();
        receipts.retain(|r| r.scope != self.scope || r.path != path);
        if receipts.len() >= 1024 {
            receipts.pop_front();
        }
        receipts.push_back(Receipt {
            scope: self.scope.clone(),
            path: path.into(),
            digest,
        });
    }

    pub(super) fn original(&self, path: &Path, limit: usize) -> Result<String, String> {
        let digest = self
            .history
            .0
            .relock()
            .iter()
            .find(|r| r.scope == self.scope && r.path == path)
            .map(|r| r.digest.clone())
            .ok_or(NEED_READ)?;
        let mut text = String::new();
        File::open(path)
            .and_then(|f| {
                f.take((limit as u64).saturating_add(1))
                    .read_to_string(&mut text)
            })
            .map_err(|e| format!("Cannot verify existing file: {e}"))?;
        if text.len() > limit || crate::sha256_hex(text.as_bytes()) != digest {
            return Err(NEED_READ.into());
        }
        Ok(text)
    }
}
