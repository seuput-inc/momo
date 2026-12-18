//! A verified journal prefix shared by mail, resume and turn recovery. A local
//! append extends the readable suffix. An unrecognised change discards the index.
use super::*;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Replay {
    History,
    Compact,
    State,
}

#[derive(Clone, Default)]
pub(super) struct Progress {
    pub messages: usize,
    pub last_reply: Option<String>,
    last_interrupted: bool,
    had_tools: bool,
    last_user: Option<u64>,
}

impl Progress {
    pub(super) fn observe(&mut self, offset: u64, entry: &JournalEntry) {
        let JournalEntry::Message { message, .. } = entry else {
            return;
        };
        self.messages += 1;
        self.had_tools |= message.role == ConversationRole::Tool || !message.tool_calls.is_empty();
        self.last_interrupted = match message.role {
            ConversationRole::User => {
                self.last_user = Some(offset);
                true
            }
            ConversationRole::Tool => true,
            ConversationRole::Assistant => {
                if let Some(model) = reply_model(message) {
                    self.last_reply = Some(model.to_owned());
                }
                message.is_error || !message.tool_calls.is_empty()
            }
        };
    }
}

#[derive(Clone)]
pub(super) struct Indexed {
    pub end: u64,
    revision: Option<JournalStamp>,
    pub snapshot: JournalSnapshot,
    pub progress: Progress,
}

impl Indexed {
    pub(super) fn empty(id: &str) -> Self {
        Self {
            end: 0,
            revision: None,
            snapshot: JournalSnapshot::empty(id),
            progress: Progress::default(),
        }
    }
}

pub(super) fn open_at_boundary(path: &Path) -> Result<(fs::File, JournalStamp), AgentError> {
    let _guard = JournalFiles::enter(path)?;
    let file = fs::File::open(path)?;
    let stamp = JournalStamp::of(&file.metadata()?);
    Ok((file, stamp))
}

struct Kept {
    path: PathBuf,
    stamp: JournalStamp,
    read: Arc<Indexed>,
}

// Do not pin a profile's entire history for the lifetime of the process.
static RECENT: Mutex<VecDeque<Kept>> = Mutex::new(VecDeque::new());

// An indexed prefix ending in a newline has already passed stricter checks
// than append's last-line test. A header alone still needs first-title handling.
pub(super) fn complete(path: &Path, stamp: JournalStamp) -> bool {
    let key = journal_key(path);
    RECENT.relock().iter().any(|item| {
        item.path == key
            && item.stamp == stamp
            && item.read.end == stamp.len
            && item.read.progress.messages > 0
    })
}

pub(super) fn appended(path: &Path, before: JournalStamp, after: JournalStamp) {
    let path = journal_key(path);
    let mut cache = RECENT.relock();
    if let Some(item) = cache
        .iter_mut()
        .find(|item| item.path == path && item.stamp == before)
    {
        item.stamp = after;
    }
}

fn remember(path: &Path, stamp: JournalStamp, read: Arc<Indexed>) {
    let path = journal_key(path).into_owned();
    let mut cache = RECENT.relock();
    cache.retain(|item| item.path != path);
    cache.push_back(Kept { path, stamp, read });
    if cache.len() > 8 {
        cache.pop_front();
    }
}

// Seed the same index during a real CLI restore. Never clone conversation or tool bodies.
pub(super) fn remember_history(path: &Path, stamp: JournalStamp, read: &mut Indexed) {
    let messages = std::mem::take(&mut read.snapshot.messages);
    let timestamps = std::mem::take(&mut read.snapshot.message_timestamps);
    let mut copy = read.clone();
    copy.revision = Some(stamp);
    read.snapshot.messages = messages;
    read.snapshot.message_timestamps = timestamps;
    if let Some(model) = &copy.progress.last_reply {
        copy.snapshot.model = Some(model.clone());
    }
    remember(path, stamp, Arc::new(copy));
}

fn cached(path: &Path, stamp: JournalStamp) -> Option<Arc<Indexed>> {
    let key = journal_key(path);
    let mut cache = RECENT.relock();
    let at = cache
        .iter()
        .position(|item| item.path == key && item.stamp == stamp)?;
    let hit = cache.remove(at)?;
    let read = Arc::clone(&hit.read);
    cache.push_back(hit);
    Some(read)
}

