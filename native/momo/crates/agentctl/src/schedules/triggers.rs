//! One generation per live source. Editing, pausing or deleting its schedule retires the generation
//! under the same engine lock that accepts a mark, a failure or a fire.

use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::{Engine, Service, marks::Marks, system_now};
use crate::remote::events::js;
use crate::routines::runtime::{
    Source, Timing,
    sessions::{Activity, Tab},
};
use crate::server::{Call, Fault, Registry, Reply};

#[derive(Clone, Deserialize, Serialize)]
struct Token {
    id: String,
    generation: u64,
}

type Answer = oneshot::Sender<Result<Value, Fault>>;

struct Live {
    generation: u64,
    event: Arc<Value>,
    wake: Option<String>,
    key: String,
    name: String,
    source: Source,
    warnings: HashMap<String, String>,
    ask: u64,
    answer: Option<Answer>,
}

pub(super) struct Triggers {
    service: Weak<Service>,
    live: HashMap<String, Live>,
    marks: Marks,
    running: HashSet<String>,
    ended: HashMap<String, i64>,
    sequence: u64,
    timing: Timing,
    draining: mpsc::Sender<()>,
    drained: mpsc::Receiver<()>,
}

impl Triggers {
    fn new(service: &Arc<Service>, file: PathBuf, timing: Timing) -> Self {
        let (draining, drained) = mpsc::channel(1);
        Self {
            service: Arc::downgrade(service),
            live: HashMap::new(),
            marks: Marks::open(file),
            running: HashSet::new(),
            ended: HashMap::new(),
            sequence: 0,
            timing,
            draining,
            drained,
        }
    }

    pub fn sync(&mut self, service: &Service, engine: &mut Engine, state: &Value, now: i64) {
        let running = state["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|run| run["status"] == "running")
            .filter_map(|run| run["scheduleId"].as_str().map(str::to_owned))
            .collect();
        let ended: Vec<_> = self.running.difference(&running).cloned().collect();
        self.running = running;
        for id in &ended {
            self.ended.insert(id.clone(), now);
        }
        self.ended
            .retain(|_, at| now.saturating_sub(*at) < self.timing.quiet_ms);

        let mut wanted = HashSet::new();
        let mut dirty = false;
        for schedule in state["schedules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|schedule| {
                state["paused"] != true
                    && super::rules::truthy(schedule.get("enabled"))
                    && schedule["frequency"]["kind"] == "event"
                    && schedule["frequency"]["event"]["source"] != "webhook"
            })
        {
            let Some(id) = schedule["id"].as_str() else {
                continue;
            };
            wanted.insert(id);
            let event = &schedule["frequency"]["event"];
            if engine.moving.contains(id)
                && matches!(event["source"].as_str(), Some("files" | "git"))
            {
                continue;
            }
            let wake = schedule["wakeSession"].as_str();
            if let Some(live) = self.live.get(id) {
                if live.wake.as_deref() == wake && js::same_json(&live.event, event) {
                    continue;
                }
                unobserve(service, id, live);
                engine.retire_trigger(id);
                self.live.remove(id);
                dirty |= self.marks.entries().shift_remove(id).is_some();
            }
            self.sequence += 1;
            let token = Token {
                id: id.to_owned(),
                generation: self.sequence,
            };
            let key = serde_json::to_string(&(event, wake)).expect("event key");
            let mark = self.marks.get(id, &key).cloned();
            let context = Context {
                service: self.service.clone(),
                token: token.clone(),
            };
            let event = Arc::new(event.clone());
            let source = Source::start(
                Arc::clone(&event),
                mark,
                context,
                self.timing,
                self.draining.clone(),
            );
            if matches!(source, Source::Session(_)) {
                service.tell(
                    "schedules.routineSession",
                    json!({"token":token,"on":true,"wake":wake}),
                );
            }
            self.live.insert(
                token.id,
                Live {
                    generation: token.generation,
                    event,
                    wake: wake.map(str::to_owned),
                    key,
                    name: schedule["name"].as_str().unwrap_or_default().to_owned(),
                    source,
                    warnings: HashMap::new(),
                    ask: 0,
                    answer: None,
                },
            );
        }
        self.live.retain(|id, live| {
            if wanted.contains(id.as_str()) {
                return true;
            }
            unobserve(service, id, live);
            engine.retire_trigger(id);
            false
        });
        let entries = self.marks.entries();
        let before = entries.len();
        entries.retain(|id, _| wanted.contains(id.as_str()));
        if dirty || entries.len() != before {
            self.marks.changed();
        }
        for id in ended {
            if let Some(Live {
                source: Source::Poll(poll),
                ..
            }) = self.live.get(&id)
            {
                poll.run_ended();
            }
        }
    }

