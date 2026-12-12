//! GUI commands a page can submit to its pool lane without a round trip to the
//! mirror. Use the same bridge methods, queue operations and held-frame fences
//! as the numbered requests from main. Only admission can decline a command.

use serde_json::{Map, Value, json, value::RawValue};
use tokio::sync::oneshot;

use super::super::{GuiBridgeCommand, LocalResult, read_transcript};
use super::{Command, Lane, Msg, disconnected};
use crate::server::Fault;

pub(super) type LocalReply = oneshot::Sender<LocalResult>;
type Data = Result<Option<Value>, Fault>;

pub(in crate::sidecar) enum PageGui {
    Queue,
    Transcript,
    Bridge(GuiBridgeCommand),
}

impl PageGui {
    /// The method, parameters and spawn are never page-selectable. Extra fields
    /// (in particular item routing) need the original dispatcher.
    pub(in crate::sidecar) fn parse(kind: &str, fields: &Map<String, Value>) -> Option<Self> {
        let allowed = |arguments: &[&str]| {
            fields
                .keys()
                .all(|k| matches!(k.as_str(), "type" | "id") || arguments.contains(&k.as_str()))
        };
        let queue_args: &[&str] = match kind {
            "get_queue" | "dequeue" | "queue_take_held" => &[],
            "queue_hold" => &["lane", "text", "token"],
            "queue_remove" => &["queueId"],
            "queue_clear" => &["lane"],
            "queue_edit" => &["queueId", "text"],
            "queue_move" => &["queueId", "toLane", "toIndex"],
            // The core labels origins relative to the viewer after the read.
            "get_transcript_page" => {
                return allowed(&["cursor", "limit", "fromEnd", "ifVersion", "imageRefs"])
                    .then_some(Self::Transcript);
            }
            "get_transcript" => return allowed(&[]).then_some(Self::Transcript),
            _ => {
                let command = serde_json::from_value(Value::from(kind)).ok()?;
                let args: &[&str] = match command {
                    // The coordinator, cancellable title and maintenance controls
                    // retain their own dispatch paths.
                    GuiBridgeCommand::GetAutopilot
                    | GuiBridgeCommand::RegenerateSessionTitle
                    | GuiBridgeCommand::AbortMaintenance => return None,
                    GuiBridgeCommand::JudgePreviewCheck => &["image"],
                    GuiBridgeCommand::JudgeAvailable
                    | GuiBridgeCommand::GetAdvisorStats
                    | GuiBridgeCommand::GetCheckoutPeers
                    | GuiBridgeCommand::GetDirectories
                    | GuiBridgeCommand::GetForceTool
                    | GuiBridgeCommand::GetContextReport
                    | GuiBridgeCommand::PreviewShareSession
                    | GuiBridgeCommand::GetCopyTargets
                    | GuiBridgeCommand::GetLastLink
                    | GuiBridgeCommand::GetSettingsSchema
                    | GuiBridgeCommand::GetModelRoleMetadata
                    | GuiBridgeCommand::GetModelSetupFacts
                    | GuiBridgeCommand::GetSessionSpend
                    | GuiBridgeCommand::GetRecentModels
                    | GuiBridgeCommand::GetNextPrompt
                    | GuiBridgeCommand::WorktreeLifecycleSettings => &[],
                };
                return allowed(args).then_some(Self::Bridge(command));
            }
        };
        allowed(queue_args).then_some(Self::Queue)
    }
}

fn decode(raw: &RawValue) -> Result<Value, Fault> {
    serde_json::from_str(raw.get()).map_err(Fault::internal)
}

