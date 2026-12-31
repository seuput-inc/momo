//! Cross-session recall. Use the same host snapshot and visibility checks as
//! momo_sessions. Native bot journals keep only an offset cache. All text
//! comes from the currently authorized journal, never from a cached result.
use std::{collections::HashSet, path::Path, time::Duration};

use momo_services::home_repo::Error as HomeError;
use serde::Deserialize;
use serde_json::{Value, json};

use super::fail::{Fail, R, fail};
use super::host::ListedSession;
use super::js::one_line;
use super::ptc::{self, RESPONSE_BYTES};
use super::text::{content_text, saved_id_of_path, utc_date};
use super::types::{AgentMessage, ControlTab, StoredSession, Tool};
use super::{AgentControl, home_repo};
use crate::sessions::search::resolution;

mod bot;
mod offsets;

const EXCERPT: usize = 240;

fn owner_text(text: &str) -> bool {
    crate::agent::journal::usable_session_title(text) && !text.trim_start().starts_with("<momo-")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recall {
    query: String,
    project: Option<String>,
    workspace: Option<String>,
    since: Option<String>,
    until: Option<String>,
    limit: Option<usize>,
    #[serde(default)]
    include_home: bool,
}

fn date(value: &str) -> R<f64> {
    utc_date(value).ok_or_else(|| Fail::Tool("Use a UTC date YYYY-MM-DD.".into()))
}

fn excerpt(text: &str) -> String {
    let lines = text.lines().map(String::from).collect::<Vec<_>>();
    one_line(&crate::redact::secret_lines(&lines).join(" "), EXCERPT)
}

// Match literal terms in individual messages. unicode61 treats an entire
// Korean word (including particles) as one token. Ranking a whole session
// also lets recent replies bury the owner's original link.
struct Keywords {
    terms: Vec<String>,
    youtube: bool,
}

impl Keywords {
    fn new(query: &str) -> Self {
        let terms: Vec<_> = query.split_whitespace().map(str::to_lowercase).collect();
        let youtube = terms.iter().any(|s| Self::youtube_term(s));
        Self { terms, youtube }
    }

    fn youtube_term(term: &str) -> bool {
        matches!(
            term,
            "유튜브" | "유튜브영상" | "youtube" | "youtube.com" | "youtu.be"
        )
    }

    fn locate(&self, text: &str) -> Option<(bool, usize)> {
        let lower = text.to_lowercase();
        let link = ["youtu.be/", "youtube.com/", "youtube-nocookie.com/"]
            .into_iter()
            .find_map(|host| lower.find(host));
        let mut first = lower.len();
        for term in &self.terms {
            let at = if self.youtube
                && (Self::youtube_term(term) || matches!(term.as_str(), "영상" | "video"))
            {
                link.or_else(|| lower.find(term))?
            } else {
                lower.find(term)?
            };
            first = first.min(at);
        }
        if self.youtube
            && let Some(url) = link
        {
            first = url;
        }
        // A case mapping can change byte lengths.
        let offset = if text.len() == lower.len() {
            text.floor_char_boundary(first)
        } else {
            text.char_indices()
                .nth(lower[..first].chars().count())
                .map_or(0, |(i, _)| i)
        };
        Some((
            link.is_some() || lower.contains("https://") || lower.contains("http://"),
            offset,
        ))
    }

    fn snippet(&self, text: &str) -> Option<(bool, String)> {
        self.locate(text)?;
        // Mask complete lines (including multi-line keys) before cropping.
        let clean =
            crate::redact::secret_lines(&text.lines().map(String::from).collect::<Vec<_>>())
                .join(" ");
        let (link, at) = self.locate(&clean)?;
        let start = clean[..at]
            .char_indices()
            .rev()
            .nth(64)
            .map_or(0, |(i, _)| i);
        Some((link, one_line(&clean[start..], EXCERPT)))
    }
}

#[derive(Default)]
struct Matches {
    hits: Vec<(u8, Value)>,
    partial: bool,
}

impl Matches {
    fn search(
        &mut self,
        query: &Keywords,
        row: &StoredSession,
        messages: impl Iterator<Item = (bool, String, Option<usize>)>,
        limit: usize,
    ) {
        let mut found = Vec::new();
        let mut best = 4;
        for (owner, text, end) in messages {
            if owner && !owner_text(&text) {
                continue;
            }
            let Some((link, snippet)) = query.snippet(&text) else {
                continue;
            };
            let rank = if owner && link {
                0
            } else if resolution(&snippet) {
                1
            } else if owner {
                2
            } else {
                3
            };
            if rank < best {
                found.clear();
                best = rank;
            }
            if rank == best && found.len() < limit && !found.iter().any(|(s, _)| s == &snippet) {
                found.push((snippet, end));
                if found.len() == limit && best == 0 {
                    break;
                }
            }
        }
        if found.is_empty()
            && let Some((_, snippet)) = query.snippet(&row.title)
        {
            found.push((snippet, None));
        }
        self.hits.extend(found.into_iter().map(|(snippet, end)| {
            let mut hit = journal_hit(row, &snippet);
            if let Some(end) = end {
                hit["read"] = json!({"session":row.id,"before":end.to_string(),"limit":5});
            }
            (best, hit)
        }));
    }
}

fn journal_hit(row: &StoredSession, snippet: &str) -> Value {
    json!({"source":"journal","session":row.id,"title":excerpt(&row.title),
        "folder":row.cwd,"modified":row.modified,"excerpt":excerpt(snippet)})
}

// Count what the caller can actually read. Different sources (or secrets)
// can produce the same masked, shortened excerpt. Keep the first in rank order.
fn unique_excerpts() -> impl FnMut(&Value) -> bool {
    let mut seen = HashSet::new();
    move |hit| {
        let text = hit["excerpt"].as_str().unwrap_or_default();
        text.is_empty() || seen.insert(text.to_owned())
    }
}

fn memory_hits(
    pages: &Value,
    limit: usize,
    in_range: impl Fn(&str) -> bool,
    visible: impl Fn(&str) -> bool,
) -> Vec<Value> {
    let mut hits = Vec::new();
    let mut unique = unique_excerpts();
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
            let hit = json!({"source":kind,"workspace":pages["workspace"],"project":pages["project"],
                    "session":hit["session_id"],"path":hit["path"],"created":hit["created_at"],
                    "title":excerpt(hit["title"].as_str().unwrap_or_default()),"excerpt":excerpt(body)});
            if !unique(&hit) {
                continue;
            }
            hits.push(hit);
            if hits.len() == limit {
                return hits;
            }
        }
    }
    hits
}

