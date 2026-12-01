//! The side panel's terminal history (`<userData>/terminal-history/`), so a terminal comes back after the app ends:
//! its scrollback tail and folder. The terminals worker's stdout reader writes it from the scrollback it keeps
//! (`stock/scrollback.rs`) when the worker hands it a checkpoint (`src/main/terminal/history.ts` asks while a terminal
//! changes and at quit), and removes a closed terminal's file. One file per terminal, `<session>-<id>.json`, 0600 in a
//! 0700 folder, where `<session>` is the first 16 hex digits of the SHA-256 of the session file the terminal's tab is
//! on, so a tab finds its terminals by one directory read. Scrollback can hold secrets: a closed terminal's file goes
//! at once (`remove_kept`, with whatever still waited for disk space). Disk care's run removes the files of a session
//! that no longer exists (`terminalHistory.sweep`, after Orca's terminal history GC,
//! `src/main/pty/history/terminal-history-gc.ts` at d75eb51c, MIT; adapted), and only those: a file is a record of
//! this folder only by its exact name and content, a session any list still names keeps its files whatever their age,
//! an unreadable list keeps everything, and a file with a write still waiting, or one written since it was looked at,
//! stays. Nothing is kept of what goes.
//!
//! Request: `terminalHistory.list` `{userData, session}` → `[record]` of that session, oldest terminal first.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::disk::saves::{remove_kept, write_kept};
use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry, Reply};

static TERMINAL_PORT: IpcPort =
    IpcPort::new("terminal_unavailable", "Terminal service is not connected");

pub(crate) const FOLDER: &str = "terminal-history";
/// Saves and the sweep take turns: the sweep never removes a file a checkpoint is replacing.
static TURNS: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Orca's `GC_MIN_AGE_MS`: a file this young may belong to a session the caller's list has not seen yet.
const SWEEP_MIN_AGE: Duration = Duration::from_secs(5 * 60);

/// One terminal as it was last seen; `exited` ones come back exited, never as a running shell. The worker sends it
/// without `history`, which the scrollback adds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    pub(crate) session: String,
    pub(crate) id: String,
    /// When the terminal was first opened (ms), which orders a tab's terminals.
    pub(crate) order: f64,
    pub(crate) cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shell: Option<String>,
    #[serde(default)]
    pub(crate) exited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    #[serde(default)]
    pub(crate) history: String,
}

fn session_key(session: &str) -> String {
    crate::hex(&Sha256::digest(session.as_bytes()))[..16].to_owned()
}

/// A terminal id is the worker's UUID; anything else could name a path outside the folder.
fn checked_id(id: &str) -> Result<&str, Fault> {
    if !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        Ok(id)
    } else {
        Err(Fault::new(
            "invalid_params",
            format!("Not a terminal id: {id:?}"),
        ))
    }
}

fn io_fault(error: &std::io::Error, path: &Path) -> Fault {
    Fault::new("io", format!("{error}, '{}'", path.display()))
}

/// Every file of the folder, with its name; none when the folder is not there yet.
fn files(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .filter(|(name, _)| name.ends_with(".json"))
        .collect()
}

fn remove_id(dir: &Path, id: &str, keep: Option<&Path>) -> Result<(), Fault> {
    let suffix = format!("-{id}.json");
    for (name, path) in files(dir) {
        if name.ends_with(&suffix) && Some(path.as_path()) != keep {
            remove_kept(&path).map_err(|error| io_fault(&error, &path))?;
        }
    }
    Ok(())
}

/// Writes each record, and removes the same terminal's file under another session (its tab moved to another one).
pub(crate) fn save(dir: &Path, records: &[Record]) -> Result<(), Fault> {
    let _turn = TURNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for record in records {
        let id = checked_id(&record.id)?;
        let file = dir.join(format!("{}-{id}.json", session_key(&record.session)));
        let text = serde_json::to_string(record)
            .map_err(|error| Fault::new("internal", error.to_string()))?;
        // A full disk keeps the content and writes it when there is room: the save is not refused for it.
        if let Err(fault) = write_kept(&file, text.as_bytes(), Some(0o600), 0o700)
            && !crate::disk::saves::disk_full(&fault)
        {
            return Err(fault);
        }
        remove_id(dir, id, Some(&file))?;
    }
    Ok(())
}

