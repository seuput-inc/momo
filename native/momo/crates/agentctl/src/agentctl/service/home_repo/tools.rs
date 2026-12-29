//! Private Home tools. The index resolves an opaque expiring section token.
//! This table additionally confines it to the issuing session and project.
use super::super::{desktop::args::plan_args, types::Tool};
use super::{AgentControl, AgentDenial, ControlTab, HomeAccess, jit};
use momo_base::relock::Relock;
use momo_services::home_repo::{Error, LearningOutcome, Result, curator::Proposal};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) struct Ticket {
    id: String,
    owner: String,
}

/// Keep the same closed set of messages for direct calls and recall notes.
/// In particular, never distinguish missing, expired and out-of-scope refs.
pub(in crate::agentctl::service) fn failure(error: Error) -> String {
    let (code, hint) = match error {
        Error::AgentDenied(AgentDenial::PeerWindow) => (
            "peer_window",
            "Another device owns this window. Open a local session on the computer running it.",
        ),
        Error::AgentDenied(AgentDenial::SignIn) | Error::AuthRequired => (
            "auth_required",
            "Sign in to GitHub in Momo, then sync Home.",
        ),
        Error::AgentDenied(AgentDenial::Repository) => (
            "repository_unverified",
            "Check private repository access, then sync Home.",
        ),
        Error::AgentDenied(AgentDenial::FirstSync) => (
            "first_sync_pending",
            "Complete the first Home sync on this computer.",
        ),
        Error::AgentDenied(AgentDenial::Project) => (
            "project_unavailable",
            "Reopen the project in an accessible folder.",
        ),
        Error::AgentDenied(AgentDenial::Arguments) => {
            ("invalid_arguments", "Check the tool arguments and retry.")
        }
        Error::IndexRebuilding => (
            error.code(),
            "Wait for Home indexing to finish, then retry.",
        ),
        Error::NotConnected => (error.code(), "Connect Home on this computer."),
        Error::NoVerifiedCheck => (error.code(), "Cite a successful check from this session."),
        Error::FailedCheck => (error.code(), "Resolve the failed check and run it again."),
        Error::EvidenceExpired => (error.code(), "Rerun the check against the current inputs."),
        Error::Forbidden | Error::InvalidPath | Error::RevisionConflict => {
            ("forbidden", "Use a session with Home access.")
        }
        _ => return format!("Private Home unavailable ({})", error.code()),
    };
    format!("Private Home unavailable ({code}) {hint}")
}

impl AgentControl {
    pub(in crate::agentctl::service) async fn home_authorized(
        &self,
        caller: &ControlTab,
    ) -> Result<String> {
        let ctx = self.open_home(caller, false).await?;
        let revision = ctx.version().await?;
        Ok(format!("{}-{revision}", ctx.owner))
    }

    pub(in crate::agentctl::service) async fn home_tool(
        &self,
        caller: &ControlTab,
        tool: Tool,
        args: &Value,
    ) -> Result<String> {
        let mut args = args.clone();
        if !plan_args(tool.name(), &mut args, false) {
            return Err(AgentDenial::Arguments.into());
        }
        let ctx = self
            .open_home(caller, crate::agent::backends::home_read_tool(tool.name()))
            .await
            .inspect_err(|error| {
                if tool == Tool::HomePropose
                    && matches!(error, Error::Forbidden | Error::AgentDenied(_))
                    && !caller.hidden
                    && let Some(conn) = self.home.connection.get()
                    && let Some(id) = conn.home.active_binding()
                {
                    conn.home
                        .record_learning(&id, LearningOutcome::AccessDenied);
                }
            })?;
        let version = if tool == Tool::HomePropose {
            None
        } else {
            Some(ctx.version().await?)
        };
        let result = ctx
            .execute(tool, args)
            .await
            .inspect_err(|error| {
                if tool == Tool::HomePropose {
                    let outcome = match error {
                        Error::NoVerifiedCheck | Error::FailedCheck | Error::EvidenceExpired => {
                            Some(LearningOutcome::NoEvidence)
                        }
                        Error::Forbidden | Error::AgentDenied(_) => {
                            Some(LearningOutcome::AccessDenied)
                        }
                        _ => None,
                    };
                    if let Some(outcome) = outcome {
                        ctx.home.record_learning(&ctx.binding, outcome);
                    }
                }
            })?
            .to_string();
        // The curator can publish a queued proposal before this call returns.
        // The durable receipt is independent of the index revision. Reads
        // still require the exact revision and all calls need live grants.
        let stale = match version {
            Some(version) => ctx.version().await? != version,
            None => false,
        };
        if stale || !(ctx.access)() || tool == Tool::HomePropose && !(ctx.write)() {
            if tool == Tool::HomePropose {
                ctx.home
                    .record_learning(&ctx.binding, LearningOutcome::AccessDenied);
            }
            return Err(Error::Forbidden);
        }
        Ok(result)
    }
}

impl HomeAccess {
    async fn version(&self) -> Result<u64> {
        let ctx = self.clone();
        tokio::task::spawn_blocking(move || ctx.home.tool_revision(&ctx.binding, &ctx.access))
            .await
            .map_err(|_| Error::IndexRebuilding)?
    }

