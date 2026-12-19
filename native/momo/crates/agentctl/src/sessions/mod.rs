//! The session index's own disk work (was the watch, the header read and the row rules of
//! `src/main/session-index.ts`): the one recursive watch of the sessions tree with its settle and its change events,
//! the legacy chat label read from a session file's head once per session id, which rows are kept, and content search.
//!
//! Main asks stock omp for its rows (`listAllSessions` in the stock helper) and hands this side each row's path and id.
//! WSL rows are read separately from host registration records, never by passing their references to stock.
//! Main keeps the tombstones, per-window folder filter and shared numbered copy (`src/shared`).
//!
//! An index is named by main (`index`); its state here is made on first use and dropped by `sessions.close`. Events:
//! `sessions.watching` `{index, watching, missed}` when the tree's watch starts or ends, `sessions.changed`
//! `{index, names}` with the settled entries relative to the root, `names: null` when anything may have changed.
//! With a `profile`, the native journal folder is watched too: `sessions.nativeChanged` `{index}` for each of its
//! reports, which the owner catalog took in first (`catalog_watch`), so the list it starts reopens only the journals
//! named, or every journal after what could not be named.

mod activity;
pub(crate) mod bot_history;
mod catalog;
mod catalog_watch;
mod command;
pub(crate) mod transcript;
pub use catalog::{AgentPageJournal, journal_ref};
pub(crate) use catalog::{
    agent_journal_hidden, bot_chat_journals, bot_journal_resume, delete_journal_id_with_aliases,
    enabled_accounts, previous_pending_id,
};
pub mod deleted;
mod enrich;
pub mod ipc;
mod journal;
mod journal_wait;
pub mod kinds;
mod links;
mod pace;
mod raw;
pub use momo_base::sessions::rules;
#[cfg(test)]
mod rules_tests;
mod search;
pub use search::open_checked;
mod snippet;
pub use momo_base::sessions::source;
mod title;
mod watch;

use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use crate::server::{Call, Fault, Registry, Reply};
use watch::{Report, Watch};

/// How much of a session file is read for its header.
const HEAD_BYTES: u64 = 4096;
/// From this many unread headers on, they are read by several threads.
const PARALLEL_FROM: usize = 64;
const READERS: usize = 4;

/// A session file's legacy chat flag, with the session id its header named: a header never changes, so a list (asked
/// for after every settled append while an agent streams) reads each file's head once, not each time.
struct Legacy {
    id: String,
    chat: bool,
}

type LegacyFlags = Arc<Mutex<HashMap<String, Legacy>>>;

#[derive(Default)]
struct Index {
    legacy: LegacyFlags,
    enrichment: Arc<tokio::sync::Mutex<enrich::Cache>>,
    search: Arc<search::ContentCache>,
    /// Only paths in stock's last deduplicated list are eligible; the caller can narrow, never widen, that list.
    searchable: Option<(PathBuf, HashSet<String>)>,
    /// Only stock rows actually seen in this edition may supply a snippet.
    bot_history: HashMap<String, String>,
    watch: Option<Watch>,
    /// The watch of the native journal folder, and its registration with what the owner catalog keeps of it.
    native: Option<(Watch, catalog_watch::Registered)>,
    wsl: Option<(PathBuf, crate::server::Events)>,
}

static INDEXES: LazyLock<Mutex<HashMap<String, Index>>> = LazyLock::new(Default::default);

