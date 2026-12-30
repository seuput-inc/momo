//! A room's host chooses the recipients. Keep its plan and native references
//! private, even after the composer releases its picker to keep the draft chip.
use super::*;
use crate::agentctl::service::AgentControl;
use crate::remote::attachments::{Answer, Request, Sink, Timing, deliver};
use crate::web::uploads::LOCAL_DEVICE;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Room {
    room_id: String,
    device: Option<String>,
    message_id: String,
    text: String,
}

impl Room {
    fn request(&self, action: &str) -> Value {
        let mut request =
            json!({"action":action,"id":self.room_id,"messageId":self.message_id,"text":self.text});
        if let Some(device) = &self.device {
            request["device"] = json!(device);
        }
        request
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Plan {
    room: Room,
    token: String,
    pub(super) remote: bool,
}

impl Plan {
    pub(super) async fn pin(ctx: &IpcContext, room: &Room) -> Result<Self> {
        if room.room_id.is_empty()
            || room.message_id.is_empty()
            || room.text != room.text.trim()
            || room.device.as_ref().is_some_and(String::is_empty)
        {
            return Err(Refusal::InvalidManifest);
        }
        let answer = super::super::bot_connectors::forward(
            ctx.clone(),
            vec![room.request("roomFolderPlan")],
        )
        .await
        .map_err(|error| Refusal::from_peer_code(&error.code))?
        .ok_or(Refusal::UpdateRequired)?;
        Self::from_reply(room, &answer)
    }

    fn from_reply(room: &Room, answer: &Value) -> Result<Self> {
        let remote = answer["remote"].as_bool().ok_or(Refusal::UpdateRequired)?;
        let token = answer["plan"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or(Refusal::UpdateRequired)?;
        if answer["room"] != room.room_id || (room.device.is_some() && !remote) {
            return Err(Refusal::AccessDenied);
        }
        Ok(Self {
            room: room.clone(),
            token: token.into(),
            remote,
        })
    }

    pub(super) async fn check(&self, ctx: &IpcContext) -> Result<()> {
        if *self != Self::pin(ctx, &self.room).await? {
            return Err(Refusal::AccessDenied);
        }
        Ok(())
    }

    pub(super) fn previous(&self, owner: &Owner, ids: &[String]) -> Result<Totals> {
        if ids.len() >= 20 {
            return Err(Refusal::InvalidManifest);
        }
        let grants = GRANTS.relock();
        let mut totals = Totals::default();
        for id in ids {
            let grant = lookup(&grants, owner, id, &self.room)?;
            if grant.plan != *self {
                return Err(Refusal::AccessDenied);
            }
            totals = totals.with_folder(grant.totals);
        }
        Ok(totals)
    }

    pub(super) async fn send(
        self,
        ctx: &IpcContext,
        source: Source,
        packed: Option<Packed>,
        progress: impl Fn(Progress) + Send + Sync,
    ) -> Result<Box<Grant>> {
        if self.remote != packed.is_some() {
            return Err(Refusal::AccessDenied);
        }
        let grant = if let Some(packed) = packed {
            self.check(ctx).await?;
            let profile = ctx.user_data.as_deref().ok_or(Refusal::AccessDenied)?;
            self.copy(profile, packed, progress).await?
        } else {
            self.local(source)
        };
        grant.plan.check(ctx).await?;
        Ok(Box::new(grant))
    }

    fn local(self, source: Source) -> Grant {
        let id = AgentControl::room_folder_selection(&self.token, source.path, source.identity);
        Grant {
            plan: self,
            reference: json!({"selectionId":id}),
            totals: Totals::default(),
            omitted: Omissions::default(),
            at: Instant::now(),
            posted: None,
        }
    }

    async fn copy(
        self,
        profile: &Path,
        mut packed: Packed,
        progress: impl Fn(Progress) + Send + Sync,
    ) -> Result<Grant> {
        let totals = packed.offer.totals;
        let sink = RoomSink {
            plan: self.clone(),
            profile: profile.to_owned(),
        };
        // The remote plan already binds the authenticated sender device. The
        // host derives the receipt owner from that link, never from the page.
        let done = deliver(
            &mut packed,
            &sink,
            LOCAL_DEVICE,
            &self.token,
            Timing::default(),
            progress,
        )
        .await?;
        Ok(Grant {
            plan: self,
            reference: json!({"transferId":done.id,"omitted":done.omitted}),
            totals,
            omitted: done.omitted,
            at: Instant::now(),
            posted: None,
        })
    }
}

#[derive(Clone)]
struct RoomSink {
    plan: Plan,
    profile: PathBuf,
}

impl Sink for RoomSink {
    async fn ask(&self, step: Request) -> Result<Answer> {
        let Some(device) = &self.plan.room.device else {
            return Ok(Store::new(&self.profile)
                .answer(LOCAL_DEVICE, &self.plan.token, step)
                .await);
        };
        let mut request = self.plan.room.request("roomAttachmentStep");
        request.as_object_mut().unwrap().remove("device");
        request["kind"] = json!("owner");
        request["plan"] = json!(self.plan.token);
        request["step"] = json!(step);
        let answer = crate::remote::devices::host_call::attachment_step(
            device,
            "host.bots.command",
            json!({"request":request}),
        )
        .await?;
        serde_json::from_value(answer).map_err(|_| Refusal::Integrity)
    }
}

pub(super) struct Grant {
    plan: Plan,
    reference: Value,
    totals: Totals,
    omitted: Omissions,
    at: Instant,
    posted: Option<String>,
}

type Grants = HashMap<String, (Owner, Box<Grant>)>;
static GRANTS: LazyLock<Mutex<Grants>> = LazyLock::new(Default::default);
// Match the native room selection lifetime. A retry reuses its original grant.
const LIFETIME: Duration = Duration::from_secs(600);

pub(super) fn finish(owner: Owner, id: String, grant: Box<Grant>) -> Value {
    let answer = json!({"phase":"complete","kind":if grant.plan.remote {"remote"} else {"local"},"selectionId":id,"omitted":grant.omitted});
    let expiry = grant.at + LIFETIME;
    GRANTS.relock().insert(id.clone(), (owner, grant));
    tokio::spawn(async move {
        tokio::time::sleep_until(expiry).await;
        GRANTS.relock().remove(&id);
    });
    answer
}

pub(super) fn release(owner: &Owner, id: &str) -> bool {
    let mut grants = GRANTS.relock();
    grants.get(id).is_some_and(|(o, _)| o == owner) && grants.remove(id).is_some()
}

pub(super) fn close(win: i64) {
    GRANTS.relock().retain(|_, (owner, _)| owner.win != win);
}

fn lookup<'a>(grants: &'a Grants, owner: &Owner, id: &str, room: &Room) -> Result<&'a Grant> {
    grants
        .get(id)
        .filter(|(o, grant)| {
            o == owner && grant.plan.room == *room && grant.at.elapsed() < LIFETIME
        })
        .map(|(_, grant)| grant.as_ref())
        .ok_or(Refusal::AccessDenied)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Chip {
    selection_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Post {
    action: String,
    id: String,
    device: Option<String>,
    message_id: String,
    text: String,
    attachments: Option<Vec<Value>>,
    folders: Vec<Chip>,
}

pub(super) fn resolve(owner: &Owner, request: Value) -> Result<Value> {
    let fingerprint = crate::sha256_hex(request.to_string().as_bytes());
    let post: Post = serde_json::from_value(request).map_err(|_| Refusal::InvalidManifest)?;
    if post.action != "roomPost"
        || post.folders.is_empty()
        || post.folders.len() + post.attachments.as_ref().map_or(0, Vec::len) > 20
    {
        return Err(Refusal::InvalidManifest);
    }
    let room = Room {
        room_id: post.id,
        device: post.device,
        message_id: post.message_id,
        text: post.text,
    };
    let mut request = room.request("roomPost");
    if let Some(attachments) = post.attachments {
        if attachments.iter().any(|file| !file["path"].is_string()) {
            return Err(Refusal::InvalidManifest);
        }
        request["attachments"] = Value::Array(attachments);
    }
    let mut grants = GRANTS.relock();
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    let mut totals = Totals::default();
    for chip in post.folders {
        let grant = lookup(&grants, owner, &chip.selection_id, &room)?;
        if grant
            .posted
            .as_ref()
            .is_some_and(|first| first != &fingerprint)
            || !seen.insert(chip.selection_id)
            || (!folders.is_empty() && request["folderPlan"] != grant.plan.token)
        {
            return Err(Refusal::AccessDenied);
        }
        totals = totals.with_folder(grant.totals);
        request["folderPlan"] = json!(grant.plan.token);
        folders.push(grant.reference.clone());
    }
    if totals.entries > 0 {
        totals.check()?;
    }
    // Bind retries to the same file chips and uploads as the first post.
    // All checks run before committing any of the grants.
    for id in seen {
        if let Some((_, grant)) = grants.get_mut(&id) {
            grant.posted = Some(fingerprint.clone());
        }
    }
    request["folders"] = Value::Array(folders);
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn plan(remote: bool) -> Plan {
        Plan {
            room: Room {
                room_id: "team".into(),
                device: None,
                message_id: "draft".into(),
                text: "@Bo".into(),
            },
            token: "a".repeat(64),
            remote,
        }
    }

    fn post(plan: &Plan, id: &str) -> Value {
        let mut request = plan.room.request("roomPost");
        request["folders"] = json!([{"selectionId":id}]);
        request["attachments"] = json!([{"path":"upload"}]);
        request
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_same_window_and_draft_may_retry_a_completed_selection() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let owner = Owner {
            win: 9054,
            profile: path.clone(),
        };
        let plan = plan(false);
        let grant = plan.clone().local(Source {
            identity: identify(path.clone()).await.unwrap(),
            path,
            name: "fixture".into(),
        });
        let id = uuid();
        let reply = finish(owner.clone(), id.clone(), Box::new(grant));
        assert_eq!(reply["selectionId"], id);
        assert!(reply.get("path").is_none());
        let args = post(&plan, &id);
        let internal = resolve(&owner, args.clone()).unwrap();
        assert_eq!(internal["folderPlan"], plan.token);
        assert_ne!(internal["folders"][0]["selectionId"], id);
        assert_eq!(internal["attachments"], args["attachments"]);
        let mut changed_upload = args.clone();
        changed_upload["attachments"][0]["path"] = json!("other");
        assert!(resolve(&owner, changed_upload).is_err());
        assert_eq!(internal, resolve(&owner, args.clone()).unwrap());
        assert!(resolve(&owner, internal).is_err());
        let other = Owner {
            win: 9055,
            ..owner.clone()
        };
        assert!(resolve(&other, args.clone()).is_err());
        assert!(!release(&other, &id));
        for key in ["id", "device", "messageId", "text", "folderPlan"] {
            let mut changed = args.clone();
            changed[key] = json!("changed");
            assert!(resolve(&owner, changed).is_err());
        }
        let mut doubled = args.clone();
        doubled["folders"] = json!([{"selectionId":id},{"selectionId":id}]);
        assert!(resolve(&owner, doubled).is_err());
        tokio::time::advance(LIFETIME).await;
        assert!(resolve(&owner, args).is_err());
        close(owner.win);
    }

    #[tokio::test]
    async fn a_local_room_with_remote_members_gets_only_a_completed_store_receipt() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().canonicalize().unwrap();
        fs::create_dir(profile.join("docs")).unwrap();
        fs::write(profile.join("docs/file"), b"ok").unwrap();
        fs::write(profile.join("docs/.env"), b"excluded").unwrap();
        let owner = Owner {
            win: 9056,
            profile: profile.clone(),
        };
        let plan = plan(true);
        let id = uuid();
        let selection = Selection::scan(
            profile.clone(),
            vec!["docs".into()],
            HashSet::new(),
            id.clone(),
            plan.token.clone(),
        )
        .await
        .unwrap();
        let grant = plan
            .clone()
            .copy(&profile, selection.pack().await.unwrap(), |_| {})
            .await
            .unwrap();
        let reply = finish(owner.clone(), id.clone(), Box::new(grant));
        assert_eq!(reply["kind"], "remote");
        assert_eq!(reply["omitted"]["secrets"], 1);
        assert!(reply.get("path").is_none());
        let args = post(&plan, &id);
        let internal = resolve(&owner, args.clone()).unwrap();
        let receipt = &internal["folders"][0];
        let transfer = receipt["transferId"].as_str().unwrap();
        assert!(receipt.get("path").is_none());
        assert!(!internal.to_string().contains(".env"));
        assert!(
            Store::new(&profile)
                .delivered(LOCAL_DEVICE, &plan.token, transfer)
                .await
                .is_ok()
        );
        let previous = plan.previous(&owner, std::slice::from_ref(&id)).unwrap();
        assert_eq!(
            previous,
            Totals {
                entries: 2,
                bytes: 2
            }
        );
        let mut changed = plan.clone();
        changed.token = "b".repeat(64);
        assert!(changed.previous(&owner, std::slice::from_ref(&id)).is_err());
        cancel(&owner, &id).unwrap();
        assert!(resolve(&owner, args).is_err());
        assert!(
            Store::new(&profile)
                .delivered(LOCAL_DEVICE, &plan.token, transfer)
                .await
                .is_ok()
        );
    }

    #[test]
    fn a_paired_host_cannot_downgrade_a_copy_into_a_local_grant() {
        let mut room = plan(true).room;
        room.device = Some("peer".into());
        let mut answer = json!({"room":"team","plan":"a".repeat(64),"remote":false});
        assert!(Plan::from_reply(&room, &answer).is_err());
        answer["remote"] = json!(true);
        assert!(Plan::from_reply(&room, &answer).is_ok());
        answer["room"] = json!("other");
        assert!(Plan::from_reply(&room, &answer).is_err());
    }
}
