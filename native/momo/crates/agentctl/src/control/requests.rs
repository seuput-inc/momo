//! Delivery recovery for the control socket's `open` and `send` (item 184 Wave 1B): an outside caller names a call with
//! a request id, and a replay of the same id never opens a second session or sends a second message.
//!
//! A record is kept per caller *name* (hello `caller`, default `cli`): every CLI run is a new connection, so the
//! per-connection caller id cannot carry a retry. The name is a self-declared label, never an identity: it only keeps
//! one label's ids apart from another's, and no record is ever made for, or shown to, a session or a bot. A record
//! holds what the call was (its action, the session or folder as the caller named it, and a SHA-256 of its semantic
//! payload) and how it ended (the receipt the caller got, or why it failed); never the message itself.
//!
//! - `claim` before anything happens: a new id is reserved (`Claim::Fresh`); the same id with the same payload is a
//!   replay of its outcome; another payload is a conflict; one still running is in progress.
//! - `started` right before the call reaches main (written before main is asked), `finish` with what main answered,
//!   `release` when it was refused before any effect (nothing is kept, so a retry runs).
//! - A record that was started by a core that ended before its answer is `interrupted`: its effect is unknown, so a
//!   replay is refused rather than run again.
//! - A finished record answers replays for `RECEIPT_TTL_MS`; then only that it existed is kept (`expired`) for
//!   `EXPIRED_KEPT_MS`, so an old id is told apart from one never seen (`unknown`).
//!
//! Kept in `<control dir>/requests.json` (0600 in the 0700 control folder, written atomically and never queued for a
//! later retry: a reservation whose write failed is refused and released, and must never reach the disk afterwards),
//! or in memory only when the listener publishes no endpoint (tests).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// How long a finished record answers a replay with its receipt.
pub const RECEIPT_TTL_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
/// How long an expired id is still known as expired (from when it was made).
pub const EXPIRED_KEPT_MS: f64 = 7.0 * 24.0 * 60.0 * 60.0 * 1000.0;
/// Records kept at most; past it the oldest finished ones expire early.
pub const MAX_RECORDS: usize = 1000;
/// Expired ids kept at most.
pub const MAX_EXPIRED: usize = 5000;
/// A request id is at most this many bytes.
pub const MAX_REQUEST_ID: usize = 256;

const FILE: &str = "requests.json";

pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |elapsed| elapsed.as_millis() as f64)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Open,
    Send,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Open => "open",
            Action::Send => "send",
        }
    }
}

/// How a started call ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Outcome {
    /// Main answered it: the receipt the caller got.
    Completed { receipt: String },
    /// Main answered that it failed (the tool's own refusal text).
    Failed { code: String, message: String },
    /// Started, but nobody heard how it ended (the core stopped, or main never answered): it may have taken effect.
    Interrupted { message: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub scope: String,
    pub id: String,
    pub action: Action,
    /// SHA-256 (hex) of the call's semantic payload (`fingerprint`).
    pub fingerprint: String,
    /// The session or folder as the caller named it: no message text.
    pub target: Value,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    /// The tab ids the receipt names: shown again only while each still resolves for the caller.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<String>,
}

impl Record {
    /// `completed`, `failed` (also when it was interrupted: its outcome is unknown) or `in_progress` (reserved or
    /// running in this core).
    pub fn state(&self) -> &'static str {
        match &self.outcome {
            None => "in_progress",
            Some(Outcome::Completed { .. }) => "completed",
            Some(Outcome::Failed { .. } | Outcome::Interrupted { .. }) => "failed",
        }
    }

    fn ended(&self) -> f64 {
        self.finished_at.unwrap_or(self.at)
    }
}

/// An id whose record expired: only that it was used, for what, and when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Expired {
    pub scope: String,
    pub id: String,
    pub action: Action,
    pub at: f64,
    pub expired_at: f64,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    records: Vec<Record>,
    #[serde(default)]
    expired: Vec<Expired>,
}

