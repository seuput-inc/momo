//! Direct API has no stock omp tool registry. Project the already admitted catalog for
//! each provider request, leaving execution, approvals and the permanent registry alone.
use super::{
    ApprovalMode, SessionSpec, ToolExecutionResult, ToolSchema, TurnInput, is_read_only_tool,
};
use crate::agent::{effort::Role, permission_scope};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const LOAD: &str = "load_tools";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Start,
    Work,
    Delegating,
    Recovery,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Profile {
    role: Role,
    stage: Stage,
    economical: bool,
    read_only: bool,
    disabled: bool,
    bot: bool,
    scoped: Option<crate::agent::types::TurnPermissionScope>,
    autopilot: bool,
    catalog_len: usize,
}

impl Profile {
    fn primary(self, name: &str) -> bool {
        use Role::*;
        let full = !self.economical || self.stage == Stage::Recovery;
        let working = self.stage != Stage::Start;
        let delegating = self.stage == Stage::Delegating;
        let role = self.role;
        if is_read_only_tool(name) {
            return true;
        }
        match name {
            "run_command" => role != FastHelper && (role != Chat || full || working),
            "write_file" | "edit_file" => role == Worker || (role == Chat && (full || working)),
            "apply_patch" => matches!(role, Worker | Chat) && (full || working),
            "gui_terminal_read" => matches!(role, Worker | Review) && (full || working),
            "gui_visualize" => role == Chat && full,
            "momo_report" => matches!(role, Worker | Review | FastHelper),
            "momo_recall" | "momo_generate_image" => true,
            "momo_a2ui" => matches!(role, Coordinator | Chat),
            "momo_skill" => role != FastHelper,
            "momo_memory" => role == Coordinator || (matches!(role, Chat | Worker) && full),
            "momo_item" => matches!(role, Coordinator | Worker | Review),
            "momo_ptc" => role == Coordinator,
            "momo_sessions" | "momo_session_open" => role == Coordinator || (role == Chat && full),
            "momo_session_send" | "momo_session_read" | "momo_session_result" => {
                role == Coordinator || (role == Chat && delegating)
            }
            "momo_compare" => role == Review || (role == Coordinator && delegating),
            "momo_merge" | "momo_session_answer" | "momo_session_stop" => {
                role == Coordinator && delegating
            }
            "momo_bot" | "momo_room" => role == Coordinator && full,
            _ if name.starts_with("momo_") || name.starts_with("mcp__") => false,
            // A custom executor's tools have no Momo-specific role.
            _ => true,
        }
    }
}

/// One turn, including its MCP discovery and steers. Only rebuild schemas and the context
/// reservation when the projection changes. Never copy a deferred tool's JSON into a request.
#[derive(Default)]
pub(super) struct Toolset {
    pub schemas: Vec<ToolSchema>,
    profile: Option<Profile>,
    deferred: BTreeSet<String>,
    loaded: BTreeSet<String>,
}

impl Toolset {
    pub fn refresh(
        &mut self,
        catalog: &[ToolSchema],
        spec: &SessionSpec,
        input: &TurnInput,
        stage: Stage,
    ) -> bool {
        let profile = Profile {
            role: match input.tool_role {
                Role::Chat if spec.bot_coordinator => Role::Coordinator,
                role => role,
            },
            stage,
            // Use the effective level, including adaptive reductions and recovery.
            economical: matches!(
                spec.effort.as_deref(),
                Some("off" | "none" | "minimal" | "low")
            ),
            read_only: spec.approval_mode == ApprovalMode::ReadOnly,
            disabled: spec.disable_tools,
            bot: spec.bot_coordinator,
            scoped: input.permission_scope,
            autopilot: input.autopilot_guard.is_some(),
            catalog_len: catalog.len(),
        };
        if self.profile == Some(profile) {
            return false;
        }
        self.profile = Some(profile);
        self.schemas.clear();
        self.deferred.clear();
        // Don't shadow a custom tool. A lone schema is cheaper than a round trip.
        let defer = catalog.len() > 1 && !catalog.iter().any(|t| t.name == LOAD);
        for tool in catalog {
            let name = tool.name.as_str();
            if spec.disable_tools
                || (profile.read_only && !is_read_only_tool(name))
                || (spec.bot_coordinator && crate::agent::bot_guard::mcp_writer(name))
                || input
                    .permission_scope
                    .is_some_and(|scope| !permission_scope::offers(scope, name))
                || input.autopilot_guard.as_ref().is_some_and(|g| {
                    permission_scope::autopilot_refusal(g, name, &Value::Null).is_some()
                })
                || (name == "momo_a2ui"
                    && matches!(profile.role, Role::Worker | Role::Review | Role::FastHelper))
            {
                continue;
            }
            if !defer
                || input.permission_scope.is_some()
                || profile.primary(name)
                || self.loaded.contains(name)
            {
                self.schemas.push(tool.clone());
            } else {
                self.deferred.insert(name.to_owned());
            }
        }
        if !self.deferred.is_empty() {
            self.schemas.push(ToolSchema {
                name: LOAD.into(),
                description: "Load these tools for the next step of this turn. Does not run them.".into(),
                input_schema: json!({
                    "type":"object", "additionalProperties":false, "required":["names"],
                    "properties":{"names":{"type":"array","minItems":1,"items":{"type":"string","enum":self.deferred}}}
                }),
            });
        }
        true
    }

