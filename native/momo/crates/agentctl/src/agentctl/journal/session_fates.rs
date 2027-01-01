//! What became of the sessions an id was handed out for: its tab closed (by whom, when), or it was deleted (by whom,
//! when) (`session-fates.ts`). The one record every control tool resolves a gone tab's id from, across relaunches.
//!
//! A session has one entry, by the computer it is saved on and its file (an entry with no file is kept by its ids
//! alone). Closing it again, or deleting it, replaces the entry and keeps every id it ever had. Kept in
//! `<userData>/agent-session-fates.json` (mode 0o600), newest `SESSION_FATES_MAX`.
//!
//! Seams: the clock. See `journal/mod.rs` for the deferred write that is a plain write here.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use super::call_journal::CallJournal;
use super::{
    Clock, js_number, number, object, read_array, string, stringify, system_clock, write_text,
};

pub const SESSION_FATES_MAX: usize = 1000;
/// Ids one session keeps: its saved id, and a tab id per reopen or relaunch.
const FATE_IDS_MAX: usize = 24;

/// A session an id named, as it was when it went.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FatedSession {
    pub native_handle: Option<crate::agent::types::ResumeHandle>,
    /// Every id that named it.
    pub ids: Vec<String>,
    /// Its session file on the computer it is saved on; absent when stock had written none.
    pub path: Option<String>,
    /// The paired host it is saved on; absent = this computer.
    pub device: Option<String>,
    /// "" for a session hidden from agents.
    pub title: String,
    pub hidden: bool,
    pub cwd: String,
    /// The session file of the session that opened it, when known.
    pub opened_by_session: Option<String>,
    /// Missing in legacy records; an empty string explicitly identifies this computer.
    pub opened_by_device: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FateState {
    Closed,
    Deleted,
}

