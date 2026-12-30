//! Owner posts use native selections or verified Store receipts. An IPC path
//! never becomes a selection. The plan is computed on the actual room host.
use super::*;
use crate::agentctl::journal::rooms::{MemberFiles, OwnerFolders};
use crate::fs::disk;
use momo_base::relock::Relock;
use momo_remote::remote::attachments::Omissions;
use momo_remote::web::uploads::{LOCAL_DEVICE, uuid};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

struct Selection {
    plan: String,
    path: PathBuf,
    identity: String,
    at: Instant,
}

// Only the owning native window mints these after checking its current pick.
// After a successful post the journal carries the identity, never this grant.
static PICKS: LazyLock<Mutex<HashMap<String, Selection>>> = LazyLock::new(Default::default);

fn picks() -> std::sync::MutexGuard<'static, HashMap<String, Selection>> {
    let mut picks = PICKS.relock();
    picks.retain(|_, pick| pick.at.elapsed() < Duration::from_secs(600));
    picks
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
enum Reference {
    Local {
        selection_id: String,
    },
    Copy {
        transfer_id: String,
        omitted: Omissions,
    },
}

// Never forward a local selection grant or a sender-supplied path to a peer.
pub(in crate::agentctl::service::work) fn check_remote_references(request: &Value) -> R<()> {
    let digest = |id: &str, len| id.len() == len && id.bytes().all(|b| b.is_ascii_hexdigit());
    if !request["folderPlan"]
        .as_str()
        .is_some_and(|plan| digest(plan, 64))
    {
        return fail("Invalid group folder confirmation.");
    }
    let refs: Vec<Reference> = serde_json::from_value(request["folders"].clone())
        .map_err(|_| Fail::other("Invalid group folder references."))?;
    if !refs
        .iter()
        .all(|item| matches!(item,Reference::Copy{transfer_id,..} if digest(transfer_id,40)))
    {
        return fail("A paired group needs a completed transfer.");
    }
    Ok(())
}

pub(super) fn fingerprint(request: &Value, from: Option<(&str, &str)>) -> String {
    version((
        &request["id"],
        &request["messageId"],
        &request["text"],
        &request["folderPlan"],
        &request["folders"],
        &request["attachments"],
        from.map(|p| p.0),
    ))
}

async fn same_directory(path: PathBuf, identity: String) -> R<()> {
    if tokio::task::spawn_blocking(move || {
        path.is_absolute()
            && path.parent().is_some()
            && path.ancestors().all(|part| {
                part.symlink_metadata()
                    .is_ok_and(|meta| meta.is_dir() && !disk::linked(&meta))
            })
            && disk::directory_identity(&path).is_ok_and(|id| id == identity)
    })
    .await
    .unwrap_or(false)
    {
        Ok(())
    } else {
        fail("The selected group folder changed.")
    }
}

impl AgentControl {
    /// Called only from native desktop code. No path-taking bots command.
    pub fn room_folder_selection(plan: &str, path: PathBuf, identity: String) -> String {
        let id = uuid();
        picks().insert(
            id.clone(),
            Selection {
                plan: plan.into(),
                path,
                identity,
                at: Instant::now(),
            },
        );
        id
    }

    pub(in crate::agentctl::service::work) fn owner_folder_plan(
        &self,
        request: &Value,
        from: Option<(&str, &str)>,
    ) -> R<Value> {
        let id = request["id"].as_str().unwrap_or_default();
        let message = request["messageId"].as_str().unwrap_or_default();
        let text = request["text"]
            .as_str()
            .ok_or_else(|| Fail::other("Missing group draft."))?;
        if message.is_empty()
            || message.trim() != message
            || message.len() > 512
            || message.contains(char::is_control)
            || text.chars().count() > POST_MAX
        {
            return fail("Invalid group folder draft.");
        }
        self.room_writable(id)?;
        let Some(room) = self.rooms().find(id).filter(|r| r.id == id).cloned() else {
            return fail("That group is gone.");
        };
        let members = self.room_members_of(&room);
        let asked = self.asked_members(&room, text.trim());
        if room.members.len() != members.len()
            || asked.is_empty()
            || asked.iter().any(|m| m.offline)
        {
            return fail("Confirm the group and its recipients before attaching folders.");
        }
        if let Some((device, name)) = from {
            self.takes_all(&asked, device, name)?;
        }
        for bot in &asked {
            if let Some(device) = &bot.device {
                if !self
                    .across()
                    .copies
                    .current_bots(device)
                    .is_some_and(|rows| rows.iter().any(|(id, _)| *id == bot.id))
                {
                    return fail("The group recipient changed.");
                }
            } else {
                let recipient = self.bot_named(&bot.id)?;
                if recipient.id != bot.id || recipient.moving.is_some() {
                    return fail("The group recipient changed.");
                }
                Self::takes_messages(&recipient, from.map(|p| p.0), from.map(|p| p.1))?;
            }
        }
        let plan = version((
            "owner-folders",
            self.room_files()?.to_string_lossy(),
            id,
            message,
            text,
            from.map(|p| p.0),
            &room.created_at,
            &room.reply_mode,
            members,
            &asked,
        ));
        Ok(
            json!({"room":id,"plan":plan,"remote":from.is_some() || asked.iter().any(|m|m.device.is_some())}),
        )
    }

