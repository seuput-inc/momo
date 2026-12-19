//! One live roster per tracked omp, and one publication for every caller on this computer. Main
//! delivers the ordered inputs of a burst and wakes the builder at its requested time. The last
//! acknowledged checkpoint also goes to main so the next core continues at the same version.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};

use super::{Kind, Out, Outcome, params};
use crate::server::Fault;

pub(super) const KIND: Kind = Kind {
    name: "sessionSummaries",
    open,
    call,
    close: |id| STATES.with_borrow_mut(|states| drop(states.remove(&id))),
};

thread_local! {
    static STATES: RefCell<HashMap<u64, Builder>> = RefCell::default();
}

/// Keep the roster and the version of its deltas together.
pub(super) fn current(fallback: Option<Value>) -> Value {
    let held = STATES.with_borrow(|states| {
        states
            .iter()
            .max_by_key(|(id, _)| **id)
            .and_then(|(_, builder)| builder.state.copy.as_ref().map(|copy| json!(copy)))
    });
    if let Some(held) = held {
        return held;
    }
    // A desktop opened without the mirror still uses the same ranking, path
    // order and duplicate suppression as the live roster builder.
    let Some(Value::Array(rows)) = fallback else {
        return Value::Null;
    };
    let sessions = Checkpoint::default().sessions(desktop_sources(rows));
    let digest = crate::sha256_hex(json!(sessions).to_string().as_bytes());
    json!({"version":format!("{}.1",&digest[..16]),"sessions":sessions})
}

fn desktop_sources(rows: Vec<Value>) -> Vec<Source> {
    rows.into_iter()
        .filter_map(|row| {
            let Value::Object(facts) = row else {
                return None;
            };
            Some(Source {
                source: None,
                facts: Some(facts),
            })
        })
        .collect()
}

/// Desktop facts already belong to the core. Move them into the builder without
/// an IPC serialization round trip on the hub's one thread.
pub(super) fn publish_desktop(id: u64, facts: Value) -> Result<(), Fault> {
    let Value::Array(rows) = facts else {
        return Err(Fault::internal("Expected session summary facts"));
    };
    STATES.with_borrow_mut(|states| {
        let builder = states
            .get_mut(&id)
            .ok_or_else(|| Fault::new("no_instance", "No session summaries"))?;
        builder.publish(
            Publish {
                events: Vec::new(),
                sources: desktop_sources(rows),
            },
            true,
        );
        Ok(())
    })
}

struct Builder {
    out: Out,
    epoch: String,
    debounce: u64,
    armed: bool,
    state: Checkpoint,
}

#[derive(Default, Deserialize, Serialize)]
struct Checkpoint {
    consumed: u64,
    sequence: u64,
    copy: Option<Copy>,
    rosters: HashMap<u64, Roster>,
}

