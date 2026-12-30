//! A room exists before any of its chats. The authenticated group command routes
//! the shared attachment driver to that room or to one member's pending question.
//! Only the receiving device resolves the receipt into paths.
use super::super::room_files::member_file_lines;
use super::super::room_runs::uncertain_room_ask;
use super::owner_folders::AddCounts;
use super::*;
use crate::agentctl::journal::rooms::MemberFiles;
use momo_remote::remote::attachments::{self as wire, Folders, Refusal, Store};
use std::path::PathBuf;

fn scope(target: &Value) -> String {
    version((
        "room-folders",
        &target["kind"],
        &target["room"],
        &target["bot"],
        &target["id"],
        &target["author"],
        &target["request"],
        &target["part"],
    ))
}

#[derive(Clone)]
struct RoomSink {
    control: AgentControl,
    device: String,
    target: Value,
    question: Option<RoomAsk>,
    caller: Option<crate::agentctl::service::host::SessionPin>,
}

impl RoomSink {
    fn current(&self) -> bool {
        let Some(room) = self.target["room"].as_str() else {
            return false;
        };
        if self.control.room_writable(room).is_err() || self.control.host.port().is_closed() {
            return false;
        }
        if let Some(ask) = &self.question {
            let record = self
                .control
                .rooms()
                .find(room)
                .filter(|r| r.id == room)
                .cloned();
            return record.is_some_and(|r| {
                self.control.room_turn(ask).is_some_and(|turn| turn.open())
                    && self.control.room_members_of(&r).iter().any(|m| {
                        m.id == self.target["bot"]
                            && m.device.as_ref() == Some(&self.device)
                            && self
                                .control
                                .member_files_for(
                                    &r,
                                    self.target["seq"].as_u64().unwrap_or_default(),
                                    m,
                                )
                                .is_ok_and(|files| files.is_some())
                    })
            });
        }
        let Some(bot) = self.target["bot"].as_str() else {
            return false;
        };
        let Some(pin) = &self.caller else {
            return false;
        };
        let state = self.control.host.state();
        let Some(tab) = state.tabs.iter().find(|t| pin.held_by(t)) else {
            return false;
        };
        let mut across = self.control.across();
        if let Some(mail) = self.target["mailId"].as_str()
            && (across.asked_by(bot, room) != Some(&self.device)
                || !across.turn(bot, room, mail).is_some_and(|turn| {
                    turn.sent
                        && !turn.stopped
                        && turn.room_chat
                        && Some(&turn.chat) == tab.session_path.as_ref()
                }))
        {
            return false;
        }
        across
            .copies
            .rooms_of(bot)
            .any(|(device, _, r)| device == self.device && r["id"] == room)
    }

    async fn send(&self, cwd: PathBuf, paths: Vec<String>) -> R<(wire::Delivered, Option<String>)> {
        if !self.current() {
            return fail("The group attachment destination changed.");
        }
        let folders = Folders::pack(cwd, paths).await.map_err(|e| {
            Fail::Tool(if self.caller.is_some() {
                e.local_reason()
            } else {
                e.error.reason()
            })
        })?;
        let notice = wire::left_out(&folders.excluded);
        Ok((self.send_packed(folders.packed).await?, notice))
    }

    async fn send_packed(&self, mut packed: wire::Packed) -> R<wire::Delivered> {
        let destination = scope(&self.target);
        let done = wire::deliver(
            &mut packed,
            self,
            &destination,
            &version((&self.device, &destination)),
            wire::Timing::default(),
            |_| {},
        )
        .await
        .map_err(|e| Fail::Tool(e.reason()))?;
        if !self.current() {
            return fail("The group attachment destination changed.");
        }
        Ok(done)
    }
}

