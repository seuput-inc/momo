//! The composer's prompt history (↑, ⌃R) of a tab on another backend (Claude Code, Codex, Antigravity): Momo's own
//! store, `<userData>/prompt-history.sqlite3`, so a CLI tab's history needs no omp and survives a restart. An omp tab
//! keeps stock's `history.db` (gui-bridge `input-history.ts`); this store is only what the CLI lanes write and read.
//!
//! Rows are what stock's `HistoryStorage` keeps: one per prompt (trimmed as stock's `normalizePrompt` trims it), with
//! the cwd and session of its latest submission, newest first. A prompt that carries a secret never reaches the disk:
//! stock's `shouldSkipHistory` (a `/login` code, a `/join` link, an `/mcp add … --token`), a blank prompt, and one
//! with a token, a key or a credential the core's redaction masks ([`crate::redact::secret_like`]). The store is the
//! computer's own: a paired host's tabs read and write the host's, as an omp tab does. A missing file is created; a
//! file SQLite calls corrupt or not a database is set aside (`.corrupt`) and a fresh one takes its place.
//!
//! Requests: `agent.historyRecord {prompt, cwd?, sessionId?}` → `{skipped}`, `agent.historyRecent {limit?, cwd?}` and
//! `agent.historySearch {query, limit?, cwd?}` → `[{prompt, created_at, cwd?, sessionId?, useCount}]`.

use crate::relock::Relock;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::server::{Call, Fault, Registry, Reply};

pub const FILE: &str = "prompt-history.sqlite3";
/// The newest prompts kept; older ones go as new ones come, so the file stays small.
const KEPT: i64 = 10_000;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS history (
    id INTEGER PRIMARY KEY,
    prompt TEXT NOT NULL UNIQUE,
    created_at REAL NOT NULL,
    cwd TEXT,
    session_id TEXT,
    use_count INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS history_created_at ON history(created_at DESC, id DESC);";

/// One prompt as the composer reads it (stock's `HistoryEntry` names: `created_at` in seconds).
#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub prompt: String,
    #[serde(rename = "created_at")]
    pub created_at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub use_count: i64,
}

/// Stock's private `normalizePrompt` (pi-coding-agent session/history-storage.ts): `\r\n` and `\r` become `\n`,
/// white space before a line end goes, then the ends are trimmed. The renderer's `promptKey` is the same.
pub fn normalize(prompt: &str) -> String {
    let unified = prompt.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(unified.len());
    for (i, line) in unified.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line.trim_end_matches(|c: char| c.is_whitespace() && c != '\n'));
    }
    out.trim().to_owned()
}

/// Stock's `shouldSkipHistory` (pi-coding-agent modes/controllers/input-controller.ts): the command name ends at the
/// first white space or colon, as `parseSlashCommand` splits it.
fn slash_secret(text: &str) -> bool {
    let Some(body) = text.strip_prefix('/') else {
        return false;
    };
    let ws = body.find(char::is_whitespace);
    let colon = body.find(':');
    let sep = match (ws, colon) {
        (Some(w), Some(c)) => Some(w.min(c)),
        (w, c) => w.or(c),
    };
    let name = sep.map_or(body, |at| &body[..at]);
    if matches!(name, "login" | "join") && sep.is_some() {
        return true;
    }
    if name == "mcp" {
        let args = sep.map_or("", |at| {
            let rest = &body[at..];
            rest[rest.chars().next().map_or(0, char::len_utf8)..].trim()
        });
        return args.starts_with("add")
            && args.match_indices("--token").any(|(at, flag)| {
                args[at + flag.len()..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
            });
    }
    false
}

/// Whether `prompt` stays out of the history: blank, a secret-carrying command, or a token, key or credential.
pub fn should_skip(prompt: &str) -> bool {
    let text = normalize(prompt);
    text.is_empty() || slash_secret(&text) || crate::redact::secret_like(&text) != text
}

fn sql(error: rusqlite::Error) -> io::Error {
    io::Error::other(error)
}

fn corrupt(error: &io::Error) -> bool {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rusqlite::Error>())
        .and_then(rusqlite::Error::sqlite_error_code)
        .is_some_and(|code| matches!(code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
}

/// Forget only entries whose latest submission still belongs to the deleted
/// session. Deleting a session never creates a history database.
pub fn forget_sessions(profile: &Path, ids: &[String]) -> io::Result<()> {
    let path = profile.join(FILE);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("Invalid history file")),
        Ok(_) => {}
    }
    let db = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql)?;
    db.busy_timeout(Duration::from_secs(2)).map_err(sql)?;
    let tx = db.unchecked_transaction().map_err(sql)?;
    for id in ids {
        tx.execute("DELETE FROM history WHERE session_id = ?1", [id])
            .map_err(sql)?;
    }
    tx.commit().map_err(sql)
}