    pub fn is_loader(&self, name: &str) -> bool {
        name == LOAD && !self.deferred.is_empty()
    }

    /// Only the local catalog changes. Each subsequent actual call takes the normal authorization path.
    pub fn load(&mut self, args: &Value) -> ToolExecutionResult {
        let names = args["names"].as_array().map_or(&[][..], Vec::as_slice);
        if names.is_empty()
            || !names
                .iter()
                .all(|name| name.as_str().is_some_and(|s| self.deferred.contains(s)))
        {
            return ToolExecutionResult {
                is_error: true,
                output: "Choose tools from the names in the schema.".into(),
            };
        }
        self.loaded
            .extend(names.iter().filter_map(Value::as_str).map(str::to_owned));
        self.profile = None;
        ToolExecutionResult {
            is_error: false,
            output: "Tools loaded for this turn.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{test_support::*, *};
    use super::*;
    use crate::agent::{LocalToolExecutor, builtin_tool_schemas, types::TurnPermissionScope};

    fn has(schemas: &[ToolSchema], name: &str) -> bool {
        schemas.iter().any(|tool| tool.name == name)
    }

    #[test]
    fn every_provider_gets_the_loader_but_never_a_blocked_mcp_writer() {
        let mut catalog = builtin_tool_schemas(true);
        let mut writer = catalog[0].clone();
        writer.name = "mcp__files__write_file".into();
        catalog.push(writer);
        let mut spec = SessionSpec::new("bot", ".");
        spec.bot_coordinator = true;
        let turn = TurnInput::text("delegate");
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &turn, Stage::Start);
        assert!(
            tools
                .load(&json!({"names":["mcp__files__write_file"]}))
                .is_error
        );
        for provider in [
            DirectApiProvider::Anthropic,
            DirectApiProvider::OpenAi,
            DirectApiProvider::OpenAiCompatible,
            DirectApiProvider::OpenRouter,
            DirectApiProvider::Google,
        ] {
            let request =
                build_http_request(provider, &spec, &[], &tools.schemas, Some("test"), None)
                    .unwrap();
            let sent = &request.body["tools"];
            assert!(!sent.to_string().contains("mcp__files__write_file"));
            let loader = sent.as_array().unwrap().last().unwrap();
            let function = loader.get("function").unwrap_or(loader);
            assert_eq!(function["name"], LOAD);
            let schema = function
                .get("parameters")
                .unwrap_or(&function["input_schema"]);
            assert!(
                schema["properties"]["names"]["items"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("write_file"))
            );
        }
    }

    #[test]
    fn a_bot_reaches_every_control_tool_at_every_stage_and_cost() {
        let control = crate::agent::bot_guard::control_tools();
        let mut catalog = builtin_tool_schemas(true);
        for name in &control {
            let mut tool = catalog[0].clone();
            tool.name = name.clone();
            catalog.push(tool);
        }
        let mut spec = SessionSpec::new("bot", ".");
        spec.bot_coordinator = true;
        let turn = TurnInput::text("delegate");
        for effort in [None, Some("low")] {
            spec.effort = effort.map(str::to_owned);
            for stage in [
                Stage::Start,
                Stage::Work,
                Stage::Delegating,
                Stage::Recovery,
            ] {
                let mut tools = Toolset::default();
                tools.refresh(&catalog, &spec, &turn, stage);
                assert!(has(&tools.schemas, "momo_ptc"));
                let deferred = control
                    .iter()
                    .filter(|name| !has(&tools.schemas, name))
                    .collect::<Vec<_>>();
                // Each one is offered, or the loader lists it and loading it offers it.
                if !deferred.is_empty() {
                    assert!(
                        !tools.load(&json!({ "names": deferred })).is_error,
                        "{deferred:?}"
                    );
                    tools.refresh(&catalog, &spec, &turn, stage);
                }
                for name in &control {
                    assert!(has(&tools.schemas, name), "{name}: {effort:?}");
                }
            }
        }
    }

    #[test]
    fn ptc_is_primary_for_coordinators_deferred_for_chat_and_unavailable_under_restrictions() {
        use crate::autopilot::guard::{AutopilotShipLevel, AutopilotToolGuard};
        let mut catalog = builtin_tool_schemas(true);
        let mut plan = catalog[0].clone();
        plan.name = "momo_ptc".into();
        catalog.push(plan);
        let mut spec = SessionSpec::new("chat", ".");
        let mut turn = TurnInput::text("coordinate");
        let load = json!({"names":["momo_ptc"]});
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &turn, Stage::Start);
        assert!(!has(&tools.schemas, "momo_ptc"));
        assert!(!tools.load(&load).is_error);
        tools.refresh(&catalog, &spec, &turn, Stage::Work);
        assert!(has(&tools.schemas, "momo_ptc"));

        turn.tool_role = Role::Coordinator;
        let mut coordinator = Toolset::default();
        coordinator.refresh(&catalog, &spec, &turn, Stage::Start);
        assert!(has(&coordinator.schemas, "momo_ptc"));
        let mut restricted = |spec: &SessionSpec, turn: &TurnInput| {
            let tools = &mut coordinator;
            tools.refresh(&catalog, spec, turn, Stage::Start);
            assert!(!has(&tools.schemas, "momo_ptc"));
            assert!(tools.load(&load).is_error);
        };
        spec.disable_tools = true;
        restricted(&spec, &turn);
        spec.disable_tools = false;
        spec.approval_mode = ApprovalMode::ReadOnly;
        restricted(&spec, &turn);
        spec.approval_mode = ApprovalMode::FullAccess;
        turn.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        restricted(&spec, &turn);
        turn.permission_scope = None;
        turn.autopilot_guard = Some(AutopilotToolGuard {
            root: "/repo".into(),
            role: "parent".into(),
            ship_level: AutopilotShipLevel::Local,
            release_open: false,
            remote: "origin".into(),
            default_branch: "main".into(),
        });
        restricted(&spec, &turn);
    }

