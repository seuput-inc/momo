//! Only a delivered turn can advance the baseline. A send racing with a
//! reset may fill its own receipt, never the replacement lane's receipt.
use super::super::bot_rules::{Digest, split_note, with_note};
use super::super::handoff::{MemoryRead, Recovery};
use super::*;
use crate::agentctl::trace::{Decision, PrefixHash};
use std::sync::{OnceLock, Weak};

struct Delivered {
    cursor: Value,
    // Only the latest bounded snapshot, never a chain of previous edits.
    replay: Option<String>,
}

#[derive(Default)]
pub(super) struct Memory {
    pub(super) home: super::home::Memory,
    // The desktop integration fixture joins the same task the lane detaches.
    #[cfg(feature = "test-support")]
    pub(super) home_record: Option<tokio::task::JoinHandle<momo_services::home_repo::Result<()>>>,
    held: Option<Delivered>,
    pending: Option<Arc<OnceLock<Delivered>>>,
    // The roster lives exactly as long as this lane's uncompacted context.
    roster: Option<mail::RosterReceipt>,
    pending_roster: Option<mail::RosterReceipt>,
    pub(super) work: Option<Arc<Digest>>,
    pending_work: Option<Arc<OnceLock<Arc<Digest>>>>,
}

impl Memory {
    pub(super) fn finish(&mut self, reason: TurnFinishReason) {
        // No database write or proposal publication delays the lane.
        if let Some(record) = self.home.finish(reason) {
            let task = tokio::spawn(record);
            #[cfg(feature = "test-support")]
            {
                self.home_record = Some(task);
            }
            #[cfg(not(feature = "test-support"))]
            drop(task);
        }
        let delivered = reason.delivered();
        self.roster = self.pending_roster.take().filter(|_| delivered);
        self.work = self
            .pending_work
            .take()
            .and_then(Arc::into_inner)
            .and_then(OnceLock::into_inner)
            .filter(|_| delivered);
        if let Some(pending) = self.pending.take() {
            self.held = Arc::into_inner(pending)
                .and_then(OnceLock::into_inner)
                .filter(|_| delivered);
        }
    }
}

/// Keep the feed that this turn actually took, even if a more recent board
/// arrives while the model is working. A revoked send loses its receipt.
pub(super) struct Work {
    current: Arc<Digest>,
    previous: Option<Arc<Digest>>,
    receipt: Weak<OnceLock<Arc<Digest>>>,
    replay: bool,
}

impl Work {
    pub(super) fn inject(self, input: &mut TurnInput) {
        let Some(receipt) = self.receipt.upgrade() else {
            return;
        };
        let update = self
            .previous
            .as_ref()
            .map_or_else(|| self.current.full(), |old| self.current.delta(old));
        if self.replay {
            // A skill marker or other hidden note already on this message
            // belongs in both projections. Keep the owner's words untouched.
            let start = split_note(&input.prompt).0.len();
            let tail = &input.prompt[start..];
            let live = if update.is_empty() {
                tail.to_owned()
            } else {
                with_note(tail, &update)
            };
            let full = if self.previous.is_some() {
                with_note(tail, &self.current.full())
            } else {
                live.clone()
            };
            input.set_bot_work(start, live, full);
        } else if !update.is_empty() {
            input.prompt = with_note(&input.prompt, &update);
        }
        let _ = receipt.set(self.current);
    }
}

enum Replay {
    Never,
    EveryRequest,
    OnRollover,
}

pub(super) struct Request {
    recovery: Recovery,
    bot: String,
    previous: Option<Delivered>,
    receipt: Arc<OnceLock<Delivered>>,
    replay: Replay,
}

pub(super) struct Prepared {
    request: Request,
    read: MemoryRead,
}

impl Request {
    fn read(self) -> Option<Prepared> {
        let cursor = self
            .previous
            .as_ref()
            .filter(|held| matches!(self.replay, Replay::Never) || held.replay.is_some())
            .map(|held| &held.cursor);
        let read = self.recovery.read_memory(&self.bot, cursor)?;
        Some(Prepared {
            request: self,
            read,
        })
    }
}

pub(super) async fn prepare(request: Option<Request>) -> Option<Prepared> {
    let request = request?;
    tokio::task::spawn_blocking(move || request.read())
        .await
        .ok()?
}