impl JournalStore {
    // An unopened CLI tab needs its last concrete model before it starts.
    // Try a bounded tail first, so a subsequent real restore is the only
    // full pass over a legacy file. Never guess from a partial first row.
    pub(super) fn recent_model(
        &self,
        handle: &ResumeHandle,
        account: Option<&str>,
    ) -> Result<Option<String>, AgentError> {
        const TAIL: u64 = 256 * 1024;
        let Some(id) = handle.journal_id() else {
            return Ok(None);
        };
        let path = self.path_for(&id)?;
        let (header, mut file, stamp, prior) = {
            let _guard = JournalFiles::enter(&path)?;
            let (header, file) = self.verified_catalog_file(&id)?;
            let stamp = JournalStamp::of(&file.metadata()?);
            (header, file, stamp, cached(&path, stamp))
        };
        if header.backend != handle.backend
            || header
                .metadata
                .get("accountId")
                .is_some_and(|id| Some(id.as_str()) != account)
        {
            return Ok(None);
        }
        if prior.is_none() && stamp.len > TAIL {
            file.seek(SeekFrom::Start(stamp.len - TAIL))?;
            let mut bytes = Vec::new();
            file.take(TAIL).read_to_end(&mut bytes)?;
            let mut lines = bytes.split(|b| *b == b'\n');
            lines.next();
            for line in lines.rev() {
                if let Ok(JournalEntry::Message { message, .. }) = serde_json::from_slice(line)
                    && let Some(model) = reply_model(&message)
                {
                    return Ok(Some(model.to_owned()));
                }
            }
        }
        let state = if let Some(index) = prior
            && index.end == stamp.len
        {
            index
        } else {
            self.catalog_state(&id)?
        };
        let snapshot = &state.snapshot;
        if snapshot.backend != Some(handle.backend)
            || snapshot
                .metadata
                .get("accountId")
                .is_some_and(|id| Some(id.as_str()) != account)
        {
            return Ok(None);
        }
        Ok(snapshot.last_model().map(str::to_owned))
    }

    pub(super) fn catalog_state(&self, id: &str) -> Result<Arc<Indexed>, AgentError> {
        journal_io(|| {
            let path = self.path_for(id)?;
            let (mut file, stamp, cached) = {
                let _guard = JournalFiles::enter(&path)?;
                let (_, file) = self.verified_catalog_file(id)?;
                let stamp = JournalStamp::of(&file.metadata()?);
                let cached = cached(&path, stamp);
                (file, stamp, cached)
            };
            if let Some(index) = &cached
                && index.end == stamp.len
            {
                return Ok(Arc::clone(index));
            }
            let index = cached.map_or_else(|| Indexed::empty(id), Arc::unwrap_or_clone);
            file.seek(SeekFrom::Start(index.end))?;
            let (mut index, repair) = read_journal(
                self.root(),
                id,
                file.take(stamp.len - index.end),
                Replay::State,
                index,
            )?;
            index.revision = Some(stamp);
            let read = Arc::new(index);
            if repair.is_none() {
                remember(&path, stamp, Arc::clone(&read));
            }
            Ok(read)
        })
    }

    /// The optional user payload is needed only before the CLI ever accepted
    /// the pending conversation. All other retries need only its outcome.
    pub fn recovery_input(
        &self,
        id: &str,
        pending: bool,
    ) -> Result<(bool, Option<ConversationMessage>), AgentError> {
        journal_io(|| {
            loop {
                let index = self.catalog_state(id)?;
                let saved = &index.snapshot;
                let interrupted = saved.open_turn.is_some()
                    || saved
                        .last_turn_outcome
                        .map_or(index.progress.last_interrupted, |outcome| {
                            outcome != TurnCheckpointOutcome::Completed
                        });
                if interrupted
                    && pending
                    && !index.progress.had_tools
                    && let Some(offset) = index.progress.last_user
                {
                    let (mut file, stamp) = self.catalog_boundary(id)?;
                    if Some(stamp) != index.revision {
                        continue;
                    }
                    file.seek(SeekFrom::Start(offset))?;
                    let mut bytes = Vec::new();
                    BufReader::new(file.take(stamp.len - offset)).read_until(b'\n', &mut bytes)?;
                    if let JournalEntry::Message { mut message, .. } =
                        serde_json::from_slice(&bytes)?
                        && message.role == ConversationRole::User
                    {
                        for item in &mut message.attachments {
                            images::restore_attachment(self.root(), item)?;
                        }
                        return Ok((true, Some(message)));
                    }
                }
                return Ok((interrupted, None));
            }
        })
    }

    pub fn held_mail(&self, id: &str) -> Result<Vec<String>, AgentError> {
        Ok(journaled_mail_ids(
            self.catalog_state(id)?.snapshot.mail.values(),
        ))
    }