pub(crate) fn list(dir: &Path, session: &str, now: SystemTime) -> Vec<Record> {
    let prefix = format!("{}-", session_key(session));
    let mut records = Vec::new();
    let _ = now;
    for (name, path) in files(dir) {
        if !name.starts_with(&prefix) {
            continue;
        }
        let record = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok());
        // The hash names the session; the record says it exactly.
        if let Some(record) = record.filter(|record| record.session == session) {
            records.push(record);
        }
    }
    records.sort_by(|a, b| a.order.total_cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
    records
}

pub(crate) fn drop_ids(dir: &Path, ids: &[String]) -> Result<(), Fault> {
    for id in ids {
        remove_id(dir, checked_id(id)?, None)?;
    }
    Ok(())
}

/// What a sweep took: files and bytes.
#[derive(Serialize, Debug, Default, PartialEq)]
pub(crate) struct Swept {
    pub(crate) removed: usize,
    pub(crate) bytes: u64,
}

/// A record file's own name: `<16 hex>-<terminal id>.json`; the parts, or none for any other name.
fn record_name(name: &str) -> Option<(&str, &str)> {
    let stem = name.strip_suffix(".json")?;
    let (key, id) = stem.split_at_checked(16)?;
    let id = id.strip_prefix('-')?;
    (key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) && checked_id(id).is_ok())
        .then_some((key, id))
}

/// Removes the record files of sessions `sessions` does not name, each at least `SWEEP_MIN_AGE` old. `sessions` none
/// (the list could not be read): nothing goes. Age alone never removes a file.
pub(crate) fn sweep(dir: &Path, sessions: Option<&[String]>, now: SystemTime) -> Swept {
    let mut swept = Swept::default();
    let Some(sessions) = sessions else {
        return swept;
    };
    // The folder itself, never one it links to.
    if !fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    {
        return swept;
    }
    let live: std::collections::HashSet<String> = sessions
        .iter()
        .map(|session| session_key(session))
        .collect();
    for (name, path) in files(dir) {
        let Some((key, id)) = record_name(&name) else {
            continue;
        };
        if live.contains(key) {
            continue;
        }
        let Ok(before) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !before.is_file() {
            continue;
        }
        let age = before
            .modified()
            .ok()
            .and_then(|saved| now.duration_since(saved).ok())
            .unwrap_or_default();
        if age < SWEEP_MIN_AGE {
            continue;
        }
        // The content says which session and terminal it is: anything else is not this folder's record.
        let record = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok());
        let Some(record) =
            record.filter(|record| session_key(&record.session) == key && record.id == id)
        else {
            continue;
        };
        if live.contains(&session_key(&record.session)) {
            continue;
        }
        let _turn = TURNS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A write still waiting for space, or one that landed since it was looked at, keeps it.
        if crate::disk::saves::waiting_content(&path).is_some() {
            continue;
        }
        let unchanged = fs::symlink_metadata(&path).is_ok_and(|after| {
            after.len() == before.len() && after.modified().ok() == before.modified().ok()
        });
        if unchanged && fs::remove_file(&path).is_ok() {
            swept.removed += 1;
            swept.bytes += before.len();
        }
    }
    swept
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SweepParams {
    user_data: PathBuf,
    /// Every session file this computer still has; absent or null when that list could not be read.
    #[serde(default)]
    sessions: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListParams {
    user_data: PathBuf,
    session: String,
}

pub fn register(registry: &mut Registry) {
    registry.add("terminal.ipcPort", |call| TERMINAL_PORT.open_call(call));
    registry.add("terminalHistory.sweep", |call| {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let params: SweepParams = call.params()?;
                let dir = params.user_data.join(FOLDER);
                Reply::json(&sweep(&dir, params.sessions.as_deref(), SystemTime::now()))
            })
            .await
            .map_err(|_| Fault::new("internal", "The terminal history sweep panicked"))?
        })
    });
    registry.add("terminalHistory.list", |call| {
        // Files of up to 256 K each are read on the blocking pool, as `fs.*` does, never holding the core's requests.
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let params: ListParams = call.params()?;
                let dir = params.user_data.join(FOLDER);
                Reply::json(&list(&dir, &params.session, SystemTime::now()))
            })
            .await
            .map_err(|_| Fault::new("internal", "The terminal history call panicked"))?
        })
    });
}

/// Direct core IPC `terminal:shells`.
pub(crate) fn ipc_shells(ctx: IpcContext, args: Vec<Value>) -> Handled {
    TERMINAL_PORT.ask_value("shells", ctx, args)
}