impl wire::Sink for RoomSink {
    async fn ask(&self, step: wire::Request) -> Result<wire::Answer, Refusal> {
        if !matches!(step.command, wire::Command::Cancel) && !self.current() {
            return Err(Refusal::Cancelled);
        }
        let mut request = self.target.clone();
        request["action"] = json!("roomAttachmentStep");
        request["step"] = json!(step);
        #[cfg(not(test))]
        let answer = momo_remote::remote::devices::host_call::attachment_step(
            &self.device,
            "host.bots.command",
            json!({"request":request}),
        )
        .await?;
        // The paired group fixture connects isolated services without live links.
        #[cfg(test)]
        let answer = self
            .control
            .host
            .bots_on(&self.device, &request)
            .await
            .map_err(|_| Refusal::Disconnected)?;
        serde_json::from_value(answer).map_err(|_| Refusal::UpdateRequired)
    }
}

// The first folderKeep callback returns only the common summary. Rebuild
// counts with that same formatter. Never relay arbitrary text as a notice.
fn kept_counts(answer: &Value) -> Option<wire::Omissions> {
    if let Some(counts) = answer.get("omitted") {
        return serde_json::from_value(counts.clone()).ok();
    }
    let mut counts = wire::Omissions::default();
    if answer["leftOut"].is_null() {
        return Some(counts);
    }
    let summary = answer["leftOut"].as_str()?;
    for part in summary.split(", ") {
        let n = part.split_once(' ')?.0.parse().ok()?;
        if (wire::Omissions {
            secrets: n,
            ..Default::default()
        })
        .summary()
            == part
        {
            counts.secrets = n;
        } else if (wire::Omissions {
            links: n,
            ..Default::default()
        })
        .summary()
            == part
        {
            counts.links = n;
        } else {
            counts.regenerable = n;
        }
    }
    (counts.summary() == summary).then_some(counts)
}

struct MemberPostInput<'a> {
    id: &'a str,
    request: String,
    paths: Vec<String>,
}

impl AgentControl {
    async fn keep_tab_folders(
        &self,
        room: &RoomRecord,
        caller: &ControlTab,
        bot: &Member,
        device: &str,
        input: MemberPostInput<'_>,
    ) -> R<MemberFiles> {
        let MemberPostInput { id, request, paths } = input;
        let gate = self.room_post_gate(&room.id, id);
        let _guard = gate.lock().await;
        let target = json!({"kind":"post","room":room.id,"bot":bot.id,"id":id,"request":request,"said":"unasked"});
        let current = || {
            let live = self.host.state();
            if !(1..=FILES_MAX).contains(&paths.len())
                || caller.session_path.is_none()
                || live.outside_callers.contains_key(&caller.tab_id)
                || !live
                    .tabs
                    .iter()
                    .any(|t| caller.pin().held_by(t) && t.cwd == caller.cwd)
                || !self
                    .across()
                    .copies
                    .bot_in_folder(device, &caller.cwd)
                    .is_some_and(|b| {
                        b["id"] == bot.id
                            && b["paused"] != true
                            && b["sessions"].as_array().is_some_and(|sessions| {
                                sessions.iter().any(|s| {
                                    s == caller.session_path.as_deref().unwrap_or_default()
                                })
                            })
                    })
            {
                return fail("The paired posting chat changed.");
            }
            self.room_attachment_check(&target, device, "the posting computer")
        };
        let check = current()?;
        if check["posted"] == true {
            return self
                .rooms()
                .find(&room.id)
                .and_then(|r| r.messages.iter().find(|p| p.id == id)?.member_files.clone())
                .ok_or_else(|| Fail::other("The group no longer has that post."));
        }
        let destination = scope(&target);
        let args = json!({"callerTabId":caller.tab_id,"callerExpected":caller.pin(),
            "paths":paths,"destination":destination});
        let answer: Value = self.host.ask("folderKeep", args).await?;
        let failed = || Fail::other("The group did not confirm the paired folders.");
        let sender = answer["sender"].as_str().ok_or_else(failed)?;
        let bound: Value = serde_json::from_str(sender).map_err(|_| failed())?;
        let place = json!(["group", destination]).to_string();
        if answer["ok"] != true
            || answer["copied"] != true
            || bound[0] != device
            || answer["destination"] != place
            || !answer["folders"].as_array().is_some_and(|rows| {
                rows.len() == paths.len() && rows.iter().all(|f| f["file"] == false)
            })
        {
            return Err(failed());
        }
        let receipt = answer["id"].as_str().ok_or_else(failed)?;
        let (_, received) = self.received_at(sender, &place, receipt).await?;
        if received.len() != paths.len() || current()?["roster"] != check["roster"] {
            return Err(failed());
        }
        let omitted = kept_counts(&answer).ok_or_else(failed)?;
        Ok(MemberFiles {
            paths: received,
            request,
            sender: Some(device.into()),
            receipt: Some(receipt.into()),
            kept_sender: Some(sender.into()),
            owner: None,
            omitted,
            targets: Default::default(),
        })
    }