#[derive(Deserialize, Serialize)]
struct Copy {
    version: String,
    sessions: Vec<Value>,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Roster {
    ticket: Option<u64>,
    agents: Vec<Agent>,
    named: HashSet<String>,
    cut: HashSet<String>,
}

#[derive(Deserialize, Serialize)]
struct Agent {
    row: Map<String, Value>,
    assignment: Option<Labels>,
    description: Option<Labels>,
}

#[derive(Default, Deserialize, Serialize)]
struct Labels {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    headline: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentInput {
    id: String,
    status: String,
    fields: Map<String, Value>,
    assignment: Option<Labels>,
    wrapped: Option<Labels>,
    description: Option<Labels>,
    live: Option<bool>,
    last_update: Option<i64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Lifecycle,
    Progress,
    Registry,
}

impl Roster {
    /// The owner records only SummaryAgent fields. A progress frame also carries
    /// the conversation, tool arguments and output, all private to its tab.
    pub(crate) fn frame(&mut self, frame: &Value, at: i64) -> bool {
        use crate::agentctl::service::wrap::{
            assignment_headline, assignment_title, strip_title_prefix,
        };

        let row = &frame["payload"];
        let (origin, source) = match frame["type"].as_str() {
            Some("subagent_lifecycle") => (Origin::Lifecycle, row),
            Some("subagent_progress") => (Origin::Progress, &row["progress"]),
            _ => return false,
        };
        let (Some(id), Some(status)) = (source["id"].as_str(), source["status"].as_str()) else {
            return false;
        };
        if id.is_empty() || status.is_empty() {
            return false;
        }
        // Every published row must satisfy the peer's summary contract.
        // A terminal event can retire an existing row with just its id.
        if !matches!(status, "aborted" | "completed" | "cancelled")
            && (!row["agent"].is_string() || !row["index"].is_u64())
        {
            return false;
        }
        let mut fields = Map::new();
        for key in [
            "agent",
            "agentSource",
            "parentToolCallId",
            "parentSubagentId",
            "sessionFile",
            "kind",
        ] {
            if row[key].is_string() {
                fields.insert(key.into(), row[key].clone());
            }
        }
        if row["index"].is_u64() {
            fields.insert("index".into(), row["index"].clone());
        }
        if origin == Origin::Progress {
            for key in ["tokens", "toolCount", "cost"] {
                if source[key].is_number() {
                    fields.insert(key.into(), source[key].clone());
                }
            }
            for (key, value) in [
                ("model", source["resolvedModel"].as_str()),
                ("role", source["modelRole"].as_str()),
                (
                    "step",
                    source["lastIntent"]
                        .as_str()
                        .or_else(|| source["currentTool"].as_str()),
                ),
            ] {
                if let Some(value) = value {
                    fields.insert(key.into(), json!(value));
                }
            }
        }
        let labels = |text: &str| Labels {
            title: assignment_title(text),
            headline: assignment_headline(text),
        };
        // A revived assignment uses stock's subagent-user-prompt.md wrapper.
        // A plain task is a follow-up and must never replace the original title.
        let wrapped = row["task"]
            .as_str()
            .and_then(|task| {
                task.trim_start()
                    .strip_prefix("Complete assignment thoroughly:")
            })
            .and_then(|body| body.trim_start_matches([' ', '\t']).strip_prefix('\n'))
            .filter(|body| !body.trim().is_empty())
            .map(labels);
        let description = source["description"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|text| Labels {
                title: Some(strip_title_prefix(text).into()),
                headline: None,
            });
        self.update(
            AgentInput {
                id: id.into(),
                status: status.into(),
                fields,
                assignment: row["assignment"].as_str().map(labels),
                wrapped,
                description,
                live: None,
                last_update: None,
            },
            at,
            origin,
        );
        true
    }

    fn update(&mut self, input: AgentInput, at: i64, origin: Origin) {
        let AgentInput {
            id,
            status,
            mut fields,
            assignment,
            wrapped,
            description,
            live,
            last_update,
        } = input;
        let prior = self.agents.iter().position(|agent| agent.row["id"] == id);
        if matches!(status.as_str(), "aborted" | "completed" | "cancelled") {
            if let Some(prior) = prior {
                self.agents.remove(prior);
            }
            return;
        }
        let status = match (origin, status.as_str(), live) {
            (Origin::Lifecycle, "started", _) => "running",
            (Origin::Registry, "running", Some(false)) => "stale",
            (_, status, _) => status,
        };
        let started = prior
            .map(|index| self.agents[index].row["startedAt"].clone())
            .unwrap_or_else(|| json!(last_update.filter(|n| *n != 0).unwrap_or(at)));
        let existing = prior
            .map(|index| &mut self.agents[index])
            .filter(|_| origin != Origin::Registry);
        let mut assignment = assignment;
        let mut description = description;
        if let Some(existing) = existing {
            assignment = assignment.or_else(|| existing.assignment.take());
            description = description.or_else(|| existing.description.take());
            if origin == Origin::Lifecycle {
                // A lifecycle frame overwrites the source even when it no longer names one.
                let mut merged = std::mem::take(&mut existing.row);
                merged.remove("agentSource");
                merged.extend(fields);
                fields = merged;
            } else {
                for key in [
                    "parentToolCallId",
                    "parentSubagentId",
                    "sessionFile",
                    "model",
                    "role",
                ] {
                    if !fields.contains_key(key)
                        && let Some(value) = existing.row.get(key)
                    {
                        fields.insert(key.to_owned(), value.clone());
                    }
                }
            }
        }
        let assignment = assignment.or(wrapped);
        fields.insert("id".into(), json!(id));
        fields.insert("status".into(), json!(status));
        fields.insert("startedAt".into(), started);
        let title = assignment
            .as_ref()
            .and_then(|a| a.title.as_ref())
            .or_else(|| description.as_ref()?.title.as_ref())
            .or_else(|| assignment.as_ref()?.headline.as_ref());
        match title {
            Some(title) => {
                fields.insert("title".into(), json!(title));
            }
            None => {
                fields.remove("title");
            }
        }
        let agent = Agent {
            row: fields,
            assignment,
            description,
        };
        if let Some(index) = prior {
            self.agents[index] = agent;
        } else {
            self.agents.push(agent);
        }
    }

