//! GUI commands a page can submit to its pool lane without a round trip to the
//! mirror. Use the same bridge methods, queue operations and held-frame fences
//! as the numbered requests from main. Only admission can decline a command.

use serde_json::{Map, Value, json, value::RawValue};
use tokio::sync::oneshot;

use super::super::{GuiBridgeCommand, LocalResult, read_transcript};
use super::{Command, Decoded, Instant, Lane, Msg, Waiter, disconnected};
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
                    // Cancellable title and maintenance controls
                    // retain their own dispatch paths.
                    GuiBridgeCommand::RegenerateSessionTitle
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

/// A page command that came while the session's identity was unknown.
pub(super) struct UnnamedPage {
    gui: PageGui,
    command: Value,
    pub(super) reply: LocalReply,
}

pub(super) enum Barrier {
    Main(u64, oneshot::Sender<()>),
    Page(LocalReply, Value),
}

impl Lane {
    /// A title change or a session change leaves the identity unknown until the next `get_state`. A page command never
    /// touches a session nobody named (its transcript, its held queue): it waits here while the lane asks omp. Nobody
    /// else would: the page that reads a transcript sends its own `get_state` beside it, or none at all (#996).
    pub(super) fn gui_when_named(
        &mut self,
        spawn: u64,
        gui: PageGui,
        command: Value,
        reply: LocalReply,
    ) {
        if self.session.is_some() {
            return self.gui_command(spawn, gui, command, reply);
        }
        let running = self.running.as_mut().expect("admitted spawn");
        if running.proc.stdin.is_closed() {
            // This omp is ending and will name nothing.
            let _ = reply.send(Ok(None));
            return;
        }
        running.unnamed.push(UnnamedPage {
            gui,
            command,
            reply,
        });
        if !self.asking_identity() {
            self.ask_identity();
        }
    }

    /// Whether the lane's own `get_state` (`ask_identity`) is still on its way.
    fn asking_identity(&self) -> bool {
        self.running.as_ref().is_some_and(|running| {
            running.pending.iter().any(|pending| {
                pending.command.ty == "get_state"
                    && matches!(pending.waiter, Waiter::Ignore)
                    && pending.deadline.is_none_or(|at| Instant::now() < at)
            })
        })
    }

    /// `on_response`, then the page commands that waited for the identity it may have brought.
    pub(super) fn take_response(&mut self, frame: &Decoded) -> bool {
        let claimed = self.on_response(frame);
        let named = self.session.is_some();
        if self.running.as_ref().is_none_or(|r| r.unnamed.is_empty())
            || (!named && self.asking_identity())
        {
            return claimed;
        }
        let spawn = self.local_command_spawn();
        let waiting = self
            .running
            .as_mut()
            .map(|running| std::mem::take(&mut running.unnamed))
            .unwrap_or_default();
        for page in waiting {
            match spawn {
                _ if page.reply.is_closed() => {}
                Some(spawn) if named => self.gui_command(spawn, page.gui, page.command, page.reply),
                // omp could not name its session: refused before anything was sent, as a lane that is not ready does.
                _ => {
                    let _ = page.reply.send(Ok(None));
                }
            }
        }
        claimed
    }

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