/// Direct core IPC `terminal:request`.
pub(crate) fn ipc_request(ctx: IpcContext, args: Vec<Value>) -> Handled {
    TERMINAL_PORT.ask_value("request", ctx, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "momo-core-termhistory-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir.join(FOLDER)
    }

    fn record(session: &str, id: &str, order: f64, history: &str) -> Record {
        Record {
            session: session.into(),
            id: id.into(),
            order,
            cwd: "/work/app".into(),
            shell: Some("/bin/zsh".into()),
            exited: false,
            exit_code: None,
            error: None,
            history: history.into(),
        }
    }

    #[test]
    fn a_session_lists_its_own_terminals_oldest_first_with_cwd_and_history() {
        let dir = temp("list");
        let a2 = record("/s/a.jsonl", "id-2", 20.0, "second\r\n");
        let a1 = record("/s/a.jsonl", "id-1", 10.0, "first\r\n$ ");
        save(
            &dir,
            &[
                a2.clone(),
                a1.clone(),
                record("/s/b.jsonl", "id-3", 5.0, "other"),
            ],
        )
        .unwrap();
        assert_eq!(list(&dir, "/s/a.jsonl", SystemTime::now()), vec![a1, a2]);
        assert!(list(&dir, "/s/none.jsonl", SystemTime::now()).is_empty());
        assert!(list(&temp("missing"), "/s/a.jsonl", SystemTime::now()).is_empty());
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_save_replaces_the_terminal_and_follows_its_tab_to_another_session() {
        let dir = temp("move");
        save(&dir, &[record("/s/a.jsonl", "id-1", 1.0, "old")]).unwrap();
        save(&dir, &[record("/s/a.jsonl", "id-1", 1.0, "new")]).unwrap();
        assert_eq!(
            list(&dir, "/s/a.jsonl", SystemTime::now())[0].history,
            "new"
        );
        save(&dir, &[record("/s/b.jsonl", "id-1", 1.0, "moved")]).unwrap();
        assert!(list(&dir, "/s/a.jsonl", SystemTime::now()).is_empty());
        assert_eq!(
            list(&dir, "/s/b.jsonl", SystemTime::now())[0].history,
            "moved"
        );
        assert_eq!(files(&dir).len(), 1);
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_dropped_terminal_is_gone_from_disk_and_others_stay() {
        let dir = temp("drop");
        save(
            &dir,
            &[
                record("/s/a.jsonl", "id-1", 1.0, "secret"),
                record("/s/a.jsonl", "id-2", 2.0, "keep"),
            ],
        )
        .unwrap();
        drop_ids(&dir, &["id-1".into(), "never-saved".into()]).unwrap();
        let left = list(&dir, "/s/a.jsonl", SystemTime::now());
        assert_eq!(
            left.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["id-2"]
        );
        assert_eq!(files(&dir).len(), 1);
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn an_exited_terminal_comes_back_exited() {
        let dir = temp("exited");
        let mut gone = record("/s/a.jsonl", "id-1", 1.0, "bye");
        gone.exited = true;
        gone.error = Some("spawn failed".into());
        save(&dir, &[gone.clone()]).unwrap();
        assert_eq!(list(&dir, "/s/a.jsonl", SystemTime::now()), vec![gone]);
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn an_id_that_could_leave_the_folder_is_refused() {
        let dir = temp("ids");
        for id in ["", "../x", "a/b", "a.json", &"x".repeat(65)] {
            assert!(
                save(&dir, &[record("/s/a.jsonl", id, 1.0, "")]).is_err(),
                "{id}"
            );
            assert!(drop_ids(&dir, &[id.to_owned()]).is_err(), "{id}");
        }
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Review rows 30-32 and 35: only a gone session's record goes; a live one's stays whatever its age; an unreadable
    /// list keeps everything; a file that is not a record, or one with a write waiting, stays.
    #[test]
    fn a_sweep_removes_only_gone_sessions_records_and_never_by_age_alone() {
        let dir = temp("sweep");
        save(
            &dir,
            &[
                record("/s/live.jsonl", "a1", 1.0, "live"),
                record("/s/gone.jsonl", "b1", 1.0, "gone"),
            ],
        )
        .unwrap();
        let live = vec!["/s/live.jsonl".to_owned()];
        let month = SystemTime::now() + Duration::from_secs(31 * 24 * 60 * 60);
        // Not records of this folder: a stray JSON and a file whose content names another session.
        fs::write(dir.join("notes.json"), b"{}").unwrap();
        let stray = dir.join(format!("{}-c1.json", session_key("/s/gone.jsonl")));
        fs::write(
            &stray,
            serde_json::to_vec(&record("/s/other.jsonl", "c1", 1.0, "x")).unwrap(),
        )
        .unwrap();
        assert_eq!(sweep(&dir, None, month).removed, 0);
        // Young: kept even when gone.
        assert_eq!(sweep(&dir, Some(&live), SystemTime::now()).removed, 0);
        let swept = sweep(&dir, Some(&live), month);
        assert_eq!(swept.removed, 1);
        assert_eq!(list(&dir, "/s/gone.jsonl", month), Vec::new());
        assert_eq!(list(&dir, "/s/live.jsonl", month).len(), 1);
        assert!(dir.join("notes.json").exists() && stray.exists());
        fs::remove_dir_all(&dir).ok();
    }

    /// Review row 35: a gone session's record whose newest content still waits for space on a full disk stays; once
    /// that write is no longer waiting, the sweep takes it.
    #[test]
    fn a_sweep_keeps_a_record_whose_write_waits_for_space() {
        let dir = temp("waiting");
        save(&dir, &[record("/s/gone.jsonl", "w1", 1.0, "old")]).unwrap();
        let file = dir.join(format!("{}-w1.json", session_key("/s/gone.jsonl")));
        let month = SystemTime::now() + Duration::from_secs(31 * 24 * 60 * 60);
        let newer = serde_json::to_vec(&record("/s/gone.jsonl", "w1", 1.0, "newer")).unwrap();
        crate::disk::saves::set_waiting_for_test(&file, Some(&newer));
        let swept = sweep(&dir, Some(&[]), month);
        crate::disk::saves::set_waiting_for_test(&file, None);
        assert_eq!(swept.removed, 0);
        assert!(file.exists());
        assert_eq!(sweep(&dir, Some(&[]), month).removed, 1);
        assert!(!file.exists());
        fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    #[cfg(unix)]
    #[test]
    fn files_and_folder_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("mode");
        save(&dir, &[record("/s/a.jsonl", "id-1", 1.0, "x")]).unwrap();
        let (_, file) = files(&dir).remove(0);
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[tokio::test]
    async fn forwards_terminal_channels_over_port() {
        use std::sync::Arc;

        use serde_json::json;

        use crate::ipc::Caller;
        use crate::ports::{Port, apply_answer};
        use crate::server::Events;

        let _guard = crate::ipc::TEST_LOCK.lock().await;
        TERMINAL_PORT.replace(None);

        let ctx = |window: Option<i64>| IpcContext {
            caller: Caller {
                key: format!("w{}", window.unwrap_or(0)),
                window,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };

        assert_eq!(
            ipc_shells(ctx(Some(1)), vec![]).await.err().unwrap().code,
            "terminal_unavailable"
        );

        let (events, _tx, mut frames) = Events::capture();
        let port = Port::open(&events, 93_004, Value::Null).unwrap();
        TERMINAL_PORT.replace(Some(Arc::clone(&port)));

        let shells = tokio::spawn(ipc_shells(ctx(Some(5)), vec![json!("tab-1")]));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["event"], "port");
        assert_eq!(parsed["data"]["method"], "shells");
        assert_eq!(parsed["data"]["args"]["args"], json!(["tab-1"]));
        assert_eq!(parsed["data"]["args"]["caller"]["window"], 5);
        apply_answer(
            &port,
            parsed["data"]["ask"].as_u64().unwrap(),
            Ok(r#"[{"id":"pwsh","label":"PowerShell"}]"#),
        );
        assert_eq!(
            shells.await.unwrap().unwrap(),
            Some(json!([{"id": "pwsh", "label": "PowerShell"}]))
        );

        let req = tokio::spawn(ipc_request(
            ctx(Some(-2)),
            vec![json!("tab-1"), json!({"action": "list"})],
        ));
        let frame = frames.recv().await.unwrap();
        let parsed: Value = serde_json::from_slice(frame.parts().0).unwrap();
        assert_eq!(parsed["data"]["method"], "request");
        assert_eq!(
            parsed["data"]["args"]["args"],
            json!(["tab-1", {"action": "list"}])
        );
        apply_answer(&port, parsed["data"]["ask"].as_u64().unwrap(), Ok("[]"));
        assert_eq!(req.await.unwrap().unwrap(), Some(json!([])));

        TERMINAL_PORT.replace(None);
    }
}
