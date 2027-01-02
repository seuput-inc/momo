//! The execution host's receipts. Only the authenticated owner of a receipt can use it.
use crate::agent::BackendId;
use crate::relock::Relock;
use crate::sessions::deleted;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::fail::{Fail, R, fail};
use super::types::{DeviceState, ItemOpen, WorktreeRef};
use super::{AgentControl, INSTANCES};

const NO_RECEIPT: &str = "No such peer receipt.";

pub(super) fn missing_receipt(error: &Fail) -> bool {
    // A peer tool fault can arrive as plain text or with its known code.
    matches!(error, Fail::Other { code, message }
        if code.as_deref().is_none_or(|code| code == "tool_error")
            && message.strip_prefix("[tool_error] ").unwrap_or(message) == NO_RECEIPT)
}

// The control snapshot can lag a deletion. Consult the live store too.
// An in-progress mutation blocks use but cannot retire an execution.
pub(super) fn tombstoned(state: &super::host::HostState, path: &str, device: Option<&str>) -> bool {
    state.deleted_at_path(path, device).is_some() || deleted::has_of(path, device, None)
}

fn unavailable(path: &str, tombstone: impl Fn(&str) -> bool) -> bool {
    deleted::mutating(path, None) || tombstone(path)
}

#[derive(Clone, Deserialize, Serialize)]
struct Receipt {
    peer: String,
    tab: String,
    #[serde(flatten)]
    effect: ItemOpen,
    backend: Option<BackendId>,
    worktree: Option<(String, Option<Worktree>)>,
    opened: bool,
    // Only the execution host can observe an unbound session. This path
    // fences deletion and ownership but cannot authorize a command or export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed: Option<String>,
    session: Option<String>,
    first: Option<String>,
    confirmed: bool,
    // The owner closed its finished worker. This neither deletes the session
    // nor cancels the receipt's first-delivery and generation fences.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    checkout_released: bool,
    #[serde(default)]
    aborted: bool,
}

impl Receipt {
    fn path(&self) -> Option<&str> {
        self.session.as_deref().or(self.observed.as_deref())
    }

