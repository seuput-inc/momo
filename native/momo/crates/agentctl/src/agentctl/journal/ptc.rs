//! Write plans get a receipt before their first child runs. An interrupted
//! receipt is never resumed speculatively. Neither arguments nor public tool
//! transcripts belong in this journal.
use super::{
    attachments::sha256_hex,
    call_journal::{CALL_JOURNAL_MAX, CALL_JOURNAL_TTL_MS},
    write_text,
};
use crate::agentctl::service::types::ToolOutcome;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub(crate) fn hash(value: &Value) -> String {
    sha256_hex(value.to_string().as_bytes())
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Saved {
    pub result: ToolOutcome,
    pub sessions: Visibility,
}

/// Private provenance. Never serialize a transport, credential or tool arguments.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Sources {
    /// Older searches did not attest to skipped servers. Their empty set
    /// cannot prove that the search returned no configured servers.
    #[serde(default)]
    pub mcp_complete: bool,
    /// Digests of the host-approved servers used by discovery and calls.
    #[serde(default)]
    pub mcp: BTreeSet<String>,
    /// Session id, owning device and path observed together during recall.
    #[serde(default)]
    pub recalled: BTreeSet<(String, Option<String>, String)>,
}

/// Keep the address of stored results across relaunch. The in-memory list
/// cache alone cannot be trusted to remember a row when an ACK is retried.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Visibility {
    /// None distinguishes old receipts without evidence from an empty search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Sources>,
    pub ids: HashSet<String>,
    pub stored: HashSet<(Option<String>, String)>,
    /// Confirmed deletes by this plan, retained for replay. Only a missing
    /// row can be explained by a delete, never a currently hidden row.
    #[serde(default)]
    pub deleted: HashSet<(Option<String>, String)>,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    call: String,
    request: Option<String>,
    fingerprint: String,
    /// Derived child id to SHA-256 of the actual, resolved tool arguments.
    steps: BTreeMap<String, String>,
    at: f64,
    result: Option<Saved>,
}

pub(crate) struct Journal {
    file: Option<PathBuf>,
    entries: Option<Vec<Receipt>>,
}

pub(crate) struct Identity {
    call: String,
    request: Option<String>,
    fingerprint: String,
}
impl Identity {
    pub fn new(
        device: Option<&str>,
        session: &str,
        parent: &str,
        request: Option<&str>,
        mut args: Value,
    ) -> Self {
        args.sort_all_objects();
        let scoped = |kind, id: &str| {
            hash(&serde_json::json!([
                "momo.ptc.v1",
                device,
                session,
                kind,
                id
            ]))
        };
        Self {
            call: scoped("call", parent),
            request: request.map(|s| scoped("request", s)),
            fingerprint: hash(&args),
        }
    }
}
impl Journal {
    pub fn new(calls: Option<&Path>) -> Self {
        let file = calls.map(|p| p.with_file_name("agent-ptc.json"));
        let entries = match &file {
            None => Some(Vec::new()),
            Some(path) => match std::fs::read(path) {
                Ok(raw) => serde_json::from_slice(&raw).ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
                Err(_) => None,
            },
        };
        Self { file, entries }
    }

    pub fn begin(
        &mut self,
        id: &Identity,
        now: f64,
        resent: bool,
        record: bool,
    ) -> Result<Option<Saved>, &'static str> {
        let entries = self.entries.as_mut().ok_or("journal_unavailable")?;
        if let Some(entry) = entries
            .iter()
            .find(|e| e.call == id.call || id.request.is_some() && id.request == e.request)
        {
            if entry.fingerprint != id.fingerprint {
                return Err("fingerprint_mismatch");
            }
            return entry.result.clone().map(Some).ok_or("unknown");
        }
        if !record {
            return Ok(None);
        }
        if resent {
            return Err("unknown");
        }
        if entries.len() >= CALL_JOURNAL_MAX {
            entries.retain(|e| e.result.is_none() || e.at >= now - CALL_JOURNAL_TTL_MS);
        }
        entries.push(Receipt {
            call: id.call.clone(),
            request: id.request.clone(),
            fingerprint: id.fingerprint.clone(),
            steps: BTreeMap::new(),
            at: now,
            result: None,
        });
        self.save()?;
        Ok(None)
    }

    pub fn step(
        &mut self,
        id: &Identity,
        child: &str,
        tool: &str,
        args: &Value,
        write: bool,
    ) -> Result<(), &'static str> {
        let entries = self.entries.as_mut().ok_or("journal_unavailable")?;
        let Some(entry) = entries.iter_mut().find(|entry| entry.call == id.call) else {
            // A pure read without a request id has no persistent effect.
            return if write {
                Err("journal_unavailable")
            } else {
                Ok(())
            };
        };
        let mut normalized = serde_json::json!([tool, args]);
        normalized.sort_all_objects();
        let fingerprint = hash(&normalized);
        if let Some(previous) = entry.steps.get(child) {
            return Err(if *previous == fingerprint {
                "unknown"
            } else {
                "fingerprint_mismatch"
            });
        }
        entry.steps.insert(child.into(), fingerprint);
        // Flush reads together with the next intent or final receipt. A write
        // must never run without its resolved fingerprint already on disk.
        if write {
            self.save()?;
        }
        Ok(())
    }

    pub fn finish(
        &mut self,
        id: &Identity,
        result: &ToolOutcome,
        sessions: Visibility,
    ) -> Result<(), &'static str> {
        let entries = self.entries.as_mut().ok_or("journal_unavailable")?;
        let entry = entries
            .iter_mut()
            .find(|e| e.call == id.call)
            .ok_or("journal_unavailable")?;
        entry.result = Some(Saved {
            result: result.clone(),
            sessions,
        });
        self.save()
    }
    fn save(&self) -> Result<(), &'static str> {
        if let Some(file) = &self.file {
            write_text(
                file,
                &serde_json::to_string(&self.entries).map_err(|_| "journal_unavailable")?,
                Some(0o600),
            )
            .map_err(|_| "journal_unavailable")?;
        }
        Ok(())
    }
}