pub struct Store {
    db: Connection,
}

impl Store {
    /// Opens (or creates) the store at `path`; a corrupt file is moved to `<path>.corrupt` and a new one started.
    pub fn open(path: &Path) -> io::Result<Store> {
        match Store::open_once(path) {
            Err(error) if corrupt(&error) => {
                let aside = path.with_extension("sqlite3.corrupt");
                let _ = fs::remove_file(&aside);
                fs::rename(path, &aside)?;
                for suffix in ["-journal", "-wal", "-shm"] {
                    let mut side = path.as_os_str().to_owned();
                    side.push(suffix);
                    let _ = fs::remove_file(PathBuf::from(side));
                }
                Store::open_once(path)
            }
            other => other,
        }
    }

    fn open_once(path: &Path) -> io::Result<Store> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path).map_err(sql)?;
        // Another core (the owner's, a hub's) may write the same file: it waits a moment, never fails at once.
        db.busy_timeout(Duration::from_secs(2)).map_err(sql)?;
        db.execute_batch(SCHEMA).map_err(sql)?;
        // A file whose header reads but whose pages do not is corrupt too.
        let check: String = db
            .query_row("PRAGMA quick_check", [], |row| row.get(0))
            .map_err(sql)?;
        if check != "ok" {
            return Err(sql(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                Some(check),
            )));
        }
        Ok(Store { db })
    }

    /// Records `prompt` as its latest submission at `now` (seconds): `true` when it was skipped instead.
    pub fn record(
        &self,
        prompt: &str,
        cwd: Option<&str>,
        session_id: Option<&str>,
        now: f64,
    ) -> io::Result<bool> {
        if should_skip(prompt) {
            return Ok(true);
        }
        let prompt = normalize(prompt);
        let tx = self.db.unchecked_transaction().map_err(sql)?;
        // Newest first holds even for two prompts in the same millisecond or a clock that stepped back.
        let latest: Option<f64> = tx
            .query_row("SELECT max(created_at) FROM history", [], |row| row.get(0))
            .optional()
            .map_err(sql)?
            .flatten();
        let at = latest.map_or(now, |latest| now.max(latest + 0.001));
        tx.execute(
            "INSERT INTO history (prompt, created_at, cwd, session_id, use_count) VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(prompt) DO UPDATE SET created_at = excluded.created_at, cwd = excluded.cwd,
             session_id = excluded.session_id, use_count = use_count + 1",
            params![prompt, at, cwd, session_id],
        )
        .map_err(sql)?;
        tx.execute(
            "DELETE FROM history WHERE id NOT IN (SELECT id FROM history ORDER BY created_at DESC, id DESC LIMIT ?1)",
            [KEPT],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(false)
    }

    /// The newest `limit` prompts, of `cwd` only when it is given.
    pub fn recent(&self, limit: usize, cwd: Option<&str>) -> io::Result<Vec<Entry>> {
        self.matching(cwd, limit, |_| true)
    }

    /// The newest `limit` prompts holding every word of `query` (any case), of `cwd` only when it is given.
    pub fn search(&self, query: &str, limit: usize, cwd: Option<&str>) -> io::Result<Vec<Entry>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.matching(cwd, limit, |prompt| {
            let prompt = prompt.to_lowercase();
            words.iter().all(|word| prompt.contains(word.as_str()))
        })
    }

    fn matching(
        &self,
        cwd: Option<&str>,
        limit: usize,
        keep: impl Fn(&str) -> bool,
    ) -> io::Result<Vec<Entry>> {
        let mut statement = self
            .db
            .prepare(
                "SELECT prompt, created_at, cwd, session_id, use_count FROM history
                 WHERE ?1 IS NULL OR cwd = ?1 ORDER BY created_at DESC, id DESC",
            )
            .map_err(sql)?;
        let rows = statement
            .query_map([cwd], |row| {
                Ok(Entry {
                    prompt: row.get(0)?,
                    created_at: row.get(1)?,
                    cwd: row.get(2)?,
                    session_id: row.get(3)?,
                    use_count: row.get(4)?,
                })
            })
            .map_err(sql)?;
        let mut out = Vec::new();
        for row in rows {
            if out.len() >= limit {
                break;
            }
            let entry = row.map_err(sql)?;
            if keep(&entry.prompt) {
                out.push(entry);
            }
        }
        Ok(out)
    }
}

/// The profile folder main named (`MOMO_USER_DATA`, `ipc.start`), and the store opened in it.
struct Shared {
    dir: Option<PathBuf>,
    store: Option<Store>,
}

impl Shared {
    const fn new() -> Mutex<Shared> {
        Mutex::new(Shared {
            dir: None,
            store: None,
        })
    }
}

static SHARED: Mutex<Shared> = Shared::new();