impl AgentControl {
    async fn search_journals(
        &self,
        query: &str,
        bot_rows: &[StoredSession],
        native: Vec<&StoredSession>,
        limit: usize,
    ) -> R<(Vec<(u8, Value)>, bool, bool)> {
        let profile = self.bots().profile().map(Path::to_owned);
        let mut matches = Vec::new();
        let mut unavailable = false;
        let mut partial = false;
        for row in bot_rows.iter().chain(native) {
            let messages = if row.native_handle.is_some() {
                None
            } else {
                // A cached match never grants access. The owner opens the journal
                // through the same permission and alias checks as transcript reads.
                let Ok(messages) = self
                    .host
                    .ask::<Vec<AgentMessage>>("memory.journal", json!({"sessionPath":row.path}))
                    .await
                else {
                    unavailable = true;
                    continue;
                };
                Some(messages)
            };
            let root = profile.clone();
            let terms = Keywords::new(query);
            let row = row.clone();
            let found = tokio::task::spawn_blocking(move || {
                let mut found = Matches::default();
                if let Some(messages) = messages {
                    let visible =
                        messages
                            .into_iter()
                            .enumerate()
                            .rev()
                            .filter_map(|(position, m)| {
                                if !matches!(m.role.as_str(), "user" | "assistant")
                                    || m.synthetic == Some(true)
                                    || m.attribution.as_deref() == Some("agent")
                                {
                                    return None;
                                }
                                Some((
                                    m.role == "user",
                                    content_text(m.content.as_ref()),
                                    (row.tab_id.is_none() && row.bot_chat_id.is_none())
                                        .then_some(position + 1),
                                ))
                            });
                    found.search(&terms, &row, visible, limit);
                } else if root
                    .as_deref()
                    .and_then(|root| found.search_bot(&terms, &row, root, limit))
                    .is_none()
                {
                    return None;
                }
                Some(found)
            })
            .await
            .map_err(|_| Fail::other("Journal search interrupted"))?;
            let Some(found) = found else {
                unavailable = true;
                continue;
            };
            partial |= found.partial;
            if found.hits.is_empty() {
                continue;
            }
            matches.extend(found.hits);
            matches.sort_by_key(|(rank, _)| *rank);
            let mut unique = unique_excerpts();
            matches.retain(|(_, hit)| unique(hit));
            matches.truncate(limit);
            if matches.len() == limit && matches.last().is_some_and(|(rank, _)| *rank == 0) {
                break;
            }
        }
        Ok((matches, partial, unavailable))
    }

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
        // The stock search is global. A registered bot will search its own
        // journals below, so ask only for the visibility snapshot here.
        let bot_scope = caller
            .session_path
            .as_ref()
            .is_some_and(|p| self.bots().of_session(p).is_some())
            && folder.is_none_or(|cwd| cwd == Path::new(&caller.cwd));
        let listed = self.host.ask::<Vec<ListedSession>>(
            "stored",
            json!({"forAgents":true,"query":(journals && !bot_scope).then_some(query)}),
        );
        // Home is always bound to the live project. A Memory project, folder
        // override or date filter does not name a Home search scope.
        let search_home =
            args.include_home && args.project.is_none() && since.is_none() && until.is_none();
        let home = async {
            if !search_home {
                return Err(HomeError::Forbidden);
            }
            let scope = self.home_authorized(caller).await?;
            let raw = self
                .home_tool(
                    caller,
                    Tool::HomeSearch,
                    &json!({"query":query,"limit":limit.min(5)}),
                )
                .await?;
            let mut results: Value =
                serde_json::from_str(&raw).map_err(|_| HomeError::Forbidden)?;
            let Value::Array(hits) = results.get_mut("hits").ok_or(HomeError::Forbidden)?.take()
            else {
                return Err(HomeError::Forbidden);
            };
            Ok((scope, hits))
        };
        let (pages, rows, home) = tokio::join!(memory, listed, home);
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
                .filter(|t| t.device.is_none() && t.hidden)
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
                && state.deleted_local_id(id).is_none()
        });
        let mut rows = if journals || super::ptc::active() {
            state.stored_rows(None, None, rows)
        } else {
            Vec::new()
        };
        if journals {
            let mut bot_rows = if folder.is_none_or(|cwd| cwd == Path::new(&caller.cwd)) {
                self.recall_bot_rows(caller).await?
            } else {
                Vec::new()
            };
            bot_rows.retain(|row| !hidden.contains(&row.id) && in_range(&row.modified));
            let mut native = Vec::new();
            let mut stock = Vec::new();
            let needle = query.to_lowercase();
            // Port hosts may only implement stock search. YouTube aliases also
            // match URLs without the literal query in the transcript.
            let terms = Keywords::new(query);
            let indexed = self.host.native_services() && !bot_scope && !terms.youtube;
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
                    || state.deleted_local_id(&row.id).is_some()
                    || state.deleted_at_path(&row.path, None).is_some()
                    || row.bot_chat_id.is_some()
                    || bot_rows.iter().any(|bot| bot.path == row.path)
                {
                    continue;
                }
                if row.path.starts_with("momo-journal:") {
                    if !indexed || row.snippet.is_some() || terms.locate(&row.title).is_some() {
                        native.push(row);
                    }
                } else if let Some(text) = row.snippet.as_ref().or_else(|| {
                    [&row.title, &row.first_message]
                        .into_iter()
                        .find(|text| text.to_lowercase().contains(&needle))
                }) {
                    let hit = journal_hit(row, text);
                    stock.push((if resolution(text) { 1 } else { 4 }, hit));
                }
            }
            native.sort_by(|a, b| b.modified.cmp(&a.modified));
            let current = |row: &StoredSession| {
                own_journal.as_ref() == Some(&row.path)
                    || caller.session_path.as_ref() == Some(&row.path)
            };
            bot_rows.sort_by(|a, b| {
                current(b)
                    .cmp(&current(a))
                    .then_with(|| b.modified.cmp(&a.modified))
            });
            let (mut matches, partial, unavailable) = self
                .search_journals(query, &bot_rows, native, limit)
                .await?;
            if partial {
                notes.push("Some large journal entries exceeded the search budget.");
            }
            if unavailable {
                notes.push("Some journals were unavailable.");
            }
            matches.extend(hits.into_iter().map(|hit| (2, hit)));
            matches.extend(stock);
            matches.sort_by_key(|(rank, _)| *rank);
            hits = matches.into_iter().map(|(_, hit)| hit).collect();
            if hits.iter().any(|hit| {
                hit["source"] == "journal" && !bot_rows.iter().any(|r| hit["session"] == r.id)
            }) {
                let latest = self.host.stored_rows(None, None, true).await?;
                let state = self.host.state();
                let visible: HashSet<_> = latest
                    .iter()
                    .filter(|row| {
                        !row.hidden
                            && row.bot_chat_id.is_none()
                            && state.deleted_local_id(&row.id).is_none()
                            && state.deleted_at_path(&row.path, None).is_none()
                            && !state.tabs.iter().any(|tab| {
                                tab.device.is_none()
                                    && tab.hidden
                                    && tab.session_path.as_deref() == Some(&row.path)
                            })
                    })
                    .map(|row| (&row.id, &row.path, &row.cwd))
                    .collect();
                // A multi-step plan must still detect a replaced address at
                // the next step, even when we suppress its excerpt here.
                for removed in hits.extract_if(.., |hit| {
                    hit["source"] == "journal"
                        && !bot_rows.iter().any(|r| hit["session"] == r.id)
                        && !rows.iter().any(|row| {
                            hit["session"] == row.id
                                && visible.contains(&(&row.id, &row.path, &row.cwd))
                        })
                }) {
                    ptc::remember_recalled(&[removed], &rows)?;
                }
            }
            // A long scan can overlap a hide, deletion or transfer. Revalidate
            // the bot's private sources before returning any excerpts.
            if !bot_rows.is_empty() {
                let visible = self.recall_bot_rows(caller).await?;
                hits.retain(|hit| {
                    !bot_rows.iter().any(|r| {
                        hit["session"] == r.id
                            && !visible.iter().any(|v| v.id == r.id && v.path == r.path)
                    })
                });
                for row in visible {
                    if !rows.iter().any(|r| r.path == row.path) {
                        rows.push(row);
                    }
                }
            }
            hits.retain(unique_excerpts());
            hits.truncate(limit);
        }
        let home_note;
        if search_home {
            // Recheck after the journal search. Neither a changed scope nor
            // a failed recheck may release the prepared hits.
            let checked = async {
                let (scope, results) = home?;
                if self.home_authorized(caller).await? != scope {
                    return Err(HomeError::Forbidden);
                }
                Ok(results)
            }
            .await;
            match checked {
                Ok(results) => {
                    let home_hits = results.into_iter().map(|row| json!({
                        "source":"home", "ref":row["ref"], "title":row["title"], "excerpt":row["excerpt"]
                    }));
                    hits.splice(0..0, home_hits);
                    hits.truncate(limit);
                }
                Err(error) => {
                    home_note = home_repo::failure(error);
                    notes.push(&home_note);
                }
            }
        } else if args.include_home {
            notes.push("Home search requires the current project without date filters.");
        }
        if !args.include_home {
            let mut bytes = 0;
            let mut clipped = false;
            hits.retain(|hit| {
                let size = hit.to_string().len() + 1;
                if bytes + size > RESPONSE_BYTES - 512 {
                    clipped = true;
                    return false;
                }
                bytes += size;
                true
            });
            if clipped {
                notes.push("Refine keywords or dates for more matches.");
            }
        }
        ptc::remember_recalled(&hits, &rows)?;
        if hits.iter().any(|h| h["source"] != "home")
            && !caller.hidden
            && let Some(bot) = self.bot_of_folder(&caller.cwd)
            && caller
                .session_path
                .as_deref()
                .is_some_and(|path| bot.has_session(path))
        {
            self.mem().bot_recall.insert(bot.id, excerpt(query));
        }
        let raw = json!({"hits":hits,"notes":notes}).to_string();
        if args.include_home && !ptc::active() {
            ptc::home_response(raw)
        } else {
            Ok(raw)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        Files,
        host::Caps,
        tests::{port_for, rig_with_port, session_tab},
        tuning::Tuning,
    };
    use super::*;

    #[tokio::test]
    async fn indexed_recall_drops_a_session_hidden_during_the_scan() {
        let state =
            json!({"enabled":true,"tabs":[session_tab("a","a.jsonl")],"windowOf":{"a":"w"}});
        let (ctl, _) = rig_with_port(
            port_for(state),
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            |method, args| {
                Ok(match method {
                    "args.parse" => json!({"ok":true,"args":args["args"]}),
                    "stored" => {
                        json!([{"path":"momo-journal:old","id":"old","cwd":"/w","hidden":!args["query"].is_string()}])
                    }
                    "memory.journal" => json!([{"role":"assistant","content":"sensitive fix"}]),
                    "memory.query" => Value::Null,
                    _ => return Err(method.to_owned()),
                })
            },
        );
        let answer = ctl
            .run("a", "momo_recall", json!({"query":"sensitive"}), None)
            .await;
        ctl.host.port().close();
        assert!(
            !answer.is_error && !answer.text.contains("sensitive"),
            "{}",
            answer.text
        );
    }

    #[tokio::test]
    async fn indexed_recall_finds_an_old_fix_after_32_newer_journals() {
        let state = json!({"enabled":true,"tabs":[session_tab("a","a.jsonl")],"windowOf":{"a":"w"},
            "deleted":{"byId":{"gone":1}}});
        let (ctl, _) = rig_with_port(
            port_for(state),
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            |method, args| {
                Ok(match method {
                    "args.parse" => json!({"ok":true,"args":args["args"]}),
                    "stored" => {
                        let mut rows: Vec<_> = (0..35)
                            .map(|i| {
                                json!({
                                    "id":i.to_string(),"path":format!("momo-journal:{i}"),
                                    "cwd":"/w","modified":"2026-10-01"
                                })
                            })
                            .collect();
                        for id in ["hidden", "gone", "other", "fixed"] {
                            rows.push(json!({
                                "id":id,"path":format!("momo-journal:{id}"),
                                "cwd":if id=="other"{"/other"}else{"/w"},
                                "modified":"2026-01-02","hidden":id=="hidden"
                            }));
                        }
                        json!(rows)
                    }
                    "memory.query" => Value::Null,
                    "memory.journal" => match args["sessionPath"].as_str().unwrap() {
                        "momo-journal:hidden" | "momo-journal:gone" | "momo-journal:other" => {
                            panic!("excluded journal opened")
                        }
                        "momo-journal:fixed" => {
                            json!([{"role":"user","content":"재현"},{"role":"assistant","content":"동기화 오류 원인을 수정했고 회귀 시험 통과"}])
                        }
                        "momo-journal:0" => json!([{"role":"user","content":"동기화 오류 문의"}]),
                        _ => json!([]),
                    },
                    _ => return Err(method.to_owned()),
                })
            },
        );
        let result = ctl
            .run(
                "a",
                "momo_recall",
                json!({"query":"기화 오류","limit":1}),
                None,
            )
            .await;
        ctl.host.port().close();
        assert!(!result.is_error, "{}", result.text);
        let answer: Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(answer["hits"][0]["session"], "fixed", "{answer}");
        assert_eq!(answer["hits"][0]["read"]["before"], "2");
    }
}