    fn stop_watches(&mut self, ids: &HashSet<String>) -> Vec<oneshot::Receiver<()>> {
        let mut stopped = Vec::new();
        for id in ids {
            if self
                .live
                .get(id)
                .is_some_and(|live| matches!(live.event["source"].as_str(), Some("files" | "git")))
                && let Some(Live {
                    source: Source::Poll(poll),
                    ..
                }) = self.live.remove(id)
            {
                stopped.push(poll.stop());
            }
        }
        stopped
    }

    /// The chat `from` moved to another session file, `to` (`move_wake_session`): a source waking it keeps running, with
    /// the occurrences it already fired (its mark) and the events the engine keeps for its next run. Only the path it
    /// wakes and the key its mark is saved under change, so `sync` sees nothing to restart.
    pub fn rewake(&mut self, from: &str, to: &str) {
        let mut changed = false;
        for (id, live) in &mut self.live {
            if live.wake.as_deref() != Some(from) {
                continue;
            }
            let key = serde_json::to_string(&(&*live.event, Some(to))).expect("event key");
            if let Some(entry) = self.marks.entries().get_mut(id)
                && entry["key"] == live.key.as_str()
            {
                entry["key"] = key.clone().into();
                changed = true;
            }
            live.wake = Some(to.to_owned());
            live.key = key;
        }
        if changed {
            self.marks.changed();
        }
    }

    /// Hands a GitHub run wait's deadline check (`Out::Verify`) to its live trigger; false when none watches it, and
    /// the deadline then runs unchecked.
    pub fn verify(&mut self, id: &str, ask: u64, by: i64) -> bool {
        match self.live.get(id) {
            Some(Live {
                source: Source::Poll(poll),
                ..
            }) => poll.verify(ask, by),
            _ => false,
        }
    }

    fn current(&self, token: &Token) -> bool {
        self.live
            .get(&token.id)
            .is_some_and(|live| live.generation == token.generation)
    }

    fn quiet(&self, id: &str, now: i64) -> bool {
        self.running.contains(id)
            || self
                .ended
                .get(id)
                .is_some_and(|at| now < at.saturating_add(self.timing.quiet_ms))
    }

    pub fn close(mut self, service: &Service) -> mpsc::Receiver<()> {
        for (id, live) in self.live.drain() {
            unobserve(service, &id, &live);
        }
        self.marks.close();
        self.drained
    }
}

/// Pause only the local routines using a bot folder. A failed rename, a rollback and
/// cancellation all restore the watches from the engine's final paths on drop.
pub(crate) struct BotChange {
    service: Arc<Service>,
    ids: HashSet<String>,
}

impl BotChange {
    pub(crate) fn checkpoint(&self) -> Result<(), String> {
        let engine = self.service.engine.relock();
        self.service.journal.checkpoint(engine.journal())
    }
}

impl Drop for BotChange {
    fn drop(&mut self) {
        let mut engine = self.service.engine.relock();
        engine.moving.retain(|id| !self.ids.contains(id));
        let state = engine.state();
        self.service.publish_state(&mut engine, state);
        self.service.settle(&mut engine);
    }
}

