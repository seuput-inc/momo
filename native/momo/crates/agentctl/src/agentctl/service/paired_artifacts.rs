//! The item owner's ledger of result artifacts recalled from a paired execution host (item 71, wave 5). Kept in
//! `<userData>/paired-artifacts.json` (0600, written whole on each change) with the bytes by content address in
//! `<userData>/paired-artifacts/blobs/`.
//!
//! - **Dispatch fence**: a managed open on a paired computer is one dispatch: the item's immutable effect key, its
//!   generation and the execution host (`begin`, when the owner accepts the open, idempotent by request). A newer
//!   generation supersedes it; a released or closed item cancels it (`observe`, from the item store each time). Only
//!   an active dispatch may bring bytes in, checked before the transfer, between its parts and again right before
//!   the bytes are kept, so a result that arrives after a cancel or a newer generation is refused and never kept.
//! - **Artifact**: stable id (`art-` and 32 hex of the dispatch, name and SHA-256), SHA-256, size, the source
//!   device, dispatch, item and generation, and the devices it is shared with (`scope`, none at first). The bytes are
//!   staged by `remotebytes::artifact::Incoming` and kept only when their size and hash are what the host declared.
//! - **Recall**: `revoke` marks the record revoked (it stays listed) and removes the bytes no other active artifact
//!   names; every later read of it by a peer is refused `artifact_revoked`, and a device outside the scope is refused
//!   `artifact_denied`. A read verifies the bytes against the hash again.
//!
//! Lock order: `items` before `artifacts`, never the other way round.

