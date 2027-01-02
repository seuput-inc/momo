//! Read-only checks. A paired request must match an open desktop preview.
//! Neither side resolves a path supplied by the other as a local authority.
use std::collections::{BTreeMap, BTreeSet};

use super::super::{bot_files, bot_folders};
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

pub(super) fn project<'a>(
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
    pub(super) fn transfer_servers(
        &self,
        cwd: &Path,
        allowed: Option<Vec<String>>,
    ) -> BTreeSet<String> {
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

    pub(super) async fn ownership_preview(&self, ctx: &IpcContext, plan: &Plan) -> R<Value> {
        let room = self.transfer_source(plan)?;
        self.transfer_roster(plan, None)?;
        let state = self.host.state();
        let mut bots = self
            .bots()
            .all()
            .iter()
            .filter(|b| plan.move_bots.contains(&b.id))
            .cloned()
            .collect::<Vec<_>>();
        if bots.len() != plan.move_bots.len() {
            return fail("A moving bot is missing.");
        }
        #[cfg(test)]
        let mut state = (*state).clone();
        #[cfg(test)]
        if state.prefs_file.is_none() {
            state.prefs_file = ctx
                .user_data
                .as_ref()
                .map(|p| p.join("prefs.json").display().to_string());
        }
        let (conversations, blockers) =
            conversations::inventory(ctx, &mut bots, &state, &room).await;
        self.inspect_move(plan, &room.name, conversations, blockers)
            .await
    }

    pub(super) async fn inspect_move(
        &self,
        plan: &Plan,
        name: &str,
        conversations: Vec<Value>,
        mut blockers: Vec<String>,
    ) -> R<Value> {
        let registrations = match self.registrations(plan).await? {
            Ok(rows) => rows,
            Err(issues) => {
                blockers.extend(issues);
                return Ok(
                    json!({"phase":"preview","token":"","warnings":[],"blockers":blockers,"conversations":conversations}),
                );
            }
        };
        let signature = super::super::rooms::version(&registrations);
        let mut needs = BTreeMap::new();
        let mut schedules = Vec::new();
        for (id, bot) in registrations {
            for notice in bot.schedules {
                schedules.push(json!({"bot":id,"id":notice.id,"nextMs":notice.next_ms}));
            }
            let group = bot.group_model.unwrap_or_default();
            let model = json!({"backend":bot.backend,"modelId":bot.model,"effort":group.effort,"subProvider":group.sub_provider});
            needs.insert(
                id,
                Needs {
                    name: bot.name,
                    model,
                    project: bot.project,
                    skill_projects: bot.skill_projects,
                    servers: bot
                        .host_mcp
                        .ok_or_else(|| Fail::other("Verify the bot's MCP scope."))?,
                },
            );
        }
        if !blockers.is_empty() {
            return Ok(
                json!({"phase":"preview","token":"","warnings":[],"blockers":blockers,"conversations":conversations,"schedules":schedules}),
            );
        }
        let paths = needs
            .values()
            .flat_map(Needs::paths)
            .collect::<BTreeSet<_>>();
        let payload = json!({"plan":plan,"name":name,"needs":needs});
        let token = agent::nonce()?;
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
            json!({"phase":"preview","token":"","warnings":warnings,"blockers":blockers,"registration":signature,"expected":result["expected"],"workerResume":result["workerResume"],"projects":paths,"schedules":schedules,"conversations":conversations}),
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
        self.check_shared_source(&plan, &room)?;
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
        let (expected, mut warnings) = self.destination(peer, &plan, name)?;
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
                warnings.push(format!("{label} will skip MCP server {missing}. It is unavailable on the destination computer."));
            }
        }
        Ok(json!({"blockers":blockers,"warnings":warnings,"expected":expected,"workerResume":true}))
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