pub fn register(registry: &mut Registry) {
    ipc::register(registry);
    command::register(registry);
    catalog::register(registry);
    momo_base::handle!(
        registry,
        "sessions.watch",
        |call| async move { watch(&call) }
    );
    momo_base::handle!(
        registry,
        "sessions.close",
        |call| async move { close(&call) }
    );
    registry.add("sessions.enrich", |call| Box::pin(enrich::listed(call)));
    registry.add("sessions.journalTail", |call| {
        Box::pin(journal::read_tail(call))
    });
    registry.add("sessions.orphanedBotFolders", |call| {
        Box::pin(blocking(move || {
            #[derive(Deserialize)]
            struct Params {
                bots: crate::agentctl::journal::bots::BotStorage,
                folders: Vec<String>,
            }
            let params: Params = call.params()?;
            let bots = params.bots.load();
            let orphaned: Vec<_> = params
                .folders
                .into_iter()
                .filter(|cwd| {
                    bots.as_ref()
                        .is_some_and(|bots| bots.owner(cwd, None, None) == Some(None))
                })
                .collect();
            Reply::json(&orphaned)
        }))
    });
    registry.add("sessions.listed", |call| {
        Box::pin(blocking(move || listed(call.params()?)))
    });
    registry.add("sessions.wslRows", |call| {
        Box::pin(blocking(move || {
            #[derive(Deserialize)]
            struct Params {
                profile: PathBuf,
            }
            #[derive(Serialize)]
            struct Rows {
                rows: Vec<crate::wsl_copy::catalog::Row>,
            }
            let p: Params = call.params()?;
            let rows = crate::wsl_copy::catalog::rows(&p.profile).map_err(wsl_fault)?;
            Reply::json(&Rows { rows })
        }))
    });
    registry.add("sessions.wslIssuedFolders", |call| {
        Box::pin(blocking(move || {
            #[derive(Deserialize)]
            struct Params {
                profile: PathBuf,
            }
            let p: Params = call.params()?;
            Reply::json(&crate::wsl_copy::catalog::issued_folders(&p.profile).map_err(wsl_fault)?)
        }))
    });
    registry.add("sessions.wslLookup", |call| {
        Box::pin(blocking(move || {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Params {
                profile: PathBuf,
                session_ref: String,
            }
            #[derive(Serialize)]
            struct Lookup {
                cwd: String,
                parent: Option<String>,
            }
            let p: Params = call.params()?;
            let r =
                crate::wsl_copy::catalog::lookup(&p.profile, &p.session_ref).map_err(wsl_fault)?;
            Reply::json(&Lookup {
                cwd: r.cwd,
                parent: r.parent,
            })
        }))
    });
    registry.add("sessions.search", |call| Box::pin(search(call)));
    registry.add("sessions.journalWait", |call| {
        Box::pin(blocking(move || journal_wait::read(call.params()?)))
    });
    registry.add("sessions.pacePage", |call| {
        Box::pin(blocking(move || pace::read(call.params()?)))
    });
    registry.add_push("sessions.forgetText", |push| {
        if let Ok(change) = serde_json::from_str::<ChangedPaths>(push.params.get()) {
            forget_text(change);
        }
    });
    registry.add("sessions.kind", |call| {
        Box::pin(blocking(move || kind(&call.params()?)))
    });
}

/// Self schedules may predate the CLI's first confirmed id. Resolve before
/// permissions, delivery and activity tracking so all three see the same owner.
pub async fn wake_session(profile: &Path, session: &str) -> Result<String, Fault> {
    if !crate::agent::journal::is_pending_native_id(session) {
        return Ok(session.to_owned());
    }
    Ok(confirmed_handle(profile, None, session)
        .await?
        .map_or_else(|| session.to_owned(), |handle| handle.native_id))
}

pub(crate) async fn confirmed_handle(
    profile: &Path,
    backend: Option<crate::agent::BackendId>,
    pending: &str,
) -> Result<Option<crate::agent::ResumeHandle>, Fault> {
    let profile = profile.to_owned();
    let pending = pending.to_owned();
    blocking(move || catalog::promotion(&profile, backend, &pending)).await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Fault> + Send + 'static,
) -> Result<T, Fault> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Fault::new("internal", "The session read panicked"))?
}

#[derive(Deserialize)]
struct WatchParams {
    profile: Option<PathBuf>,
    index: String,
    /// The sessions root, absolute, as main's `path.resolve` spells it.
    root: String,
    #[serde(rename = "wslProfile")]
    wsl_profile: Option<PathBuf>,
}

#[derive(Serialize)]
struct Watching<'a> {
    index: &'a str,
    watching: bool,
    missed: bool,
}