use crate::relock::Relock;
use std::future::Future;
use std::path::{Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::AgentControl;
use super::fail::{Fail, R, fail};
use crate::agentctl::journal::attachments::sha256_hex;
use crate::remotebytes::artifact::{
    self, ARTIFACT_CHUNK_BYTES, ARTIFACT_MAX_BYTES, Incoming, Refused,
};

/// The most of an artifact the owner's preview shows.
const PREVIEW_BYTES: usize = 64 * 1024;
/// Settled dispatches kept with no artifact (an active one and one an artifact names are always kept).
const SETTLED_KEPT: usize = 500;

pub fn refused(refusal: Refused) -> Fail {
    Fail::Other {
        message: refusal.message,
        code: Some(refusal.code.into()),
    }
}

fn coded(code: &str, message: impl Into<String>) -> Fail {
    Fail::Other {
        message: message.into(),
        code: Some(code.into()),
    }
}

fn stale(message: impl Into<String>) -> Fail {
    coded("artifact_stale", message)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DispatchState {
    Active,
    Cancelled,
    /// By this generation.
    Superseded(u64),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dispatch {
    /// The item's effect key for this open: 32 hex, never reused.
    pub id: String,
    /// The request that began it; a retry of the same request is the same dispatch.
    pub request: String,
    pub item: String,
    pub generation: u64,
    /// The execution host.
    pub device: String,
    pub state: DispatchState,
    pub at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artifact {
    pub id: String,
    /// Its path in the worker's worktree on the host.
    pub name: String,
    pub sha256: String,
    pub size: u64,
    /// The computer it came from.
    pub device: String,
    pub dispatch: String,
    pub item: String,
    pub generation: u64,
    /// The paired devices that may read it.
    #[serde(default)]
    pub scope: Vec<String>,
    #[serde(default)]
    pub revoked: Option<f64>,
    pub at: f64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Rows {
    #[serde(default)]
    dispatches: Vec<Dispatch>,
    #[serde(default)]
    artifacts: Vec<Artifact>,
}

/// An item's holder as its store has it now: what keeps a dispatch active.
#[derive(Clone, Debug)]
pub struct Live {
    pub generation: u64,
    pub device: Option<String>,
    pub effect_key: String,
    pub accepted_tab: Option<String>,
}

pub fn artifact_id(dispatch: &str, name: &str, sha256: &str) -> String {
    let digest = sha256_hex(json!([dispatch, name, sha256]).to_string().as_bytes());
    format!("art-{}", &digest[..32])
}

fn is_key(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub struct Ledger {
    file: Option<PathBuf>,
    dir: Option<PathBuf>,
    /// None: the file is there and cannot be read, so nothing is let in or out.
    rows: Option<Rows>,
}

impl Ledger {
    /// The ledger beside the items file (`None`: in memory, with nowhere to keep bytes).
    pub fn new(items_file: Option<&Path>) -> Ledger {
        let file = items_file.map(|f| f.with_file_name("paired-artifacts.json"));
        let dir = items_file.map(|f| f.with_file_name("paired-artifacts"));
        let rows = match &file {
            None => Some(Rows::default()),
            Some(file) => match std::fs::read(file) {
                Ok(bytes) => serde_json::from_slice(&bytes).ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Rows::default()),
                Err(_) => None,
            },
        };
        if let Some(dir) = &dir {
            artifact::sweep_incoming(dir);
        }
        Ledger { file, dir, rows }
    }

    fn rows(&self) -> R<&Rows> {
        self.rows.as_ref().ok_or_else(|| {
            coded(
                "artifact_unavailable",
                "The artifact ledger is unavailable.",
            )
        })
    }

    pub fn dir(&self) -> R<PathBuf> {
        self.rows()?;
        self.dir
            .clone()
            .ok_or_else(|| coded("artifact_unavailable", "This computer keeps no artifacts."))
    }

    /// Applies `change` to a copy and keeps it only once the file holds it.
    fn change<T>(&mut self, change: impl FnOnce(&mut Rows) -> R<T>) -> R<T> {
        let mut next = self.rows()?.clone();
        let result = change(&mut next)?;
        if let Some(file) = &self.file {
            let bytes = serde_json::to_vec(&next).map_err(|e| Fail::other(e.to_string()))?;
            crate::disk::saves::SAVES
                .commit(file, &bytes, 0o600)
                .map_err(|e| coded("artifact_unavailable", e.message))?;
        }
        self.rows = Some(next);
        Ok(result)
    }

    /// Records the dispatch `id` of `item`'s generation `generation` to `device`. Answers whether it is new: a retry of
    /// the same request (a link that dropped before its answer) is the same dispatch and starts nothing again.
    pub fn begin(
        &mut self,
        request: &str,
        item: &str,
        generation: u64,
        device: &str,
        id: &str,
        now: f64,
    ) -> R<bool> {
        if request.is_empty()
            || item.is_empty()
            || device.is_empty()
            || generation == 0
            || !is_key(id)
        {
            return fail("Invalid paired dispatch.");
        }
        let rows = self.rows()?;
        if let Some(known) = rows.dispatches.iter().find(|d| d.request == request) {
            if known.id != id
                || known.item != item
                || known.generation != generation
                || known.device != device
            {
                return fail(
                    "request_conflict: this dispatch request already names another dispatch.",
                );
            }
            return match known.state {
                DispatchState::Active => Ok(false),
                DispatchState::Cancelled => Err(stale("The dispatch was cancelled.")),
                DispatchState::Superseded(by) => Err(stale(format!(
                    "The dispatch was superseded by generation {by}."
                ))),
            };
        }
        if rows.dispatches.iter().any(|d| d.id == id) {
            return fail("request_conflict: this dispatch already belongs to another request.");
        }
        if let Some(newer) = rows
            .dispatches
            .iter()
            .filter(|d| d.item == item && d.generation >= generation)
            .map(|d| d.generation)
            .max()
        {
            return Err(stale(format!(
                "Generation {generation} is stale: the item already dispatched generation {newer}."
            )));
        }
        self.change(|rows| {
            for older in rows.dispatches.iter_mut().filter(|d| d.item == item) {
                if older.state == DispatchState::Active {
                    older.state = DispatchState::Superseded(generation);
                }
            }
            rows.dispatches.push(Dispatch {
                id: id.to_owned(),
                request: request.to_owned(),
                item: item.to_owned(),
                generation,
                device: device.to_owned(),
                state: DispatchState::Active,
                at: now,
            });
            trim(rows);
            Ok(true)
        })
    }

    /// Settles every active dispatch of `item` its holder no longer matches: superseded by a newer generation,
    /// otherwise cancelled (released, closed or gone).
    pub fn observe(&mut self, item: &str, live: Option<&Live>) -> R<()> {
        let settle = |d: &Dispatch| -> Option<DispatchState> {
            if d.item != item || d.state != DispatchState::Active {
                return None;
            }
            match live {
                Some(live)
                    if live.generation == d.generation
                        && live.effect_key == d.id
                        && live.device.as_deref() == Some(d.device.as_str()) =>
                {
                    None
                }
                Some(live) if live.generation > d.generation => {
                    Some(DispatchState::Superseded(live.generation))
                }
                _ => Some(DispatchState::Cancelled),
            }
        };
        if !self.rows()?.dispatches.iter().any(|d| settle(d).is_some()) {
            return Ok(());
        }
        self.change(|rows| {
            for d in &mut rows.dispatches {
                if let Some(state) = settle(d) {
                    d.state = state;
                }
            }
            Ok(())
        })
    }

    /// The dispatch, when bytes of `generation` from `device` may still come in under it.
    pub fn fence(&self, id: &str, generation: u64, device: &str) -> R<Dispatch> {
        let Some(d) = self.rows()?.dispatches.iter().find(|d| d.id == id) else {
            return Err(stale("Unknown dispatch: its result is not accepted."));
        };
        if d.device != device {
            return Err(coded(
                "artifact_denied",
                "access denied: another computer runs this dispatch.",
            ));
        }
        if d.generation != generation {
            return Err(stale(format!(
                "A result of generation {generation} arrived for generation {}.",
                d.generation
            )));
        }
        match d.state {
            DispatchState::Active => Ok(d.clone()),
            DispatchState::Cancelled => Err(stale(
                "The dispatch was cancelled: its late result is refused.",
            )),
            DispatchState::Superseded(by) => Err(stale(format!(
                "The dispatch was superseded by generation {by}: its late result is refused."
            ))),
        }
    }

    /// Keeps what `incoming` staged as an artifact of dispatch `dispatch`, after checking once more, under the
    /// ledger's lock, that the item still holds that dispatch. A refusal leaves nothing staged or kept.
    pub fn keep(
        &mut self,
        item: &str,
        live: Option<&Live>,
        dispatch: &Dispatch,
        name: &str,
        incoming: Incoming,
        now: f64,
    ) -> R<Artifact> {
        self.observe(item, live)?;
        let dispatch = self.fence(&dispatch.id, dispatch.generation, &dispatch.device)?;
        let dir = self.dir()?;
        let id = artifact_id(&dispatch.id, name, incoming.sha256());
        if let Some(known) = self.rows()?.artifacts.iter().find(|a| a.id == id) {
            if known.revoked.is_some() {
                return Err(coded(
                    "artifact_revoked",
                    "This artifact was recalled and stays revoked.",
                ));
            }
            let known = known.clone();
            incoming.finish(&dir).map_err(refused)?;
            return Ok(known);
        }
        let (sha256, size) = (incoming.sha256().to_owned(), incoming.size());
        let landed = incoming.finish(&dir).map_err(refused)?;
        let record = Artifact {
            id,
            name: name.to_owned(),
            sha256,
            size,
            device: dispatch.device.clone(),
            dispatch: dispatch.id.clone(),
            item: dispatch.item.clone(),
            generation: dispatch.generation,
            scope: Vec::new(),
            revoked: None,
            at: now,
        };
        let kept = record.clone();
        let saved = self.change(|rows| {
            rows.artifacts.push(kept);
            Ok(())
        });
        if let Err(error) = saved {
            if !self.names_blob(&record.sha256) {
                let _ = std::fs::remove_file(landed);
            }
            return Err(error);
        }
        Ok(record)
    }

    fn names_blob(&self, sha256: &str) -> bool {
        self.rows.as_ref().is_some_and(|rows| {
            rows.artifacts
                .iter()
                .any(|a| a.sha256 == sha256 && a.revoked.is_none())
        })
    }

    fn active(&self, id: &str) -> R<&Artifact> {
        let Some(found) = self.rows()?.artifacts.iter().find(|a| a.id == id) else {
            return Err(coded("artifact_denied", "access denied: no such artifact."));
        };
        if found.revoked.is_some() {
            return Err(coded("artifact_revoked", "This artifact was revoked."));
        }
        Ok(found)
    }

    fn bytes_of(&self, found: &Artifact) -> R<Vec<u8>> {
        artifact::read_verified(
            &artifact::blob_path(&self.dir()?, &found.sha256),
            &found.sha256,
        )
        .ok_or_else(|| {
            coded(
                "artifact_corrupt",
                "The artifact's bytes are missing or damaged.",
            )
        })
    }

    /// A paired device's read: only an active artifact shared with `device`, its bytes checked against the hash.
    pub fn read(&self, device: &str, id: &str) -> R<(Artifact, Vec<u8>)> {
        let found = self.active(id)?;
        if device.is_empty() || !found.scope.iter().any(|d| d == device) {
            return Err(coded(
                "artifact_denied",
                "access denied: this artifact is not shared with that computer.",
            ));
        }
        Ok((found.clone(), self.bytes_of(found)?))
    }

    /// The owner's look at an active artifact: its record and, for UTF-8 text, its first `PREVIEW_BYTES`.
    pub fn preview(&self, id: &str) -> R<Value> {
        let found = self.active(id)?;
        let bytes = self.bytes_of(found)?;
        let head = &bytes[..bytes.len().min(PREVIEW_BYTES)];
        let text = match std::str::from_utf8(head) {
            Ok(text) => Some(text),
            // A cut through a character at the preview's end still reads as text.
            Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => {
                std::str::from_utf8(&head[..e.valid_up_to()]).ok()
            }
            Err(_) => None,
        };
        Ok(json!({"artifact": found, "text": text, "truncated": bytes.len() > PREVIEW_BYTES}))
    }

    pub fn share(&mut self, id: &str, device: &str) -> R<Artifact> {
        if device.is_empty() {
            return fail("Select a paired computer to share with.");
        }
        let found = self.active(id)?;
        if found.scope.iter().any(|d| d == device) {
            return Ok(found.clone());
        }
        self.change(|rows| {
            let a = rows
                .artifacts
                .iter_mut()
                .find(|a| a.id == id)
                .expect("checked above");
            a.scope.push(device.to_owned());
            Ok(a.clone())
        })
    }

    /// Recalls an artifact: revoked from now on for every reader, its bytes gone unless another active artifact
    /// names them. Revoking twice answers the same record.
    pub fn revoke(&mut self, id: &str, now: f64) -> R<Artifact> {
        let Some(found) = self.rows()?.artifacts.iter().find(|a| a.id == id) else {
            return fail("No such artifact.");
        };
        if found.revoked.is_some() {
            return Ok(found.clone());
        }
        let revoked = self.change(|rows| {
            let a = rows
                .artifacts
                .iter_mut()
                .find(|a| a.id == id)
                .expect("checked above");
            a.revoked = Some(now);
            Ok(a.clone())
        })?;
        if !self.names_blob(&revoked.sha256)
            && let Some(dir) = &self.dir
        {
            let _ = std::fs::remove_file(artifact::blob_path(dir, &revoked.sha256));
        }
        Ok(revoked)
    }

    /// The artifacts of `item` (all with None), newest first, each with its dispatch's state.
    pub fn list(&self, item: Option<&str>) -> R<Vec<Value>> {
        let rows = self.rows()?;
        Ok(rows
            .artifacts
            .iter()
            .rev()
            .filter(|a| item.is_none_or(|item| a.item == item))
            .map(|a| {
                let state = rows
                    .dispatches
                    .iter()
                    .find(|d| d.id == a.dispatch)
                    .map(|d| &d.state);
                let mut value = json!(a);
                value["dispatchState"] = json!(state);
                value
            })
            .collect())
    }
}

/// Keeps every active dispatch and every one an artifact names, and the newest `SETTLED_KEPT` of the rest.
fn trim(rows: &mut Rows) {
    let named: std::collections::HashSet<String> =
        rows.artifacts.iter().map(|a| a.dispatch.clone()).collect();
    let mut settled = rows
        .dispatches
        .iter()
        .filter(|d| d.state != DispatchState::Active && !named.contains(&d.id))
        .count();
    rows.dispatches.retain(|d| {
        if settled > SETTLED_KEPT && d.state != DispatchState::Active && !named.contains(&d.id) {
            settled -= 1;
            false
        } else {
            true
        }
    });
}

/// One read the host answered: the file's size, its SHA-256 on the read from offset 0, and bytes from `offset`.
#[derive(Debug)]
pub struct Chunk {
    pub size: u64,
    pub sha256: Option<String>,
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// Brings an artifact in part by part through `fetch` (one request to the host each), with the fence checked
/// before every part. Any refusal, a link that drops (`fetch` failing) or a host whose file changed meanwhile drops
/// the staged bytes. The caller keeps the result with `Ledger::keep`, which checks the fence once more.
pub async fn pull<F, Fut>(dir: &Path, fence: impl Fn() -> R<()>, mut fetch: F) -> R<Incoming>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = R<Chunk>>,
{
    fence()?;
    let first = fetch(0).await?;
    let Some(sha256) = first.sha256.as_deref().filter(|_| first.offset == 0) else {
        return Err(coded(
            "artifact_corrupt",
            "The host declared no SHA-256 for the artifact.",
        ));
    };
    if first.size > ARTIFACT_MAX_BYTES {
        return Err(coded("file_too_large", "The artifact is too large"));
    }
    let mut incoming = Incoming::start(dir, first.size, sha256).map_err(refused)?;
    incoming.append(0, &first.bytes).map_err(refused)?;
    while incoming.received() < incoming.size() {
        fence()?;
        let next = fetch(incoming.received()).await?;
        if next.size != incoming.size() || next.bytes.is_empty() {
            return Err(coded(
                "artifact_corrupt",
                "The artifact changed on the host while it was read.",
            ));
        }
        incoming.append(next.offset, &next.bytes).map_err(refused)?;
    }
    fence()?;
    Ok(incoming)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostChunk {
    item: String,
    generation: u64,
    effect_key: String,
    size: u64,
    // The host sends an explicit null on subsequent parts.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    sha256: Option<String>,
    offset: u64,
    data_base64: String,
}

impl HostChunk {
    /// `ItemArtifactPart` in remote/item-work.ts, including JS safe integers and the
    /// lowercase session tag. Validate every part before checking the live dispatch.
    fn validate(&self) -> R<()> {
        const MAX_SAFE: u64 = 9_007_199_254_740_991;
        if self.item.is_empty()
            || self.item.encode_utf16().count() > 200
            || !(1..=MAX_SAFE).contains(&self.generation)
            || !is_key(&self.effect_key)
            || self.effect_key.bytes().any(|c| c.is_ascii_uppercase())
            || self.size > MAX_SAFE
            || self.offset > MAX_SAFE
            || self
                .sha256
                .as_deref()
                .is_some_and(|hash| !artifact::is_sha256(hash))
        {
            return Err(coded(
                "artifact_corrupt",
                "The host sent an invalid artifact part.",
            ));
        }
        Ok(())
    }
}

impl AgentControl {
    /// The item's live holder, as its store has it now (None: closed, released or gone).
    pub(super) fn live_work(&self, item: &str) -> Option<Live> {
        let store = self.items();
        let work = store
            .get(item)
            .filter(|i| i.is_open())?
            .work
            .as_ref()
            .filter(|w| w.authorized())?;
        Some(Live {
            generation: work.generation,
            device: work.device.clone(),
            effect_key: work.effect_key.clone(),
            accepted_tab: work.accepted_tab.clone(),
        })
    }

    /// The owner recalls `name` of `item`'s paired worker: its host reads it inside the worker's worktree, this
    /// computer checks size and SHA-256 and keeps it, only while the item still holds that dispatch.
    pub(super) async fn recall_artifact(&self, item: &str, name: &str) -> R<Artifact> {
        if artifact::safe_parts(name).is_none() {
            return Err(coded(
                "artifact_denied",
                "access denied: name a file inside the worker's worktree.",
            ));
        }
        let live = self
            .live_work(item)
            .ok_or_else(|| stale("The item has no worker to recall from."))?;
        let Some(device) = live.device.clone() else {
            return fail("The item's worker runs on this computer: its files are already here.");
        };
        let Some(tab) = live.accepted_tab.clone() else {
            return fail("The paired worker has not started yet.");
        };
        let (dispatch, dir) = {
            let mut ledger = self.artifacts.relock();
            ledger.begin(
                &live.effect_key,
                item,
                live.generation,
                &device,
                &live.effect_key,
                self.now(),
            )?;
            let dispatch = ledger.fence(&live.effect_key, live.generation, &device)?;
            (dispatch, ledger.dir()?)
        };
        let fence = || {
            let now = self.live_work(item);
            let mut ledger = self.artifacts.relock();
            ledger.observe(item, now.as_ref())?;
            ledger
                .fence(&dispatch.id, dispatch.generation, &dispatch.device)
                .map(|_| ())
        };
        let incoming = pull(&dir, fence, |offset| {
            let params = json!({
                "itemTab": tab, "path": name, "offset": offset, "length": ARTIFACT_CHUNK_BYTES,
            });
            let dispatch = &dispatch;
            async move {
                let answer: HostChunk = self
                    .host
                    .peer(&dispatch.device, "host.item.artifact", params, Some(60_000))
                    .await?;
                answer.validate()?;
                // What the host's receipt holds must be this very dispatch: a reopened worker of a newer generation
                // never answers for an older one.
                if answer.item != dispatch.item
                    || answer.generation != dispatch.generation
                    || answer.effect_key != dispatch.id
                {
                    return Err(stale("The host answered for another dispatch."));
                }
                if answer.offset != offset {
                    return Err(coded("artifact_corrupt", "The host answered another part."));
                }
                Ok(Chunk {
                    size: answer.size,
                    sha256: answer.sha256,
                    offset: answer.offset,
                    bytes: base64::engine::general_purpose::STANDARD
                        .decode(answer.data_base64)
                        .map_err(|_| coded("artifact_corrupt", "The host sent no valid base64."))?,
                })
            }
        })
        .await?;
        let now = self.live_work(item);
        self.artifacts
            .relock()
            .keep(item, now.as_ref(), &dispatch, name, incoming, self.now())
    }

    /// `BOTS_COMMAND` `artifacts`, `artifactRecall`, `artifactPreview`, `artifactShare`, `artifactRevoke`: the owner's
    /// own artifacts only (a paired device's `host.bots.command` never reaches here: `FROM_DEVICE` omits them).
    pub(super) async fn artifacts_command(&self, request: &Value) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        match text("action") {
            "artifacts" => {
                let item = text("id");
                if item.is_empty() {
                    return fail("Name the item whose artifacts to list.");
                }
                let live = self.live_work(item);
                let mut ledger = self.artifacts.relock();
                ledger.observe(item, live.as_ref())?;
                let holder = live.filter(|l| l.device.is_some()).map(|l| {
                    json!({"device": l.device, "generation": l.generation, "dispatch": l.effect_key})
                });
                Ok(json!({"artifacts": ledger.list(Some(item))?, "holder": holder}))
            }
            "artifactRecall" => {
                Ok(json!({"artifact": self.recall_artifact(text("id"), text("path")).await?}))
            }
            "artifactPreview" => self.artifacts.relock().preview(text("artifact")),
            "artifactShare" => {
                let device = text("device");
                if self.host.state().device(device).is_none() {
                    return fail("Select a paired computer by its id.");
                }
                Ok(json!({"artifact": self.artifacts.relock().share(text("artifact"), device)?}))
            }
            "artifactRevoke" => Ok(
                json!({"artifact": self.artifacts.relock().revoke(text("artifact"), self.now())?}),
            ),
            other => fail(format!("No artifact action {other}.")),
        }
    }

    /// A paired device's read of an artifact shared with it (`host.artifacts.read`; `device` is the link's
    /// authenticated peer, never a parameter it sent).
    pub(super) fn read_shared_artifact(&self, device: &str, id: &str) -> R<Value> {
        let (found, bytes) = self.artifacts.relock().read(device, id)?;
        Ok(json!({
            "artifact": found,
            "dataBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
        }))
    }
}

#[cfg(test)]
#[path = "paired_artifacts_tests.rs"]
mod tests;