    fn settle(&mut self, job: Job) {
        let ids = [job.agent_id, job.job_id];
        if let Some(named) = ids.iter().flatten().find(|id| self.named.remove(*id))
            && job.empty_failure
        {
            self.cut.insert(named.clone());
            return;
        }
        if job.task {
            for id in ids.iter().flatten() {
                self.cut.remove(id);
            }
        }
    }

    pub(crate) fn rows(&self) -> Vec<&Map<String, Value>> {
        self.agents
            .iter()
            .filter(|agent| {
                agent.row["status"] != "failed"
                    || !agent.row["id"]
                        .as_str()
                        .is_some_and(|id| self.cut.contains(id))
            })
            .map(|agent| &agent.row)
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Job {
    agent_id: Option<String>,
    job_id: Option<String>,
    task: bool,
    empty_failure: bool,
}

#[derive(Deserialize)]
struct Named {
    id: String,
}

#[derive(Deserialize)]
struct Input {
    serial: u64,
    source: u64,
    #[serde(flatten)]
    event: Event,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum Event {
    Lifecycle {
        at: i64,
        #[serde(flatten)]
        row: AgentInput,
    },
    Progress {
        at: i64,
        #[serde(flatten)]
        row: AgentInput,
    },
    Snapshot {
        at: i64,
        ticket: u64,
        rows: Vec<AgentInput>,
    },
    Status {
        ticket: u64,
        status: String,
    },
    Evidence {
        #[serde(default)]
        named: Vec<Named>,
        #[serde(default)]
        jobs: Vec<Job>,
    },
    Forget,
}

#[derive(Deserialize)]
struct Source {
    source: Option<u64>,
    facts: Option<Map<String, Value>>,
}

#[derive(Deserialize)]
struct Publish {
    events: Vec<Input>,
    sources: Vec<Source>,
}

impl Checkpoint {
    fn feed(
        &mut self,
        Input {
            source,
            event,
            serial,
        }: Input,
    ) {
        if serial <= self.consumed {
            return;
        }
        self.consumed = serial;
        if matches!(event, Event::Forget) {
            self.rosters.remove(&source);
            return;
        }
        let roster = self.rosters.entry(source).or_default();
        match event {
            Event::Lifecycle { at, row } => roster.update(row, at, Origin::Lifecycle),
            Event::Progress { at, row } => roster.update(row, at, Origin::Progress),
            Event::Snapshot { at, ticket, rows } => {
                if roster
                    .ticket
                    .take_if(|pending| *pending == ticket)
                    .is_some()
                {
                    for row in rows {
                        roster.update(row, at, Origin::Registry);
                    }
                }
            }
            Event::Status { ticket, status } => match status.as_str() {
                "starting" | "restarting" | "exited" => *roster = Roster::default(),
                "ready" => roster.ticket = Some(ticket),
                _ => {}
            },
            Event::Evidence { named, jobs } => {
                roster.named.extend(named.into_iter().map(|row| row.id));
                for job in jobs {
                    roster.settle(job);
                }
            }
            Event::Forget => unreachable!(),
        }
    }

    fn sessions(&self, sources: Vec<Source>) -> Vec<Value> {
        let mut best = HashMap::new();
        for Source { source, facts } in sources {
            let Some(mut facts) = facts else { continue };
            let Some(path) = facts.get("sessionPath").and_then(Value::as_str) else {
                continue;
            };
            let rank = if facts.contains_key("ask") {
                3
            } else if facts["status"] == "running" {
                2
            } else {
                1
            };
            if best.get(path).is_some_and(|(prior, _)| *prior >= rank) {
                continue;
            }
            let path = path.to_owned();
            // A mirror sends a source id. A desktop lane supplies the roster
            // in its own facts, so the ranking also chooses the right agents.
            if let Some(id) = source {
                let agents = self.rosters.get(&id).map(Roster::rows).unwrap_or_default();
                facts.insert("agents".into(), json!(agents));
            } else {
                facts.entry("agents").or_insert_with(|| json!([]));
            }
            best.insert(path, (rank, Value::Object(facts)));
        }
        let mut best: Vec<_> = best.into_iter().collect();
        best.sort_unstable_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
        best.into_iter().map(|(_, (_, row))| row).collect()
    }
}

impl Builder {
    fn publish(&mut self, input: Publish, desktop: bool) {
        self.armed = false;
        let changed_rosters = !input.events.is_empty();
        for event in input.events {
            self.state.feed(event);
        }
        let sessions = self.state.sessions(input.sources);
        let before = self.state.copy.as_ref();
        let changes = before
            .map(|copy| super::session_rows::diff(&copy.sessions, &sessions, "sessionPath", false))
            .filter(|change| !change.is_empty());
        let mut delta = None;
        if before.is_none() || changes.is_some() {
            self.state.sequence += 1;
            let version = format!("{}.{}", self.epoch, self.state.sequence);
            if let (Some(before), Some(changes)) = (before, changes) {
                let set: Vec<_> = changes.set.iter().map(|&i| &sessions[i]).collect();
                delta = Some(
                    json!({ "base": before.version, "version": version, "set": set, "remove": changes.remove }),
                );
            }
            self.state.copy = Some(Copy { version, sessions });
        } else if !changed_rosters {
            return;
        }
        // Only the mirror saves checkpoints. The desktop consumes the full copy
        // once, then receives only the changed rows from the same builder.
        let mut notice = json!({"k": "published"});
        if !desktop || delta.is_none() {
            notice["checkpoint"] = json!(self.state);
        }
        notice["delta"] = delta.unwrap_or_default();
        self.out.push(&notice);
    }
}

fn open(id: u64, args: &RawValue, out: Out) -> Result<(), Fault> {
    #[derive(Deserialize)]
    struct Open {
        epoch: String,
        debounce: u64,
        checkpoint: Option<Checkpoint>,
    }
    let Open {
        epoch,
        debounce,
        checkpoint,
    } = params(args)?;
    STATES.with_borrow_mut(|states| {
        states.insert(
            id,
            Builder {
                epoch,
                debounce,
                out,
                armed: false,
                state: checkpoint.unwrap_or_default(),
            },
        )
    });
    Ok(())
}

fn call(id: u64, method: &str, args: &RawValue) -> Outcome {
    STATES.with_borrow_mut(|states| {
        let Some(builder) = states.get_mut(&id) else {
            return Outcome::fault("no_instance", "No session summaries");
        };
        match method {
            "changed" => {
                if !builder.armed {
                    builder.armed = true;
                    builder
                        .out
                        .push(&json!({"k": "arm", "ms": builder.debounce}));
                }
                Outcome::done()
            }
            "publish" => Outcome::Now(params(args).map(|input| {
                builder.publish(input, false);
                Value::Null
            })),
            _ => Outcome::fault("no_method", method),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_roster_changes_only_the_owning_session() {
        let owner = crate::hub::Local {
            ask: |_, _, _| unreachable!(),
            push: |_, _| {},
        };
        crate::hub::open_local(&KIND, 8, &json!({"epoch":"test","debounce":300}), owner).unwrap();
        let rows = |agents: Value| {
            json!([
                {"sessionPath":"a","status":"running","tabId":"live","agents":agents},
                {"sessionPath":"a","status":"ready","tabId":"sleep"},
                {"sessionPath":"b","status":"running","tabId":"other"}
            ])
        };
        let agents =
            json!([{"id":"worker","status":"running","index":0,"agent":"task","startedAt":1}]);
        publish_desktop(8, rows(agents.clone())).unwrap();
        let copy = current(None);
        assert_eq!(copy["sessions"][0]["agents"], agents);
        assert_eq!(copy["sessions"][1]["agents"], json!([]));
        publish_desktop(8, rows(json!([]))).unwrap();
        assert_eq!(current(None)["version"], "test.2");
        assert_eq!(current(None)["sessions"][0]["agents"], json!([]));
        (KIND.close)(8);
    }

    #[test]
    fn desktop_publishes_one_initial_copy_then_only_deltas() {
        thread_local! {
            static PUSHES: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
        }
        let owner = crate::hub::Local {
            ask: |_, _, _| unreachable!(),
            push: |_, data| PUSHES.with_borrow_mut(|pushes| pushes.push(data)),
        };
        crate::hub::open_local(&KIND, 8, &json!({"epoch":"test","debounce":300}), owner).unwrap();
        let rows = |status: &str| json!([{"sessionPath":"a","status":"ready"},{"sessionPath":"b","status":status}]);
        publish_desktop(8, rows("ready")).unwrap();
        publish_desktop(8, rows("ready")).unwrap();
        publish_desktop(8, rows("running")).unwrap();
        let copy = current(None);
        PUSHES.with_borrow(|pushes| {
            assert_eq!(pushes.len(), 2);
            assert_eq!(pushes[0]["checkpoint"]["copy"]["version"], "test.1");
            assert!(pushes[1].get("checkpoint").is_none());
            assert_eq!(pushes[1]["delta"]["base"], "test.1");
            assert_eq!(pushes[1]["delta"]["version"], copy["version"]);
            assert_eq!(pushes[1]["delta"]["set"], json!([copy["sessions"][1]]));
        });
        (KIND.close)(8);
    }

    #[test]
    fn unmirrored_desktop_uses_the_same_path_ranking_as_the_roster() {
        let facts = json!([
            {"sessionPath":"b","status":"running","tabId":"t2"},
            {"sessionPath":"a","status":"ready","tabId":"t1"},
            {"sessionPath":"b","ask":"input","tabId":"t3"}
        ]);
        let snapshot = current(Some(facts.clone()));
        assert_eq!(snapshot, current(Some(facts)));
        let rows = snapshot["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["tabId"], "t1");
        assert_eq!(rows[1]["tabId"], "t3");
        assert_eq!(rows[1]["agents"], json!([]));
    }

    fn feed(state: &mut Checkpoint, serial: u64, mut event: Value) {
        event["source"] = json!(1);
        event["serial"] = json!(serial);
        state.feed(serde_json::from_value(event).unwrap());
    }

    fn agent(op: &str, status: &str, at: i64) -> Value {
        json!({
            "op": op, "id": "worker", "status": status, "at": at,
            "fields": {"index": 0, "agent": "task"}
        })
    }

    #[test]
    fn a_checkpoint_keeps_the_assignment_and_ignores_replayed_inputs() {
        let mut state = Checkpoint::default();
        let mut first = agent("progress", "running", 10);
        first["assignment"] = json!({"title": "original"});
        first["fields"]["model"] = json!("model");
        feed(&mut state, 1, first);
        let mut state = serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap();
        let mut update = agent("progress", "running", 20);
        update["wrapped"] = json!({"title": "later"});
        update["fields"]["tokens"] = json!(8);
        feed(&mut state, 2, update);
        feed(&mut state, 1, agent("lifecycle", "completed", 15));
        let listed = state.rosters[&1].rows();
        assert_eq!(listed[0]["startedAt"], 10);
        assert_eq!(listed[0]["title"], "original");
        assert_eq!(listed[0]["model"], "model");
        assert_eq!(listed[0]["tokens"], 8);
        feed(&mut state, 3, agent("lifecycle", "failed", 30));
        assert_eq!(state.rosters[&1].rows()[0]["tokens"], 8);
    }

    #[test]
    fn only_the_named_delivery_is_cut_and_the_next_run_can_fail() {
        let mut state = Checkpoint::default();
        feed(&mut state, 1, agent("lifecycle", "failed", 10));
        feed(
            &mut state,
            2,
            json!({"op":"evidence", "named":[{"id":"worker"}]}),
        );
        let delivered = json!({
            "op":"evidence", "jobs":[{"jobId":"run", "agentId":"worker", "task":true, "emptyFailure":true}]
        });
        feed(&mut state, 3, delivered.clone());
        assert!(state.rosters[&1].rows().is_empty());
        feed(&mut state, 4, delivered);
        assert_eq!(state.rosters[&1].rows()[0]["status"], "failed");
    }
}