/// Names the profile folder the store lives in (`agent::ipc::configure_profile_dir`).
pub fn configure(user_data: &Path) {
    configure_in(&SHARED, user_data);
}

fn configure_in(shared: &Mutex<Shared>, user_data: &Path) {
    let mut shared = shared.relock();
    if shared.dir.as_deref() != Some(user_data) {
        shared.dir = Some(user_data.to_path_buf());
        shared.store = None;
    }
}

/// Runs `work` on the profile's store, opening it first; a store found corrupt is set aside and `work` runs once more
/// on a fresh one.
fn with_store<T>(
    shared: &Mutex<Shared>,
    work: impl Fn(&Store) -> io::Result<T>,
) -> Result<T, Fault> {
    let mut shared = shared.relock();
    let Some(path) = shared.dir.as_ref().map(|dir| dir.join(FILE)) else {
        return Err(Fault::new(
            "history_unavailable",
            "Prompt history has no profile folder yet",
        ));
    };
    let fault = |error: io::Error| Fault::new("io", format!("{error}, '{}'", path.display()));
    for attempt in 0..2 {
        if shared.store.is_none() {
            shared.store = Some(Store::open(&path).map_err(fault)?);
        }
        let Some(store) = shared.store.as_ref() else {
            continue;
        };
        match work(store) {
            Err(error) if attempt == 0 && corrupt(&error) => {
                // Close it, set the file aside and start again (`Store::open`).
                shared.store = None;
                let aside = path.with_extension("sqlite3.corrupt");
                let _ = fs::remove_file(&aside);
                fs::rename(&path, &aside).map_err(fault)?;
            }
            result => return result.map_err(fault),
        }
    }
    Err(Fault::new("io", "Prompt history could not be opened"))
}

fn now_seconds() -> f64 {
    crate::clock::wall_ms() as f64 / 1000.0
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordParams {
    prompt: String,
    cwd: Option<String>,
    session_id: Option<String>,
}

#[derive(Deserialize)]
struct ReadParams {
    limit: Option<i64>,
    cwd: Option<String>,
    query: Option<String>,
}

fn limit(value: Option<i64>, default: usize) -> usize {
    value.map_or(default, |limit| usize::try_from(limit).unwrap_or(0))
}

fn blocking<T: Serialize + Send + 'static>(
    call: Call,
    work: impl FnOnce(Call) -> Result<T, Fault> + Send + 'static,
) -> crate::server::Answer {
    Box::pin(async move {
        let value = tokio::task::spawn_blocking(move || work(call))
            .await
            .map_err(|_| Fault::new("internal", "Prompt history panicked"))??;
        Reply::json(&value)
    })
}

