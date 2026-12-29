//! Read-only checks. A paired request must match an open desktop preview.
//! Neither side resolves a path supplied by the other as a local authority.
use std::collections::{BTreeMap, BTreeSet};

use super::super::{bot_files, bot_folders, items_feed, room_model};
use super::*;
use crate::agent::user_mcp::{UserMcp, UserMcpSource};
use crate::routines::sidebar_projects::{Listed, listed};

pub(super) struct Inspection {
    peer: String,
    token: String,
    digest: String,
}

impl Inspection {
    pub(super) fn matches(&self, peer: &str, token: &str, digest: &Value) -> bool {
        self.peer == peer && self.token == token && digest == &self.digest
    }
}

struct Inspecting<'a>(&'a Transfers);
impl Drop for Inspecting<'_> {
    fn drop(&mut self) {
        self.0.inspecting.relock().take();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Needs {
    name: String,
    model: Value,
    project: Option<String>,
    skill_projects: BTreeSet<String>,
    servers: BTreeSet<String>,
}

impl Needs {
    fn paths(&self) -> impl Iterator<Item = &String> {
        self.project.iter().chain(&self.skill_projects)
    }
}

fn project<'a>(
    shown: &Listed,
    bindings: &'a BTreeMap<String, Option<String>>,
    source: &str,
    paused: bool,
) -> Result<Option<&'a Path>, String> {
    match bindings.get(source) {
        Some(Some(target))
            if Path::new(target).is_absolute()
                && shown
                    .project(target)
                    .is_some_and(|row| row.folder == *target)
                && bot_files::real_bot_folder(Path::new(target)) =>
        {
            Ok(Some(Path::new(target)))
        }
        Some(None) if paused => Ok(None),
        _ => Err(format!(
            "Choose a registered destination project for {source}."
        )),
    }
}

impl AgentControl {
    fn transfer_servers(&self, cwd: &Path, allowed: Option<Vec<String>>) -> BTreeSet<String> {
        let source = UserMcpSource {
            root: self.momo_home.join(".momo"),
            allowed,
        };
        UserMcp::load(&source, cwd, crate::clock::wall_ms() as i64)
            .servers
            .into_iter()
            .map(|server| server.name)
            .collect()
    }

    pub(super) async fn ownership_preview(&self, plan: &Plan) -> R<Value> {
        let room = self.transfer_source(plan)?;
        self.transfer_roster(plan, None)?;
        let (profile, bots, file) = {
            let registry = self.bots();
            (
                registry
                    .profile()
                    .ok_or_else(|| Fail::other("Open the local profile first."))?
                    .to_owned(),
                registry
                    .all()
                    .iter()
                    .filter(|bot| plan.move_bots.contains(&bot.id))
                    .cloned()
                    .collect::<Vec<_>>(),
                registry.schedules_file(),
            )
        };
        let (bots, issues) = tokio::task::spawn_blocking(move || {
            let mut issues = Vec::new();
            for bot in &bots {
                super::super::room_transfer_files::inspect_files(
                    Path::new(&bot.folder),
                    &bot.name,
                    &mut issues,
                );
            }
            (bots, issues)
        })
        .await
        .map_err(|_| Fail::other("Bot file inspection interrupted."))?;
        if !issues.is_empty() {
            return Ok(json!({"phase":"preview","token":"","warnings":[],"blockers":issues}));
        }
        let state = match self.schedule_source(None) {
            Some(source) => source.state().await?,
            None if file.is_ok_and(|file| file.try_exists().ok() == Some(false)) => {
                Default::default()
            }
            None => return fail("This computer's schedules are still opening."),
        };
        let coordinator = room_model::own_coordinator(&profile);
        let mut needs = BTreeMap::new();
        let mut schedules = Vec::new();
        for bot in bots {
            for schedule in state
                .schedules
                .iter()
                .filter(|s| items_feed::is_bot_schedule(&bot, s))
            {
                schedules.push(
                    json!({"bot":bot.id,"id":schedule.id,"next":state.next_runs.get(&schedule.id)}),
                );
            }
            let folder = Path::new(&bot.folder);
            let managed = bot
                .managed_folder
                .unwrap_or_else(|| self.bots_root.as_deref() == folder.parent());
            let servers = match &bot.host_mcp {
                Some(names) => names.iter().cloned().collect(),
                None => self.transfer_servers(folder, None),
            };
            let model = room_model::runs_on(&bot, coordinator.as_ref()).unwrap_or(Value::Null);
            needs.insert(
                bot.id,
                Needs {
                    name: bot.name,
                    model,
                    project: (!managed).then_some(bot.folder),
                    skill_projects: bot.skill_projects.into_iter().collect(),
                    servers,
                },
            );
        }
        let paths = needs
            .values()
            .flat_map(Needs::paths)
            .collect::<BTreeSet<_>>();
        let payload = json!({"plan":plan,"name":room.name,"needs":needs});
        let mut entropy = [0; 32];
        crate::sys::random(&mut entropy)
            .map_err(|_| Fail::other("Could not create a transfer id."))?;
        let token = momo_base::hex(&entropy);
        *self.transfers.inspecting.relock() = Some(Inspection {
            peer: plan.target.clone(),
            token: token.clone(),
            digest: momo_base::sha256_hex(payload.to_string().as_bytes()),
        });
        let _guard = Inspecting(&self.transfers);
        let result = self
            .transfer_rpc(
                &plan.target,
                &token,
                json!({"step":"requirements","payload":payload}),
            )
            .await?;
        let blockers: Vec<String> = decode(result["blockers"].clone())?;
        let warnings: Vec<String> = decode(result["warnings"].clone())?;
        Ok(
            json!({"phase":"preview","token":"","warnings":warnings,"blockers":blockers,"projects":paths,"schedules":schedules}),
        )
    }