#[derive(Serialize)]
struct Changed<'a> {
    index: &'a str,
    names: Option<Vec<String>>,
}

#[derive(Serialize)]
struct Done {}

fn wsl_fault(e: std::io::Error) -> Fault {
    Fault::new("wsl_session", e.to_string())
}

/// Called only after a durable change. Each watch owns its subscription; closing the index drops both.
pub fn wsl_changed(session_dir: &Path) {
    for (name, index) in INDEXES.relock().iter() {
        if let Some((root, events)) = &index.wsl
            && Some(root.as_path()) == session_dir.parent()
        {
            events.send(
                "sessions.changed",
                &Changed {
                    index: name,
                    names: None,
                },
            );
        }
    }
}

/// Starts the index's watch of `root` (in place of the one it had). It answers at once; the watch says when it began
/// (`sessions.watching`), which for a root that is not there yet is when it is made.
fn watch(call: &Call) -> Result<Reply, Fault> {
    let params: WatchParams = call.params()?;
    // The stock watch is independent of WSL eligibility (e.g. userData may be a junction).
    let wsl_root = params
        .wsl_profile
        .as_deref()
        .and_then(|profile| crate::wsl_copy::catalog::root(profile).ok());
    let mut indexes = INDEXES.relock();
    let index = indexes.entry(params.index.clone()).or_default();
    index.wsl = wsl_root.map(|root| (root, call.events.clone()));
    index.native = params.profile.map(|profile| {
        let events = call.events.clone();
        let name = params.index.clone();
        let root = profile.join("agent-journals");
        let registered = catalog_watch::register(&root);
        let journals = registered.watch();
        let watch = watch::spawn(root, move |report| {
            // The next list opens what this names (or every journal) before anyone hears of the change.
            journals.report(&report);
            events.send("sessions.nativeChanged", &serde_json::json!({"index":name}));
        });
        (watch, registered)
    });
    let legacy = Arc::clone(&index.legacy);
    let text = Arc::clone(&index.search);
    let events = call.events.clone();
    let root = PathBuf::from(&params.root);
    let name = params.index;
    let folder = root.clone();
    index.watch = Some(watch::spawn(root, move |report| {
        match &report {
            Report::Changed(settled) => {
                for entry in settled {
                    if entry.name.ends_with(".jsonl") {
                        text.invalidate(&folder.join(&entry.name));
                    } else {
                        // A project directory can have been renamed with every journal in it.
                        text.clear();
                        break;
                    }
                }
            }
            Report::Watching { missed: false } => {}
            _ => text.clear(),
        }
        match report {
            Report::Watching { missed } => events.send(
                "sessions.watching",
                &Watching {
                    index: &name,
                    watching: true,
                    missed,
                },
            ),
            Report::Unwatched => events.send(
                "sessions.watching",
                &Watching {
                    index: &name,
                    watching: false,
                    missed: false,
                },
            ),
            Report::Anything => events.send(
                "sessions.changed",
                &Changed {
                    index: &name,
                    names: None,
                },
            ),
            Report::Changed(settled) => {
                // A file that went takes its flag with it: another session may be written at that path.
                let gone = settled.iter().filter(|entry| entry.gone);
                let mut flags = legacy.relock();
                for entry in gone {
                    flags.remove(folder.join(&entry.name).to_string_lossy().as_ref());
                }
                drop(flags);
                let names = settled.into_iter().map(|entry| entry.name).collect();
                events.send(
                    "sessions.changed",
                    &Changed {
                        index: &name,
                        names: Some(names),
                    },
                );
            }
        }
    }));
    Reply::json(&Done {})
}

#[derive(Deserialize)]
struct CloseParams {
    index: String,
}

/// Stops the index's watch and forgets what was read for it.
fn close(call: &Call) -> Result<Reply, Fault> {
    let params: CloseParams = call.params()?;
    INDEXES.relock().remove(&params.index);
    Reply::json(&Done {})
}