impl Prepared {
    pub(super) fn inject(self, input: &mut TurnInput) {
        let Self { request, read } = self;
        // A queued send can outlive a permission change or a bot move.
        // Discard the replay and the receipt along with the note in that case.
        if request.recovery.memory_folder(&request.bot).as_ref() != Some(&read.folder) {
            return;
        }
        let MemoryRead {
            mut update,
            after_patch,
            ..
        } = read;
        let note = update["note"].as_str();
        let snapshot = update["snapshot"] == true;
        let replay = if matches!(request.replay, Replay::Never) {
            None
        } else if snapshot {
            note.map(str::to_owned)
        } else if note.is_some() {
            after_patch
        } else {
            request.previous.and_then(|held| held.replay)
        };
        match request.replay {
            // Direct API always needs one complete note in the same slot,
            // including the first turn and the first turn after compaction.
            Replay::EveryRequest => input.prior_memory.clone_from(&replay),
            Replay::OnRollover if !snapshot => {
                input.live_memory_patch = note.map(str::to_owned);
                input.prior_memory.clone_from(&replay);
            }
            Replay::OnRollover | Replay::Never => {
                if let Some(note) = note {
                    context_compiler::append_turn_context(input, note);
                }
            }
        }
        let _ = request.receipt.set(Delivered {
            cursor: update["cursor"].take(),
            replay,
        });
    }
}

impl AgentBackend {
    pub(super) fn prepare_bot_note(&mut self, input: &TurnInput) -> Option<Work> {
        // Slash commands keep their words to themselves.
        if input.prompt.trim_start().starts_with('/') || self.bot.is_none() {
            return None;
        }
        let current = Arc::clone(self.bot_digest.as_ref()?);
        let receipt = Arc::default();
        let work = Work {
            current,
            previous: self.memory.work.take(),
            receipt: Arc::downgrade(&receipt),
            replay: matches!(
                self.backend,
                BackendId::DirectApi(_)
                    | BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
            ),
        };
        self.memory.pending_work = Some(receipt);
        Some(work)
    }

    pub(super) fn prepare_input(
        &mut self,
        tab: &str,
        text: String,
        fresh: bool,
    ) -> (TurnInput, Option<Request>) {
        let (sections, stable) = self.instruction_sections(false);
        let mut input =
            context_compiler::standing(text, sections.iter().map(|s| s.text.as_str()), stable);
        let held = std::mem::take(&mut self.memory);
        self.memory.work = held.work.filter(|_| !fresh);
        if !fresh {
            self.memory.home = held.home;
        }
        self.memory.pending_roster =
            self.prepare_roster(&mut input, held.roster.as_ref().filter(|_| !fresh));
        let session = self.resume_handle.as_ref().map(|h| h.native_id.as_str());
        let owner = crate::agentctl::service::native_lane(tab, self.backend, session);
        if let Some((control, _)) = &owner {
            // Stop at the first externally supplied section. Even cacheable
            // profile, path, SOUL and inventory bytes must never reach trace.
            control.trace_decision(|| {
                let trusted = sections[..stable]
                    .iter()
                    .take_while(|s| {
                        matches!(
                            s.label,
                            "Momo CLI tools"
                                | "Worker contract"
                                | "System maintenance"
                                | "Bot instructions"
                        )
                    })
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                Decision::CachePrefix {
                    hash: PrefixHash::of(trusted.as_bytes()),
                }
            });
        }
        let previous = held.held.filter(|_| !fresh);
        let request = (|| {
            let bot = self.bot.as_ref()?.id.clone();
            let session = owner?.1.session_path?;
            let recovery = super::super::handoff::Recovery::prepare(
                tab,
                self.backend,
                session,
                None,
                Some(bot.clone()),
                self.inherited_goal.as_ref(),
            )?;
            let receipt = Arc::default();
            self.memory.pending = Some(Arc::clone(&receipt));
            Some(Request {
                recovery,
                bot,
                previous,
                receipt,
                replay: match self.backend {
                    BackendId::DirectApi(_) => Replay::EveryRequest,
                    BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity) => {
                        Replay::OnRollover
                    }
                    _ => Replay::Never,
                },
            })
        })();
        (input, request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        DirectApiProvider,
        ProviderCliKind::{Antigravity, ClaudeCode, Codex},
    };
    use crate::agentctl::journal::{bots::BotRecord, system_clock};
    use crate::agentctl::service::{self, Files, host::Caps, tuning::Tuning};
    use crate::ports::{Port, apply_state};
    use crate::sidecar::{bot_rules, handoff::Handoff};