    pub(super) fn group_store(&self) -> R<Store> {
        let root = self.room_files()?;
        Ok(Store::new(root.parent().ok_or_else(|| {
            Fail::other("No group attachment store.")
        })?))
    }

    pub(in crate::agentctl::service::work) async fn room_attachment_step(
        &self,
        mut request: Value,
        device: &str,
        name: &str,
    ) -> R<Value> {
        let step: wire::Request = serde_json::from_value(request["step"].take())
            .map_err(|_| Fail::other("Invalid group attachment step."))?;
        if request["kind"] == "owner" {
            let plan = self.owner_folder_plan(&request, Some((device, name)))?;
            if request["plan"] != plan["plan"] {
                return fail("The group attachment destination changed.");
            }
            let mut answer = self
                .group_store()?
                .answer(device, plan["plan"].as_str().unwrap_or_default(), step)
                .await;
            if answer.directory.is_some() {
                answer.directory = Some("received".into());
            }
            return Ok(json!(answer));
        }
        let check = self.room_attachment_check(&request, device, name)?;
        if request["kind"] == "post"
            && (check["roster"] != request["roster"] || check["posted"] == true)
        {
            return fail("The group changed or the post was already received.");
        }
        let mut answer = self
            .group_store()?
            .answer(device, &scope(&request), step)
            .await;
        // The sender needs only confirmation, never the receiving computer's path.
        if answer.directory.is_some() {
            answer.directory = Some("received".into());
        }
        Ok(json!(answer))
    }

    async fn received_folders(
        &self,
        device: &str,
        target: &Value,
        receipt: &str,
    ) -> R<(PathBuf, Vec<String>)> {
        self.received_at(device, &scope(target), receipt).await
    }

    pub(super) async fn received_at(
        &self,
        device: &str,
        destination: &str,
        receipt: &str,
    ) -> R<(PathBuf, Vec<String>)> {
        let received = self
            .group_store()?
            .delivered(device, destination, receipt)
            .await
            .map_err(|_| Fail::other("The group attachment receipt is not available."))?;
        let root = received.directory;
        let missing = || Fail::other("The received folders are unavailable.");
        let mut entries = tokio::fs::read_dir(&root).await.map_err(|_| missing())?;
        let mut paths = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(|_| missing())? {
            let name = entry.file_name().into_string().map_err(|_| missing())?;
            let path = wire::is_folder(root.clone(), name)
                .await
                .map_err(|_| missing())?;
            paths.push(path.into_os_string().into_string().map_err(|_| missing())?);
            if paths.len() > FILES_MAX {
                return Err(missing());
            }
        }
        if paths.is_empty() {
            return Err(missing());
        }
        paths.sort();
        Ok((root, paths))
    }

    pub(in crate::agentctl::service::work) async fn received_post_root(
        &self,
        room: &str,
        post: &RoomMessage,
        files: &MemberFiles,
    ) -> R<PathBuf> {
        let (Some(sender), Some(receipt)) = (&files.sender, &files.receipt) else {
            return fail("Missing received group folders.");
        };
        let target = json!({"kind":"post","room":room,"bot":post.author,"id":post.id,"request":files.request});
        let (root, paths) = match &files.kept_sender {
            Some(kept) => {
                self.received_at(kept, &json!(["group", scope(&target)]).to_string(), receipt)
                    .await?
            }
            None => self.received_folders(sender, &target, receipt).await?,
        };
        if paths != files.paths {
            return fail("The received group folders changed.");
        }
        Ok(root)
    }