    pub fn prior_mail(&self, id: &str, key: &str) -> Result<Option<SessionMail>, AgentError> {
        let mut prior = self.catalog_state(id)?.snapshot.mail.get(key).cloned();
        if let Some(mail) = &mut prior {
            self.expand_mail(mail)?;
        }
        Ok(prior)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn note(id: &str, data: &str) -> SessionMail {
        SessionMail {
            key: format!("momo-mail:{id}"),
            details: json!({"id":id,"text":"private body"}),
            content: json!([{"type":"text","text":"private body"},{"type":"image","mimeType":"image/png","data":data}]),
            wake: false,
            folded: false,
            timestamp: 3,
            accepted: false,
        }
    }

    fn picture(data: &str) -> JournalEntry {
        JournalEntry::Message {
            seq: 1,
            timestamp_ms: 2,
            message: ConversationMessage::user_with_attachments(
                "prompt",
                vec![TurnAttachment {
                    name: "frame.png".into(),
                    mime_type: "image/png".into(),
                    client_message_id: Some("receipt".into()),
                    path: None,
                    data_base64: Some(data.into()),
                }],
            ),
        }
    }

    #[test]
    fn model_and_recovery_checks_never_materialize_an_old_user_picture() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let handle = ResumeHandle::new(backend, "resume");
        let id = handle.journal_id().unwrap();
        let path = store.create_new(&JournalHeader::new(&id, backend)).unwrap();
        let mut rows = Vec::new();
        encode_jsonl_line(&mut rows, &picture(&"AAAA".repeat(512 * 1024))).unwrap();
        let mut answer = ConversationMessage::assistant("done");
        answer.reply = Some(Box::new(ReplyMeta {
            model: Some("concrete".into()),
            ..Default::default()
        }));
        encode_jsonl_line(
            &mut rows,
            &JournalEntry::Message {
                seq: 2,
                timestamp_ms: 3,
                message: answer,
            },
        )
        .unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&rows)
            .unwrap();
        assert_eq!(
            store.resume_model(&handle, None).as_deref(),
            Some("concrete")
        );
        assert!(cached(&path, JournalStamp::of(&fs::metadata(&path).unwrap())).is_none());
        assert_eq!(store.recovery_input(&id, false).unwrap(), (false, None));
        assert!(!dir.path().join("images").exists());
    }

    #[test]
    fn a_replay_holds_only_its_original_extent_and_releases_the_write_stripe() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let path = store
            .create_new(&JournalHeader::new("original", backend))
            .unwrap();
        let stripe = journal_stripe_index(&path);
        let other = (0..)
            .map(|i| format!("other-{i}"))
            .find(|id| journal_stripe_index(&store.path_for(id).unwrap()) == stripe)
            .unwrap();
        let (file, stamp) = open_at_boundary(&path).unwrap();
        store
            .create_new(&JournalHeader::new(&other, backend))
            .unwrap();
        let entry = note("later", "AAAA").entry().unwrap();
        store.append_entry(&other, &entry).unwrap();
        store.append_entry("original", &entry).unwrap();
        let (read, _) = read_journal(
            dir.path(),
            "original",
            file.take(stamp.len),
            Replay::Compact,
            Indexed::empty("original"),
        )
        .unwrap();
        assert!(read.snapshot.mail.is_empty());
        assert_eq!(store.held_mail("original").unwrap(), ["later"]);
        assert_eq!(store.held_mail(&other).unwrap(), ["later"]);
    }

    #[test]
    fn legacy_pictures_are_absent_from_the_reused_resume_and_mail_index() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let handle = ResumeHandle::new(backend, "home");
        let id = handle.journal_id().unwrap();
        let mut header = JournalHeader::new(&id, backend);
        header.model = Some("chosen".into());
        let path = store.create_new(&header).unwrap();
        // Bypass the new writer to reproduce an existing Windows journal.
        let data = "AA+/".repeat(512 * 1024);
        let mut pair = Vec::new();
        encode_jsonl_line(&mut pair, &picture(&data)).unwrap();
        encode_jsonl_line(&mut pair, &note("one", &data).entry().unwrap()).unwrap();
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        let count = if std::env::var_os("MOMO_LARGE_JOURNAL_TEST").is_some() {
            473
        } else {
            1
        };
        // Keep the generated picture identical but exercise separate mail keys.
        let offsets: Vec<_> = pair
            .windows(3)
            .enumerate()
            .filter_map(|(i, name)| (name == b"one").then_some(i))
            .collect();
        for i in 0..count {
            if i > 0 {
                let key = format!("{i:03}");
                for &at in &offsets {
                    pair[at..at + 3].copy_from_slice(key.as_bytes());
                }
            }
            file.write_all(&pair).unwrap();
        }
        if count > 1 {
            let row = serde_json::to_string(&JournalEntry::Metadata {
                seq: 4,
                timestamp_ms: 5,
                key: "status".into(),
                value: "active".into(),
            })
            .unwrap();
            for _ in (1 + 2 * count)..13113 {
                writeln!(file, "{row}").unwrap();
            }
        }
        drop(file);
        drop(pair);
        let start = Instant::now();
        let indexed = store.catalog_state(&id).unwrap();
        let cold = start.elapsed();
        assert!(indexed.snapshot.messages.is_empty());
        let retained = serde_json::to_vec(&indexed.snapshot.mail).unwrap().len();
        assert!(retained < 1024 * count);
        assert_eq!(indexed.progress.messages, count);
        let start = Instant::now();
        assert_eq!(store.resume_model(&handle, None).as_deref(), Some("chosen"));
        assert_eq!(store.recovery_input(&id, false).unwrap(), (true, None));
        let mail = store.catalog_mail(&id).unwrap();
        assert_eq!(mail.mail_positions["momo-mail:one"], 1);
        assert_eq!(mail.mail.len(), count);
        assert_eq!(store.held_mail(&id).unwrap().len(), count);
        assert!(store.prior_mail(&id, "momo-mail:other").unwrap().is_none());
        assert!(Arc::ptr_eq(&indexed, &store.catalog_state(&id).unwrap()));
        eprintln!(
            "legacy {} bytes, {count} mail keys, {retained} bytes of retained mail, first scan {cold:?}, five lookups {:?}",
            indexed.end,
            start.elapsed()
        );

        let pending = store.recovery_input(&id, true).unwrap().1.unwrap();
        assert_eq!(pending.attachments[0].data_base64.as_ref(), Some(&data));
        let mut accepted = note("one", &data);
        accepted.accepted = true;
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 3,
                    timestamp_ms: 4,
                    message: ConversationMessage::user("[momo-mail:one]\nprivate body"),
                },
            )
            .unwrap();
        assert_eq!(
            store.prior_mail(&id, &accepted.key).unwrap().unwrap(),
            accepted
        );
        assert_eq!(
            store.catalog_state(&id).unwrap().progress.messages,
            count + 1
        );
        // An unrelated replacement has no right to the old prefix or offsets.
        let mut empty = JournalSnapshot::empty(&id);
        empty.backend = Some(backend);
        store.save_snapshot_atomic(&empty).unwrap();
        assert!(store.held_mail(&id).unwrap().is_empty());
    }

    #[test]
    fn only_pending_mail_is_forwarded_and_history_uses_content_references() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(JournalStore::new(dir.path()));
        let backend = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let id = cli_journal_id(backend, "before");
        let path = store.create_new(&JournalHeader::new(&id, backend)).unwrap();
        let data = "QUJD".repeat(512 * 1024);
        store.append_entry(&id, &picture(&data)).unwrap();
        let mut accepted = note("done", &data);
        let pending = note("pending", &data);
        store.append_entry(&id, &accepted.entry().unwrap()).unwrap();
        store.append_entry(&id, &pending.entry().unwrap()).unwrap();
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 3,
                    timestamp_ms: 4,
                    message: ConversationMessage::user("[momo-mail:done]\nreceived"),
                },
            )
            .unwrap();
        accepted.accepted = true;
        let check = |path: &Path| {
            let bytes = fs::read_to_string(path).unwrap();
            assert!(
                bytes.len() < 4096
                    && !bytes.contains("private body")
                    && !bytes.contains("QUJDQUJD")
            );
            assert!(bytes.contains("momo-image:sha256:") && bytes.contains("reportSha256"));
        };
        check(&path);
        let mut cli = CliTranscriptJournal::new(
            backend,
            dir.path().into(),
            None,
            Some(store.clone()),
            Some("before"),
        );
        cli.continue_as("after", 1).unwrap();
        let target = cli_journal_id(backend, "after");
        let next = store.path_for(&target).unwrap();
        check(&next);
        let keys = fs::read_to_string(&next)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let entry = serde_json::from_str::<JournalEntry>(line).unwrap();
                match entry {
                    JournalEntry::Metadata { key, .. } if key.starts_with("momo-mail:") => {
                        Some(key)
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(keys, ["momo-mail:pending"]);
        assert_eq!(fs::read_dir(dir.path().join("images")).unwrap().count(), 1);
        let history = store.catalog_history(&target).unwrap();
        assert_eq!(history.mail[&accepted.key], accepted);
        assert_eq!(history.mail[&pending.key], pending);
        assert_eq!(
            history.messages[0].attachments[0].data_base64.as_ref(),
            Some(&data)
        );
        store.save_snapshot_atomic(&history).unwrap();
        check(&next);
        assert_eq!(store.load(&target).unwrap().mail, history.mail);
    }
}
