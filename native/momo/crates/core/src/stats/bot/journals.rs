//! Backfill the period before the bot's live accounting began. Only open journals named by
//! the bot, and retain neither the conversation nor the command payloads in the statistics.
use super::Sample;
use crate::agent::backends::direct_api::ReplyMeta;
use crate::agent::journal::{
    DIRECT_RESUME_PREFIX, JOURNAL_FORMAT_VERSION, JournalHeader, JournalStore, TurnCheckpoint,
};
use crate::agent::message_usage::{input_includes_cache, prompt_tokens_of, total_tokens};
use crate::agent::{
    AdapterRegistry, BackendId, ConversationRole, DEFAULT_PREFERENCE_ORDER, TokenUsage,
};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

impl Sample {
    pub(super) fn usage(session: &str, at: u64, backend: BackendId, usage: &TokenUsage) -> Self {
        Self {
            session: session.into(),
            at,
            duration: 0,
            tokens: total_tokens(backend, usage),
            prompt: prompt_tokens_of(backend, usage),
            cached: usage.cache_read_tokens,
            cost: usage
                .cost_usd
                .filter(|c| c.is_finite() && *c > 0.0)
                .unwrap_or_default(),
        }
    }
}

// The catalog uses a backend-qualified reference, the bot registry also keeps native ids.
// An unqualified id shared by multiple backends cannot safely identify a conversation.
fn open(store: &JournalStore, session: &str) -> Option<(JournalHeader, File)> {
    let verified = |id: &str| {
        let (header, file) = store.catalog_file(id).ok()?;
        (header.version == JOURNAL_FORMAT_VERSION && header.backend.uses_session_cli())
            .then_some((header, file))
    };
    if let Some(reference) = session.strip_prefix("momo-journal:") {
        let (backend, id) = reference.split_once(':')?;
        return verified(id).filter(|(h, _)| h.backend.canonical_name() == backend);
    }
    if !crate::schedules::rules::native_session_id(session) {
        return None;
    }
    // All Direct API providers map a direct: id to the very same file.
    if let Some(id) = session.strip_prefix(DIRECT_RESUME_PREFIX) {
        return verified(id).filter(|(h, _)| matches!(h.backend, BackendId::DirectApi(_)));
    }
    let mut found = None;
    for &backend in DEFAULT_PREFERENCE_ORDER {
        if !backend.uses_session_cli() || !matches!(backend, BackendId::ProviderCli(_)) {
            continue;
        }
        let id = AdapterRegistry::journal_id(backend, session)?;
        let Some((header, file)) = verified(&id) else {
            continue;
        };
        if header.backend == backend
            && header
                .metadata
                .get("catalogNativeId")
                .is_none_or(|native| native == session)
            && found.replace((header, file)).is_some()
        {
            return None;
        }
    }
    found
}

// JournalSnapshot loses the timestamps of usage records and checkpoints. Project just the
// relevant fields from the same verified file, skipping message text, tools and attachments.
#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: String,
    timestamp_ms: u64,
    message: Option<Message>,
    usage: Option<TokenUsage>,
    turn: Option<TurnCheckpoint>,
}

#[derive(Deserialize)]
struct Message {
    role: ConversationRole,
    reply: Option<ReplyMeta>,
}

fn reply_usage(backend: BackendId, message: Message) -> Option<TokenUsage> {
    if message.role != ConversationRole::Assistant {
        return None;
    }
    let fields = message.reply?.usage;
    let count = |name: &str| {
        fields
            .get(name)
            .and_then(|v| v.as_u64())
            .unwrap_or_default()
    };
    let cached = count("cacheRead");
    // message_usage_json stores uncached input. Restore the provider's convention before
    // passing this reading through the same projection as a live usage event.
    Some(TokenUsage {
        input_tokens: count("input").saturating_add(if input_includes_cache(backend) {
            cached
        } else {
            0
        }),
        output_tokens: count("output"),
        cache_read_tokens: cached,
        cache_write_tokens: count("cacheWrite"),
        reasoning_tokens: count("reasoning"),
        cost_usd: fields.get("cost").and_then(|cost| cost["total"].as_f64()),
        ..Default::default()
    })
}