    pub(super) fn check_requirements(&self, peer: &str, request: &Value) -> R<Value> {
        let payload = &request["payload"];
        let plan: Plan = decode(payload["plan"].clone())?;
        let needs: BTreeMap<String, Needs> = decode(payload["needs"].clone())?;
        let room = self
            .across()
            .copies
            .room(peer, &plan.id)
            .cloned()
            .ok_or_else(|| Fail::other("Refresh the source group."))?;
        let members: Vec<String> = decode(room["members"].clone())?;
        plan.check(&members)?;
        let name = room["name"]
            .as_str()
            .filter(|_| room["name"] == payload["name"])
            .ok_or_else(|| Fail::other("Refresh the source group."))?;
        let paths = needs
            .values()
            .flat_map(Needs::paths)
            .collect::<BTreeSet<_>>();
        if needs.is_empty()
            || !needs.keys().eq(plan.move_bots.iter())
            || plan.projects.keys().any(|key| !paths.contains(key))
        {
            return fail("Refresh the moving bots and project bindings.");
        }
        let (_, mut warnings) = self.destination(peer, &plan, name)?;
        let shown = listed();
        let mut blockers = Vec::new();
        for (id, need) in needs {
            let label = &need.name;
            if !self.transfer_model_available(&need.model) {
                blockers.push(format!(
                    "{label} needs a ready account offering {} / {}.",
                    need.model["backend"], need.model["modelId"]
                ));
            }
            let mut cwd = None;
            for path in need.paths() {
                match project(&shown, &plan.projects, path, plan.paused.contains(&id)) {
                    Ok(Some(dir)) if need.project.as_ref() == Some(path) => cwd = Some(dir),
                    Ok(Some(_)) => (),
                    Ok(None) => {
                        warnings.push(format!("{label} will remain paused without {path}."))
                    }
                    Err(reason) => blockers.push(format!("{label}: {reason}")),
                }
            }
            let root = self
                .bots_root
                .as_deref()
                .ok_or_else(|| Fail::other("No destination bots folder."))?;
            let folder = {
                let bots = self.bots();
                if bots.find(label).is_some() || bots.find(&id).is_some() {
                    blockers.push(format!("A bot named {label} or its ID already exists."));
                    continue;
                }
                bot_folders::available(root, &bots, label, None)?
            };
            let available = self.transfer_servers(
                cwd.unwrap_or(&folder),
                Some(need.servers.iter().cloned().collect()),
            );
            for missing in need.servers.difference(&available) {
                blockers.push(format!("{label} needs MCP server {missing}."));
            }
        }
        Ok(json!({"blockers":blockers,"warnings":warnings}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_requires_exact_registered_root_or_explicit_paused_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let child = dir.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let shown = Listed::of(&[root], &[], &[], &[]);
        let from = r"C:\work\sample";
        let mut bindings = BTreeMap::new();
        assert!(project(&shown, &bindings, from, true).is_err());
        bindings.insert(from.to_string(), None);
        assert!(project(&shown, &bindings, from, false).is_err());
        assert_eq!(project(&shown, &bindings, from, true), Ok(None));
        bindings.insert(from.to_string(), Some(child.to_string_lossy().into_owned()));
        assert!(project(&shown, &bindings, from, true).is_err());
        bindings.insert(from.to_string(), Some(root.to_owned()));
        assert_eq!(
            project(&shown, &bindings, from, false),
            Ok(Some(dir.path()))
        );
    }

    #[test]
    fn requirements_proof_is_bound_to_the_desktop_preview_and_expires() {
        let transfers = Transfers::new(None);
        {
            let _guard = Inspecting(&transfers);
            let check = Inspection {
                peer: "receiver".into(),
                token: "one".into(),
                digest: "payload".into(),
            };
            assert!(check.matches("receiver", "one", &json!("payload")));
            assert!(!check.matches("other", "one", &json!("payload")));
            assert!(!check.matches("receiver", "two", &json!("payload")));
            assert!(!check.matches("receiver", "one", &json!("changed")));
            *transfers.inspecting.relock() = Some(check);
        }
        assert!(transfers.inspecting.relock().is_none());
    }
}