    fn confirmed_session(&self) -> Option<&str> {
        self.session.as_deref().filter(|path| {
            !path.is_empty() && self.opened && self.confirmed && self.first.is_some()
        })
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Worktree {
    path: String,
    branch: String,
    base_cwd: String,
    #[serde(default)]
    setup_pending: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub(super) enum Step {
    Ready,
    Accept {
        effect: ItemOpen,
        backend: BackendId,
    },
    Read,
    Abort {
        #[serde(default)]
        closed: bool,
    },
    Discarded,
    Worktree {
        fingerprint: String,
    },
    TreeCreated {
        fingerprint: String,
        tree: Worktree,
    },
    Open {
        session: Option<String>,
    },
    #[serde(skip)]
    Observe {
        session: String,
    },
    Bind {
        session: String,
    },
    First {
        session: String,
        fingerprint: String,
    },
    Confirm {
        fingerprint: String,
    },
    ReleaseCheckout {
        session: String,
        tree: WorktreeRef,
    },
    // Only the local sender of this attempt can prove it never submitted.
    #[serde(skip)]
    CancelFirst {
        session: String,
        fingerprint: String,
    },
}

pub(super) struct Receipts {
    file: Option<PathBuf>,
    rows: Option<Vec<Receipt>>,
    // Read-only, additive holds. A damaged ledger never grants a command,
    // releases a worker, or gets rewritten from the partial read.
    recovery: Option<super::work::BuildUsers>,
}

impl Receipts {
    /// The owner on another computer knows the item's state. Protect its checkout even if the local
    /// worker has no tab or catalog entry, including the gap between creating a tree and opening a tab.
    pub(super) fn protect_builds(
        &self,
        users: &mut super::work::BuildUsers,
        state: &super::host::HostState,
    ) -> Option<()> {
        let Some(rows) = self.rows.as_ref() else {
            let holds = self.recovery.as_ref()?;
            users.sessions.extend(holds.sessions.iter().cloned());
            users.worktrees.extend(holds.worktrees.iter().cloned());
            users.branches.extend(holds.branches.iter().cloned());
            users.local_only = holds.local_only.clone();
            users.damaged_receipts = true;
            return Some(());
        };
        // Accept appends generations in increasing order. Review the newest of each only, including aborts.
        let mut seen = std::collections::HashSet::new();
        for row in rows.iter().rev() {
            if !seen.insert((&row.peer, &row.effect.item)) || row.aborted {
                continue;
            }
            // Confirmation alone proves only delivery. Missing tabs, a lost link
            // and an unconfirmed first prompt all leave the protection in place.
            if let Some(session) = row.confirmed_session()
                && (row.checkout_released || deleted::deleted_locally(session, row.backend))
                && !state.holds_local_worker(&row.tab, session)
            {
                continue;
            }
            users.sessions.insert(row.tab.clone());
            if let Some(path) = row.path() {
                users.sessions.insert(path.to_owned());
            }
            if let Some((_, Some(tree))) = &row.worktree {
                users.worktrees.insert(tree.path.clone());
                users.branches.insert(tree.branch.clone());
            }
        }
        Some(())
    }

    pub(super) fn new(profile_file: Option<&Path>) -> Self {
        let file = profile_file.map(|f| f.with_file_name("paired-item-opens.json"));
        let mut recovery = None;
        let rows = file.as_deref().and_then(|f| match std::fs::read(f) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(rows) => Some(rows),
                Err(_) => {
                    recovery = Some(Self::recover_holds(&bytes));
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
            Err(_) => {
                recovery = Some(Self::recover_holds(&[]));
                None
            }
        });
        Self {
            file,
            rows,
            recovery,
        }
    }

    fn recover_holds(bytes: &[u8]) -> super::work::BuildUsers {
        let mut holds = super::work::BuildUsers::default();
        // Ignore release, generation and delivery fields entirely. A malformed
        // binding limits the rest of this pass to independently known local work.
        let rows = serde_json::from_slice::<Vec<Value>>(bytes).ok();
        let mut uncertain = rows.is_none();
        for row in rows.into_iter().flatten() {
            // Salvage all holds independently, even beyond an unreadable field
            // in the same row. Never trust a partial receipt as a release.
            let mut retain = |set: &mut std::collections::HashSet<String>, value: &Value| {
                if let Some(text) = value.as_str().filter(|s| !s.is_empty()) {
                    set.insert(text.to_owned());
                } else {
                    uncertain = true;
                }
            };
            retain(&mut holds.sessions, &row["tab"]);
            for key in ["session", "observed"] {
                if !row[key].is_null() {
                    retain(&mut holds.sessions, &row[key]);
                }
            }
            match row.get("worktree") {
                Some(Value::Null) => {}
                Some(Value::Array(pair)) if pair.len() == 2 => {
                    let tree = &pair[1];
                    if !tree.is_null() {
                        retain(&mut holds.worktrees, &tree["path"]);
                        retain(&mut holds.branches, &tree["branch"]);
                    }
                }
                _ => uncertain = true,
            }
        }
        if uncertain {
            holds.local_only = Some(Default::default());
        }
        holds
    }

    fn bound(&self, peer: &str, tab: Option<&str>, session: Option<&str>) -> Option<&Receipt> {
        let rows = self.rows.as_ref()?;
        let mut found = rows.iter().filter(|r| {
            r.peer == peer
                && r.opened
                && !r.aborted
                && tab == Some(r.tab.as_str())
                && (session.is_none() || session == r.session.as_deref())
                && !retired(rows, r)
        });
        let row = found.next()?;
        found.next().is_none().then_some(row)
    }

    pub(super) fn apply(
        &mut self,
        peer: &str,
        tab: &str,
        step: Step,
        deleted: impl Fn(&str) -> bool,
    ) -> R<Value> {
        let rows = self
            .rows
            .as_mut()
            .ok_or_else(|| Fail::Tool("The peer receipt journal is unavailable.".into()))?;
        if matches!(step, Step::Ready) {
            return Ok(json!(1));
        }
        let idx = rows.iter().position(|r| r.peer == peer && r.tab == tab);
        if idx.is_some_and(|i| retired(rows, &rows[i])) {
            return fail("The peer receipt belongs to a retired generation.");
        }
        if let Some(i) = idx {
            let row = &rows[i];
            if row.aborted && !matches!(step, Step::Abort { .. } | Step::Discarded) {
                return fail("The peer launch was rolled back.");
            }
            if let Step::ReleaseCheckout { session, tree } = &step {
                if row.confirmed_session() != Some(session)
                    || !matches!(&row.worktree, Some((_, Some(t)))
                        if t.path == tree.path && t.branch == tree.branch && t.base_cwd == tree.base_cwd)
                {
                    return fail("The finished worker does not match this checkout.");
                }
                // A concurrent deletion already released this binding. No
                // new receipt write or authorization of the session is needed.
                if deleted::deleted_locally(session, row.backend) {
                    return Ok(json!(true));
                }
            }
            if row.path().is_some_and(|p| unavailable(p, &deleted)) {
                return fail("The worker was deleted.");
            }
        }
        let effect_key = || {
            tab.strip_prefix("item-")
                .filter(|key| key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        };
        let receipt = |effect, backend, aborted| Receipt {
            peer: peer.into(),
            tab: tab.into(),
            effect,
            backend,
            worktree: None,
            opened: false,
            observed: None,
            session: None,
            first: None,
            confirmed: false,
            checkout_released: false,
            aborted,
        };
        let (next, result) = match step {
            // The pool confirmed closure under the tab lock. Fence a delayed
            // Accept for this peer and effect before acknowledging absence.
            // Empty item and generation zero cannot name a real assignment.
            Step::Abort { closed: true } if idx.is_none() => {
                let Some(key) = effect_key() else {
                    return fail("Invalid managed open address.");
                };
                let effect = ItemOpen {
                    item: String::new(),
                    generation: 0,
                    effect_key: key.into(),
                };
                (receipt(effect, None, true), Value::Null)
            }
            Step::Accept { effect, backend } => {
                if effect.item.is_empty()
                    || effect.item.encode_utf16().count() > 200
                    || !(1..=9_007_199_254_740_991).contains(&effect.generation)
                    || effect_key() != Some(effect.effect_key.as_str())
                {
                    return fail("Invalid managed open address.");
                }
                if let Some(i) = idx {
                    let r = &rows[i];
                    return if r.effect.item == effect.item
                        && r.effect.generation == effect.generation
                        && r.backend == Some(backend)
                    {
                        Ok(json!(true))
                    } else {
                        fail("This peer receipt belongs to another open.")
                    };
                }
                if let Some(prior) = rows
                    .iter()
                    .rev()
                    .find(|r| r.peer == peer && r.effect.item == effect.item)
                    && (prior.effect.generation >= effect.generation
                        || !prior.aborted && !prior.path().is_some_and(&deleted))
                {
                    return fail(
                        "The prior execution has not been confirmed deleted on this host.",
                    );
                }
                (receipt(effect, Some(backend), false), json!(true))
            }
            step => {
                let i = idx.ok_or_else(|| Fail::Tool(NO_RECEIPT.into()))?;
                let r = &rows[i];
                let observe = matches!(step, Step::Observe { .. });
                match step {
                    Step::Discarded => {
                        if !r.aborted {
                            return fail("The launch is still active.");
                        }
                        let mut next = r.clone();
                        next.worktree = None;
                        (next, json!(true))
                    }
                    // Only the host pool can confirm closure under the tab lock.
                    // A first submission remains fenced even if its reply was lost.
                    Step::Abort { closed } => {
                        if r.opened && !closed || r.first.is_some() {
                            return fail("The worker is still open or has already received work.");
                        }
                        let mut next = r.clone();
                        next.aborted = true;
                        (
                            next,
                            json!(r.worktree.as_ref().and_then(|(_, tree)| tree.as_ref())),
                        )
                    }
                    Step::Read => {
                        return Ok(json!({
                            "item":r.effect.item, "generation":r.effect.generation,
                            "effectKey":r.effect.effect_key, "session":r.session,
                            "opened":r.opened,"confirmed":r.confirmed,"backend":r.backend,
                            "worktree":r.worktree.as_ref().and_then(|(_, tree)|tree.as_ref())
                        }));
                    }
                    Step::Worktree { fingerprint } => {
                        if let Some((saved, tree)) = &r.worktree {
                            if saved != &fingerprint {
                                return fail("The worktree request changed.");
                            }
                            return tree.as_ref().map(|t| json!(t)).ok_or_else(|| {
                                Fail::Tool(
                                    "Worktree creation was accepted; its outcome is unknown."
                                        .into(),
                                )
                            });
                        }
                        if r.opened {
                            return fail("The worker tab has already opened.");
                        }
                        let mut next = r.clone();
                        next.worktree = Some((fingerprint, None));
                        (next, json!(true))
                    }
                    Step::TreeCreated { fingerprint, tree } => {
                        if !r
                            .worktree
                            .as_ref()
                            .is_some_and(|(f, t)| f == &fingerprint && t.is_none())
                        {
                            return fail("No matching worktree request.");
                        }
                        let mut next = r.clone();
                        next.worktree = Some((fingerprint, Some(tree)));
                        (next, json!(true))
                    }
                    Step::Open { session } => {
                        if r.worktree.as_ref().is_some_and(|(_, tree)| tree.is_none()) {
                            return fail("The worktree is not confirmed.");
                        }
                        if r.opened {
                            if session.is_none() || session != r.session {
                                return fail(
                                    "The host already accepted this tab. Its saved session must be recovered.",
                                );
                            }
                            if !r.checkout_released {
                                return Ok(json!(true));
                            }
                        } else if session.is_some() {
                            return fail("A new managed tab cannot adopt a saved session.");
                        }
                        let mut next = r.clone();
                        next.opened = true;
                        next.checkout_released = false;
                        (next, json!(true))
                    }
                    Step::Observe { session } | Step::Bind { session } => {
                        if rows
                            .iter()
                            .enumerate()
                            .any(|(j, other)| j != i && other.path() == Some(session.as_str()))
                        {
                            return fail(
                                "Another managed receipt already owns this saved session.",
                            );
                        }
                        if !r.opened
                            || session.is_empty()
                            || !observe && unavailable(&session, &deleted)
                            || r.path().is_some_and(|s| s != session)
                        {
                            return fail("The worker changed sessions.");
                        }
                        if r.session.is_some() || observe && r.observed.is_some() {
                            return Ok(json!(true));
                        }
                        let mut next = r.clone();
                        if observe {
                            next.observed = Some(session);
                        } else {
                            next.observed = None;
                            next.session = Some(session);
                        }
                        (next, json!(true))
                    }
                    Step::First {
                        session,
                        fingerprint,
                    } => {
                        if fingerprint.len() != 64
                            || !fingerprint.bytes().all(|c| c.is_ascii_hexdigit())
                        {
                            return fail("Invalid first prompt fingerprint.");
                        }
                        if r.session.as_ref() != Some(&session) {
                            return fail("The first prompt is not bound to this session.");
                        }
                        if let Some(saved) = &r.first {
                            return if saved != &fingerprint {
                                fail("The first prompt changed.")
                            } else if r.confirmed {
                                Ok(json!(false))
                            } else {
                                fail(
                                    "The first prompt was accepted; delivery is unconfirmed and will not be repeated.",
                                )
                            };
                        }
                        let mut next = r.clone();
                        next.first = Some(fingerprint);
                        (next, json!(true))
                    }
                    Step::CancelFirst {
                        session,
                        fingerprint,
                    } => {
                        if r.confirmed
                            || r.session.as_ref() != Some(&session)
                            || r.first.as_ref() != Some(&fingerprint)
                        {
                            return fail("No matching unsent first prompt.");
                        }
                        let mut next = r.clone();
                        next.first = None;
                        (next, json!(true))
                    }
                    Step::Confirm { fingerprint } => {
                        if r.first.as_ref() != Some(&fingerprint) {
                            return fail("No matching first prompt.");
                        }
                        let mut next = r.clone();
                        next.confirmed = true;
                        (next, json!(true))
                    }
                    Step::ReleaseCheckout { .. } => {
                        if r.checkout_released {
                            return Ok(json!(true));
                        }
                        let mut next = r.clone();
                        next.checkout_released = true;
                        (next, json!(true))
                    }
                    Step::Ready | Step::Accept { .. } => unreachable!(),
                }
            }
        };
        let previous = if let Some(i) = idx {
            Some(std::mem::replace(&mut rows[i], next))
        } else {
            rows.push(next);
            None
        };
        let saved = serde_json::to_vec(rows)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                crate::disk::saves::SAVES
                    .commit(
                        self.file.as_deref().ok_or("No peer receipt file.")?,
                        &bytes,
                        0o600,
                    )
                    .map_err(|e| e.message)
            });
        if let Err(error) = saved {
            if let (Some(i), Some(previous)) = (idx, previous) {
                rows[i] = previous;
            } else {
                rows.pop();
            }
            return Err(Fail::Tool(error));
        }
        Ok(result)
    }
}

impl Receipts {
    /// The worktree a peer's managed worker shares its result artifacts from (`pairedArtifactExport`): only the
    /// receipt of that peer and tab, of a generation no newer receipt retired, whose worker opened in a worktree the
    /// host made for it and whose session was not deleted. Its effect names the dispatch the owner checks.
    pub(super) fn artifact_root(
        &self,
        peer: &str,
        tab: &str,
        deleted: impl Fn(&str) -> bool,
    ) -> R<(ItemOpen, PathBuf)> {
        let rows = self
            .rows
            .as_ref()
            .ok_or_else(|| Fail::Tool("The peer receipt journal is unavailable.".into()))?;
        let Some(row) = rows.iter().find(|r| r.peer == peer && r.tab == tab) else {
            return fail(NO_RECEIPT);
        };
        if retired(rows, row) {
            return fail("The peer receipt belongs to a retired generation.");
        }
        if row.aborted
            || !row.opened
            || row
                .session
                .as_deref()
                .is_none_or(|p| unavailable(p, deleted))
        {
            return fail("The worker is not running.");
        }
        match &row.worktree {
            Some((_, Some(tree))) => Ok((row.effect.clone(), PathBuf::from(&tree.path))),
            _ => fail("Only a managed worker in its own worktree shares artifacts."),
        }
    }
}

/// Whether a newer generation of the same item from the same peer retired `row`.
fn retired(rows: &[Receipt], row: &Receipt) -> bool {
    rows.iter().any(|other| {
        other.peer == row.peer
            && other.effect.item == row.effect.item
            && other.effect.generation > row.effect.generation
    })
}

#[derive(Deserialize, Serialize)]
pub struct MailCheck {
    pub key: String,
    pub fingerprint: String,
}

#[derive(Deserialize, Serialize)]
pub struct Check {
    pub item: String,
    pub generation: u64,
    pub session: String,
    pub mail: Option<MailCheck>,
}

/// Only the caller that wrote First receives this handle. A retry, a
/// restart, or a peer request cannot cancel an earlier sender's receipt.
pub struct FirstReservation {
    control: AgentControl,
    peer: String,
    tab: String,
    session: String,
    fingerprint: String,
}

impl FirstReservation {
    pub fn cancel_unsent(self) -> R<Value> {
        self.control.peer_receipt(
            &self.peer,
            &self.tab,
            Step::CancelFirst {
                session: self.session,
                fingerprint: self.fingerprint,
            },
        )
    }

    pub fn confirm(self) -> R<Value> {
        self.control.peer_receipt(
            &self.peer,
            &self.tab,
            Step::Confirm {
                fingerprint: self.fingerprint,
            },
        )
    }
}

impl AgentControl {
    pub(super) fn peer_receipt(&self, peer: &str, tab: &str, step: Step) -> R<Value> {
        let state = self.host.state();
        if !state.enabled {
            return fail("Agent control is disabled.");
        }
        let mut receipts = self.peer_receipts.relock();
        if let Step::ReleaseCheckout { session, .. } = &step
            && (receipts.bound(peer, Some(tab), Some(session)).is_none()
                || state.holds_local_worker(tab, session))
        {
            return fail("The finished worker is unavailable.");
        }
        receipts.apply(peer, tab, step, |path| tombstoned(&state, path, None))
    }

    pub fn reserve_peer_first(
        &self,
        peer: &str,
        tab: &str,
        session: &str,
        fingerprint: String,
    ) -> R<Option<FirstReservation>> {
        let taken = self.peer_receipt(
            peer,
            tab,
            Step::First {
                session: session.into(),
                fingerprint: fingerprint.clone(),
            },
        )?;
        match taken.as_bool() {
            Some(false) => Ok(None),
            Some(true) => Ok(Some(FirstReservation {
                control: self.clone(),
                peer: peer.into(),
                tab: tab.into(),
                session: session.into(),
                fingerprint,
            })),
            None => fail("Invalid first prompt receipt."),
        }
    }

    pub fn observe_peer_session(&self, peer: &str, tab: &str, session: &str) -> R<Value> {
        self.peer_receipt(
            peer,
            tab,
            Step::Observe {
                session: session.into(),
            },
        )
    }

    pub fn paired_worker_session(&self, session: &str) -> bool {
        self.peer_receipts
            .relock()
            .rows
            .as_ref()
            .is_none_or(|rows| rows.iter().any(|r| r.path() == Some(session)))
    }

    pub(super) fn owner_grants(&self, device: &str, tab: &str, check: &Check) -> bool {
        let state = self.host.state();
        if !state.enabled
            || state
                .device(device)
                .is_none_or(|d| d.state != DeviceState::Online)
            || deleted::mutating(&check.session, Some(device))
            || tombstoned(&state, &check.session, Some(device))
        {
            return false;
        }
        let mut matches = state.tabs.iter().filter(|t| {
            t.device.as_deref() == Some(device)
                && t.session_path.as_ref() == Some(&check.session)
                && !t.viewing
        });
        let Some(worker) = matches.next() else {
            return false;
        };
        let accepted = self
            .items()
            .get(&check.item)
            .and_then(|i| i.work.as_ref())
            .is_some_and(|w| w.accepted_tab.as_deref() == Some(tab));
        matches.next().is_none()
            && worker.tab_id == tab
            && self.holds_item(worker, &check.item, check.generation)
            && accepted
            && self.mail_granted(check, Some(device))
    }

    pub(super) fn mail_granted(&self, check: &Check, device: Option<&str>) -> bool {
        check.mail.as_ref().is_none_or(|m| {
            self.permits_item_mail(
                &check.item,
                check.generation,
                &check.session,
                device,
                &m.key,
                &m.fingerprint,
            )
        })
    }
}

/// An ordinary workspace viewer cannot acquire a managed worker through the owner catalog.
pub fn bound_sessions(profile: &Path) -> Option<std::collections::HashSet<String>> {
    let receipts = Receipts::new(Some(&profile.join("items.json")));
    Some(
        receipts
            .rows?
            .into_iter()
            .filter_map(|r| r.session.or(r.observed))
            .collect(),
    )
}

pub fn assignment(
    file: &Path,
    peer: &str,
    tab: Option<&str>,
    session: Option<&str>,
) -> Option<(String, u64)> {
    let from = |receipts: &Receipts| {
        let row = receipts.bound(peer, tab, session)?;
        Some((row.effect.item.clone(), row.effect.generation))
    };
    let control = INSTANCES
        .relock()
        .values()
        .find(|c| c.items().stored_at(file))
        .cloned();
    match control {
        Some(ctl) => from(&ctl.peer_receipts.relock()),
        None => from(&Receipts::new(Some(file))),
    }
}

pub async fn permitted(file: &Path, peer: &str, tab: &str, pid: u32, check: &Check) -> bool {
    let control = {
        let instances = INSTANCES.relock();
        instances
            .values()
            .find(|c| c.items().stored_at(file))
            .cloned()
    };
    let Some(control) = control else { return false };
    let enabled = || {
        let state = control.host.state();
        state.enabled && !unavailable(&check.session, |p| tombstoned(&state, p, None))
    };
    if !enabled() {
        return false;
    }
    let accepted = {
        let receipts = control.peer_receipts.relock();
        let Some(row) = receipts.bound(peer, Some(tab), Some(&check.session)) else {
            return false;
        };
        if row.session.as_ref() != Some(&check.session)
            || row.effect.item != check.item
            || row.effect.generation != check.generation
        {
            return false;
        }
        row.tab.clone()
    };
    control
        .host
        .ask::<bool>(
            "checkPeerItem",
            json!({"peer":peer,"tab":accepted,"pid":pid,"check":check}),
        )
        .await
        .unwrap_or(false)
        && enabled()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept_omp(effect: ItemOpen) -> Step {
        Step::Accept {
            effect,
            backend: BackendId::Omp,
        }
    }

    fn effect(key: char, generation: u64) -> ItemOpen {
        ItemOpen {
            item: "immutable-9".into(),
            generation,
            effect_key: key.to_string().repeat(32),
        }
    }

    #[test]
    fn owner_fence_is_the_numeric_protocol_version() {
        let dir = tempfile::tempdir().unwrap();
        let mut receipts = Receipts::new(Some(&dir.path().join("items.json")));
        assert_eq!(
            receipts
                .apply("A", "capability", Step::Ready, |_| false)
                .unwrap(),
            1
        );
    }

    #[test]
    fn closed_abort_before_accept_confirms_absence_and_fences_late_accept() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let tab = format!("item-{}", "a".repeat(32));
        let mut receipts = Receipts::new(Some(&profile));
        assert!(
            receipts
                .apply("owner", &tab, Step::Abort { closed: false }, |_| false)
                .is_err()
        );
        for _ in 0..2 {
            assert_eq!(
                receipts
                    .apply("owner", &tab, Step::Abort { closed: true }, |_| false)
                    .unwrap(),
                Value::Null
            );
            receipts = Receipts::new(Some(&profile));
        }
        assert!(
            receipts
                .apply("owner", &tab, accept_omp(effect('a', 1)), |_| false)
                .is_err()
        );
        let next = format!("item-{}", "b".repeat(32));
        receipts
            .apply("owner", &next, accept_omp(effect('b', 2)), |_| false)
            .unwrap();
        receipts
            .apply("other", &tab, accept_omp(effect('a', 1)), |_| false)
            .unwrap();
    }

    #[test]
    fn abort_is_durable_and_only_releases_a_bound_worker_after_close_before_submission() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let mut receipts = Receipts::new(Some(&profile));
        let tab = format!("item-{}", "a".repeat(32));
        let second = format!("item-{}", "b".repeat(32));
        let accept = |key, generation| accept_omp(effect(key, generation));
        receipts
            .apply("owner", &tab, accept('a', 1), |_| false)
            .unwrap();
        assert!(
            receipts
                .apply("other", &tab, Step::Abort { closed: false }, |_| false)
                .is_err()
        );
        receipts
            .apply("owner", &tab, Step::Abort { closed: false }, |_| false)
            .unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        assert!(
            receipts
                .apply("owner", &tab, Step::Read, |_| false)
                .is_err()
        );
        assert!(
            receipts
                .apply("owner", &tab, accept('a', 1), |_| false)
                .is_err()
        );
        receipts
            .apply("owner", &second, accept('b', 2), |_| false)
            .unwrap();
        receipts
            .apply("owner", &second, Step::Open { session: None }, |_| false)
            .unwrap();
        let bind = || Step::Bind {
            session: "session".into(),
        };
        assert!(receipts.apply("owner", &second, bind(), |_| true).is_err());
        receipts.apply("owner", &second, bind(), |_| false).unwrap();
        assert!(
            receipts
                .apply("owner", &second, Step::Abort { closed: false }, |_| false)
                .is_err()
        );
        assert!(
            receipts
                .apply("owner", &second, accept('b', 2), |_| true)
                .is_err()
        );
        assert!(
            receipts
                .bound("owner", Some(&tab), Some("session"))
                .is_none()
        );
        assert!(
            receipts
                .bound("owner", Some(&second), Some("wrong"))
                .is_none()
        );
        assert!(
            receipts
                .bound("owner", Some(&second), Some("session"))
                .is_some()
        );
        let fingerprint = "a".repeat(64);
        receipts
            .apply(
                "owner",
                &second,
                Step::First {
                    session: "session".into(),
                    fingerprint: fingerprint.clone(),
                },
                |_| false,
            )
            .unwrap();
        assert!(
            serde_json::from_value::<Step>(json!({
                "op":"cancelFirst", "session":"session", "fingerprint":fingerprint,
            }))
            .is_err()
        );
        for (path, hash) in [("other", fingerprint.clone()), ("session", "b".repeat(64))] {
            assert!(
                receipts
                    .apply(
                        "owner",
                        &second,
                        Step::CancelFirst {
                            session: path.into(),
                            fingerprint: hash,
                        },
                        |_| false
                    )
                    .is_err()
            );
        }
        receipts
            .apply(
                "owner",
                &second,
                Step::CancelFirst {
                    session: "session".into(),
                    fingerprint,
                },
                |_| false,
            )
            .unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        receipts
            .apply("owner", &second, Step::Abort { closed: true }, |_| false)
            .unwrap();
        let third = format!("item-{}", "c".repeat(32));
        receipts
            .apply("owner", &third, accept('c', 3), |_| false)
            .unwrap();
        assert!(
            receipts
                .bound("owner", Some(&second), Some("session"))
                .is_none()
        );
    }

