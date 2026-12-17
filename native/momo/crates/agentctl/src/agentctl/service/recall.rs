//! Cross-session recall. Use the same host snapshot and visibility checks as
//! momo_sessions. Native journals aren't JSONL and don't enter the stock cache.
//! Index their text in RAM for this request only, so a hide/delete leaves no index.
use std::{collections::HashSet, path::Path, time::Duration};

use serde::Deserialize;
use serde_json::{Value, json};

use super::AgentControl;
use super::fail::{Fail, R, fail};
use super::host::ListedSession;
use super::js::one_line;
use super::text::{content_text, saved_id_of_path, utc_date};
use super::types::{AgentMessage, ControlTab, StoredSession};

const NATIVE_WINDOW: usize = 32;
const JOURNAL_BYTES: usize = 128_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recall {
    query: String,
    project: Option<String>,
    workspace: Option<String>,
    since: Option<String>,
    until: Option<String>,
    limit: Option<usize>,
}

fn date(value: &str) -> R<f64> {
    utc_date(value).ok_or_else(|| Fail::Tool("Use a UTC date YYYY-MM-DD.".into()))
}

fn excerpt(text: &str) -> String {
    let lines = text.lines().map(String::from).collect::<Vec<_>>();
    one_line(&crate::redact::secret_lines(&lines).join(" "), 600)
}

// Quote keywords as data. No MATCH operators, column expressions or SQL supplied by the caller.
fn journal_hits(query: &str, docs: Vec<(StoredSession, String)>) -> rusqlite::Result<Vec<Value>> {
    if docs.is_empty() {
        return Ok(Vec::new());
    }
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch("CREATE VIRTUAL TABLE journal USING fts5(title, body)")?;
    let mut insert = db.prepare("INSERT INTO journal(rowid,title,body) VALUES (?,?,?)")?;
    for (i, (row, body)) in docs.iter().enumerate() {
        insert.execute((i as i64, excerpt(&row.title), body))?;
    }
    let terms = query
        .split_whitespace()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut stmt = db.prepare("SELECT rowid, snippet(journal,-1,'','',' … ',32) FROM journal WHERE journal MATCH ? ORDER BY rank")?;
    stmt.query_map([terms], |r| {
        let (row, _) = &docs[r.get::<_, i64>(0)? as usize];
        Ok(journal_hit(row, &r.get::<_, String>(1)?))
    })?
    .collect()
}

fn journal_text(messages: &[AgentMessage]) -> String {
    let mut body = String::new();
    for message in messages
        .iter()
        .rev()
        .filter(|m| matches!(m.role.as_str(), "assistant" | "user"))
    {
        let text = content_text(message.content.as_ref());
        let end = text.floor_char_boundary(JOURNAL_BYTES - body.len());
        body.push_str(&text[..end]);
        if end < text.len() || body.len() == JOURNAL_BYTES {
            break;
        }
        body.push('\n');
    }
    let lines = body.lines().map(String::from).collect::<Vec<_>>();
    crate::redact::secret_lines(&lines).join("\n")
}

fn journal_hit(row: &StoredSession, snippet: &str) -> Value {
    json!({"source":"journal","session":row.id,"title":excerpt(&row.title),
        "folder":row.cwd,"modified":row.modified,"excerpt":excerpt(snippet)})
}

fn memory_hits(
    pages: &Value,
    limit: usize,
    in_range: impl Fn(&str) -> bool,
    visible: impl Fn(&str) -> bool,
) -> Vec<Value> {
    let mut hits = Vec::new();
    let results = &pages["result"];
    for kind in ["conclusion_hits", "raw_hits", "hits"] {
        for hit in results[kind].as_array().into_iter().flatten() {
            let at = hit["created_at"].as_str().unwrap_or_default();
            if !in_range(at) {
                continue;
            }
            if kind == "hits" {
                // Generated session pages don't carry a verified source id.
                if hit["path"]
                    .as_str()
                    .is_none_or(|path| path.starts_with("sessions/"))
                {
                    continue;
                }
            } else {
                let Some(id) = hit["session_id"].as_str() else {
                    continue;
                };
                if !visible(id) {
                    continue;
                }
            }
            let body = hit["excerpt"]
                .as_str()
                .or_else(|| hit["snippet"].as_str())
                .unwrap_or_default();
            hits.push(json!({"source":kind,"workspace":pages["workspace"],"project":pages["project"],
                    "session":hit["session_id"],"path":hit["path"],"created":hit["created_at"],
                    "title":excerpt(hit["title"].as_str().unwrap_or_default()),"excerpt":excerpt(body)}));
            if hits.len() == limit {
                return hits;
            }
        }
    }
    hits
}