/// What `claim` found.
#[derive(Debug, PartialEq)]
pub enum Claim {
    /// Nobody used this id: it is reserved now; run the call and `finish` (or `release`) it.
    Fresh,
    /// Finished with this payload before: answer its outcome, run nothing.
    Replay(Record),
    /// The id was used with another payload.
    Conflict(Record),
    /// The id runs now (reserved or started in this core).
    InProgress(Record),
    /// The id's record expired.
    Expired(Expired),
    /// The journal cannot be trusted now (its file could not be read, or not written): nothing runs under an id.
    Unavailable(String),
}

/// What `show` found.
#[derive(Debug, PartialEq)]
pub enum Shown {
    Record(Record),
    Expired(Expired),
    Unknown,
    /// The journal's file could not be read: what became of an id cannot be told.
    Unavailable(String),
}

/// How the journal's bytes reach its file: one atomic write, now or never (no retry later).
pub type Save = Arc<dyn Fn(&Path, &[u8]) -> Result<(), String> + Send + Sync>;

fn save_now() -> Save {
    Arc::new(|file, bytes| {
        crate::disk::tree::write_atomic_if(file, bytes, Some(0o600), 0o700, &|| true)
            .map(|_| ())
            .map_err(|fault| fault.message)
    })
}

pub struct Requests {
    file: Option<PathBuf>,
    save: Save,
    now: Clock,
    records: Vec<Record>,
    expired: Vec<Expired>,
    /// Ids reserved by `claim` and not yet started: never written, so a core that ends first leaves nothing.
    reserved: HashSet<(String, String)>,
    /// Why the file kept from before could not be read: every request id is refused (fail closed) rather than taken
    /// for one never seen, and the file is left as it is.
    damaged: Option<String>,
}

impl Default for Requests {
    fn default() -> Self {
        Requests::new(None, system_clock())
    }
}

/// The SHA-256 (hex) of `payload` with every object's keys sorted, so the same call spelled in another key order
/// is the same call.
pub fn fingerprint(payload: &Value) -> String {
    fn canonical(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let mut sorted = Map::new();
                for key in keys {
                    sorted.insert(key.clone(), canonical(&map[key]));
                }
                Value::Object(sorted)
            }
            Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
            other => other.clone(),
        }
    }
    crate::hex(&Sha256::digest(canonical(payload).to_string().as_bytes()))
}

