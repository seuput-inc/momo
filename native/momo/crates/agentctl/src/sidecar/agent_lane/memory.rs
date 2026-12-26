//! Only a delivered turn can advance the baseline. A send racing with a
//! reset may fill its own receipt, never the replacement lane's receipt.
use super::*;
use crate::agentctl::trace::{Decision, PrefixHash};
use std::sync::OnceLock;

struct Delivered {
    cursor: Value,
    // Stateless APIs need the same bounded notes on their next wire request, and an agy chat when it goes on in a new
    // conversation that never got them.
    // Keep them out of conversation history, journals and provider metadata.
    replay: String,
}

#[derive(Default)]
pub(super) struct Memory {
    held: Option<Delivered>,
    pending: Option<Arc<OnceLock<Delivered>>>,
}

impl Memory {
    pub(super) fn finish(&mut self, delivered: bool) {
        if let Some(pending) = self.pending.take() {
            self.held = Arc::into_inner(pending)
                .and_then(OnceLock::into_inner)
                .filter(|_| delivered);
        }
    }
}

pub(super) struct Request {
    recovery: super::super::handoff::Recovery,
    bot: String,
    previous: Option<Delivered>,
    receipt: Arc<OnceLock<Delivered>>,
    /// The backend is told what earlier turns delivered too ([`TurnInput::prior_memory`]).
    replays: bool,
}

pub(super) struct Prepared {
    request: Request,
    folder: String,
    update: Value,
}

impl Request {
    fn read(mut self) -> Option<Prepared> {
        let cursor = self.previous.as_ref().map(|held| &held.cursor);
        let (folder, mut update) = self.recovery.read_memory(&self.bot, cursor)?;
        if self.replays && update["snapshot"] == false {
            let bytes = update["note"].as_str().map_or(0, |note| note.len() + 2);
            // Replaying the old snapshot alongside a removal would put the
            // withdrawn or expired text back into a fresh request.
            if update["removed"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
                || self.previous.as_ref()?.replay.len() + bytes > context_compiler::BUDGETS.memory
            {
                let (current, full) = self.recovery.read_memory(&self.bot, None)?;
                if current != folder {
                    return None;
                }
                update = full;
            }
        }
        if !self.replays || update["snapshot"] != false {
            self.previous = None;
        }
        Some(Prepared {
            request: self,
            folder,
            update,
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
        let Self {
            request,
            folder,
            mut update,
        } = self;
        // A queued send can outlive a permission change or a bot move.
        // Discard the replay and the receipt along with the note in that case.
        if request.recovery.memory_folder(&request.bot).as_ref() != Some(&folder) {
            return;
        }
        let Request {
            previous,
            receipt,
            replays,
            ..
        } = request;
        input.prior_memory = previous.map(|held| held.replay);
        let mut replay = input.prior_memory.clone().unwrap_or_default();
        if let Some(note) = update["note"].as_str() {
            context_compiler::append_turn_context(input, note);
            if replays {
                if !replay.is_empty() {
                    replay.push_str("\n\n");
                }
                replay.push_str(note);
            }
        }
        let _ = receipt.set(Delivered {
            cursor: update["cursor"].take(),
            replay,
        });
    }
}

impl AgentBackend {
    pub(super) fn prepare_input(
        &mut self,
        tab: &str,
        text: String,
        fresh: bool,
    ) -> (TurnInput, Option<Request>) {
        let (sections, stable) = self.instruction_sections(false);
        let input =
            context_compiler::standing(text, sections.iter().map(|s| s.text.as_str()), stable);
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
        let previous = std::mem::take(&mut self.memory).held.filter(|_| !fresh);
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
                replays: matches!(
                    self.backend,
                    BackendId::DirectApi(_)
                        | BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity)
                ),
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
                assert!(second.prior_memory.is_none());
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
            assert!(
                addition
                    .system_prompt
                    .as_deref()
                    .unwrap()
                    .contains("\"text\":\"extra\"")
            );
            assert!(!json!(addition).to_string().contains(&base));
            let same = turn(&mut lane, false, true).await;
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
            assert!(
                turn(&mut lane, false, false)
                    .await
                    .system_prompt
                    .unwrap()
                    .contains(&base)
            );
            assert!(
                turn(&mut lane, false, true)
                    .await
                    .system_prompt
                    .unwrap()
                    .contains(&base)
            );
            assert!(
                turn(&mut lane, true, true)
                    .await
                    .system_prompt
                    .unwrap()
                    .contains(&base)
            );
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
            assert!(
                !turn(&mut lane, false, true)
                    .await
                    .system_prompt
                    .unwrap()
                    .contains(&base)
            );
            ctl.bots().change("b958", |bot| bot.paused = false);
            assert!(
                turn(&mut lane, false, true)
                    .await
                    .system_prompt
                    .unwrap()
                    .contains(&base)
            );
            lane.bot.as_mut().unwrap().id = "wrong".into();
            assert!(
                !turn(&mut lane, true, true)
                    .await
                    .system_prompt
                    .unwrap()
                    .contains(&base)
            );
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