pub(crate) async fn pause_bot_sources(
    file: &std::path::Path,
    ids: HashSet<String>,
    deleting: bool,
) -> Result<Option<BotChange>, String> {
    if ids.is_empty() {
        return Ok(None);
    }
    let Some(service) = super::service_for_file(file) else {
        return Ok(None);
    };
    let stopped = {
        let mut engine = service.engine.relock();
        if ids
            .iter()
            .any(|id| engine.moving.contains(id) || (!deleting && engine.busy_for_move(id)))
        {
            return Err("A routine still uses the bot folder.".into());
        }
        engine.moving.extend(ids.iter().cloned());
        service
            .triggers
            .relock()
            .as_mut()
            .map(|triggers| triggers.stop_watches(&ids))
            .unwrap_or_default()
    };
    let change = BotChange { service, ids };
    // The callbacks and the outstanding directory scan also need the engine lock to finish.
    for closed in stopped {
        closed
            .await
            .map_err(|_| "Could not confirm the end of a bot folder watch.")?;
    }
    Ok(Some(change))
}

fn unobserve(service: &Service, id: &str, live: &Live) {
    if matches!(live.source, Source::Session(_)) {
        service.tell(
            "schedules.routineSession",
            json!({"token":{"id":id,"generation":live.generation},"on":false}),
        );
    }
}

pub struct Context {
    service: Weak<Service>,
    token: Token,
}

impl Context {
    pub fn current(&self) -> bool {
        self.service.upgrade().is_some_and(|s| {
            s.triggers
                .relock()
                .as_ref()
                .is_some_and(|t| t.current(&self.token))
        })
    }

    pub fn running(&self) -> bool {
        self.service.upgrade().is_some_and(|s| {
            s.triggers
                .relock()
                .as_ref()
                .is_some_and(|t| t.running.contains(&self.token.id))
        })
    }

    pub fn quiet(&self) -> bool {
        self.service.upgrade().is_none_or(|s| {
            let now = s.at(None);
            s.triggers
                .relock()
                .as_ref()
                .is_none_or(|t| !t.current(&self.token) || t.quiet(&self.token.id, now))
        })
    }

    fn enter<T>(
        &self,
        entry: impl FnOnce(&mut Triggers, &mut Engine, &Service, i64) -> T,
    ) -> Option<T> {
        let service = self.service.upgrade()?;
        service.with(|engine| {
            let mut triggers = service.triggers.relock();
            let triggers = triggers.as_mut().filter(|t| t.current(&self.token))?;
            let now = if service.manual {
                engine.now()
            } else {
                system_now()
            };
            Some(entry(triggers, engine, &service, now))
        })
    }

    pub fn publish(&self, mark: Value, lines: &[String]) -> bool {
        self.enter(|triggers, engine, _, now| {
            let id = &self.token.id;
            triggers.marks.set(id, &triggers.live[id].key, mark);
            for line in lines {
                engine.fire(id, line, now);
            }
        })
        .is_some()
    }

    /// An event its source names (`Engine::fire_once`): taken once across restarts and paths.
    pub fn fire_once(&self, delivery: &str, line: &str) -> bool {
        self.enter(|_, engine, _, now| {
            engine.fire_once(&self.token.id, delivery, line, now);
        })
        .is_some()
    }

    /// A GitHub run wait's answer to its deadline's check (`Engine::verified`), with the mark it reached.
    pub fn verified(&self, ask: u64, mark: Value, matched: Option<String>, note: &str) -> bool {
        self.enter(|triggers, engine, _, now| {
            let id = &self.token.id;
            triggers.marks.set(id, &triggers.live[id].key, mark);
            engine.verified(id, ask, matched, note, now);
        })
        .is_some()
    }