/// Match BridgeRelay and localResponse, including a bridge fault without
/// a code, and preserving the difference between no data and JSON null.
fn response(kind: Value, id: Option<Value>, data: Data) -> Value {
    let mut frame = json!({"type":"response","command":kind,"success":data.is_ok()});
    if let Some(id) = id {
        frame["id"] = id;
    }
    match data {
        Ok(Some(data)) => frame["data"] = data,
        Ok(None) => {}
        Err(error) => {
            frame["error"] = Value::from(error.message);
            match error.code.as_ref() {
                "bridge_error" | "queue_error" | "sidecar_disconnected" => {}
                "bridge_disconnected" => {
                    frame["error"] = json!("GUI bridge is not connected");
                    frame["code"] = json!("bridge_unavailable");
                }
                _ => frame["code"] = json!(error.code),
            }
        }
    }
    frame
}

pub(super) enum Barrier {
    Main(u64, oneshot::Sender<()>),
    Page(LocalReply, Value),
}

impl Lane {
    /// Runs on the lane immediately after local_command_spawn, before any
    /// replacement can take the place of this spawn.
    pub(super) fn gui_command(
        &mut self,
        spawn: u64,
        gui: PageGui,
        command: Value,
        mut reply: LocalReply,
    ) {
        let kind = command["type"].clone();
        let id = command.get("id").cloned();
        let bridge = self
            .running
            .as_ref()
            .expect("admitted spawn")
            .bridge
            .clone();
        let inbox = self.inbox.clone();
        // Queue mutations begin on the lane, in the order received.
        let queue = matches!(gui, PageGui::Queue).then(|| {
            let (reply, answer) = oneshot::channel();
            self.command(Command::Queue {
                spawn_id: spawn,
                bridge_connected: bridge.connected(),
                command: serde_json::value::to_raw_value(&command).expect("JSON command"),
                reply,
            });
            answer
        });
        tokio::spawn(async move {
            let read = async {
                match gui {
                    PageGui::Queue => {
                        let raw = queue
                            .expect("queue request")
                            .await
                            .map_err(|_| disconnected())??;
                        decode(&raw).map(Some)
                    }
                    PageGui::Bridge(method) => {
                        let image = command
                            .get("image")
                            .map(|v| serde_json::value::to_raw_value(v).expect("JSON image"));
                        let request = method.request(image);
                        let result = bridge.request(request.method, request.params, None).await;
                        match request.judge {
                            Some(judge) => Ok(Some(judge.answer(result.ok().flatten().as_deref()))),
                            None => result?.as_deref().map(decode).transpose(),
                        }
                    }
                    PageGui::Transcript => {
                        let answer = read_transcript(&bridge, &command, None).await?;
                        Ok(Some(
                            serde_json::to_value(answer).map_err(Fault::internal)?["data"].take(),
                        ))
                    }
                }
            };
            tokio::select! {
                _ = reply.closed() => {}
                data = read => {
                    // Earlier pushes from this bridge are in the lane's inbox.
                    let _ = inbox.send(Msg::GuiAnswer(reply, response(kind, id, data)));
                }
            }
        });
    }

    pub(super) fn barrier(&mut self, barrier: Barrier) {
        if self.held.is_some() {
            self.barriers.push(barrier);
        } else {
            self.answer_barrier(barrier);
        }
    }

    pub(super) fn flush_barriers(&mut self) {
        for barrier in std::mem::take(&mut self.barriers) {
            self.answer_barrier(barrier);
        }
    }

    fn answer_barrier(&self, barrier: Barrier) {
        match barrier {
            Barrier::Main(seq, reply) => {
                self.answer_event(seq, None);
                let _ = reply.send(());
            }
            Barrier::Page(reply, response) => self.answer_page(reply, Ok(Some(response))),
        }
    }

    pub(super) fn answer_page(&self, reply: LocalReply, result: LocalResult) {
        if crate::hooks::routed(&self.tab) {
            let id = self.tab.clone();
            // The hub has the frames before this answer. Close their batch first.
            crate::hub::post(move || {
                crate::hooks::flush_lane(&id);
                let _ = reply.send(result);
            });
        } else {
            let _ = reply.send(result);
        }
    }
}