impl AgentControl {
    pub(super) async fn recall_tool(&self, caller: &ControlTab, args: Recall) -> R<String> {
        let query = args.query.trim();
        let folder = args
            .project
            .as_deref()
            .filter(|p| Path::new(p).is_absolute());
        if caller.device.is_some()
            || query.is_empty()
            || query.contains('\0')
            || args.project.as_ref().is_some_and(|s| s.trim().is_empty())
            || args
                .workspace
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || args.project.is_none() || folder.is_some())
        {
            return fail(
                "Use local keywords and optionally a Memory project (workspace optional) or absolute folder.",
            );
        }
        let since = args.since.as_deref().map(date).transpose()?;
        let until = args.until.as_deref().map(date).transpose()?;
        if since.zip(until).is_some_and(|(a, b)| a >= b) {
            return fail("until must follow since.");
        }
        let in_range = |at: &str| {
            since.is_none() && until.is_none()
                || crate::clock::parse_iso(at).is_some_and(|ms| {
                    since.is_none_or(|start| ms >= start) && until.is_none_or(|end| ms < end)
                })
        };
        let limit = args.limit.unwrap_or(10).clamp(1, 30);
        let actor = saved_id_of_path(caller.session_path.as_deref());
        let own_journal =
            caller
                .backend
                .zip(caller.session_path.as_deref())
                .and_then(|(backend, id)| {
                    crate::agent::registry::AdapterRegistry::journal_id(backend, id)
                        .map(|id| crate::sessions::journal_ref(backend, &id))
                });
        let journals = args.project.is_none() || folder.is_some();
        let memory = async {
            if folder.is_some() {
                return Ok(Value::Null);
            }
            let request = json!({"actor":actor,"query":query,"project":args.project,"workspace":args.workspace});
            tokio::time::timeout(
                Duration::from_secs(5),
                self.host.ask::<Value>("memory.query", request),
            )
            .await
            .map_err(|_| Fail::Tool("Memory timed out".into()))?
        };
        // The host supplies hidden flags even for rows it withheld snippets from.
        let listed = self
            .host
            .ask::<Vec<ListedSession>>("stored", json!({"query":journals.then_some(query)}));
        let (pages, rows) = tokio::join!(memory, listed);
        let rows = rows?;
        let state = self.host.state();
        let mut hidden: HashSet<_> = rows
            .iter()
            .filter(|row| row.hidden)
            .map(|row| row.id.clone())
            .collect();
        hidden.extend(
            state
                .tabs
                .iter()
                .filter(|t| t.hidden)
                .filter_map(|t| saved_id_of_path(t.session_path.as_deref())),
        );
        let mut notes = Vec::new();
        let pages = match pages {
            Ok(value) => value,
            Err(e) if !journals => return Err(e),
            Err(e) => {
                notes.push(if e.has_code("memory_scope") {
                    "Specify a Memory project to include indexed pages and conclusions."
                } else {
                    "Memory unavailable. Showing journal matches only."
                });
                Value::Null
            }
        };
        let mut hits = memory_hits(&pages, limit, in_range, |id| {
            !hidden.contains(id)
                && actor.as_deref() != Some(id)
                && state.deleted_at_id(id).is_none()
        });
        let search_journals = journals && hits.len() < limit;
        let rows = if search_journals || super::ptc::active() {
            state.stored_rows(None, None, rows)
        } else {
            Vec::new()
        };
        if search_journals {
            let mut native = Vec::new();
            let mut stock = Vec::new();
            let needle = query.to_lowercase();
            for row in &rows {
                let here = folder.map_or_else(
                    || {
                        row.cwd == caller.cwd
                            || caller
                                .worktree
                                .as_ref()
                                .is_some_and(|w| row.cwd == w.base_cwd)
                    },
                    |cwd| row.cwd == cwd,
                );
                if !here
                    || row.hidden
                    || hidden.contains(&row.id)
                    || !in_range(&row.modified)
                    || caller.session_path.as_deref() == Some(&row.path)
                    || own_journal.as_ref() == Some(&row.path)
                    || row.tab_id.as_ref() == Some(&caller.tab_id)
                    || state.deleted_at_id(&row.id).is_some()
                {
                    continue;
                }
                if row.path.starts_with("momo-journal:") {
                    native.push(row);
                } else if stock.len() >= limit {
                    continue;
                } else if let Some(snippet) = &row.snippet {
                    stock.push(journal_hit(row, snippet));
                } else if let Some(text) = [&row.title, &row.first_message]
                    .into_iter()
                    .find(|text| text.to_lowercase().contains(&needle))
                {
                    stock.push(journal_hit(row, text));
                }
            }
            native.sort_by(|a, b| b.modified.cmp(&a.modified));
            if native.len() > NATIVE_WINDOW {
                notes.push("Searched the 32 most recently modified native journals in range.");
            }
            let mut docs = Vec::new();
            for row in native.into_iter().take(NATIVE_WINDOW) {
                // Re-check admission on the host immediately before opening a journal.
                let Ok(messages) = self
                    .host
                    .ask::<Vec<AgentMessage>>("memory.journal", json!({"sessionPath":row.path}))
                    .await
                else {
                    continue;
                };
                docs.push((row.clone(), journal_text(&messages)));
            }
            let keywords = query.to_owned();
            let matches = tokio::task::spawn_blocking(move || journal_hits(&keywords, docs))
                .await
                .map_err(|_| Fail::other("Journal search interrupted"))?
                .map_err(|_| Fail::other("Journal FTS5 search failed"))?;
            hits.extend(matches);
            hits.extend(stock);
            hits.truncate(limit);
        }
        super::ptc::remember_recalled(&hits, &rows)?;
        if !hits.is_empty()
            && !caller.hidden
            && let Some(bot) = self.bot_of_folder(&caller.cwd)
            && caller
                .session_path
                .as_deref()
                .is_some_and(|path| bot.has_session(path))
        {
            self.mem().bot_recall.insert(bot.id, excerpt(query));
        }
        Ok(json!({"hits":hits,"notes":notes}).to_string())
    }
}