    /// Who asked this bot's connector without being in its `from` (`Engine::access_asked`).
    pub fn access_asked(&self, asks: &[crate::routines::connectors::AccessAsk]) {
        if asks.is_empty() {
            return;
        }
        self.enter(|_, engine, _, now| engine.asked_access(&self.token.id, asks, now));
    }

    pub fn file_changed(&self, line: &str) {
        self.enter(|triggers, engine, _, now| {
            if !triggers.quiet(&self.token.id, now) {
                engine.fire(&self.token.id, line, now);
            }
        });
    }

    pub fn git_changed(&self, line: &str, revision: u64) {
        self.enter(|triggers, engine, _, now| {
            let id = &self.token.id;
            if !triggers.running.contains(id) && matches!(&triggers.live[id].source, Source::Poll(p) if p.git_revision() == Some(revision)) { engine.fire(id, line, now); }
        });
    }

    pub fn failure(&self, key: &str, error: Option<&str>) {
        self.enter(|triggers, engine, service, now| {
            let live = triggers
                .live
                .get_mut(&self.token.id)
                .expect("current generation");
            let Some(error) = error else {
                live.warnings.remove(key);
                return;
            };
            if live.warnings.get(key).is_some_and(|old| old == error) {
                return;
            }
            live.warnings.insert(key.into(), error.into());
            let message = format!("{key}: {error}");
            service.tell(
                "schedules.routineLog",
                json!({"message":format!("{}: {message}", live.name)}),
            );
            engine.trigger_failed(&self.token.id, &message, now);
        });
    }

    /// An account's credential (`email`, `slack`, `linear`, `google`) is read from the core's vault
    /// (`routines::accounts`, #408); only the other lookups (`git`, `github`) are in main. The answer is a private
    /// request, never a credential-bearing event.
    pub async fn ask<T: DeserializeOwned>(
        &self,
        kind: &str,
        account: Option<&str>,
    ) -> Result<T, Fault> {
        if let Some(value) = crate::routines::accounts::routine_value(kind, account).await {
            return serde_json::from_value(
                value.map_err(|fault| Fault::new("routine_host", fault.message))?,
            )
            .map_err(|_| {
                Fault::new(
                    "routine_host",
                    "The routine host returned invalid launch parameters",
                )
            });
        }
        let answered = {
            let service = self.service.upgrade().ok_or_else(Fault::cancelled)?;
            let mut triggers = service.triggers.relock();
            let live = triggers
                .as_mut()
                .and_then(|t| t.live.get_mut(&self.token.id))
                .filter(|l| l.generation == self.token.generation)
                .ok_or_else(Fault::cancelled)?;
            let (answer, answered) = oneshot::channel();
            live.ask += 1;
            live.answer = Some(answer);
            service.tell(
                "schedules.routineAsk",
                json!({"token":self.token,"ask":live.ask,"kind":kind,"account":account}),
            );
            answered
        };
        let value = answered.await.map_err(|_| Fault::cancelled())??;
        serde_json::from_value(value).map_err(|_| {
            Fault::new(
                "routine_host",
                "The routine host returned invalid launch parameters",
            )
        })
    }
}