impl Requests {
    /// Reads `file` when there is one: a missing file holds nothing; one that cannot be read or parsed makes the
    /// journal `damaged` (every request id is refused). A record left started by an earlier core is interrupted:
    /// nobody heard how it ended.
    pub fn new(file: Option<PathBuf>, now: Clock) -> Requests {
        let mut damaged = None;
        let stored: Stored = match file.as_ref().map(std::fs::read) {
            None => Stored::default(),
            Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => Stored::default(),
            Some(Err(error)) => {
                damaged = Some(format!("the request journal could not be read: {error}"));
                Stored::default()
            }
            Some(Ok(bytes)) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                damaged = Some(format!("the request journal is damaged: {error}"));
                Stored::default()
            }),
        };
        if let Some(why) = &damaged {
            eprintln!("[control] {why}; request ids are refused until it is repaired");
        }
        let mut requests = Requests {
            file,
            save: save_now(),
            now,
            records: stored.records,
            expired: stored.expired,
            reserved: HashSet::new(),
            damaged,
        };
        let mut changed = false;
        for record in &mut requests.records {
            if record.outcome.is_none() {
                record.outcome = Some(Outcome::Interrupted {
                    message: "Momo stopped before this request's answer came back".into(),
                });
                changed = true;
            }
        }
        if changed && let Err(why) = requests.write() {
            eprintln!("[control] {why}");
        }
        requests
    }

    /// The journal kept in the control folder `dir`.
    pub fn in_dir(dir: &str) -> Requests {
        Requests::new(Some(PathBuf::from(dir).join(FILE)), system_clock())
    }

    fn position(&self, scope: &str, id: &str) -> Option<usize> {
        self.records
            .iter()
            .position(|record| record.scope == scope && record.id == id)
    }

    /// Moves finished records past their lifetime (and the oldest past `MAX_RECORDS`) to the expired list, and forgets
    /// expired ids past theirs. Whether anything moved.
    fn sweep(&mut self) -> bool {
        let now = (self.now)();
        let mut moved = Vec::new();
        let reserved = &self.reserved;
        self.records.retain(|record| {
            let running = record.outcome.is_none()
                || reserved.contains(&(record.scope.clone(), record.id.clone()));
            if !running && now - record.ended() > RECEIPT_TTL_MS {
                moved.push(record.clone());
                return false;
            }
            true
        });
        let mut excess = self.records.len().saturating_sub(MAX_RECORDS);
        if excess > 0 {
            let mut finished: Vec<(f64, usize)> = self
                .records
                .iter()
                .enumerate()
                .filter(|(_, record)| record.outcome.is_some())
                .map(|(index, record)| (record.ended(), index))
                .collect();
            finished.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut gone: HashSet<usize> = HashSet::new();
            for (_, index) in finished {
                if excess == 0 {
                    break;
                }
                gone.insert(index);
                excess -= 1;
            }
            let mut index = 0;
            self.records.retain(|record| {
                let keep = !gone.contains(&index);
                if !keep {
                    moved.push(record.clone());
                }
                index += 1;
                keep
            });
        }
        let swept = !moved.is_empty();
        for record in moved {
            self.expired.push(Expired {
                scope: record.scope,
                id: record.id,
                action: record.action,
                at: record.at,
                expired_at: now,
            });
        }
        let before = self.expired.len();
        self.expired
            .retain(|expired| now - expired.at <= EXPIRED_KEPT_MS);
        let over = self.expired.len().saturating_sub(MAX_EXPIRED);
        if over > 0 {
            self.expired.drain(..over);
        }
        swept || self.expired.len() != before
    }

    /// Whether `id` was used by `scope` for this payload, another, or never (then it is reserved now).
    pub fn claim(
        &mut self,
        scope: &str,
        id: &str,
        action: Action,
        fingerprint: &str,
        target: Value,
    ) -> Claim {
        if let Some(why) = &self.damaged {
            return Claim::Unavailable(why.clone());
        }
        if self.sweep()
            && let Err(why) = self.write()
        {
            return Claim::Unavailable(why);
        }
        if let Some(index) = self.position(scope, id) {
            let record = self.records[index].clone();
            // Another call under the id is a conflict whether or not the first one still runs.
            return if record.action != action || record.fingerprint != fingerprint {
                Claim::Conflict(record)
            } else if record.outcome.is_none() {
                Claim::InProgress(record)
            } else {
                Claim::Replay(record)
            };
        }
        if let Some(expired) = self
            .expired
            .iter()
            .rev()
            .find(|expired| expired.scope == scope && expired.id == id)
        {
            return Claim::Expired(expired.clone());
        }
        self.records.push(Record {
            scope: scope.to_owned(),
            id: id.to_owned(),
            action,
            fingerprint: fingerprint.to_owned(),
            target,
            at: (self.now)(),
            finished_at: None,
            outcome: None,
            sessions: Vec::new(),
        });
        self.reserved.insert((scope.to_owned(), id.to_owned()));
        Claim::Fresh
    }

    /// The call is about to reach main: from now on its effect may happen, so the record is written first. A write
    /// that fails keeps the reservation (the caller releases it) and the call must not run.
    pub fn started(&mut self, scope: &str, id: &str) -> Result<(), String> {
        let key = (scope.to_owned(), id.to_owned());
        if !self.reserved.remove(&key) {
            return Ok(());
        }
        self.write().inspect_err(|_| {
            self.reserved.insert(key);
        })
    }

    /// The call was refused before it reached main: nothing is kept, so the same id may run again.
    pub fn release(&mut self, scope: &str, id: &str) {
        if self.reserved.remove(&(scope.to_owned(), id.to_owned()))
            && let Some(index) = self.position(scope, id)
            && self.records[index].outcome.is_none()
        {
            self.records.remove(index);
        }
    }

    /// How the call ended, and the sessions its receipt names.
    pub fn finish(&mut self, scope: &str, id: &str, outcome: Outcome, sessions: Vec<String>) {
        self.reserved.remove(&(scope.to_owned(), id.to_owned()));
        let now = (self.now)();
        if let Some(index) = self.position(scope, id) {
            let record = &mut self.records[index];
            record.outcome = Some(outcome);
            record.finished_at = Some(now);
            record.sessions = sessions;
            // Not written: this core still answers it, and after a restart the record reads interrupted (unknown).
            if let Err(why) = self.write() {
                eprintln!("[control] {why}");
            }
        }
    }

    /// The record of `scope`'s request `id`, that it expired, or nothing (another scope's ids are never seen).
    pub fn show(&mut self, scope: &str, id: &str) -> Shown {
        if let Some(why) = &self.damaged {
            return Shown::Unavailable(why.clone());
        }
        if self.sweep()
            && let Err(why) = self.write()
        {
            eprintln!("[control] {why}");
        }
        if let Some(index) = self.position(scope, id) {
            return Shown::Record(self.records[index].clone());
        }
        match self
            .expired
            .iter()
            .rev()
            .find(|expired| expired.scope == scope && expired.id == id)
        {
            Some(expired) => Shown::Expired(expired.clone()),
            None => Shown::Unknown,
        }
    }

    /// Writes the journal at once (in memory only, nothing to write). A failure is returned and nothing is kept to
    /// try again: a reservation refused for it must never be written later.
    fn write(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let reserved = &self.reserved;
        let stored = Stored {
            records: self
                .records
                .iter()
                .filter(|record| !reserved.contains(&(record.scope.clone(), record.id.clone())))
                .cloned()
                .collect(),
            expired: self.expired.clone(),
        };
        let bytes = serde_json::to_vec(&stored)
            .map_err(|error| format!("the request journal was not saved: {error}"))?;
        (self.save)(file, &bytes).map_err(|why| format!("the request journal was not saved: {why}"))
    }

    /// Tests: how the journal reaches its file.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_save(mut self, save: Save) -> Requests {
        self.save = save;
        self
    }
}