#[derive(Deserialize)]
struct ListedParams {
    bots: Option<crate::agentctl::journal::bots::BotStorage>,
    index: String,
    root: PathBuf,
    /// Every row of the list stock answered, in the list's order (newest first).
    rows: Vec<Row>,
    /// The record of the GUI's chat sessions (`kinds`); `None`: only the legacy header flag labels a chat.
    #[serde(default)]
    kinds: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    cwd: String,
    #[serde(rename = "botChatId", alias = "botId")]
    bot_chat_id: Option<String>,
    path: String,
    id: String,
}

#[derive(Serialize)]
struct ListedRow {
    #[serde(rename = "botChatId", skip_serializing_if = "Option::is_none")]
    bot_chat_id: Option<String>,
    /// The row's place in `rows`.
    row: usize,
    /// Whether its file's header carries the legacy chat flag.
    chat: bool,
}

#[derive(Serialize)]
struct Listed {
    listed: Vec<ListedRow>,
}

/// The rows the list keeps (one per session id), each with its legacy chat flag, read from the file only the first
/// time this session is listed at that path.
fn listed(params: ListedParams) -> Result<Reply, Fault> {
    let bots = params.bots.and_then(|b| b.load());
    let mut rows = params.rows;
    let kept = rules::first_of_each_id(rows.iter().map(|row| row.id.as_str()));
    let flags = Arc::clone(
        &INDEXES
            .relock()
            .entry(params.index.clone())
            .or_default()
            .legacy,
    );
    let mut listed: Vec<ListedRow> = Vec::with_capacity(kept.len());
    let mut history = HashMap::new();
    let mut unread = Vec::new();
    {
        let known = flags.relock();
        for row in kept {
            let entry = &rows[row];
            if let Some(current) = bots.as_ref().and_then(|b| b.successor(&entry.path)) {
                history.insert(entry.path.clone(), current.to_owned());
                continue;
            }
            let owner = bots
                .as_ref()
                .and_then(|b| b.owner(&entry.cwd, Some(&entry.path), entry.bot_chat_id.as_deref()));
            if owner == Some(None) {
                continue;
            }
            let bot_chat_id = owner.flatten().map(str::to_owned);
            let chat = match known.get(&entry.path) {
                Some(legacy) if legacy.id == entry.id => legacy.chat,
                _ => {
                    unread.push(listed.len());
                    false
                }
            };
            listed.push(ListedRow {
                row,
                chat,
                bot_chat_id,
            });
        }
    }
    let read: Vec<Option<bool>> = {
        let paths: Vec<&str> = unread
            .iter()
            .map(|at| rows[listed[*at].row].path.as_str())
            .collect();
        read_flags(&paths)
    };
    let mut known = flags.relock();
    for (at, chat) in unread.into_iter().zip(read) {
        // No header read (unreadable, or not written yet): asked again next time.
        let Some(chat) = chat else { continue };
        let entry = &rows[listed[at].row];
        known.insert(
            entry.path.clone(),
            Legacy {
                id: entry.id.clone(),
                chat,
            },
        );
        listed[at].chat = chat;
    }
    drop(known);
    let ids: Vec<&str> = listed
        .iter()
        .map(|entry| rows[entry.row].id.as_str())
        .collect();
    for (entry, marked) in listed
        .iter_mut()
        .zip(kinds::which(params.kinds.as_deref(), &ids))
    {
        entry.chat |= marked;
    }
    let paths = listed
        .iter()
        .map(|entry| std::mem::take(&mut rows[entry.row].path))
        .collect();
    // The index might have closed while a large list's headers were read.
    if let Some(index) = INDEXES.relock().get_mut(&params.index)
        && Arc::ptr_eq(&index.legacy, &flags)
    {
        index.searchable = Some((params.root, paths));
        index.bot_history = history;
    }
    Reply::json(&Listed { listed })
}

#[derive(Deserialize)]
struct ChangedPaths {
    index: String,
    paths: Vec<String>,
}