#[derive(Deserialize)]
struct Ready {
    file: PathBuf,
    #[serde(default)]
    timing: Timing,
}
#[derive(Deserialize)]
struct Answered {
    token: Token,
    ask: u64,
    value: Option<Value>,
    error: Option<String>,
}
#[derive(Deserialize)]
struct Notice {
    token: Token,
    activity: Activity,
    tab: Option<Tab>,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("schedules.routinesReady", |call: Call| {
        Box::pin(async move {
            let (service, now, ready): (_, _, Ready) = super::asked(&call)?;
            service.with(|engine| {
                let mut slot = service.triggers.relock();
                if slot.is_none() && !engine.closed() {
                    let mut triggers = Triggers::new(&service, ready.file, ready.timing);
                    let state = engine.state();
                    triggers.sync(&service, engine, &state, now);
                    *slot = Some(triggers);
                }
            });
            Reply::json(&())
        })
    });
    momo_base::handle!(registry, "schedules.routineAnswer", |call| async move {
        let (service, _, reply): (_, _, Answered) = super::asked(&call)?;
        let mut triggers = service.triggers.relock();
        if let Some(live) = triggers
            .as_mut()
            .and_then(|t| t.live.get_mut(&reply.token.id))
            && live.generation == reply.token.generation
            && live.ask == reply.ask
            && let Some(tx) = live.answer.take()
        {
            let _ = tx.send(match reply.error {
                Some(error) => Err(Fault::new("routine_host", error)),
                None => Ok(reply.value.unwrap_or(Value::Null)),
            });
        }
        Reply::json(&())
    });
    momo_base::handle!(registry, "schedules.routineActivity", |call| async move {
        let (service, now, notice): (_, _, Notice) = super::asked(&call)?;
        service.with(|engine| {
            let mut triggers = service.triggers.relock();
            if let Some(live) = triggers
                .as_mut()
                .and_then(|t| t.live.get_mut(&notice.token.id))
                && live.generation == notice.token.generation
                && let Source::Session(session) = &mut live.source
                && let Some(line) =
                    session.notice(notice.activity, notice.tab, live.wake.as_deref())
            {
                engine.fire(&notice.token.id, &line, now);
            }
        });
        Reply::json(&())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bot_change_drains_just_its_watch_and_resumes_the_final_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("schedules.json");
        let old = dir.path().join("Ada");
        let new = dir.path().join("Bea");
        std::fs::create_dir(&old).unwrap();
        let row = |id: &str, path: &std::path::Path| {
            json!({
                "id":id,"name":id,"prompt":"Look","cwd":path,"model":null,
                "autoApprove":false,"enabled":true,"createdAt":"2026-11-01T09:00:00.000Z",
                "frequency":{"kind":"event","event":{"source":"files","path":path}}
            })
        };
        let other = dir.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let name = super::super::open_for_test(
            &file,
            &json!({"schedules":[row("bot",&old),row("other",&other)]}),
        );
        let service = super::super::service_for_file(&file).unwrap();
        service.with(|engine| {
            let mut triggers =
                Triggers::new(&service, dir.path().join("marks.json"), Timing::default());
            let state = engine.state();
            triggers.sync(&service, engine, &state, 0);
            *service.triggers.relock() = Some(triggers);
        });
        let generation = |id: &str| {
            service
                .triggers
                .relock()
                .as_ref()
                .unwrap()
                .live
                .get(id)
                .map(|live| live.generation)
        };
        let before = generation("other").unwrap();
        let first = generation("bot").unwrap();
        let pause = || pause_bot_sources(&file, ["bot".to_owned()].into(), false);
        let change = pause().await.unwrap().unwrap();
        assert_eq!(generation("bot"), None);
        assert_eq!(generation("other"), Some(before));
        assert!(!service.engine.relock().fire("bot", "while moving", 1));
        // A rollback does not leave the original path unwatched.
        drop(change);
        assert!(generation("bot").unwrap() > first);
        let change = pause().await.unwrap().unwrap();
        std::fs::rename(&old, &new).unwrap();
        let mut draft = row("bot", &new);
        draft.as_object_mut().unwrap().remove("id");
        service.with(|engine| {
            engine
                .command(
                    &json!({"action":"save","id":"bot","draft":draft}),
                    None,
                    None,
                    2,
                )
                .unwrap();
        });
        change.checkpoint().unwrap();
        assert_eq!(generation("bot"), None);
        drop(change);
        assert_eq!(generation("other"), Some(before));
        assert_eq!(
            service.triggers.relock().as_ref().unwrap().live["bot"].event["path"],
            json!(new)
        );
        service.close(None).await;
        super::super::close_for_test(&name);
    }

    /// #781: a chat moved to a new session file (an account or runtime switch) takes its event routines along
    /// (`move_wake_session`). Only the path they wake changes: the running source, the occurrences it already fired
    /// (its mark) and the events waiting for the run after the running one stay, so a calendar entry never runs twice
    /// and a mail that arrived meanwhile is not lost.
    #[tokio::test(flavor = "current_thread")]
    async fn a_moved_chat_keeps_its_event_routines_marks_and_waiting_events() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("schedules.json");
        let (old, new) = ("/s/old.jsonl", "/s/new.jsonl");
        let row = |id: &str, event: Value| {
            json!({
                "id": id, "name": id, "prompt": "Look", "cwd": "/work", "model": null,
                "autoApprove": false, "enabled": true, "createdAt": "2026-11-01T09:00:00.000Z",
                "frequency": {"kind": "event", "event": event}, "wakeSession": old,
            })
        };
        let stored = json!({"schedules": [
            row("cal-1", json!({"source": "calendar", "url": "https://calendar.invalid/a.ics", "leadMinutes": 10})),
            row("mail-1", json!({"source": "email", "account": "Work", "from": "boss"})),
        ]});
        let name = super::super::open_for_test(&file, &stored);
        let service = super::super::service_for_file(&file).unwrap();
        let state = service.engine.relock().state();
        let event = |at: usize| state["schedules"][at]["frequency"]["event"].clone();
        let key = |event: &Value, wake: &str| serde_json::to_string(&(event, Some(wake))).unwrap();
        let marks = [
            ("cal-1", event(0), json!({"fired": ["20261218T090000Z@a"]})),
            (
                "mail-1",
                event(1),
                json!({"accountId": "acc", "validity": 1, "uid": 7}),
            ),
        ];
        let marks_file = dir.path().join("routine-marks.json");
        let saved: serde_json::Map<String, Value> = marks
            .iter()
            .map(|(id, event, mark)| {
                (
                    id.to_string(),
                    json!({"key": key(event, old), "mark": mark}),
                )
            })
            .collect();
        std::fs::write(
            &marks_file,
            json!({"version": 1, "marks": saved}).to_string(),
        )
        .unwrap();
        // The sources start as `schedules.routinesReady` starts them; none runs here, as the test never yields.
        service.with(|engine| {
            let mut triggers = Triggers::new(&service, marks_file.clone(), Timing::default());
            let state = engine.state();
            triggers.sync(&service, engine, &state, 0);
            *service.triggers.relock() = Some(triggers);
        });
        service.with(|engine| {
            for (id, ..) in &marks {
                assert!(engine.fire(id, "first", 0));
                assert!(engine.fire(id, "second", 0));
                assert_eq!(engine.pending_details(id), ["second"], "{id}");
            }
        });
        let generations: HashMap<String, u64> = service
            .triggers
            .relock()
            .as_ref()
            .unwrap()
            .live
            .iter()
            .map(|(id, live)| (id.clone(), live.generation))
            .collect();

        assert!(super::super::move_wake_session(&file, old, new).unwrap());

        let slot = service.triggers.relock();
        let triggers = slot.as_ref().unwrap();
        for (id, event, mark) in &marks {
            let live = &triggers.live[*id];
            assert_eq!(
                live.generation, generations[*id],
                "{id} keeps its running source"
            );
            assert_eq!(live.wake.as_deref(), Some(new), "{id}");
            assert_eq!(live.key, key(event, new), "{id}");
            assert_eq!(
                triggers.marks.get(id, &key(event, new)),
                Some(mark),
                "{id} keeps its mark"
            );
        }
        drop(slot);
        let engine = service.engine.relock();
        for (id, ..) in &marks {
            assert_eq!(
                engine.pending_details(id),
                ["second"],
                "{id} keeps its waiting event"
            );
        }
        assert_eq!(engine.state()["schedules"][0]["wakeSession"], new);
        drop(engine);
        super::super::close_for_test(&name);
    }
}