    #[test]
    fn only_a_finished_bound_worker_releases_builds_and_a_reopen_protects_them_again() {
        use crate::agentctl::service::{host::HostState, tests::session_tab, work::BuildUsers};
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let effect = effect('c', 1);
        let tab = format!("item-{}", effect.effect_key);
        let session = "/host/paired-checkout.jsonl";
        let tree = WorktreeRef {
            path: "/host/workspaces/repo/far".into(),
            branch: "momo/agent/far".into(),
            base_cwd: "/host/repo".into(),
        };
        let mut receipts = Receipts::new(Some(&profile));
        for step in [
            accept_omp(effect),
            Step::Worktree {
                fingerprint: "tree".into(),
            },
            Step::TreeCreated {
                fingerprint: "tree".into(),
                tree: serde_json::from_value(json!(tree)).unwrap(),
            },
            Step::Open { session: None },
            Step::Bind {
                session: session.into(),
            },
            Step::First {
                session: session.into(),
                fingerprint: "f".repeat(64),
            },
        ] {
            receipts.apply("owner", &tab, step, |_| false).unwrap();
        }
        let holds = |rows: &Receipts, state: &HostState| {
            let mut users = BuildUsers::default();
            rows.protect_builds(&mut users, state).unwrap();
            let held = users.uses_branch(&tree.branch);
            assert_eq!(users.uses_session(&tab), held);
            assert_eq!(users.uses_session(session), held);
            assert_eq!(users.worktrees.contains(&tree.path), held);
            held
        };
        let closed = HostState::default();
        let release = || Step::ReleaseCheckout {
            session: session.into(),
            tree: tree.clone(),
        };
        assert!(receipts.apply("owner", &tab, release(), |_| false).is_err());
        assert!(holds(&receipts, &closed));
        receipts
            .apply(
                "owner",
                &tab,
                Step::Confirm {
                    fingerprint: "f".repeat(64),
                },
                |_| false,
            )
            .unwrap();
        assert!(receipts.apply("other", &tab, release(), |_| false).is_err());
        let other_tree = WorktreeRef {
            branch: "momo/agent/other".into(),
            ..tree.clone()
        };
        assert!(
            receipts
                .apply(
                    "owner",
                    &tab,
                    Step::ReleaseCheckout {
                        session: session.into(),
                        tree: other_tree,
                    },
                    |_| false
                )
                .is_err()
        );
        assert!(holds(&receipts, &closed));
        receipts.apply("owner", &tab, release(), |_| false).unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        assert!(!holds(&receipts, &closed));
        for open in [
            session_tab(&tab, "pending"),
            session_tab("new-tab", session),
        ] {
            let state = serde_json::from_value(json!({"tabs":[open]})).unwrap();
            assert!(holds(&receipts, &state));
        }
        receipts
            .apply(
                "owner",
                &tab,
                Step::Open {
                    session: Some(session.into()),
                },
                |_| false,
            )
            .unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        assert!(holds(&receipts, &closed));
        assert_eq!(
            receipts
                .apply(
                    "owner",
                    &tab,
                    Step::First {
                        session: session.into(),
                        fingerprint: "f".repeat(64),
                    },
                    |_| false
                )
                .unwrap(),
            false
        );
    }