/// The tab ids an open's receipt names (`Opened session <id> …`).
pub fn opened_sessions(receipt: &str) -> Vec<String> {
    receipt
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("Opened session "))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(|id| id.trim_end_matches('.').to_owned())
        .filter(|id| !id.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;

    fn clock() -> (Clock, Arc<Mutex<f64>>) {
        let time = Arc::new(Mutex::new(1_000.0));
        let read = Arc::clone(&time);
        (Arc::new(move || *read.lock().unwrap()), time)
    }

    fn print(payload: Value) -> String {
        fingerprint(&payload)
    }

    #[test]
    fn a_fingerprint_ignores_key_order_and_sees_every_value() {
        assert_eq!(
            print(json!({"a": 1, "b": {"c": [1, {"d": 2, "e": 3}]}})),
            print(json!({"b": {"c": [1, {"e": 3, "d": 2}]}, "a": 1}))
        );
        assert_ne!(print(json!({"a": 1})), print(json!({"a": 2})));
        assert_eq!(print(json!({})).len(), 64);
    }

    #[test]
    fn the_same_id_replays_its_outcome_and_another_payload_conflicts() {
        let (now, _) = clock();
        let mut requests = Requests::new(None, now);
        let same = print(json!({"m": "hi"}));
        assert_eq!(
            requests.claim("cli", "r1", Action::Send, &same, json!({"session": "t1"})),
            Claim::Fresh
        );
        // A second call while the first runs is told so, never run; another payload under the id is a conflict even
        // while the first runs.
        assert!(matches!(
            requests.claim("cli", "r1", Action::Send, &same, json!({})),
            Claim::InProgress(_)
        ));
        assert!(matches!(
            requests.claim(
                "cli",
                "r1",
                Action::Send,
                &print(json!({"m": "other"})),
                json!({})
            ),
            Claim::Conflict(_)
        ));
        assert!(matches!(
            requests.claim("cli", "r1", Action::Open, &same, json!({})),
            Claim::Conflict(_)
        ));
        requests.started("cli", "r1").unwrap();
        requests.finish(
            "cli",
            "r1",
            Outcome::Completed {
                receipt: "Sent to t1".into(),
            },
            vec!["t1".into()],
        );
        let Claim::Replay(record) = requests.claim("cli", "r1", Action::Send, &same, json!({}))
        else {
            panic!("not a replay");
        };
        assert_eq!(record.state(), "completed");
        assert_eq!(record.sessions, vec!["t1".to_owned()]);
        assert!(matches!(
            requests.claim(
                "cli",
                "r1",
                Action::Send,
                &print(json!({"m": "other"})),
                json!({})
            ),
            Claim::Conflict(_)
        ));
        // The same id for an open is another call too.
        assert!(matches!(
            requests.claim("cli", "r1", Action::Open, &same, json!({})),
            Claim::Conflict(_)
        ));
    }

    #[test]
    fn ids_of_one_caller_name_are_never_another_s() {
        let (now, _) = clock();
        let mut requests = Requests::new(None, now);
        let payload = print(json!({"m": "hi"}));
        assert_eq!(
            requests.claim("alice", "r1", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
        requests.started("alice", "r1").unwrap();
        requests.finish(
            "alice",
            "r1",
            Outcome::Completed {
                receipt: "private".into(),
            },
            Vec::new(),
        );
        assert_eq!(requests.show("bob", "r1"), Shown::Unknown);
        assert_eq!(
            requests.claim("bob", "r1", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
    }

    #[test]
    fn a_call_refused_before_it_ran_leaves_nothing_and_runs_again() {
        let (now, _) = clock();
        let mut requests = Requests::new(None, now);
        let payload = print(json!({}));
        assert_eq!(
            requests.claim("cli", "r1", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
        requests.release("cli", "r1");
        assert_eq!(requests.show("cli", "r1"), Shown::Unknown);
        assert_eq!(
            requests.claim("cli", "r1", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
    }

    #[test]
    fn a_finished_id_expires_and_is_then_forgotten() {
        let (now, time) = clock();
        let mut requests = Requests::new(None, now);
        let payload = print(json!({}));
        requests.claim("cli", "r1", Action::Open, &payload, json!({}));
        requests.started("cli", "r1").unwrap();
        requests.finish(
            "cli",
            "r1",
            Outcome::Completed {
                receipt: "Opened session t1. It is working.".into(),
            },
            vec!["t1".into()],
        );
        *time.lock().unwrap() += RECEIPT_TTL_MS + 1.0;
        let Shown::Expired(expired) = requests.show("cli", "r1") else {
            panic!("not expired");
        };
        assert_eq!(expired.action, Action::Open);
        assert!(matches!(
            requests.claim("cli", "r1", Action::Open, &payload, json!({})),
            Claim::Expired(_)
        ));
        *time.lock().unwrap() += EXPIRED_KEPT_MS;
        assert_eq!(requests.show("cli", "r1"), Shown::Unknown);
    }

    #[test]
    fn a_record_started_by_an_earlier_core_is_interrupted_and_kept_on_disk() {
        let dir = crate::fs::disk::make_temp_dir("momo-requests-").unwrap();
        let file = dir.join(FILE);
        let (now, _) = clock();
        {
            let mut requests = Requests::new(Some(file.clone()), Arc::clone(&now));
            let payload = print(json!({}));
            requests.claim(
                "cli",
                "r1",
                Action::Send,
                &payload,
                json!({"session": "t1"}),
            );
            // Reserved but not started: nothing on disk yet.
            requests.claim("cli", "r2", Action::Send, &payload, json!({}));
            requests.started("cli", "r1").unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("\"r1\"") && !text.contains("\"r2\""),
            "{text}"
        );
        assert!(!text.contains("hi there"));
        let mut again = Requests::new(Some(file.clone()), now);
        let Shown::Record(record) = again.show("cli", "r1") else {
            panic!("lost");
        };
        assert_eq!(record.state(), "failed");
        assert!(matches!(record.outcome, Some(Outcome::Interrupted { .. })));
        assert_eq!(again.show("cli", "r2"), Shown::Unknown);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn past_the_cap_the_oldest_finished_records_expire_first() {
        let (now, time) = clock();
        let mut requests = Requests::new(None, now);
        let payload = print(json!({}));
        for n in 0..=MAX_RECORDS {
            let id = format!("r{n}");
            requests.claim("cli", &id, Action::Send, &payload, json!({}));
            requests.started("cli", &id).unwrap();
            requests.finish(
                "cli",
                &id,
                Outcome::Failed {
                    code: "tool_error".into(),
                    message: "no".into(),
                },
                Vec::new(),
            );
            *time.lock().unwrap() += 1.0;
        }
        assert!(matches!(requests.show("cli", "r0"), Shown::Expired(_)));
        assert!(matches!(requests.show("cli", "r1"), Shown::Record(_)));
    }

    #[test]
    fn reads_the_sessions_an_open_receipt_names() {
        assert_eq!(
            opened_sessions(
                "Opened session t-1 in /a (worktree b). It is working on your message.\nOpened session t2. It is idle; give it work."
            ),
            vec!["t-1".to_owned(), "t2".to_owned()]
        );
        assert!(opened_sessions("Could not open a session: no").is_empty());
    }

    #[test]
    fn a_reservation_refused_on_a_full_disk_never_reaches_the_disk_later() {
        let dir = crate::fs::disk::make_temp_dir("momo-requests-full-").unwrap();
        let file = dir.join(FILE);
        let full = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let save: Save = {
            let full = Arc::clone(&full);
            Arc::new(move |file, bytes| {
                if full.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("ENOSPC: no space left on device".into());
                }
                std::fs::write(file, bytes).map_err(|error| error.to_string())
            })
        };
        let (now, _) = clock();
        let mut requests = Requests::new(Some(file.clone()), Arc::clone(&now)).with_save(save);
        let payload = print(json!({}));
        assert_eq!(
            requests.claim("cli", "refused", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
        assert!(requests.started("cli", "refused").is_err());
        requests.release("cli", "refused");
        // Nothing waits to be written once there is room again.
        assert!(crate::disk::saves::waiting_content(&file).is_none());
        // Room again, and another request's write: the refused id is not in it.
        full.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            requests.claim("cli", "later", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
        requests.started("cli", "later").unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("refused"), "{text}");
        // After a restart the refused id was never seen (never `request_outcome_unknown`).
        let mut restarted = Requests::new(Some(file), now);
        assert_eq!(restarted.show("cli", "refused"), Shown::Unknown);
        assert_eq!(
            restarted.claim("cli", "refused", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_journal_that_cannot_be_read_or_written_refuses_every_id() {
        let dir = crate::fs::disk::make_temp_dir("momo-requests-").unwrap();
        let file = dir.join(FILE);
        std::fs::write(&file, b"{not json").unwrap();
        let (now, _) = clock();
        let mut damaged = Requests::new(Some(file.clone()), Arc::clone(&now));
        let payload = print(json!({}));
        assert!(matches!(
            damaged.claim("cli", "r1", Action::Send, &payload, json!({})),
            Claim::Unavailable(_)
        ));
        assert!(matches!(damaged.show("cli", "r1"), Shown::Unavailable(_)));
        // The damaged file is left as it was.
        assert_eq!(std::fs::read(&file).unwrap(), b"{not json");

        // A journal whose file cannot be written: the reservation is not started, so nothing may run.
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(blocked.join(FILE)).unwrap();
        let mut unwritable = Requests::new(Some(blocked.join(FILE).join("x").join(FILE)), now);
        std::fs::write(
            blocked.join(FILE).join("x"),
            b"a file where a folder must be",
        )
        .unwrap();
        assert_eq!(
            unwritable.claim("cli", "r1", Action::Send, &payload, json!({})),
            Claim::Fresh
        );
        assert!(unwritable.started("cli", "r1").is_err());
        unwritable.release("cli", "r1");
        assert_eq!(unwritable.show("cli", "r1"), Shown::Unknown);
        let _ = std::fs::remove_dir_all(dir);
    }
}
