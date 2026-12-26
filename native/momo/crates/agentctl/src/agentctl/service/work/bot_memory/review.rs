//! Review idle bot chats in their own scope. Only fingerprints and positions
//! survive here. MEMORY.md and the normal masked history own all durable text.
use super::super::bot_files::{FILE_MAX, inside, real_bot_folder};
use super::*;
use crate::agentctl::service::types::StoredSession;
use crate::agentctl::trace::Decision;
use crate::disk::saves::{waiting_content, write_kept};
use crate::schedules::rules::native_session_id;
use crate::sha256_hex;
use std::{collections::BTreeMap, fs, io, time::SystemTime};

mod inputs;

const DAY: u64 = 86_400_000;
const RETENTION: u64 = 90 * DAY;

fn unavailable(error: impl std::fmt::Display) -> Fail {
    Fail::other(error.to_string())
}

fn fingerprint(s: &str) -> String {
    sha256_hex(s.as_bytes())
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Review {
    epoch: u64,
    chats: BTreeMap<String, Position>,
    // A dated line by itself is never proof that we may change it.
    owned: BTreeMap<String, u64>,
    memory: Option<Stamp>,
    digest: String,
    last_day: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Position {
    journal: Option<Stamp>,
    end: u64,
    boundary: String,
    event: u64,
    pending: BTreeMap<String, (String, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Stamp {
    modified: SystemTime,
    len: u64,
}

fn stamp(path: &Path) -> io::Result<Option<Stamp>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !crate::fs::disk::linked(&meta) => Ok(Some(Stamp {
            modified: meta.modified()?,
            len: meta.len(),
        })),
        Ok(_) => Err(io::Error::other("Invalid memory file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn bytes(path: &Path) -> R<Option<Vec<u8>>> {
    if let Some(bytes) = waiting_content(path) {
        return Ok(Some(bytes));
    }
    match stamp(path).map_err(unavailable)? {
        None => Ok(None),
        Some(_) => fs::read(path).map(Some).map_err(unavailable),
    }
}

impl Review {
    fn load(path: &Path) -> R<Self> {
        Ok(bytes(path)?
            .map(|b| serde_json::from_slice(&b))
            .transpose()
            .map_err(unavailable)?
            .unwrap_or_default())
    }

    fn save(&mut self, path: &Path) -> R<()> {
        self.epoch = self
            .epoch
            .checked_add(1)
            .ok_or_else(|| unavailable("Invalid review epoch"))?;
        let data = serde_json::to_vec(self).map_err(unavailable)?;
        write_kept(path, &data, Some(0o600), 0o700).map_err(|e| unavailable(e.message))?;
        Ok(())
    }
}

struct Candidate {
    text: String,
    at: u64,
}

impl Position {
    /// Only a standalone declaration is evidence. A quoted example, a tool's
    /// words or arbitrary free text must never become an instruction.
    fn observe(&mut self, words: &str, at: u64, confirmed: bool, out: &mut Vec<Candidate>) {
        let words = words.trim();
        if words.len() > 512
            || words.chars().any(char::is_control)
            || crate::redact::secret_lines(&[words.to_owned()])[0] != words
        {
            return;
        }
        let (words, explicit) = ["Remember: ", "Confirmed: ", "기억: ", "확정: "]
            .iter()
            .find_map(|p| words.strip_prefix(p))
            .map_or((words, false), |s| (s, true));
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = match words
            .strip_prefix("I prefer ")
            .or_else(|| words.strip_prefix("선호: "))
        {
            Some(value) => format!("Prefers: {value}"),
            None => words,
        };
        let preference = line_kind(&text) == Some("preference");
        if !(preference || line_kind(&text) == Some("fact") && !protected_line(&text))
            || text
                .split_once(':')
                .is_none_or(|(_, value)| value.trim().is_empty())
        {
            return;
        }
        let key = fingerprint(&topic(&text));
        let hash = fingerprint(&text);
        let repeated = self
            .pending
            .get(&key)
            .is_some_and(|(value, seen)| value == &hash && at.saturating_sub(*seen) < RETENTION);
        if explicit || confirmed || repeated {
            self.pending.remove(&key);
            out.push(Candidate { text, at });
        } else {
            self.pending.insert(key, (hash, at));
        }
    }
}

fn topic(text: &str) -> String {
    if let Some(key) = curator::fact_key(text) {
        format!("fact:{key}")
    } else if let Some((key, _)) = text
        .strip_prefix("Prefers(")
        .and_then(|s| s.split_once("):"))
    {
        format!("prefers:{}", key.trim())
    } else {
        format!("line:{text}")
    }
}

struct Plan {
    after: String,
    archived: Vec<String>,
    notes: Vec<String>,
}

impl Review {
    fn plan(
        &mut self,
        memory: &str,
        mut evidence: Vec<Candidate>,
        now: u64,
        moved: &[String],
    ) -> Plan {
        let date = crate::clock::iso(now);
        let today = &date[..10];
        let mut after = memory.to_owned();
        let mut archived = Vec::new();
        let mut notes = Vec::new();
        let all = facts(memory);
        let cap = loss_cap(all.len()).min(TIDY_CHANGES_MAX);
        let mut active = BTreeMap::new();
        evidence.sort_by_key(|c| c.at);
        for c in evidence {
            if now.saturating_sub(c.at) < RETENTION {
                active.insert(topic(&c.text), c);
            }
        }
        // As in curation, an expired successor still supersedes earlier
        // evidence. Never restore the old decision from the same review.
        active.retain(|_, c| !curator::expired(&c.text, today));
        let editable = editable_lines(memory, &all);
        let mut count = HashMap::new();
        for fact in &all {
            *count.entry(topic(&fact.text)).or_insert(0) += 1;
        }
        let mut replacements = BTreeMap::new();
        let mut total = memory.len();

        for fact in &all {
            let key = topic(&fact.text);
            let hash = fingerprint(fact.raw);
            if !editable.contains(&fact.index) || count[&key] != 1 {
                continue;
            }
            let Some(last) = self.owned.get_mut(&hash) else {
                continue;
            };
            let next = active.get(&key);
            if let Some(c) = next
                && c.text == fact.text
            {
                *last = (*last).max(c.at);
            }
            let expired =
                curator::expired(&fact.text, today) || now.saturating_sub(*last) >= RETENTION;
            let superseded = next.is_some_and(|c| c.text != fact.text && c.at > *last);
            if (!expired && !superseded) || replacements.len() >= cap {
                continue;
            }
            let mut replacement = String::new();
            if let Some(c) = next {
                if !superseded || !keep_out(std::slice::from_ref(&c.text), moved, "").is_empty() {
                    continue;
                }
                replacement = format!("- {today} {}", c.text);
                if total - fact.raw.len() + replacement.len() > FILE_MAX {
                    continue;
                }
                self.owned.insert(fingerprint(&replacement), c.at);
            }
            total = total - fact.raw.len() + replacement.len();
            replacements.insert(fact.index, replacement);
            let reason = if superseded { "Superseded" } else { "Expired" };
            notes.push(format!("{reason}: {}", fact.raw));
            archived.push(format!("{} · archived {today}", fact.raw));
            self.owned.remove(&hash);
        }
        if !replacements.is_empty() {
            after.clear();
            for (index, line) in memory.split_inclusive('\n').enumerate() {
                match replacements.get(&index) {
                    None => after.push_str(line),
                    Some(raw) if !raw.is_empty() => {
                        after.push_str(raw);
                        after.push_str(&line[line.trim_end().len()..]);
                    }
                    Some(_) => {}
                }
            }
        }
        for (key, c) in active {
            if count.contains_key(&key)
                || !keep_out(std::slice::from_ref(&c.text), moved, "").is_empty()
            {
                continue;
            }
            let raw = format!("- {today} {}", c.text);
            let mut next = after.clone();
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            next.push_str(&raw);
            next.push('\n');
            if next.len() > FILE_MAX
                || next.lines().count() > crate::sidecar::memory_line_budget()
                || !facts(&next).iter().any(|f| f.raw == raw)
            {
                continue;
            }
            if !protected_line(&c.text) {
                self.owned.insert(fingerprint(&raw), c.at);
            }
            after = next;
        }
        Plan {
            after,
            archived,
            notes,
        }
    }
}

struct Snapshot {
    path: PathBuf,
    before: Review,
    text: Option<String>,
    modified: Option<Stamp>,
}

fn review_file(profile: &Path, bot: &BotRecord, folder: &str) -> PathBuf {
    let id = fingerprint(&format!("{}\0{}\0{folder}", bot.id, bot.created_at));
    profile.join(format!("memory-review-{id}.json"))
}

impl Snapshot {
    fn read(profile: &Path, bot: &BotRecord) -> R<Self> {
        let path = review_file(profile, bot, &bot.folder);
        let before = Review::load(&path)?;
        let folder = Path::new(&bot.folder);
        let modified = stamp(&inside(folder, MEMORY_FILE)?).map_err(unavailable)?;
        let text = read_text(folder, MEMORY_FILE)?;
        Ok(Self {
            path,
            before,
            text,
            modified,
        })
    }

    fn current(&self, folder: &Path) -> bool {
        Review::load(&self.path).is_ok_and(|now| now.epoch == self.before.epoch)
            && read_text(folder, MEMORY_FILE).is_ok_and(|text| text == self.text)
            && inside(folder, MEMORY_FILE)
                .is_ok_and(|path| stamp(&path).is_ok_and(|s| s == self.modified))
    }

    fn apply(&self, folder: &Path, plan: &Plan, valid: impl Fn() -> bool) -> R<bool> {
        let current = || valid() && self.current(folder);
        if !current() {
            return Ok(false);
        }
        if self.text.as_deref().unwrap_or_default() == plan.after {
            return Ok(true);
        }
        if !plan.archived.is_empty() {
            file_lines(folder, ARCHIVE_FILE, "Archive", &plan.archived)?;
        }
        let path = inside(folder, MEMORY_FILE)?;
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(&path).map_or(0o600, |m| m.permissions().mode() & 0o7777)
        };
        #[cfg(not(unix))]
        let mode = 0o600;
        crate::disk::tree::write_atomic_if(
            &path,
            plan.after.as_bytes(),
            Some(mode),
            0o700,
            &current,
        )
        .map_err(|e| unavailable(e.message))
    }
}

fn tombstoned(profile: &Path, row: &StoredSession) -> R<bool> {
    use crate::agentctl::service::host::canonical_local_path_key;
    let paths = [inputs::session(row), &row.path, &row.id];
    if paths.iter().any(|p| {
        crate::sessions::deleted::has(p, None) || crate::sessions::deleted::mutating(p, None)
    }) {
        return Ok(true);
    }
    let Some(bytes) = bytes(&profile.join("deleted-sessions.json"))? else {
        return Ok(false);
    };
    #[derive(Deserialize)]
    struct Deleted {
        path: String,
        device: Option<String>,
    }
    let entries: Vec<Deleted> = serde_json::from_slice(&bytes).map_err(unavailable)?;
    Ok(entries.iter().any(|entry| {
        entry.device.is_none()
            && paths.iter().any(|p| {
                entry.path == *p
                    || Path::new(p).is_absolute()
                        && Path::new(&entry.path).is_absolute()
                        && canonical_local_path_key(&entry.path) == canonical_local_path_key(p)
            })
    }))
}

impl AgentControl {
    /// The folder and stock journal path are part of the review's scope. Carry
    /// fingerprints only through a verified move of the same bot and the same tree.
    pub(in crate::agentctl::service::work) fn move_memory_review(
        &self,
        id: &str,
        from: &str,
        to: &str,
        sessions: &HashMap<String, String>,
    ) -> R<()> {
        let (old, new) = {
            let bots = self.bots();
            let Some(profile) = bots.profile() else {
                return Ok(());
            };
            let bot = bots.find(id).ok_or_else(|| unavailable("Missing bot"))?;
            (
                review_file(profile, bot, from),
                review_file(profile, bot, to),
            )
        };
        let _queue = self.memory_queue.relock();
        if waiting_content(&old).is_some() || waiting_content(&new).is_some() {
            return fail("The memory review is still being saved.");
        }
        if stamp(&old).map_err(unavailable)?.is_some() {
            if stamp(&new).map_err(unavailable)?.is_some() {
                // Never merge evidence or replace a review from an earlier installation.
                return Ok(());
            }
            crate::sys::move_launcher_exclusive(&old, &new).map_err(unavailable)?;
        }
        let Some(bytes) = bytes(&new)? else {
            return Ok(());
        };
        // An unreadable cache cannot confer ownership of a memory line. Leave it
        // untouched for the ordinary review reader, including during a rollback.
        let Ok(mut review) = serde_json::from_slice::<Review>(&bytes) else {
            return Ok(());
        };
        let mut changed = false;
        for (from, to) in sessions {
            if from != to
                && let Some(position) = review.chats.remove(&fingerprint(from))
            {
                review.chats.entry(fingerprint(to)).or_insert(position);
                changed = true;
            }
        }
        if changed {
            let data = serde_json::to_vec(&review).map_err(unavailable)?;
            crate::disk::saves::SAVES
                .commit(&new, &data, 0o600)
                .map_err(|error| unavailable(error.message))?;
        }
        Ok(())
    }

    pub(super) async fn review_memory(&self, bot: &BotRecord, chats: &[&ControlTab]) {
        let Some(caller) = chats.iter().copied().find(|t| {
            !t.hidden
                && !t.agent_worker
                && !t.viewing
                && t.session_path
                    .as_deref()
                    .is_some_and(|s| bot.has_session(s))
        }) else {
            return;
        };
        let Some(profile) = self.bots().profile().map(Path::to_owned) else {
            return;
        };
        if bot.paused || !real_bot_folder(Path::new(&bot.folder)) {
            return;
        }
        // A blocking recall keeps the item writer alive. Only start one for a
        // saved stock file or a native ID. On Windows a rooted stock path
        // without a drive is neither absolute nor a native ID.
        if !bot.home.iter().chain(&bot.sessions).any(|session| {
            let path = Path::new(session);
            if path.is_absolute() {
                path.is_file()
            } else {
                native_session_id(session)
            }
        }) {
            return;
        }
        let Ok(rows) = self.recall_bot_rows(caller).await else {
            return;
        };
        for row in rows {
            if !crate::agentctl::runtime::same_bot_cwd(&row.cwd, &bot.folder)
                || row.bot_chat_id.as_ref() != Some(&bot.id)
            {
                continue;
            }
            if let Err(error) = self.review_one(&profile, bot, &row).await {
                eprintln!("[bots] memory review deferred: {}", error.message());
            }
        }
    }

    async fn review_one(&self, profile: &Path, bot: &BotRecord, row: &StoredSession) -> R<()> {
        let session = inputs::session(row);
        let key = fingerprint(&row.path);
        let snapshot = Snapshot::read(profile, bot)?;
        let mut next = snapshot.before.clone();
        let pos = next.chats.entry(key).or_default();
        let file = inputs::file(profile, row)?;
        let journal = stamp(&file).map_err(unavailable)?;
        let event = self.items().latest_event(&bot.id);
        let now = self.now().max(0.0) as u64;
        if journal.is_none()
            || (pos.journal == journal && pos.event == event && next.last_day == now / DAY)
        {
            return Ok(());
        }
        if tombstoned(profile, row)? {
            return Ok(());
        }
        let mut evidence = Vec::new();
        if pos.journal != journal {
            if row.native_handle.is_some() {
                let mut resume = pos.clone();
                let current = row.clone();
                let root = profile.to_owned();
                (*pos, evidence) = tokio::task::spawn_blocking(move || {
                    let mut completed = vec![];
                    resume.native(&root, &current, &mut completed)?;
                    Ok::<_, Fail>((resume, completed))
                })
                .await
                .map_err(unavailable)??;
            } else {
                let messages = self
                    .host
                    .ask::<Vec<crate::agentctl::service::types::AgentMessage>>(
                        "memory.journal",
                        json!({"sessionPath":row.path}),
                    )
                    .await?;
                pos.stock(&messages, &mut evidence)?;
            }
            pos.journal = journal.clone();
        }
        if pos.event != event {
            let episodes = self
                .items()
                .memory_episodes(&bot.id, session, pos.event)
                .map_err(unavailable)?;
            for e in episodes {
                if let (Some(words), Some(ms)) = (e.text, crate::clock::parse_iso(&e.at)) {
                    pos.observe(&words, ms as u64, e.kind == "answered", &mut evidence);
                }
            }
            pos.event = event;
        }
        pos.pending
            .retain(|_, (_, at)| now.saturating_sub(*at) < RETENTION);
        // An outside edit between passes revokes our ownership, even for
        // dated rows that still appear to be identical.
        next.last_day = now / DAY;
        if snapshot.modified != next.memory
            || next.digest != fingerprint(snapshot.text.as_deref().unwrap_or_default())
        {
            next.owned.clear();
        }
        let folder = Path::new(&bot.folder);
        let Ok(_lifecycle) = self.bot_moves.try_read() else {
            return Ok(());
        };
        let _queue = self.memory_queue.relock();
        let valid = || {
            let state = self.host.state();
            let Ok(hidden) = state
                .prefs_file
                .as_deref()
                .map(crate::sessions::ipc::peer::hidden_paths)
                .transpose()
            else {
                return false;
            };
            if let Some(hidden) = hidden
                && (hidden.contains(&row.path)
                    || row.native_handle.as_ref().is_some_and(|h| {
                        crate::sessions::agent_journal_hidden(profile, &hidden, h)
                    }))
            {
                return false;
            }
            let bots = self.bots();
            bots.find(&bot.id) == Some(bot)
                && bot.has_session(session)
                && !bot.superseded_sessions.contains_key(session)
                && !bots
                    .all()
                    .iter()
                    .any(|other| other.id != bot.id && other.has_session(session))
                && !state.tabs.iter().any(|t| {
                    t.device.is_none()
                        && crate::agentctl::runtime::same_bot_cwd(&t.cwd, &bot.folder)
                        && (t.busy || t.hidden && t.session_path.as_deref() == Some(session))
                })
                && state.deleted_at_path(session, None).is_none()
                && state.deleted_at_id(&row.id).is_none()
                && state.deleted_at_path(&row.path, None).is_none()
                && self.items().latest_event(&bot.id) == event
                && inputs::file(profile, row).is_ok_and(|p| p == file)
                && stamp(&file).is_ok_and(|s| s == journal)
                && matches!(tombstoned(profile, row), Ok(false))
        };
        let memory = snapshot.text.as_deref().unwrap_or_default();
        let plan = next.plan(
            memory,
            evidence,
            now,
            &self.recently_tidied(bot, now as f64),
        );
        let applied = snapshot.apply(folder, &plan, valid);
        let changed = plan.after != memory;
        self.trace_decision(|| Decision::Memory {
            distilled: matches!(applied, Ok(true)) && changed,
        });
        if !applied? {
            return Ok(());
        }
        if changed {
            let mut change = memory_change(
                memory,
                &plan.after,
                MemoryAuthor {
                    kind: "tidy".into(),
                    session: Some(session.to_owned()),
                    stamp: Some(tidy_stamp(now as f64)),
                    ..Default::default()
                },
            );
            change.notes = plan.notes;
            self.memory_note(bot, &change);
            self.mem()
                .memory_known
                .insert(bot.id.clone(), plan.after.clone());
        }
        next.digest = fingerprint(&plan.after);
        next.memory = stamp(&inside(folder, MEMORY_FILE)?).map_err(unavailable)?;
        if next != snapshot.before {
            next.save(&snapshot.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