    pub(super) async fn owner_post_folders(
        &self,
        request: &Value,
        from: Option<(&str, &str)>,
        asked: &[Member],
    ) -> R<MemberFiles> {
        let checked = self.owner_folder_plan(request, from)?;
        if checked["plan"] != request["folderPlan"] {
            return fail("The group or its recipients changed.");
        }
        let plan = checked["plan"].as_str().unwrap_or_default();
        let copied = checked["remote"] == true;
        let refs: Vec<Reference> = serde_json::from_value(request["folders"].clone())
            .map_err(|_| Fail::other("Invalid group folder references."))?;
        if refs.is_empty() || refs.len() > FILES_MAX {
            return fail("Invalid number of group folders.");
        }
        let mut paths = Vec::new();
        let mut proofs = Vec::new();
        let mut omitted = Omissions::default();
        let sender = from.map(|p| p.0);
        for reference in refs {
            let (path, proof) = match reference {
                Reference::Local { selection_id } if !copied => {
                    let (path, identity) = {
                        let grants = picks();
                        let selected = grants
                            .get(&selection_id)
                            .filter(|p| p.plan == plan)
                            .ok_or_else(|| Fail::other("Select the group folder again."))?;
                        (selected.path.clone(), selected.identity.clone())
                    };
                    same_directory(path.clone(), identity.clone()).await?;
                    (
                        path.into_os_string()
                            .into_string()
                            .map_err(|_| Fail::other("Invalid group folder."))?,
                        identity,
                    )
                }
                Reference::Copy {
                    transfer_id,
                    omitted: counts,
                } if copied => {
                    let (_, mut paths) = self
                        .received_at(sender.unwrap_or(LOCAL_DEVICE), plan, &transfer_id)
                        .await?;
                    if paths.len() != 1 {
                        return fail("Expected one selected folder per receipt.");
                    }
                    omitted.add_counts(counts);
                    (paths.remove(0), transfer_id)
                }
                _ => return fail("A group folder is not confirmed on this computer."),
            };
            if paths.contains(&path) {
                return fail("Duplicate group folder.");
            }
            paths.push(path);
            proofs.push(proof);
        }
        let files = MemberFiles {
            paths,
            sender: sender.map(str::to_owned),
            receipt: None,
            kept_sender: None,
            owner: Some(OwnerFolders {
                plan: plan.into(),
                copied,
                proofs,
            }),
            omitted,
            request: fingerprint(request, from),
            targets: asked
                .iter()
                .map(|m| (m.id.clone(), m.device.clone()))
                .collect(),
        };
        if !files.valid_paths() {
            return fail("Invalid group folders.");
        }
        Ok(files)
    }

    pub(in crate::agentctl::service::work) async fn owner_folder_sources(
        &self,
        files: &MemberFiles,
    ) -> R<Vec<(PathBuf, Vec<String>)>> {
        let Some(owner) = &files.owner else {
            return fail("Missing group folder selection.");
        };
        if !files.valid_paths() || files.paths.len() != owner.proofs.len() {
            return fail("The group attachments changed.");
        }
        let mut sources = Vec::new();
        for (path, proof) in files.paths.iter().zip(&owner.proofs) {
            if owner.copied {
                let source = self
                    .received_at(
                        files.sender.as_deref().unwrap_or(LOCAL_DEVICE),
                        &owner.plan,
                        proof,
                    )
                    .await?;
                if source.1.as_slice() != std::slice::from_ref(path) {
                    return fail("The received group folder changed.");
                }
                sources.push(source);
            } else {
                same_directory(path.into(), proof.clone()).await?;
            }
        }
        Ok(sources)
    }
}

pub(super) trait AddCounts {
    fn add_counts(&mut self, other: Self);
}
impl AddCounts for Omissions {
    fn add_counts(&mut self, other: Self) {
        self.secrets = self.secrets.saturating_add(other.secrets);
        self.regenerable = self.regenerable.saturating_add(other.regenerable);
        self.links = self.links.saturating_add(other.links);
    }
}