impl FateState {
    pub fn as_str(self) -> &'static str {
        match self {
            FateState::Closed => "closed",
            FateState::Deleted => "deleted",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionFate {
    pub session: FatedSession,
    pub state: FateState,
    pub throwaway: bool,
    /// Epoch ms; 0 when the record predates this file.
    pub at: f64,
    /// Who closed or deleted it, in words an agent reads; "" when unknown.
    pub by: String,
}

impl SessionFate {
    pub fn to_json(&self) -> Value {
        let session = &self.session;
        let mut map = Map::new();
        map.insert(
            "ids".into(),
            Value::Array(session.ids.iter().cloned().map(Value::String).collect()),
        );
        if let Some(handle) = &session.native_handle {
            map.insert("nativeHandle".into(), serde_json::json!(handle));
        }
        if let Some(path) = &session.path {
            map.insert("path".into(), path.clone().into());
        }
        if let Some(device) = &session.device {
            map.insert("device".into(), device.clone().into());
        }
        map.insert("title".into(), session.title.clone().into());
        if self.throwaway {
            map.insert("throwaway".into(), true.into());
        }
        if session.hidden {
            map.insert("hidden".into(), true.into());
        }
        map.insert("cwd".into(), session.cwd.clone().into());
        if let Some(opened) = &session.opened_by_session {
            map.insert("openedBySession".into(), opened.clone().into());
            if let Some(device) = &session.opened_by_device {
                map.insert("openedByDevice".into(), device.clone().into());
            }
        }
        map.insert("state".into(), self.state.as_str().into());
        map.insert("at".into(), js_number(self.at));
        map.insert("by".into(), self.by.clone().into());
        Value::Object(map)
    }
}

pub fn parse_fate(value: &Value) -> Option<SessionFate> {
    let fields = object(value)?;
    let ids: Vec<String> = match fields.get("ids") {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|id| id.as_str().filter(|id| !id.is_empty()).map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let state = match string(fields, "state") {
        Some("closed") => FateState::Closed,
        Some("deleted") => FateState::Deleted,
        _ => return None,
    };
    if ids.is_empty() {
        return None;
    }
    let non_empty = |key: &str| {
        string(fields, key)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Some(SessionFate {
        session: FatedSession {
            ids: ids.into_iter().take(FATE_IDS_MAX).collect(),
            native_handle: fields
                .get("nativeHandle")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            path: non_empty("path"),
            device: non_empty("device"),
            title: string(fields, "title").unwrap_or("").to_owned(),
            hidden: fields.get("hidden") == Some(&Value::Bool(true)),
            cwd: string(fields, "cwd").unwrap_or("").to_owned(),
            opened_by_session: non_empty("openedBySession"),
            opened_by_device: string(fields, "openedByDevice").map(str::to_owned),
        },
        state,
        throwaway: fields.get("throwaway") == Some(&Value::Bool(true)),
        at: number(fields, "at").unwrap_or(0.0),
        by: string(fields, "by").unwrap_or("").to_owned(),
    })
}

/// Whether nothing that finds a session or its folder was lost in reading `row`. One with no ids was never found.
fn whole(row: &Value) -> bool {
    let Some(ids) = row["ids"].as_array() else {
        return false;
    };
    let named = |id: &Value| id.as_str().is_some_and(|id| !id.is_empty());
    ids.is_empty()
        || ids.iter().all(named)
            && row["cwd"].is_string()
            && (row["path"].is_null() || row["path"].is_string())
            && parse_fate(row).is_some()
}

/// Where a damaged `file` is kept as it was before the first save replaces it. While it is there no checkout is deleted,
/// also after a relaunch (#1355).
fn unread_file(file: &Path) -> PathBuf {
    file.with_extension("unread.json")
}

pub struct SessionFates {
    file: Option<PathBuf>,
    now: Clock,
    /// Oldest first.
    fates: Vec<SessionFate>,
    /// The file or a row of it could not be read, now or before a save replaced it (`unread_file`): a session it named
    /// may have no folder here.
    pub damaged: bool,
    pub changed: Option<Box<dyn Fn() + Send + Sync>>,
}

impl SessionFates {
    pub fn new(file: Option<PathBuf>) -> SessionFates {
        SessionFates::with_clock(file, system_clock())
    }

    pub fn with_clock(file: Option<PathBuf>, now: Clock) -> SessionFates {
        let fates = file
            .as_deref()
            .map(|file| read_array(file).iter().filter_map(parse_fate).collect())
            .unwrap_or_default();
        let damaged = file.as_deref().is_some_and(|file| {
            !matches!(unread_file(file).try_exists(), Ok(false))
                || match std::fs::read(file) {
                    Ok(bytes) => !serde_json::from_slice::<Vec<Value>>(&bytes)
                        .is_ok_and(|rows| rows.iter().all(whole)),
                    Err(error) => error.kind() != std::io::ErrorKind::NotFound,
                }
        });
        SessionFates {
            damaged,
            file,
            now,
            fates,
            changed: None,
        }
    }

    /// The newest entry `id` names.
    pub fn find(&self, id: &str) -> Option<SessionFate> {
        self.fates
            .iter()
            .rev()
            .find(|fate| fate.session.ids.iter().any(|named| named == id))
            .cloned()
    }

    /// The entry of the session saved at `path` on `device`.
    pub fn of(&self, path: &str, device: Option<&str>) -> Option<SessionFate> {
        self.fates
            .iter()
            .rev()
            .find(|fate| {
                fate.session.path.as_deref() == Some(path)
                    && fate.session.device.as_deref() == device
            })
            .cloned()
    }

    /// Last local close per path. A later manual close must supersede an
    /// older automatic one, including when their native handles differ.
    pub(crate) fn worker_closes(&self) -> HashMap<&str, Option<f64>> {
        self.fates
            .iter()
            .filter_map(|fate| {
                let session = &fate.session;
                if session.device.is_some() || session.hidden {
                    return None;
                }
                let done = fate.state == FateState::Closed && fate.by == fate_by::WORKER_DONE;
                Some((session.path.as_deref()?, done.then_some(fate.at)))
            })
            .collect()
    }

    /// Display evidence only. A restored tab may already be detached when main records its close.
    pub fn person_closed_children<'a>(
        &'a self,
        calls: Option<&'a CallJournal>,
    ) -> Vec<(&'a str, &'a str, f64)> {
        let mut seen = HashSet::new();
        let mut by_tab = None;
        self.fates
            .iter()
            .rev()
            .filter_map(|fate| {
                let child = &fate.session;
                let path = child.path.as_deref()?;
                if child.device.is_some()
                    || !seen.insert(path)
                    || child.hidden
                    || fate.state != FateState::Closed
                    || fate.by != fate_by::PERSON
                    || fate.at <= 0.0
                {
                    return None;
                }
                let opener = match (
                    child.opened_by_session.as_deref(),
                    child.opened_by_device.as_deref(),
                ) {
                    (Some(opener), Some("")) => opener,
                    (None, None) => {
                        // Release writes current/former tab ids, then the saved id, then ids from older fates.
                        let calls = calls?;
                        let openers = by_tab.get_or_insert_with(|| calls.local_tab_openers());
                        let saved = crate::agentctl::service::text::saved_id_of_path(Some(path));
                        super::call_journal::recorded_opener(
                            openers,
                            child
                                .ids
                                .iter()
                                .map(String::as_str)
                                .take_while(|id| Some(*id) != saved.as_deref()),
                        )?
                    }
                    _ => return None,
                };
                (opener != path).then_some((path, opener, fate.at))
            })
            .collect()
    }

    /// Its tab closed and the session stays saved. A deleted session stays deleted: a late close never revives it.
    pub fn closed(&mut self, session: FatedSession, by: &str) {
        self.closed_worker(session, by, false);
    }

    pub(crate) fn closed_worker(&mut self, session: FatedSession, by: &str, throwaway: bool) {
        self.put(session, FateState::Closed, by, (self.now)(), throwaway);
    }

    pub(crate) fn local_closes(&self) -> impl DoubleEndedIterator<Item = &SessionFate> {
        self.fates
            .iter()
            .filter(|f| f.session.device.is_none() && f.session.path.is_some())
    }

    /// It was deleted; `at` when the delete is older than this call (a tombstone's time).
    pub fn deleted(&mut self, session: FatedSession, by: &str, at: Option<f64>) {
        let at = at.unwrap_or_else(|| (self.now)());
        self.put(session, FateState::Deleted, by, at, false);
    }

    fn put(&mut self, session: FatedSession, state: FateState, by: &str, at: f64, throwaway: bool) {
        let (named_path, named_device, named_ids) = (
            session.path.clone(),
            session.device.clone(),
            session.ids.clone(),
        );
        let same = |fate: &SessionFate| match &named_path {
            Some(path) => {
                fate.session.path.as_ref() == Some(path)
                    && fate.session.device == named_device
                    && (fate.session.native_handle == session.native_handle
                        || ((fate.session.native_handle.is_none()
                            || session.native_handle.is_none())
                            && named_ids.iter().any(|id| fate.session.ids.contains(id))))
            }
            None => {
                fate.session.path.is_none()
                    && fate.session.ids.iter().any(|id| named_ids.contains(id))
            }
        };
        let before: Vec<&SessionFate> = self.fates.iter().filter(|fate| same(fate)).collect();
        if state == FateState::Closed && before.iter().any(|fate| fate.state == FateState::Deleted)
        {
            return;
        }
        let earlier = before.last().map(|fate| fate.session.clone());
        let mut ids: Vec<String> = Vec::new();
        for id in session
            .ids
            .iter()
            .chain(before.iter().flat_map(|fate| fate.session.ids.iter()))
        {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids.truncate(FATE_IDS_MAX);
        let opener = if session.opened_by_session.is_some() {
            Some(&session)
        } else {
            earlier.as_ref()
        };
        let opened_by_session = opener
            .and_then(|row| row.opened_by_session.clone())
            .filter(|path| !path.is_empty());
        let opened_by_device = opener.and_then(|row| row.opened_by_device.clone());
        // A delete that knows less than the close before it (a saved id alone) keeps what the close recorded.
        let title = if session.title.is_empty() {
            earlier
                .as_ref()
                .map(|earlier| earlier.title.clone())
                .unwrap_or_default()
        } else {
            session.title.clone()
        };
        let cwd = if session.cwd.is_empty() {
            earlier
                .as_ref()
                .map(|earlier| earlier.cwd.clone())
                .unwrap_or_default()
        } else {
            session.cwd.clone()
        };
        let fate = SessionFate {
            session: FatedSession {
                native_handle: session
                    .native_handle
                    .clone()
                    .or_else(|| earlier.and_then(|e| e.native_handle)),
                ids,
                title,
                cwd,
                opened_by_session,
                opened_by_device,
                ..session
            },
            state,
            throwaway,
            at,
            by: by.to_owned(),
        };
        self.fates.retain(|held| !same(held));
        self.fates.push(fate);
        if self.fates.len() > SESSION_FATES_MAX {
            let extra = self.fates.len() - SESSION_FATES_MAX;
            self.fates.drain(..extra);
        }
        if let Some(changed) = &self.changed {
            changed();
        }
        let Some(file) = &self.file else { return };
        if self.damaged
            && let Err(error) = keep_unread(file)
        {
            eprintln!("[session-fates] damaged file not kept, so nothing is saved: {error}");
            return;
        }
        let text = stringify(self.fates.iter().map(SessionFate::to_json).collect());
        if let Err(error) = write_text(file, &text, Some(0o600)) {
            eprintln!("[session-fates] not saved: {error}");
        }
    }
}

/// Copies a damaged `file` to `unread_file`, once. The copy must be on disk before the file is replaced.
fn keep_unread(file: &Path) -> Result<(), String> {
    let beside = unread_file(file);
    if beside.try_exists().map_err(|error| error.to_string())? {
        return Ok(());
    }
    let bytes = match std::fs::read(file) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        read => read.map_err(|error| error.to_string())?,
    };
    crate::disk::saves::SAVES
        .commit(&beside, &bytes, 0o600)
        .map_err(|error| error.message)
}

/// "on 2026-11-10 04:12 UTC by <who>", each part only when known.
pub fn fate_when(at: f64, by: &str) -> String {
    let when = if at > 0.0 {
        format!(" on {} UTC", utc_minutes(at))
    } else {
        String::new()
    };
    let who = if by.is_empty() {
        String::new()
    } else {
        format!(" by {by}")
    };
    format!("{when}{who}")
}

/// `new Date(at).toISOString().slice(0, 16).replace("T", " ")`.
fn utc_minutes(at: f64) -> String {
    let minutes = (at / 60_000.0).floor() as i64;
    let days = minutes.div_euclid(1440);
    let of_day = minutes.rem_euclid(1440);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    // `toISOString` writes a year past 9999 or before 0 with a sign and six digits.
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs())
    };
    let stamp = format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}",
        of_day / 60,
        of_day % 60
    );
    stamp.chars().take(16).collect()
}

/// Who a fate names when no session's own call closed or deleted it.
pub mod fate_by {
    /// A tab nobody closed through the control tools.
    pub const PERSON: &str = "the user or its window (its tab was closed in Momo)";
    /// The control tools' own close of a finished child.
    pub const AUTO_CLOSE: &str = "Momo (its result had reached the session that opened it)";
    /// A delivered worker without an error or problem verdict. Display evidence only.
    pub const WORKER_DONE: &str =
        "Momo (the worker finished successfully and delivered its result)";
    /// The control tools' own delete of a throwaway session.
    pub const THROWAWAY: &str =
        "Momo (it was opened as throwaway, and its outcome had reached the session that opened it)";
    /// The control tools' close of a resting child whose opener's tab closed.
    pub const ORPHAN: &str = "Momo (the session that opened it had closed, and it was resting)";
    /// A delete the control tools did not make: only its tombstone tells of it.
    pub const APP: &str = "someone in Momo (the sidebar's Delete, /delete or a paired device)";
}