fn forget_text(change: ChangedPaths) {
    if let Some(index) = INDEXES.relock().get_mut(&change.index) {
        for path in change.paths {
            index.search.invalidate(Path::new(&path));
            index
                .bot_history
                .retain(|old, current| old != &path && current != &path);
            if let Some((_, listed)) = &mut index.searchable {
                listed.remove(&path);
            }
        }
    }
}

#[derive(Deserialize)]
struct SearchParams {
    index: String,
    paths: Vec<String>,
    query: snippet::Query,
    #[serde(skip)]
    hidden: Vec<String>,
}

async fn search(call: Call) -> Result<Reply, Fault> {
    let hits = search_listed(call.params()?, call.scope).await?;
    Reply::json(&hits)
}

async fn search_listed(
    mut params: SearchParams,
    scope: crate::server::Scope,
) -> Result<Vec<search::Hit>, Fault> {
    let (cache, root, history) = {
        let indexes = INDEXES.relock();
        let Some(Index {
            search,
            searchable: Some((root, allowed)),
            bot_history,
            ..
        }) = indexes.get(&params.index)
        else {
            return Ok(Vec::new());
        };
        let wanted: HashSet<_> = params.paths.iter().collect();
        let mut history = HashMap::new();
        for (old, current) in bot_history {
            if (wanted.contains(current) || wanted.contains(old))
                && !params.hidden.contains(old)
                && !params.hidden.contains(current)
                && !deleted::has(old, None)
                && !deleted::has(current, None)
            {
                history.insert(old.clone(), current.clone());
            }
        }
        params.paths.retain(|path| allowed.contains(path));
        params.paths.extend(history.keys().cloned());
        (Arc::clone(search), root.clone(), history)
    };
    // A caller that gives up (a paired device past its deadline) cancels it: the batch in flight is dropped
    // unanswered and no further file is read.
    tokio::select! {
        mut hits = cache.search(&root, params.paths, &params.query) => {
            let mut seen=HashSet::new();
            hits.retain_mut(|hit| {
                if let Some(current)=history.get(&hit.path) {
                    hit.path.clone_from(current);
                }
                seen.insert(hit.path.clone())
            });
            Ok(hits)
        },
        () = scope.on_cancel() => Err(Fault::cancelled()),
    }
}

/// Each file's legacy chat flag, in order; a first list of many sessions reads them on a few threads.
fn read_flags(paths: &[&str]) -> Vec<Option<bool>> {
    if paths.len() < PARALLEL_FROM {
        return paths.iter().map(|path| legacy_chat(path)).collect();
    }
    let share = paths.len().div_ceil(READERS);
    std::thread::scope(|scope| {
        let readers: Vec<_> = paths
            .chunks(share)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|path| legacy_chat(path))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        readers
            .into_iter()
            .flat_map(|reader| reader.join().unwrap_or_default())
            .collect()
    })
}