    async fn turn(lane: &mut AgentBackend, fresh: bool, delivered: bool) -> TurnInput {
        let (mut input, request) = lane.prepare_input("lane958", "private prompt".into(), fresh);
        context_compiler::route(&mut input, "untrusted inventory", "warning");
        if let Some(memory) = prepare(request).await {
            memory.inject(&mut input);
        }
        lane.settle_turn(&AgentEvent::TurnFinished {
            turn_id: None,
            reason: if delivered {
                TurnFinishReason::Completed
            } else {
                TurnFinishReason::Interrupted
            },
            resume_handle: None,
        });
        input
    }

    #[tokio::test]
    async fn memory_follows_only_delivered_live_turns_and_preserves_the_prefix() {
        let id = 0x958_0000_0000;
        let (frames, _rx) = tokio::sync::mpsc::unbounded_channel();
        let port =
            Port::open(&crate::server::test_events(&frames), id, Default::default()).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let ctl = AgentControl::new(
            port.clone(),
            Caps::default(),
            &Files::default(),
            Tuning::default(),
            system_clock(),
        )
        .unwrap();
        let folder = scratch.path().to_str().unwrap();
        let session = "memory958";
        let path = scratch.path().join("MEMORY.md");
        std::fs::write(scratch.path().join("SOUL.md"), "private identity").unwrap();
        ctl.bots().add(BotRecord {
            id: "b958".into(),
            folder: folder.into(),
            home: Some(session.into()),
            ..Default::default()
        });
        service::test_register(id, ctl.clone());
        ctl.enable_decision_trace();
        let mut seq = 0;
        let mut publish = |backend: BackendId, deleted: Value, enabled: bool, folder: &str| {
            seq += 1;
            let state = json!({"enabled":enabled,"deleted":deleted,"tabs":[{"status":"ready","tabId":"tab958","laneTab":"lane958","sessionPath":session,"cwd":folder,"backend":backend}]});
            apply_state(&port, seq, &state.to_string()).unwrap();
        };
        for backend in [
            BackendId::ProviderCli(ClaudeCode),
            BackendId::ProviderCli(Codex),
            BackendId::ProviderCli(Antigravity),
            BackendId::DirectApi(DirectApiProvider::Anthropic),
        ] {
            publish(backend, json!({}), true, folder);
            let mut lane = AgentBackend::new(
                backend,
                None,
                None,
                Some(ResumeHandle::new(backend, session)),
            );
            lane.bot = Some(bot_rules::BotRules {
                id: "b958".into(),
                folder: folder.into(),
                name: "Ada".into(),
                first_run: false,
            });
            if matches!(backend, BackendId::DirectApi(_)) {
                lane.mcp_context = Some("MCP servers: test".into());
                let body = "메모 🚀\n".repeat(256);
                std::fs::write(&path, &body).unwrap();
                let first = turn(&mut lane, true, true).await;
                let replay = turn(&mut lane, false, true).await;
                let (a, start) = context_compiler::direct_system(&first).unwrap();
                let (b, next) = context_compiler::direct_system(&replay).unwrap();
                let note = bot_rules::quoted_memory(Some(&body));
                // Previously the snapshot went after guidance and its replay
                // before MCP. Compare the same bytes across the two turns.
                let raw = first.system_prompt.as_deref().unwrap();
                let old_first = format!("{raw}\n\n{note}");
                let mut old_replay = raw.to_owned();
                old_replay.insert_str(start, &format!("\n\n{note}"));
                let common =
                    |x: &str, y: &str| x.bytes().zip(y.bytes()).take_while(|(a, b)| a == b).count();
                let before = common(&old_first, &old_replay);
                let after = common(&a, &b);
                eprintln!(
                    "Direct bot system prefix: {before} -> {after}/{} bytes",
                    a.len()
                );
                assert!(before < after);
                assert_eq!(after, a.len());
                assert_eq!((start, a.len()), (next, b.len()));
                assert_eq!(
                    &a[start..],
                    format!("\n\nMCP servers: test\n\n{note}\n\nwarning")
                );
                for input in [first, replay] {
                    assert_eq!(input.prior_memory.as_ref(), Some(&note));
                    assert!(!json!(input).to_string().contains("메모 🚀"));
                }
            }
            if matches!(
                backend,
                BackendId::DirectApi(_) | BackendId::ProviderCli(Antigravity)
            ) {
                let mut active = "Owner: preserve this undated note.\n- 2026-01-01 Rule: Always keep the build cache.\n- 2026-01-02 Prefers: use the local test database.".to_owned();
                std::fs::write(&path, &active).unwrap();
                turn(&mut lane, true, true).await;
                for n in 1..=32 {
                    active.push_str(&format!("\n- 2026-01-03 Fact(task-{n}): ready"));
                    std::fs::write(&path, &active).unwrap();
                    turn(&mut lane, false, true).await;
                }
                let same = turn(&mut lane, false, true).await;
                let replay = same.prior_memory.as_deref().unwrap();
                assert_eq!(replay, bot_rules::quoted_memory(Some(&active)));
                assert_eq!(replay.matches("Fact(task-").count(), 32);
                assert!(replay.len() <= context_compiler::BUDGETS.memory);
                let active = "Owner: keep me\n- 2026-01-01 Rule: Always preserve me\n- 2025-01-01 Fact(task-1): withdrawn\n- 2025-01-02 Fact(task-1): temporary [expires=2025-01-03]\ntoken=hidden_key";
                std::fs::write(&path, active).unwrap();
                for _ in 0..2 {
                    let clean = turn(&mut lane, false, true).await;
                    let (wire, end) = context_compiler::direct_system(&clean).unwrap();
                    let wire = &wire[end..];
                    assert!(
                        wire.contains("Owner: keep me")
                            && wire.contains("Rule: Always preserve me")
                    );
                    for stale in ["Fact(task-", "withdrawn", "temporary", "hidden_key"] {
                        assert!(!wire.contains(stale), "{stale}");
                    }
                }
                std::fs::remove_file(&path).unwrap();
                for _ in 0..2 {
                    let clear = turn(&mut lane, false, true).await;
                    let (wire, _) = context_compiler::direct_system(&clear).unwrap();
                    assert!(wire.contains("(empty)") && !wire.contains("keep me"));
                }
            }
            let cursor = ctl.decision_trace_since(0).last().map_or(0, |r| r.sequence);
            let base = "private 메모 🚀 ".repeat(32);
            let old = "- 2026-01-01 Fact(mode): solo";
            let new = "- 2026-01-02 Fact(mode): team";
            std::fs::write(&path, format!("{base}\n{old}\ntoken=hidden_key")).unwrap();
            let first = turn(&mut lane, true, true).await;
            let (system, end) = context_compiler::direct_system(&first).unwrap();
            assert!(
                system.contains(&base) && system.contains(old) && !system.contains("hidden_key")
            );
            std::fs::write(&path, format!("{base}\n{old}\n{new}\ntoken=hidden_key")).unwrap();
            let second = turn(&mut lane, false, true).await;
            let delta = second.system_prompt.as_deref().unwrap();
            let (wire, boundary) = context_compiler::direct_system(&second).unwrap();
            assert_eq!(&system[..end], &wire[..boundary]);
            assert!(wire.contains(new) && !wire.contains(old) && !wire.contains("hidden_key"));
            if matches!(
                backend,
                BackendId::DirectApi(_) | BackendId::ProviderCli(Antigravity)
            ) {
                assert_eq!(wire.matches(&base).count(), 1);
                let active = format!("{base}\n{new}\ntoken=[redacted]");
                assert_eq!(
                    second.prior_memory,
                    Some(bot_rules::quoted_memory(Some(&active)))
                );
                assert!(!wire.contains("Remove old indices"));
                if backend == BackendId::ProviderCli(Antigravity) {
                    let patch = second.live_memory_patch.as_deref().unwrap();
                    assert!(patch.contains("\"removed\":[1]") && !patch.contains(old));
                }
            } else {
                assert!(
                    delta.contains("\"removed\":[1]") && !delta.contains(&base),
                    "{delta}"
                );
            }
            let trace = ctl.decision_trace_since(cursor);
            let common = bot_rules::instructions(lane.bot.as_ref().unwrap(), backend).0;
            assert_eq!(trace.len(), 2);
            for record in trace {
                assert_eq!(
                    record.decision,
                    Decision::CachePrefix {
                        hash: PrefixHash::of(common.as_bytes())
                    }
                );
                assert!(!json!(record).to_string().contains("private"));
            }
            std::fs::write(
                &path,
                format!("{base}\n{old}\n{new}\ntoken=hidden_key\nextra"),
            )
            .unwrap();
            let addition = turn(&mut lane, false, true).await;
            let (with_addition, _) = context_compiler::direct_system(&addition).unwrap();
            assert_eq!(with_addition.matches("extra").count(), 1);
            if matches!(
                backend,
                BackendId::DirectApi(_) | BackendId::ProviderCli(Antigravity)
            ) {
                assert_eq!(with_addition.matches(&base).count(), 1);
                assert!(!with_addition.contains("Remove old indices"));
                if backend == BackendId::ProviderCli(Antigravity) {
                    let patch = addition.live_memory_patch.as_deref().unwrap();
                    assert!(patch.contains("\"text\":\"extra\"") && !patch.contains(&base));
                }
            } else {
                assert!(
                    addition
                        .system_prompt
                        .as_deref()
                        .unwrap()
                        .contains("\"text\":\"extra\"")
                );
            }
            assert!(!json!(addition).to_string().contains(&base));
            let same = turn(&mut lane, false, true).await;
            assert!(same.live_memory_patch.is_none());
            let (wire, _) = context_compiler::direct_system(&same).unwrap();
            assert!(!wire.contains(old));
            if matches!(
                backend,
                BackendId::DirectApi(_) | BackendId::ProviderCli(Antigravity)
            ) {
                assert!(wire.contains(new) && wire.contains("extra"));
            }
            assert!(!same.system_prompt.unwrap().contains("MEMORY.md, as notes"));
            lane.begin_turn(None);
            lane.translate_current(
                &AgentEvent::SessionStateChanged {
                    state: crate::agent::SessionLifecycleState::Running,
                    detail: Some(DETAIL_COMPACTED.into()),
                },
                session,
                123,
            );
            let sent = |input: TurnInput| match backend {
                BackendId::DirectApi(_) => context_compiler::direct_system(&input).unwrap().0,
                _ => input.system_prompt.unwrap(),
            };
            for (fresh, delivered) in [(false, false), (false, true), (true, true)] {
                assert!(sent(turn(&mut lane, fresh, delivered).await).contains(&base));
            }
            // Both records point at the new folder, so ownership checks alone
            // would still pass. Never replay the old folder's memory or cursor.
            let (mut input, request) = lane.prepare_input("lane958", "go".into(), false);
            let prepared = prepare(request).await.unwrap();
            let moved = scratch.path().join("moved");
            let moved = moved.to_str().unwrap();
            ctl.bots().change("b958", |bot| bot.folder = moved.into());
            publish(backend, json!({}), true, moved);
            prepared.inject(&mut input);
            assert!(input.prior_memory.is_none());
            assert!(lane.memory.pending.as_ref().unwrap().get().is_none());
            assert!(!input.system_prompt.unwrap().contains(&base));
            ctl.bots().change("b958", |bot| bot.folder = folder.into());
            publish(backend, json!({}), true, folder);
            for (deleted, enabled) in [
                (json!({"byPath":[{"path":session,"at":1}]}), true),
                (json!({"byId":{session:1.0}}), true),
                (json!({}), false),
            ] {
                let (mut input, request) = lane.prepare_input("lane958", "go".into(), true);
                let memory = prepare(request).await.unwrap();
                let receipt = lane.memory.pending.clone().unwrap();
                let (_, pending) = lane.prepare_input("lane958", "go".into(), true);
                publish(backend, deleted, enabled, folder);
                assert!(prepare(pending).await.is_none());
                memory.inject(&mut input);
                assert!(input.prior_memory.is_none());
                assert!(receipt.get().is_none());
                assert!(!input.system_prompt.unwrap().contains(&base));
                publish(backend, json!({}), true, folder);
            }
            ctl.bots().change("b958", |bot| bot.paused = true);
            assert!(!sent(turn(&mut lane, false, true).await).contains(&base));
            ctl.bots().change("b958", |bot| bot.paused = false);
            assert!(sent(turn(&mut lane, false, true).await).contains(&base));
            lane.bot.as_mut().unwrap().id = "wrong".into();
            assert!(!sent(turn(&mut lane, true, true).await).contains(&base));
        }
        publish(BackendId::Omp, json!({}), true, folder);
        let stock = Handoff::default()
            .stock_recovery("lane958", session.into(), "stock958", Some("b958".into()))
            .unwrap();
        let first = stock.memory("b958", None).unwrap();
        assert_eq!(first["snapshot"], true);
        std::fs::write(
            &path,
            format!("{}\nnew stock", "private 메모 🚀 ".repeat(32)),
        )
        .unwrap();
        assert_eq!(
            stock.memory("b958", Some(&first["cursor"])).unwrap()["snapshot"],
            false
        );
        assert!(stock.memory("wrong", None).is_none());
        publish(
            BackendId::Omp,
            json!({"byId":{"stock958":1.0}}),
            true,
            folder,
        );
        assert!(stock.memory("b958", None).is_none());
        service::test_unregister(id);
        port.close();
    }
}