    #[test]
    fn peer_claim_open_bind_and_first_survive_restart_without_repeating_unknown_effects() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let old = effect('a', 1);
        let tab = format!("item-{}", old.effect_key);
        let mut receipts = Receipts::new(Some(&profile));
        assert!(
            receipts
                .apply("A", &tab, accept_omp(old.clone()), |_| false)
                .is_ok()
        );
        drop(receipts);
        let mut receipts = Receipts::new(Some(&profile));
        assert_eq!(
            receipts
                .apply("A", &tab, accept_omp(old), |_| false)
                .unwrap(),
            true
        );
        assert!(receipts.apply("B", &tab, Step::Read, |_| false).is_err());
        let tree = || Step::Worktree {
            fingerprint: "tree-request".into(),
        };
        assert_eq!(receipts.apply("A", &tab, tree(), |_| false).unwrap(), true);
        let mut receipts = Receipts::new(Some(&profile));
        assert!(receipts.apply("A", &tab, tree(), |_| false).is_err());
        assert!(
            receipts
                .apply("A", &tab, Step::Open { session: None }, |_| false)
                .is_err()
        );
        let made = Worktree {
            branch: "item".into(),
            path: "/host/tree".into(),
            base_cwd: "/host".into(),
            setup_pending: false,
        };
        assert!(
            receipts
                .apply(
                    "A",
                    &tab,
                    Step::TreeCreated {
                        fingerprint: "tree-request".into(),
                        tree: made
                    },
                    |_| false
                )
                .is_ok()
        );
        assert_eq!(
            receipts.apply("A", &tab, tree(), |_| false).unwrap()["path"],
            "/host/tree"
        );
        let mut users = crate::agentctl::service::work::BuildUsers::default();
        receipts
            .protect_builds(&mut users, &Default::default())
            .unwrap();
        assert!(users.worktrees.contains("/host/tree"));
        assert!(users.uses_branch("item"));
        assert!(users.sessions.contains(&tab));
        assert!(
            receipts
                .apply("A", &tab, Step::Open { session: None }, |_| false)
                .is_ok()
        );
        assert!(
            receipts
                .apply("A", &tab, Step::Open { session: None }, |_| false)
                .is_err()
        );
        let session = "/host/worker.jsonl".to_owned();
        assert!(
            receipts
                .apply(
                    "A",
                    &tab,
                    Step::Bind {
                        session: session.clone()
                    },
                    |_| false
                )
                .is_ok()
        );
        let fingerprint = "f".repeat(64);
        let first = || Step::First {
            session: session.clone(),
            fingerprint: fingerprint.clone(),
        };
        assert_eq!(receipts.apply("A", &tab, first(), |_| false).unwrap(), true);
        assert!(
            receipts
                .apply("A", &tab, Step::Abort { closed: true }, |_| false)
                .is_err()
        );
        let mut receipts = Receipts::new(Some(&profile));
        assert!(receipts.apply("A", &tab, first(), |_| false).is_err());
        assert!(
            receipts
                .apply(
                    "A",
                    &tab,
                    Step::Confirm {
                        fingerprint: fingerprint.clone()
                    },
                    |_| false
                )
                .is_ok()
        );
        assert_eq!(
            receipts.apply("A", &tab, first(), |_| false).unwrap(),
            false
        );
        assert!(
            receipts
                .apply(
                    "A",
                    &tab,
                    Step::CancelFirst {
                        session: session.clone(),
                        fingerprint: fingerprint.clone(),
                    },
                    |_| false
                )
                .is_err()
        );
        let next = effect('b', 2);
        let next_tab = format!("item-{}", next.effect_key);
        assert!(
            receipts
                .apply("A", &next_tab, accept_omp(next.clone()), |_| false)
                .is_err()
        );
        assert!(
            receipts
                .apply("A", &next_tab, accept_omp(next), |p| p == session)
                .is_ok()
        );
        assert!(receipts.apply("A", &tab, first(), |_| false).is_err());
        assert!(
            receipts
                .apply("A", &tab, accept_omp(effect('a', 1)), |_| false)
                .is_err()
        );
    }

    #[test]
    fn a_dropped_link_retries_the_same_open_and_never_starts_a_second_worker() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let open = effect('c', 1);
        let tab = format!("item-{}", open.effect_key);
        let mut receipts = Receipts::new(Some(&profile));
        let accept = || accept_omp(open.clone());
        assert_eq!(
            receipts.apply("A", &tab, accept(), |_| false).unwrap(),
            true
        );
        assert!(
            receipts
                .apply("A", &tab, Step::Open { session: None }, |_| false)
                .is_ok()
        );
        // The answer was lost: the owner sends both again, after the host restarted.
        let mut receipts = Receipts::new(Some(&profile));
        assert_eq!(
            receipts.apply("A", &tab, accept(), |_| false).unwrap(),
            true
        );
        assert!(
            receipts
                .apply("A", &tab, Step::Open { session: None }, |_| false)
                .is_err(),
            "a second worker must never start for the same dispatch"
        );
    }

    #[test]
    fn artifacts_come_only_from_the_live_receipts_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let tree = dir.path().join("tree");
        std::fs::create_dir_all(tree.join("out")).unwrap();
        std::fs::write(tree.join("out/result.md"), b"done").unwrap();
        std::fs::write(dir.path().join("secret"), b"host secret").unwrap();
        let open = effect('d', 1);
        let tab = format!("item-{}", open.effect_key);
        let mut receipts = Receipts::new(Some(&profile));
        receipts
            .apply("A", &tab, accept_omp(open.clone()), |_| false)
            .unwrap();
        // No worktree yet: nothing to share from.
        assert!(receipts.artifact_root("A", &tab, |_| false).is_err());
        let fingerprint = || "tree".to_owned();
        receipts
            .apply(
                "A",
                &tab,
                Step::Worktree {
                    fingerprint: fingerprint(),
                },
                |_| false,
            )
            .unwrap();
        receipts
            .apply(
                "A",
                &tab,
                Step::TreeCreated {
                    fingerprint: fingerprint(),
                    tree: Worktree {
                        path: tree.to_string_lossy().into_owned(),
                        branch: "item".into(),
                        base_cwd: dir.path().to_string_lossy().into_owned(),
                        setup_pending: false,
                    },
                },
                |_| false,
            )
            .unwrap();
        assert!(
            receipts.artifact_root("A", &tab, |_| false).is_err(),
            "not opened yet"
        );
        receipts
            .apply("A", &tab, Step::Open { session: None }, |_| false)
            .unwrap();
        let path = "/host/w.jsonl";
        assert!(serde_json::from_value::<Step>(json!({"op":"observe","session":path})).is_err());
        receipts
            .apply(
                "A",
                &tab,
                Step::Observe {
                    session: path.into(),
                },
                |_| false,
            )
            .unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        assert!(
            receipts
                .apply("A", &tab, Step::Read, |p| p == path)
                .is_err()
        );
        assert!(receipts.bound("A", Some(&tab), Some(path)).is_none());
        assert!(
            receipts
                .apply(
                    "A",
                    &tab,
                    Step::Bind {
                        session: "other".into()
                    },
                    |_| false
                )
                .is_err()
        );
        assert!(
            receipts.artifact_root("A", &tab, |_| false).is_err(),
            "not bound yet"
        );
        receipts
            .apply(
                "A",
                &tab,
                Step::Bind {
                    session: "/host/w.jsonl".into(),
                },
                |_| false,
            )
            .unwrap();
        let (found, root) = receipts.artifact_root("A", &tab, |_| false).unwrap();
        assert_eq!((found.item.as_str(), found.generation), ("immutable-9", 1));
        assert_eq!(root, tree);
        let read = crate::remotebytes::artifact::export(&root, "out/result.md", 0, 64).unwrap();
        assert_eq!(read.bytes, b"done");
        assert!(crate::remotebytes::artifact::export(&root, "../secret", 0, 64).is_err());
        // Another peer, another tab, a deleted worker: refused.
        assert!(receipts.artifact_root("B", &tab, |_| false).is_err());
        assert!(receipts.artifact_root("A", "item-x", |_| false).is_err());
        assert!(
            receipts
                .artifact_root("A", &tab, |p| p == "/host/w.jsonl")
                .is_err()
        );
        // A newer generation of the item retires this receipt's artifacts.
        let next = effect('e', 2);
        receipts
            .apply(
                "A",
                &format!("item-{}", next.effect_key),
                accept_omp(next),
                |p| p == "/host/w.jsonl",
            )
            .unwrap();
        assert!(receipts.artifact_root("A", &tab, |_| false).is_err());
    }

    #[test]
    fn a_broken_auxiliary_field_does_not_hide_local_items_or_lose_paired_holds() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let file = dir.path().join("paired-item-opens.json");
        let bytes = serde_json::to_vec(&json!([{
            "peer":"A","tab":"item-remote","session":"/sessions/remote",
            "confirmed":"malformed","worktree":["fingerprint",{"path":"/repo/remote","branch":"momo/agent/remote"}]
        }])).unwrap();
        std::fs::write(&file, &bytes).unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        let mut users = super::super::work::BuildUsers::default();
        assert!(
            receipts
                .protect_builds(&mut users, &Default::default())
                .is_some()
        );
        assert!(users.uses_session("/sessions/remote"));
        assert!(users.worktrees.contains("/repo/remote"));
        assert!(users.uses_branch("momo/agent/remote"));
        assert!(!users.uses_branch("momo/agent/local"));
        assert!(
            receipts
                .apply("A", "item-remote", Step::Read, |_| false)
                .is_err()
        );
        assert_eq!(std::fs::read(file).unwrap(), bytes);
    }

    #[test]
    fn a_malformed_early_row_cannot_hide_other_checkout_holds() {
        let bytes = serde_json::to_vec(&json!([
            {"tab": 5, "worktree": ["x", {"path":"/repo/first","branch":"momo/agent/first"}]},
            {"tab":"item-later","session":"later.jsonl","worktree":["y",{"path":"/repo/later","branch":"momo/agent/later"}]}
        ])).unwrap();
        let holds = Receipts::recover_holds(&bytes);
        assert!(holds.unverified_checkout("/repo/unknown"));
        assert!(holds.worktrees.contains("/repo/first"));
        assert!(holds.worktrees.contains("/repo/later"));
        assert!(holds.uses_session("later.jsonl"));
    }

    #[test]
    fn commit_failure_and_corrupt_receipts_never_authorize_an_open() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("items.json");
        let file = dir.path().join("paired-item-opens.json");
        let mut receipts = Receipts::new(Some(&profile));
        let old = effect('a', 1);
        let tab = format!("item-{}", old.effect_key);
        std::fs::create_dir(&file).unwrap();
        assert!(
            receipts
                .apply("A", &tab, accept_omp(old.clone()), |_| false)
                .is_err()
        );
        assert!(
            receipts
                .apply("A", &tab, Step::Open { session: None }, |_| false)
                .is_err()
        );
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(file, b"truncated").unwrap();
        let mut receipts = Receipts::new(Some(&profile));
        let mut users = super::super::work::BuildUsers::default();
        receipts
            .protect_builds(&mut users, &Default::default())
            .unwrap();
        assert!(users.unverified_checkout("/repo/unknown"));
        assert!(users.uses_branch("momo/agent/unknown"));
        users
            .local_only
            .as_mut()
            .unwrap()
            .insert(("/repo/own".into(), "momo/agent/own".into()));
        assert!(!users.unverified_checkout("/repo/own"));
        assert!(users.unverified_checkout("/repo/other"));
        assert!(
            receipts
                .apply("A", &tab, accept_omp(old), |_| false)
                .is_err()
        );
    }
}