/// The legacy chat flag of the session file at `path`; `None` when no header was read (missing, unreadable, none in
/// its head).
fn legacy_chat(path: &str) -> Option<bool> {
    let mut head = Vec::new();
    File::open(Path::new(path))
        .ok()?
        .take(HEAD_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    rules::legacy_chat(&head)
}

#[derive(Deserialize)]
struct KindParams {
    path: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    kinds: Option<PathBuf>,
}

#[derive(Serialize)]
struct Kind {
    chat: Option<bool>,
}

/// One session's chat label: the GUI's record, else the file's legacy flag, read now.
fn kind(params: &KindParams) -> Result<Reply, Fault> {
    let marked = !params.id.is_empty() && kinds::which(params.kinds.as_deref(), &[&params.id])[0];
    Reply::json(&Kind {
        chat: if marked {
            Some(true)
        } else {
            legacy_chat(&params.path)
        },
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;

    #[tokio::test]
    async fn self_wake_follows_only_a_unique_confirmed_native_id() {
        use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
        use crate::agent::types::{BackendId, ProviderCliKind};

        let root = tempfile::tempdir().unwrap();
        let profile = root.path();
        let store = JournalStore::new(profile.join("agent-journals"));
        let pending = "momo-pending-self";
        let promote = |native: &str| {
            let backend = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
            let id = cli_journal_id(backend, native);
            let mut header = JournalHeader::new(&id, backend);
            header
                .metadata
                .insert("previousPendingId".into(), pending.into());
            header
                .metadata
                .insert("catalogNativeId".into(), native.into());
            store.create_new(&header).unwrap();
        };
        promote("confirmed");
        assert_eq!(wake_session(profile, pending).await.unwrap(), "confirmed");
        assert_eq!(
            wake_session(profile, "momo-pending-other").await.unwrap(),
            "momo-pending-other"
        );
        promote("ambiguous");
        assert!(wake_session(profile, pending).await.is_err());
        assert_eq!(
            wake_session(profile, "confirmed").await.unwrap(),
            "confirmed"
        );
    }

    pub(super) fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("momo-core-sessions-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn listed_rows(index: &str, rows: &[(&Path, &str)]) -> Vec<(usize, bool)> {
        let params = ListedParams {
            bots: None,
            index: index.to_owned(),
            root: rows[0].0.parent().unwrap().to_owned(),
            rows: rows
                .iter()
                .map(|(path, id)| Row {
                    cwd: String::new(),
                    bot_chat_id: None,
                    path: path.to_string_lossy().into_owned(),
                    id: (*id).to_owned(),
                })
                .collect(),
            kinds: None,
        };
        let reply = listed(params).unwrap();
        let value: serde_json::Value = serde_json::from_str(reply.result.get()).unwrap();
        value["listed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    usize::try_from(row["row"].as_u64().unwrap()).unwrap(),
                    row["chat"].as_bool().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn reads_a_header_once_per_session_id_and_keeps_one_row_of_each_id() {
        let dir = temp("listed");
        let chat = dir.join("chat.jsonl");
        let agent = dir.join("agent.jsonl");
        let copy = dir.join("copy.jsonl");
        let header = |id: &str, kind: &str| {
            format!("{{\"type\":\"session\",\"version\":3,\"id\":\"{id}\"{kind}}}\n")
        };
        std::fs::write(&chat, header("chat-one", ",\"kind\":\"chat\"")).unwrap();
        std::fs::write(
            &agent,
            format!(
                "{{\"type\":\"title\",\"title\":\"\"}}\n{}",
                header("agent-one", "")
            ),
        )
        .unwrap();
        std::fs::write(&copy, header("chat-one", "")).unwrap();
        let missing = dir.join("missing.jsonl");
        let rows: [(&Path, &str); 5] = [
            (&chat, "chat-one"),
            (&agent, "agent-one"),
            (&copy, "chat-one"),
            (&missing, "missing"),
            (&agent, ""),
        ];
        assert_eq!(
            listed_rows("unit-listed", &rows),
            [(0, true), (1, false), (3, false)]
        );
        // The same session's header is not read again.
        std::fs::write(&chat, header("chat-one", "")).unwrap();
        assert_eq!(listed_rows("unit-listed", &rows[..1]), [(0, true)]);
        // Another session at that path is, and so is a file whose header could not be read before.
        std::fs::write(&chat, header("agent-two", "")).unwrap();
        std::fs::write(&missing, header("missing", ",\"kind\":\"chat\"")).unwrap();
        assert_eq!(
            listed_rows(
                "unit-listed",
                &[(&chat, "agent-two"), (&missing, "missing")]
            ),
            [(0, false), (1, true)]
        );
        // Another index reads for itself.
        assert_eq!(
            listed_rows("unit-listed-other", &[(&chat, "chat-one")]),
            [(0, false)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_many_headers_in_order() {
        let dir = temp("many");
        let paths: Vec<PathBuf> = (0..200)
            .map(|n| {
                let path = dir.join(format!("{n}.jsonl"));
                let kind = if n % 3 == 0 { ",\"kind\":\"chat\"" } else { "" };
                std::fs::write(&path, format!("{{\"type\":\"session\"{kind}}}\n")).unwrap();
                path
            })
            .collect();
        let ids: Vec<String> = (0..200).map(|n| format!("id-{n}")).collect();
        let rows: Vec<(&Path, &str)> = paths
            .iter()
            .zip(&ids)
            .map(|(path, id)| (path.as_path(), id.as_str()))
            .collect();
        let expected: Vec<(usize, bool)> = (0..200).map(|n| (n, n % 3 == 0)).collect();
        assert_eq!(listed_rows("unit-many", &rows), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The owner catalog over a watched journal folder: a list opens only the journals the watch named (or restamped)
    /// since the last one, and every list still decides its rows anew, so a tombstone, a lane holding a session and the
    /// session that opened it show at once with nothing kept for them. With nothing kept the same list reads the same,
    /// so its numbered copy keeps its version.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_watched_owner_catalog_opens_only_changed_journals_and_decides_every_row_anew() {
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore};
        use crate::agent::types::{BackendId, DirectApiProvider};
        use serde_json::{Value, json};

        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let journals = profile.join("agent-journals");
        let store = JournalStore::new(&journals);
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let ids = ["watched-catalog-one", "watched-catalog-two"];
        let append = |id: &str, text: &str| {
            let message = ConversationMessage::user(text);
            let entry = JournalEntry::Message {
                seq: 1,
                timestamp_ms: 1,
                message,
            };
            store.append_entry(id, &entry).unwrap();
        };
        for id in ids {
            let mut header = JournalHeader::new(id, backend);
            header.cwd = Some(profile.clone());
            store.create_new(&header).unwrap();
            append(id, &format!("Opening {id}"));
        }
        let list = |lanes: Value| -> Value {
            let params = json!({"profile":profile,"bots":{"root":profile.join("bots"),"file":profile.join("bots.json")},
                "device":"unit-host","stock":[],"lanes":lanes});
            let reply = catalog::list(serde_json::from_value(params).unwrap()).unwrap();
            serde_json::from_str(reply.result.get()).unwrap()
        };
        let row = |catalog: &Value, id: &str| -> Option<Value> {
            let path = catalog::journal_ref(backend, id);
            catalog["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["path"] == path)
                .cloned()
        };

        let index = "unit-native-catalog";
        let (frames, mut received) = tokio::sync::mpsc::unbounded_channel();
        watch(&Call {
            params: serde_json::value::to_raw_value(
                &json!({"index":index,"root":dir.path().join("sessions"),"profile":profile}),
            )
            .unwrap(),
            bin: None,
            scope: crate::server::Scope::detached(),
            events: crate::server::test_events(&frames),
        })
        .unwrap();
        // Each report of the journal folder's watch is one `sessions.nativeChanged`, sent after the catalog took it in.
        let mut native = async |patience: Duration| -> bool {
            loop {
                let Ok(frame) = tokio::time::timeout(patience, received.recv()).await else {
                    return false;
                };
                let frame = frame.expect("the test holds the output");
                let event: serde_json::Value = serde_json::from_slice(frame.parts().0).unwrap();
                if event["event"] == "sessions.nativeChanged" {
                    return true;
                }
            }
        };
        assert!(
            native(Duration::from_secs(30)).await,
            "the folder is watched"
        );
        // What the system still delivers of the writes made before the watch settles first.
        while native(Duration::from_secs(1)).await {}

        let first = list(json!([]));
        let opened = || catalog_watch::opened(&journals).unwrap();
        let start = opened();
        assert_eq!(
            start, 2,
            "the first list after the watch began reads every journal"
        );
        assert_eq!(
            row(&first, ids[0]).unwrap()["title"],
            "Opening watched-catalog-one"
        );
        assert_eq!(list(json!([])), first);
        assert_eq!(opened(), start, "an unchanged folder opens no journal");

        // A turn appended to one journal: the watch names it, and the next list opens it alone.
        std::thread::sleep(Duration::from_millis(20));
        append(ids[0], "A later turn");
        assert!(
            native(Duration::from_secs(30)).await,
            "the append is reported"
        );
        let appended = list(json!([]));
        assert_eq!(opened(), start + 1);
        assert_ne!(
            row(&appended, ids[0]).unwrap()["modified"],
            row(&first, ids[0]).unwrap()["modified"]
        );
        assert_eq!(row(&appended, ids[1]), row(&first, ids[1]));

        // A tombstone hides the row at once, and its end shows it again; no journal is opened for either.
        let deleted = catalog::journal_ref(backend, ids[1]);
        deleted::add_of(&deleted, None, None);
        let hidden = list(json!([]));
        deleted::clear(&deleted);
        assert!(row(&hidden, ids[1]).is_none());
        assert!(row(&list(json!([])), ids[1]).is_some());
        assert_eq!(opened(), start + 1);

        // A lane holding the session marks it held and names its opener; without the lane neither stays.
        let lane = json!([{"ownerRef":"momo-live:unit-catalog","tabId":"unit-tab","cwd":profile,"kind":"agent",
            "backend":backend,"journalId":ids[1],"openedBySession":"unit-opener","stamp":0,"status":"running"}]);
        let held = row(&list(lane), ids[1]).unwrap();
        assert_eq!(held["heldOnHost"], true);
        assert_eq!(held["openedBySession"], "unit-opener");
        let released = row(&list(json!([])), ids[1]).unwrap();
        assert!(released.get("heldOnHost").is_none());
        assert!(released.get("openedBySession").is_none());
        assert_eq!(opened(), start + 1);

        // Closing the index ends the watch and what was kept: the same list, read in full, answers the same.
        let kept = list(json!([]));
        INDEXES.relock().remove(index);
        assert_eq!(catalog_watch::opened(&journals), None);
        assert_eq!(list(json!([])), kept);
        drop(frames);
    }

    /// Over the wire: the watch outlives the request that started it, its events name the index, and a watch left
    /// running does not keep the server from ending with its input.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_watch_reports_as_events_and_ends_with_the_connection() {
        let root = temp("wire");
        std::fs::create_dir_all(root.join("p")).unwrap();
        let (client, server_io) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server_io);
        let server = tokio::spawn(crate::serve(server_read, server_write, crate::registry()));
        let (client_read, mut client_write) = tokio::io::split(client);
        let mut lines = BufReader::new(client_read).lines();
        let request = serde_json::json!({
            "id": 1,
            "method": "sessions.watch",
            "params": { "index": "unit-wire", "root": root, "wslProfile": root.join("missing-profile") },
        });
        client_write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut next = async || -> serde_json::Value {
            let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line())
                .await
                .expect("a frame in time")
                .unwrap()
                .expect("the connection is open");
            serde_json::from_str(&line).unwrap()
        };
        let mut watching = false;
        let mut answered = false;
        let mut round = 0;
        let mut named = false;
        while !named {
            if watching && answered {
                round += 1;
                std::fs::write(root.join("p").join("a.jsonl"), "{}\n".repeat(round)).unwrap();
            }
            let frame = if watching && answered {
                match tokio::time::timeout(Duration::from_secs(1), next()).await {
                    Ok(frame) => frame,
                    Err(_) => continue,
                }
            } else {
                next().await
            };
            if frame["id"] == 1 {
                assert_eq!(frame["ok"], true, "{frame}");
                answered = true;
            } else if frame["event"] == "sessions.watching" {
                assert_eq!(
                    frame["data"],
                    serde_json::json!({ "index": "unit-wire", "watching": true, "missed": false })
                );
                watching = true;
            } else if frame["event"] == "sessions.changed" {
                assert_eq!(frame["data"]["index"], "unit-wire");
                let names = frame["data"]["names"].as_array().unwrap();
                named = names
                    .iter()
                    .any(|name| name.as_str().is_some_and(|name| name.ends_with("a.jsonl")));
            }
        }
        client_write.shutdown().await.unwrap();
        drop(client_write);
        tokio::time::timeout(Duration::from_secs(30), server)
            .await
            .expect("the server ends with its input while a watch still runs")
            .unwrap()
            .unwrap();
        INDEXES.relock().remove("unit-wire");
        let _ = std::fs::remove_dir_all(&root);
    }
}