    fn issue(&self, id: &str) {
        let mut tickets = self.control.home.references.relock();
        // HomeRepo retains at most 1024 short-lived references per binding.
        if tickets.len() >= 1024 {
            tickets.pop_front();
        }
        tickets.push_back(Ticket {
            id: id.into(),
            owner: self.owner.clone(),
        });
    }

    async fn section(&self, id: &str) -> Result<Value> {
        if !self
            .control
            .home
            .references
            .relock()
            .iter()
            .any(|ticket| ticket.id == id && ticket.owner == self.owner)
        {
            return Err(Error::Forbidden);
        }
        let section = self.read(json!({"op":"section","ref":id})).await?;
        let path = section["path"].as_str().ok_or(Error::Forbidden)?;
        self.metadata(path, section["blob"].as_str()).await?;
        Ok(section)
    }

    async fn neighbors(&self, graph: &Value, back: bool) -> Result<Vec<Value>> {
        let (list, field, fragment) = if back {
            ("backlinks", "source", "heading")
        } else {
            ("links", "target", "targetHeading")
        };
        let mut seen = BTreeSet::new();
        let mut nodes = Vec::new();
        for edge in graph[list].as_array().into_iter().flatten() {
            if !(self.access)() {
                return Err(Error::Forbidden);
            }
            let Some(path) = edge[field].as_str() else {
                continue;
            };
            let heading = edge[fragment].as_str();
            if !seen.insert((path, heading)) {
                continue;
            }
            let node = match self.metadata(path, None).await {
                Ok(node) => node,
                Err(Error::Forbidden | Error::InvalidPath | Error::RevisionConflict) => continue,
                Err(e) => return Err(e),
            };
            let blob = node["blob"]
                .as_str()
                .ok_or(Error::RevisionConflict)?
                .to_owned();
            let ctx = self.clone();
            let target = path.to_owned();
            let heading = heading.map(str::to_owned);
            let id = tokio::task::spawn_blocking(move || {
                ctx.home.linked_section(
                    &ctx.binding,
                    &target,
                    &blob,
                    heading.as_deref(),
                    &ctx.access,
                )
            })
            .await
            .map_err(|_| Error::IndexRebuilding)?;
            match id {
                Ok(id) => {
                    self.issue(&id);
                    nodes.push(json!({"ref":id, "title":node["title"]}));
                }
                Err(Error::InvalidPath | Error::RevisionConflict) => continue,
                Err(e) => return Err(e),
            }
            if nodes.len() >= 5 {
                break;
            }
        }
        Ok(nodes)
    }

    async fn execute(&self, tool: Tool, mut args: Value) -> Result<Value> {
        match tool {
            Tool::HomeSearch => {
                let limit = args["limit"].as_u64().unwrap_or(5).clamp(1, 5) as usize;
                let mut result = if let Some(query) = args["query"].as_str() {
                    jit::search(self, query, limit, false).await?
                } else {
                    json!({"hasHits":false,"hits":[]})
                };
                if args["insights"] == true {
                    result["insights"] = self.insights().await?;
                }
                for hit in result["hits"].as_array_mut().into_iter().flatten() {
                    self.issue(hit["ref"].as_str().ok_or(Error::Forbidden)?);
                    // An opaque reference is the only valid next argument.
                    if let Some(map) = hit.as_object_mut() {
                        map.remove("path");
                        map.remove("revision");
                    }
                }
                Ok(result)
            }
            Tool::HomeRead | Tool::HomeLinks => {
                let id = args["ref"].as_str().ok_or(AgentDenial::Arguments)?;
                let section = self.section(id).await?;
                if tool == Tool::HomeRead {
                    let mut result = json!({"ref":id, "text":section["text"]});
                    if let Some(heading) = section.get("heading") {
                        result["heading"] = heading.clone()
                    }
                    return Ok(result);
                }
                let graph = self
                    .read(json!({"op":"links","path":section["path"]}))
                    .await?;
                let links = self.neighbors(&graph, false).await?;
                let backlinks = self.neighbors(&graph, true).await?;
                Ok(json!({"ref":id,"links":links,"backlinks":backlinks}))
            }
            Tool::HomePropose => {
                let map = args.as_object_mut().ok_or(AgentDenial::Arguments)?;
                for (from, to) in [
                    ("applies_to", "appliesTo"),
                    ("suggested_links", "suggestedLinks"),
                ] {
                    if let Some(values) = map.remove(from) {
                        map.insert(to.into(), values);
                    }
                }
                let mut proposal: Proposal =
                    serde_json::from_value(args).map_err(|_| AgentDenial::Arguments)?;
                for link in &mut proposal.suggested_links {
                    let section = self.section(link).await?;
                    *link = section["path"].as_str().ok_or(Error::Forbidden)?.to_owned();
                }
                let key = self.propose(proposal).await?;
                Ok(json!({"receipt":key}))
            }
            _ => Err(Error::Forbidden),
        }
    }
}