    #[test]
    fn projection_uses_cost_stage_and_new_mcp_schemas_and_keeps_the_scope() {
        let mut catalog = builtin_tool_schemas(true);
        let mut image = catalog[0].clone();
        image.name = "momo_generate_image".into();
        catalog.push(image);
        let mut spec = SessionSpec::new("chat", ".");
        let mut turn = TurnInput::text("inspect");
        let mut tools = Toolset::default();
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Start));
        let full = json!(tools.schemas).to_string().len();
        spec.effort = Some("low".into());
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Start));
        assert!(json!(tools.schemas).to_string().len() < full);
        assert!(!has(&tools.schemas, "run_command"));
        assert!(has(&tools.schemas, "momo_generate_image"));
        assert!(!tools.refresh(&catalog, &spec, &turn, Stage::Start));
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Work));
        assert!(has(&tools.schemas, "run_command"));
        let mut discovered = catalog[0].clone();
        discovered.name = "mcp__notes__get".into();
        catalog.push(discovered);
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Work));
        assert!(
            tools
                .load(&json!({"names":["mcp__notes__get", "unknown"]}))
                .is_error
        );
        assert!(tools.loaded.is_empty());
        assert!(!tools.load(&json!({"names":["mcp__notes__get"]})).is_error);
        tools.refresh(&catalog, &spec, &turn, Stage::Work);
        assert!(has(&tools.schemas, "mcp__notes__get"));
        spec.approval_mode = ApprovalMode::ReadOnly;
        tools.refresh(&catalog, &spec, &turn, Stage::Recovery);
        assert!(tools.schemas.iter().all(|t| is_read_only_tool(&t.name)));
        assert!(tools.load(&json!({"names":["run_command"]})).is_error);

        turn.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut scoped = Toolset::default();
        scoped.refresh(&catalog, &spec, &turn, Stage::Start);
        assert!(has(&scoped.schemas, "run_command"));
        assert!(!has(&scoped.schemas, "edit_file"));
        assert!(!has(&scoped.schemas, "momo_generate_image"));
        assert!(!has(&scoped.schemas, "mcp__notes__get"));
        assert!(scoped.deferred.is_empty());
    }

    #[tokio::test]
    async fn loading_exposes_a_schema_for_one_turn_and_never_grants_approval() {
        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[("load", LOAD, r#"{"names":["write_file"]}"#)]),
            scripted_round(&[("write", "write_file", r#"{"path":"blocked","content":"x"}"#)]),
            scripted_round(&[]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(dir.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut session = adapter
            .start(SessionSpec::new("review", dir.path()))
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        let mut turn = TurnInput::text("review");
        turn.tool_role = Role::Review;
        adapter.send_turn(&session, turn.clone()).await.unwrap();
        let mut approvals = vec![];
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::ApprovalRequested {
                    request_id,
                    tool_name,
                    ..
                } => {
                    approvals.push(tool_name.unwrap());
                    adapter
                        .respond_approval(
                            &session,
                            &request_id,
                            ApprovalDecision::Deny { reason: None },
                        )
                        .await
                        .unwrap();
                }
                AgentEvent::TurnFinished { .. } => break,
                _ => {}
            }
        }
        assert_eq!(approvals, ["write_file"]);
        assert!(!dir.path().join("blocked").exists());
        adapter.send_turn(&session, turn).await.unwrap();
        finished_turn(&mut events).await;
        let offered: Vec<_> = transport
            .captured()
            .iter()
            .map(|r| {
                r.body["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["name"] == "write_file")
            })
            .collect();
        assert_eq!(offered, [false, true, true, false]);
    }
}