pub(super) fn read(
    profile: &Path,
    sessions: &HashSet<String>,
    since: u64,
    until: u64,
) -> Vec<Sample> {
    let store = JournalStore::new(profile.join("agent-journals"));
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut ordered: Vec<_> = sessions.iter().collect();
    // Prefer the live native id when a catalog reference is present too.
    ordered.sort_by_key(|s| s.starts_with("momo-journal:"));
    for session in ordered {
        let Some((header, file)) = open(&store, session) else {
            continue;
        };
        if !seen.insert(header.journal_id) {
            continue;
        }
        let backend = header.backend;
        let mut input = BufReader::new(file);
        let mut line = Vec::new();
        let mut start = None;
        loop {
            line.clear();
            let Ok(1..) = input.read_until(b'\n', &mut line) else {
                break;
            };
            let Ok(row) = serde_json::from_slice::<Record>(&line) else {
                continue;
            };
            let at = row.timestamp_ms;
            if row.kind == "checkpoint" {
                match row.turn {
                    Some(TurnCheckpoint::InputAccepted { .. }) => start = Some(at.max(since)),
                    Some(TurnCheckpoint::Finished { recovered, .. }) => {
                        // A restart can close an interrupted turn hours after the last activity.
                        if let Some(begin) = start.take()
                            && !recovered
                            && at.min(until) > begin
                        {
                            rows.push(Sample {
                                session: session.clone(),
                                at: begin,
                                duration: at.min(until) - begin,
                                ..Default::default()
                            });
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if !(since..until).contains(&at) {
                continue;
            }
            // Direct API persists the raw readings as well as an assistant projection.
            // The projection is only authoritative for providers that store it alone.
            let usage = match (backend, row.kind.as_str()) {
                (BackendId::DirectApi(_), "usage") => row.usage,
                (BackendId::ProviderCli(_), "message") => {
                    row.message.and_then(|m| reply_usage(backend, m))
                }
                _ => None,
            };
            if let Some(usage) = usage {
                let sample = Sample::usage(session, at, backend, &usage);
                if sample.tokens != 0 || sample.cost != 0.0 {
                    rows.push(sample);
                }
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::journal::{JournalEntry, TurnCheckpointOutcome};
    use crate::agent::message_usage::message_usage_json;
    use crate::agent::{ConversationMessage, DirectApiProvider, ProviderCliKind};

    fn seed(store: &JournalStore, backend: BackendId, session: &str) -> String {
        let id = AdapterRegistry::journal_id(backend, session).unwrap();
        store.create_new(&JournalHeader::new(&id, backend)).unwrap();
        let append = |entry| store.append_entry(&id, &entry).unwrap();
        let checkpoint = |seq, timestamp_ms, turn| JournalEntry::Checkpoint {
            seq,
            timestamp_ms,
            message_count: 1,
            total_usage: TokenUsage::default(),
            turn: Some(turn),
        };
        append(checkpoint(
            1,
            50,
            TurnCheckpoint::InputAccepted {
                message_index: 0,
                turn_id: None,
                turn_gen: None,
            },
        ));
        let usage = TokenUsage {
            input_tokens: 80,
            cache_read_tokens: 30,
            cache_write_tokens: 5,
            output_tokens: 15,
            reasoning_tokens: 4,
            cost_usd: matches!(backend, BackendId::DirectApi(_)).then_some(0.125),
            ..Default::default()
        };
        if matches!(backend, BackendId::DirectApi(_)) {
            append(JournalEntry::Usage {
                seq: 2,
                timestamp_ms: 100,
                usage: usage.clone(),
            });
        }
        let mut message = ConversationMessage::assistant("Answer");
        message.reply = Some(Box::new(ReplyMeta {
            usage: message_usage_json(backend, &usage).unwrap(),
            ..Default::default()
        }));
        append(JournalEntry::Message {
            seq: 3,
            timestamp_ms: 100,
            message,
        });
        append(checkpoint(
            4,
            300,
            TurnCheckpoint::Finished {
                outcome: TurnCheckpointOutcome::Completed,
                recovered: false,
            },
        ));
        crate::sessions::journal_ref(backend, &id)
    }

    #[test]
    fn backfill_uses_one_source_per_request_and_clips_the_execution_interval() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("agent-journals"));
        let mut sessions = HashSet::new();
        for (backend, session) in [
            (
                BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
                "claude",
            ),
            (BackendId::ProviderCli(ProviderCliKind::Antigravity), "agy"),
            (BackendId::ProviderCli(ProviderCliKind::Codex), "codex"),
            (
                BackendId::DirectApi(DirectApiProvider::OpenAi),
                "direct:api",
            ),
        ] {
            sessions.insert(seed(&store, backend, session));
            sessions.insert(session.to_owned());
        }
        seed(
            &store,
            BackendId::ProviderCli(ProviderCliKind::Codex),
            "unrelated",
        );
        let rows = read(dir.path(), &sessions, 100, 200);
        assert_eq!(rows.len(), 8);
        assert!(rows.iter().all(|row| row.at == 100));
        assert_eq!(rows.iter().map(|row| row.duration).sum::<u64>(), 400);
        for (session, tokens, prompt) in [
            ("claude", 134, 115),
            ("agy", 134, 115),
            ("codex", 100, 85),
            ("direct:api", 100, 85),
        ] {
            let row = rows
                .iter()
                .find(|row| row.session == session && row.tokens > 0)
                .unwrap();
            assert_eq!((row.tokens, row.prompt, row.cached), (tokens, prompt, 30));
            assert_eq!(row.cost, if session == "direct:api" { 0.125 } else { 0.0 });
        }
        assert!(
            read(dir.path(), &sessions, 0, 100)
                .iter()
                .all(|row| row.tokens == 0)
        );
        assert!(read(dir.path(), &sessions, 300, 400).is_empty());
    }

    #[test]
    fn ambiguous_native_id_requires_a_qualified_journal_reference() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().join("agent-journals"));
        let codex = seed(
            &store,
            BackendId::ProviderCli(ProviderCliKind::Codex),
            "thread",
        );
        seed(
            &store,
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            "thread",
        );
        let mut sessions = HashSet::from([
            "thread".into(),
            codex.replace(":codex:", ":claude_code:"),
            "momo-journal:codex:../thread".into(),
        ]);
        assert!(read(dir.path(), &sessions, 0, 400).is_empty());
        sessions.insert(codex);
        assert_eq!(read(dir.path(), &sessions, 0, 400).len(), 2);
    }
}