    async fn checked_post_paths(
        &self,
        caller: &ControlTab,
        bot: &Member,
        args: &RoomArgs,
    ) -> R<Vec<String>> {
        let list = args.attachments.as_deref().unwrap_or_default();
        if !(1..=FILES_MAX).contains(&list.len())
            || caller.device.is_some()
            || self
                .host
                .state()
                .outside_callers
                .contains_key(&caller.tab_id)
        {
            return fail("Attach folders from the bot's own computer.");
        }
        let sender = self.bot_named(&bot.id)?;
        if sender.id != bot.id
            || sender.paused
            || sender.moving.is_some()
            || sender.folder != caller.cwd
        {
            return fail("The group attachment sender changed.");
        }
        let mut paths = Vec::new();
        for item in list {
            let Some(path) = item.path.as_ref().filter(|_| item.image.is_none()) else {
                return fail("A group folder attachment needs one path.");
            };
            let checked: Value = self
                .host
                .ask(
                    "folderCheck",
                    json!({"callerTabId":caller.tab_id,"callerExpected":caller.pin(),"path":path}),
                )
                .await?;
            if checked["ok"] != true {
                return fail("The caller cannot attach this folder.");
            }
            let path = wire::is_folder(PathBuf::from(&sender.folder), path.clone())
                .await
                .map_err(|e| Fail::Tool(e.reason()))?
                .into_os_string()
                .into_string()
                .map_err(|_| Fail::other("Invalid folder path."))?;
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        if !self
            .host
            .state()
            .tabs
            .iter()
            .any(|t| caller.pin().held_by(t) && t.cwd == caller.cwd)
        {
            return fail("The posting chat changed.");
        }
        Ok(paths)
    }

    pub(super) async fn local_folder_post(
        &self,
        room: &RoomRecord,
        caller: &ControlTab,
        bot: &Member,
        said: Said,
        args: &RoomArgs,
    ) -> R<(Said, MemberPost)> {
        let said = match said {
            Said::Unasked => Said::Unasked,
            Said::During => {
                let seq = self
                    .room_current(room, &bot.id)
                    .and_then(|(ask, _)| asked_by(room, &bot.id, &ask.mail_id()))
                    .or_else(|| room.asked.get(&bot.id).copied())
                    .ok_or_else(|| Fail::other("There is no matching group question."))?;
                Said::Answer(seq)
            }
            _ => return fail("Post attachments from this group's own chat or the bot's Home."),
        };
        let paths = if caller.device.is_some() {
            args.attachments
                .as_deref()
                .unwrap_or_default()
                .iter()
                .map(|item| {
                    item.path
                        .clone()
                        .filter(|p| !p.trim().is_empty() && item.image.is_none())
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| Fail::other("A group folder attachment needs one path."))?
        } else {
            self.checked_post_paths(caller, bot, args).await?
        };
        let (id, request) = post_key(
            &room.id,
            caller,
            bot,
            args,
            &paths,
            match said {
                Said::Answer(seq) => Some(seq.to_string()),
                _ => None,
            },
        )?;
        let files = if let Some(device) = caller.device.as_deref() {
            self.keep_tab_folders(
                room,
                caller,
                bot,
                device,
                MemberPostInput {
                    id: &id,
                    request,
                    paths,
                },
            )
            .await?
        } else {
            MemberFiles {
                paths,
                request,
                sender: None,
                receipt: None,
                kept_sender: None,
                owner: None,
                omitted: Default::default(),
                targets: Default::default(),
            }
        };
        let current = self.rooms().find(&room.id).cloned();
        if !current.is_some_and(|r| {
            r.id == room.id
                && r.members == room.members
                && r.reply_mode == room.reply_mode
                && (said == Said::Unasked || self.room_chat(&r, &bot.id) == caller.session_path)
        }) {
            return fail("The group or its chat changed.");
        }
        Ok((
            said,
            MemberPost {
                id: Some(id),
                files: Some(files),
                ..Default::default()
            },
        ))
    }

    // Local room delivery runs independently (including a queued report to
    // the leader). The originating tool can show the selection's exclusions
    // without waiting for a member or putting the names in the room journal.
    pub(super) async fn local_folder_notice(
        &self,
        room: &str,
        id: &str,
        bot: &Member,
        caller: &ControlTab,
    ) -> Option<String> {
        let files = self
            .rooms()
            .find(room)?
            .messages
            .iter()
            .find(|m| m.id == id && m.author == bot.id)?
            .member_files
            .clone()?;
        if !files.targets.values().any(Option::is_some)
            || files.sender.is_some()
            || self.bot_named(&bot.id).ok()?.folder != caller.cwd
        {
            return None;
        }
        self.check_member_folders(&bot.id, &files).await.ok()?;
        let mut excluded = Vec::new();
        for path in files.paths {
            let path = Path::new(&path);
            let selection = wire::Selection::scan(
                path.parent()?.into(),
                vec![path.file_name()?.to_str()?.into()],
                Default::default(),
                "room-preview".into(),
                id.into(),
            )
            .await
            .ok()?;
            excluded.extend(selection.excluded().iter().map(|item| wire::Excluded {
                source: item.source.clone(),
                reason: item.reason,
            }));
        }
        wire::left_out(&excluded)
    }

    pub(super) async fn post_folders_away(
        &self,
        bot: &Member,
        caller: &ControlTab,
        group: &AwayGroup,
        args: &RoomArgs,
    ) -> R<String> {
        let text = post_text(args.text.as_deref())?;
        if !group.confirms_posts {
            return fail(Refusal::UpdateRequired.reason());
        }
        let Some(chat) = caller.session_path.as_deref() else {
            return fail("The posting chat is missing.");
        };
        let mail = {
            let across = self.across();
            if across.asked_by(&bot.id, &group.room) == Some(&group.device) {
                across.answered(&bot.id, &group.room, chat)
            } else {
                None
            }
        };
        if mail.is_none() && self.speaks_for_a_group(&bot.id, caller) {
            return fail("Attachments cannot go to a different group.");
        }
        let paths = self.checked_post_paths(caller, bot, args).await?;
        let (id, key) = post_key(&group.room, caller, bot, args, &paths, mail.clone())?;
        let gate = self.room_post_gate(&group.room, &id);
        let _active = gate.lock().await;
        let mut target = json!({"action":"roomAttachmentCheck","kind":"post","room":group.room,"bot":bot.id,"id":id,"request":key});
        if let Some(mail) = &mail {
            target["mailId"] = json!(mail);
        } else {
            target["said"] = json!("unasked");
        }
        let check = self.room_command_on(&group.device, target.clone()).await?;
        confirm(&target, &check)?;
        let mut notice = None;
        if check["posted"] != true {
            target["roster"] = check["roster"].clone();
            let sink = RoomSink {
                control: self.clone(),
                device: group.device.clone(),
                target: target.clone(),
                question: None,
                caller: Some(caller.pin()),
            };
            let (done, left_out) = sink.send(PathBuf::from(&caller.cwd), paths).await?;
            notice = left_out;
            target["omitted"] = json!(done.omitted);
            let receipt = done.id;
            if !self
                .host
                .state()
                .tabs
                .iter()
                .any(|t| caller.pin().held_by(t))
            {
                return fail("The posting chat changed.");
            }
            if let Some(mail) = &mail
                && !self
                    .across()
                    .turn(&bot.id, &group.room, mail)
                    .is_some_and(|t| t.chat == chat && !t.stopped && t.sent && t.room_chat)
            {
                return fail("That question has stopped.");
            }
            target["action"] = json!("roomAttachmentPost");
            target["receipt"] = json!(receipt);
            target["text"] = json!(text);
            let answer = self.room_command_on(&group.device, target.clone()).await;
            let posted = match answer {
                Ok(reply) => reply,
                Err(error) if uncertain_room_ask(&error) => {
                    return fail(
                        "The group did not confirm the post. Check the same request id before posting again.",
                    );
                }
                Err(error) => return Err(error),
            };
            confirm(&target, &posted)?;
            if posted["posted"] != true {
                return fail("The group did not confirm the post.");
            }
        }
        if let Some(mail) = mail {
            let mut across = self.across();
            if across.asked_by(&bot.id, &group.room) == Some(&group.device)
                && let Some(turn) = across.turn(&bot.id, &group.room, &mail)
            {
                turn.posted = true;
                across.save_asked();
            }
        }
        let mut answer = format!("Posted in {} on {}.", group.name, group.device_name);
        if let Some(left_out) = notice {
            answer.push('\n');
            answer.push_str(&left_out);
        }
        Ok(answer)
    }

    pub(in crate::agentctl::service::work) async fn receive_folder_post(
        &self,
        request: &Value,
        device: &str,
        name: &str,
    ) -> R<Value> {
        if request["kind"] != "post" || request.get("author").is_some() {
            return fail("Invalid group attachment post.");
        }
        let text = post_text(request["text"].as_str())?;
        let mut check = self.room_attachment_check(request, device, name)?;
        if check["posted"] == true {
            return Ok(check);
        }
        let (Some(id), Some(room), Some(receipt)) = (
            request["id"].as_str(),
            request["room"].as_str(),
            request["receipt"].as_str(),
        ) else {
            return fail("Missing group attachment receipt.");
        };
        let (_, paths) = self.received_folders(device, request, receipt).await?;
        check = self.room_attachment_check(request, device, name)?;
        if check["roster"] != request["roster"] {
            return fail("The group changed while receiving attachments.");
        }
        let Some(record) = self.rooms().find(room).filter(|r| r.id == room).cloned() else {
            return fail("That group is gone.");
        };
        let Some(bot) = self
            .room_members_of(&record)
            .into_iter()
            .find(|m| m.id == request["bot"] && m.device.as_deref() == Some(device))
        else {
            return fail("That member left.");
        };
        let said = match request["mailId"].as_str() {
            Some(mail) => Said::Answer(
                asked_by(&record, &bot.id, mail)
                    .ok_or_else(|| Fail::other("That question is gone."))?,
            ),
            None => Said::Unasked,
        };
        let files = MemberFiles {
            sender: Some(device.into()),
            paths,
            receipt: Some(receipt.into()),
            kept_sender: None,
            owner: None,
            omitted: serde_json::from_value(request["omitted"].clone())
                .map_err(|_| Fail::other("Missing attachment counts."))?,
            request: request["request"].as_str().unwrap_or_default().into(),
            targets: Default::default(),
        };
        self.member_post(
            room,
            &bot,
            text,
            said,
            MemberPost {
                id: Some(id.into()),
                files: Some(files),
                ..Default::default()
            },
        )?;
        check["posted"] = json!(true);
        Ok(check)
    }

    pub(in crate::agentctl::service::work) async fn question_folders(
        &self,
        room: &RoomRecord,
        seq: u64,
        ask: &RoomAsk,
        bot: &Member,
        device: &str,
    ) -> R<Option<Value>> {
        let Some(files) = self.member_files_for(room, seq, bot)? else {
            return Ok(None);
        };
        let post = room
            .messages
            .iter()
            .find(|m| m.seq == seq)
            .ok_or_else(|| Fail::other("That question is gone."))?;
        let target = json!({"action":"roomAttachmentCheck","kind":"ask","id":ask.mail_id(),"seq":seq,"room":room.id,"bot":bot.id,"author":post.author});
        let check = self.room_command_on(device, target.clone()).await?;
        confirm(&target, &check)?;
        let sources = if files.owner.is_some() {
            self.owner_folder_sources(files).await?
        } else if files.sender.is_some() {
            vec![(
                self.received_post_root(&room.id, post, files).await?,
                files.paths.clone(),
            )]
        } else {
            self.check_member_folders(&post.author, files).await?;
            vec![(
                PathBuf::from(self.bot_named(&post.author)?.folder),
                files.paths.clone(),
            )]
        };
        if sources.is_empty() {
            return fail("There is no confirmed folder copy for this computer.");
        }
        // Check every received archive before the first member receives bytes.
        // The very same open archives go to deliver, with no second path lookup.
        let mut verified = Vec::new();
        let mut omitted = wire::Omissions::default();
        if let Some(owner) = &files.owner {
            let sender = files
                .sender
                .as_deref()
                .unwrap_or(momo_remote::web::uploads::LOCAL_DEVICE);
            let store = self.group_store()?;
            for ((root, paths), id) in sources.iter().zip(&owner.proofs) {
                let failed = || Fail::other("The confirmed folders cannot be forwarded intact.");
                let folders = Folders::pack(root.clone(), paths.clone())
                    .await
                    .map_err(|_| failed())?;
                let wire::Reply::Complete {
                    sha256,
                    omitted: counts,
                } = store
                    .receive(
                        sender,
                        &owner.plan,
                        wire::Request {
                            id: id.clone(),
                            command: wire::Command::Finish,
                        },
                    )
                    .await
                    .map_err(|_| failed())?
                else {
                    return Err(failed());
                };
                if !folders.excluded.is_empty() || folders.packed.offer.sha256 != sha256 {
                    return Err(failed());
                }
                omitted.add_counts(counts);
                verified.push(folders.packed);
            }
            if omitted != files.omitted {
                return fail("The group attachment counts changed.");
            }
        } else {
            omitted = files.omitted;
        }
        let mut verified = verified.into_iter();
        let mut receipts = Vec::new();
        for (part, (root, paths)) in sources.into_iter().enumerate() {
            let mut route = target.clone();
            route["part"] = json!(part);
            let sink = RoomSink {
                control: self.clone(),
                device: device.into(),
                target: route,
                question: Some(ask.clone()),
                caller: None,
            };
            let done = if files.owner.is_some() {
                sink.send_packed(
                    verified
                        .next()
                        .ok_or_else(|| Fail::other("Missing verified group folder."))?,
                )
                .await?
            } else {
                sink.send(root, paths).await?.0
            };
            receipts.push(done.id);
            omitted.add_counts(done.omitted);
        }
        Ok(Some(
            json!({"author":post.author,"receipts":receipts,"omitted":omitted}),
        ))
    }

    pub(in crate::agentctl::service::work) async fn question_folder_lines(
        &self,
        request: &Value,
        device: &str,
        name: &str,
    ) -> R<String> {
        let Some(marker) = request.get("groupFolders") else {
            return Ok(String::new());
        };
        if request.get("chat").is_none() || request["files"] != json!([null]) {
            return fail("Group attachments need a dedicated group chat.");
        }
        let target = json!({"kind":"ask","id":request["mailId"],"room":request["room"],"bot":request["id"],"author":marker["author"]});
        self.room_attachment_check(&target, device, name)?;
        let receipts = marker["receipts"]
            .as_array()
            .filter(|list| (1..=FILES_MAX).contains(&list.len()))
            .ok_or_else(|| Fail::other("Missing folder receipt."))?;
        let omitted = serde_json::from_value(marker["omitted"].clone())
            .map_err(|_| Fail::other("Missing attachment counts."))?;
        let mut paths = Vec::new();
        for (part, id) in receipts.iter().enumerate() {
            let receipt = id
                .as_str()
                .ok_or_else(|| Fail::other("Invalid folder receipt."))?;
            let mut route = target.clone();
            route["part"] = json!(part);
            let (_, received) = self.received_folders(device, &route, receipt).await?;
            paths.extend(received);
            if paths.len() > FILES_MAX {
                return fail("Too many folders.");
            }
        }
        self.room_attachment_check(&target, device, name)?;
        Ok(member_file_lines(&paths, omitted))
    }
}

fn confirm(target: &Value, answer: &Value) -> R<()> {
    if answer["ready"] != true
        || ["kind", "room", "bot", "id"]
            .iter()
            .any(|field| answer[*field] != target[*field])
    {
        return fail(
            "Update Momo on both computers. The group attachment destination was not confirmed.",
        );
    }
    Ok(())
}

fn post_key(
    room: &str,
    caller: &ControlTab,
    bot: &Member,
    args: &RoomArgs,
    paths: &[String],
    question: Option<String>,
) -> R<(String, String)> {
    let key = version((&args.text, paths, question));
    let request = args.request_id.as_deref().unwrap_or(&key);
    if request.trim().is_empty() || request.len() > 512 {
        return fail("Invalid group attachment request id.");
    }
    let id = version((room, &bot.id, &caller.session_path, request));
    Ok((format!("folder-{id}"), key))
}