pub fn register(registry: &mut Registry) {
    registry.add("agent.historyRecord", |call| {
        blocking(call, |call| {
            let params: RecordParams = call.params()?;
            let now = now_seconds();
            let skipped = with_store(&SHARED, |store| {
                store.record(
                    &params.prompt,
                    params.cwd.as_deref(),
                    params.session_id.as_deref(),
                    now,
                )
            })?;
            Ok(serde_json::json!({ "skipped": skipped }))
        })
    });
    registry.add("agent.historyRecent", |call| {
        blocking(call, |call| {
            let params: ReadParams = call.params()?;
            with_store(&SHARED, |store| {
                store.recent(limit(params.limit, 200), params.cwd.as_deref())
            })
        })
    });
    registry.add("agent.historySearch", |call| {
        blocking(call, |call| {
            let params: ReadParams = call.params()?;
            let query = params
                .query
                .clone()
                .ok_or_else(|| Fault::new("invalid_params", "agent.historySearch needs a query"))?;
            with_store(&SHARED, |store| {
                store.search(&query, limit(params.limit, 100), params.cwd.as_deref())
            })
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn prompts(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.prompt.as_str()).collect()
    }

    #[test]
    fn a_recorded_prompt_is_read_back_after_the_store_is_reopened() {
        let dir = temp();
        let path = dir.path().join("profile").join(FILE);
        {
            let store = Store::open(&path).unwrap();
            assert!(
                !store
                    .record("first prompt", Some("/repo"), Some("codex:t-1"), 10.0)
                    .unwrap()
            );
            assert!(
                !store
                    .record("second prompt  \r\n", Some("/repo"), None, 11.0)
                    .unwrap()
            );
            assert!(
                !store
                    .record("elsewhere", Some("/other"), None, 12.0)
                    .unwrap()
            );
        }
        // A new connection on the same file: what a restarted Momo opens.
        let store = Store::open(&path).unwrap();
        let recent = store.recent(200, Some("/repo")).unwrap();
        assert_eq!(prompts(&recent), ["second prompt", "first prompt"]);
        assert_eq!(recent[1].session_id.as_deref(), Some("codex:t-1"));
        assert_eq!(recent[1].cwd.as_deref(), Some("/repo"));
        assert_eq!(
            prompts(&store.recent(200, None).unwrap()),
            ["elsewhere", "second prompt", "first prompt"]
        );
        assert_eq!(
            prompts(&store.search("FIRST pro", 10, Some("/repo")).unwrap()),
            ["first prompt"]
        );
        assert!(
            store
                .search("first", 10, Some("/other"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(prompts(&store.recent(1, None).unwrap()), ["elsewhere"]);
    }

    #[test]
    fn a_repeated_prompt_moves_to_the_top_with_its_latest_cwd_and_session() {
        let dir = temp();
        let store = Store::open(&dir.path().join(FILE)).unwrap();
        store
            .record("again", Some("/a"), Some("s-1"), 10.0)
            .unwrap();
        store.record("other", Some("/a"), None, 11.0).unwrap();
        store
            .record("  again", Some("/b"), Some("s-2"), 12.0)
            .unwrap();
        let recent = store.recent(10, None).unwrap();
        assert_eq!(prompts(&recent), ["again", "other"]);
        assert_eq!(recent[0].cwd.as_deref(), Some("/b"));
        assert_eq!(recent[0].session_id.as_deref(), Some("s-2"));
        assert_eq!(recent[0].use_count, 2);
        // Same second, or a clock that went back: still newest first.
        store.record("later", None, None, 1.0).unwrap();
        assert_eq!(prompts(&store.recent(1, None).unwrap()), ["later"]);
    }

    #[test]
    fn secrets_and_blank_prompts_never_reach_the_disk() {
        for secret in [
            "/login sk-ant-oat01-abcdefghijklmnopqrstuvwxyz",
            "/login:?code=abc123",
            "/join https://example.invalid/room#key",
            "/mcp add github --token ghp_secret",
            "/mcp add github --url https://x --token\tabc",
            "use this key sk-proj-ABCDEFGHIJKLMNOPQRSTUVWXYZ012345",
            "export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "api_key: abc123secret",
            "curl -H 'Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123'",
            "",
            "   \n\t ",
        ] {
            assert!(should_skip(secret), "{secret:?}");
        }
        for kept in [
            "/login",
            "/join",
            "/mcp add github --url https://x",
            "/model",
            "fix the token refresh bug",
        ] {
            assert!(!should_skip(kept), "{kept:?}");
        }
        let dir = temp();
        let path = dir.path().join(FILE);
        let store = Store::open(&path).unwrap();
        assert!(
            store
                .record("/login secret-code", Some("/repo"), None, 1.0)
                .unwrap()
        );
        assert!(store.record("   ", Some("/repo"), None, 2.0).unwrap());
        assert!(!store.record("kept", Some("/repo"), None, 3.0).unwrap());
        drop(store);
        let bytes = fs::read(&path).unwrap();
        assert!(
            !bytes
                .windows(b"secret-code".len())
                .any(|w| w == b"secret-code")
        );
        assert_eq!(
            prompts(&Store::open(&path).unwrap().recent(10, None).unwrap()),
            ["kept"]
        );
    }

    #[test]
    fn a_corrupt_store_is_set_aside_and_a_fresh_one_takes_its_place() {
        let dir = temp();
        let path = dir.path().join(FILE);
        fs::write(
            &path,
            b"this is not a sqlite database, just some bytes that happen to be here",
        )
        .unwrap();
        let store = Store::open(&path).unwrap();
        assert!(store.recent(10, None).unwrap().is_empty());
        assert!(!store.record("after", None, None, 1.0).unwrap());
        assert_eq!(prompts(&store.recent(10, None).unwrap()), ["after"]);
        assert!(path.with_extension("sqlite3.corrupt").exists());
    }

    #[test]
    fn the_requests_use_the_configured_profile_and_refuse_without_one() {
        let shared = Shared::new();
        let refused = with_store(&shared, |store| store.recent(10, None)).unwrap_err();
        assert_eq!(refused.code, "history_unavailable");
        let dir = temp();
        configure_in(&shared, dir.path());
        let skipped = with_store(&shared, |store| {
            store.record("from the request path", Some("/r"), Some("n-1"), 5.0)
        });
        assert!(!skipped.unwrap());
        // A configure of the same folder keeps the store open.
        configure_in(&shared, dir.path());
        assert!(shared.lock().unwrap().store.is_some());
        let read = with_store(&shared, |store| store.recent(10, Some("/r"))).unwrap();
        assert_eq!(prompts(&read), ["from the request path"]);
        assert!(dir.path().join(FILE).exists());
        let entry = serde_json::to_value(&read[0]).unwrap();
        assert_eq!(entry["created_at"], 5.0);
        assert_eq!(entry["sessionId"], "n-1");
        assert_eq!(entry["useCount"], 1);
        assert_eq!(entry["cwd"], "/r");
    }
}
