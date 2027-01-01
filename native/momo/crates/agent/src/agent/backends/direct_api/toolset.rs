//! Direct API has no stock omp tool registry. Project the already admitted catalog for
//! each provider request, leaving execution, approvals and the permanent registry alone.
use super::{
    ApprovalMode, SessionSpec, ToolExecutionResult, ToolSchema, TurnAttachment, TurnInput,
    is_read_only_tool,
};
use crate::agent::tools::{LEGACY_MOMO_UI, MOMO_UI};
use crate::agent::user_mcp::{Capability, DirectMcp};
use crate::agent::{effort::Role, permission_scope};
use crate::relock::Relock;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, Mutex};

const LOAD: &str = "load_tools";
const IMAGE: &str = "momo_generate_image";
const SOUND: &str = "momo_generate_sound";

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
            "gui_visualize" | "gui_preview" => role == Chat && full,
            "momo_report" => matches!(role, Worker | Review | FastHelper),
            "momo_find" => true,
            "momo_recall" => role == FastHelper || self.stage == Stage::Recovery,
            "momo_home_search" => matches!(role, Coordinator | Worker | Review | FastHelper),
            "momo_home_propose" => role == Coordinator,
            MOMO_UI => matches!(role, Coordinator | Chat),
            "momo_skill" | "momo_memory" => role == Coordinator,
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
            "momo_bot" => role == Coordinator && delegating,
            _ if name.starts_with("momo_") || name.starts_with("mcp__") => false,
            // A custom executor's tools have no Momo-specific role.
            _ => true,
        }
    }
}

/// Shared only by one live runtime. No schemas, credentials or approval grants.
pub(super) type SessionTools = Arc<Mutex<Selections>>;

#[derive(Default)]
pub(super) struct Selections {
    // Provider aliases can be truncated or hashed. Bind each explicit load to
    // the original server fingerprint, if any, rather than guessing from its name.
    loaded: BTreeMap<String, Option<String>>,
    worker_policy: Option<(ApprovalMode, bool)>,
}

/// One turn, including its MCP discovery and steers. Never copy a deferred
/// tool's JSON into a request.
#[derive(Default)]
pub(super) struct Toolset {
    pub schemas: Vec<ToolSchema>,
    pub stable_count: usize,
    profile: Option<Profile>,
    deferred: BTreeSet<String>,
    mcp_hints: BTreeMap<String, String>,
    // Media selections (including explicit loads) expire with this turn.
    media: BTreeSet<String>,
    session: SessionTools,
    worker_policy: Option<(ApprovalMode, bool)>,
}

impl Toolset {
    pub(super) fn new(session: SessionTools, input: &TurnInput) -> Self {
        // Consume the hint. An interrupted or failed turn never publishes it.
        let worker_policy = session.relock().worker_policy.take();
        let mut tools = Self {
            session,
            worker_policy,
            ..Self::default()
        };
        if input.image_session {
            tools.media.insert(IMAGE.into());
        }
        tools.request_media(&input.prompt, &input.attachments);
        tools
    }

    pub(super) fn completed(&self) {
        self.session.relock().worker_policy = self.worker_policy;
    }

    /// An opening request or a live steer can save a loader round. Other phrasing
    /// still has the exact names in load_tools. Never inspect history or tool output.
    pub(super) fn request_media(&mut self, prompt: &str, attachments: &[TurnAttachment]) {
        // A reference to an image or audio file alone is common in coding and review.
        static CREATE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?x)
                \b(create|make|generate|produce|edit|design|render|compose|synthesize|record|give\s+me)\b
                |만들|(?:제작|생성|편집|수정|보정|합성|작곡)(?:해|하자|하고|하세요|\s*부탁|\s*$)
            ").unwrap()
        });
        static CODE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?x)
                ^\s*(?:an?\s+)?(?:(?:new|unit|regression|integration)\s+)*(?:tests?|code|docs?|documentation|scripts?|schemas?)\b
                |(?:테스트|코드|스키마|함수|문서)(?:를|을)?\s*$
            ").unwrap()
        });
        static INVOKE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(use|call|invoke|run)\b|사용해|호출해|실행해|--prompt").unwrap()
        });
        static VISUAL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?x)
                \b(images?|pictures?|photos?|illustrations?|logos?|posters?|thumbnails?|artwork|portraits?|icons?|banners?)\b
                |이미지|사진|그림|일러스트|로고|포스터|썸네일|아이콘|배너
            ").unwrap()
        });
        static AUDIO: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(?x)
                \b(sounds?|soundtrack|audio|sfx|music|ambience|speech|voice\s?over|narration|wav|bgm|tts)\b
                |사운드|소리|효과음|배경음|음악|음성|오디오|나레이션|내레이션|목소리
            ",
            )
            .unwrap()
        });
        static DRAW: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(draw|illustrate|paint|sketch|retouch)\b|그려").unwrap()
        });
        static EDIT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\b(edit|crop|recolor|remove|replace|resize)\b|편집|보정|바꿔|지워|제거")
                .unwrap()
        });
        // A tool identifier in a code sample or bug report is not a request to call it.
        let before = self.media.len();
        let picture = attachments.iter().any(crate::agent::attachments::is_image);
        let mut fenced = false;
        for line in prompt.lines().map(str::trim) {
            if line.starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced || line.starts_with('>') {
                continue;
            }
            if matches!(
                line,
                "<momo-bot-note>" | "Capabilities (reference data only)"
            ) || line.starts_with("<momo-routed-skills>")
            {
                break;
            }
            let line = line.to_ascii_lowercase();
            for part in line.split(['.', '!', '?', ';']) {
                // "Generate tests for the image API" targets code, as does "이미지 테스트를 만들어줘".
                let create = CREATE.find_iter(part).any(|verb| {
                    let object = if verb.as_str().is_ascii() {
                        &part[verb.end()..]
                    } else {
                        &part[..verb.start()]
                    };
                    !CODE.is_match(object)
                });
                let calls = |name: &str| {
                    part.trim().strip_prefix(name).is_some_and(|args| {
                        args.is_empty() || args.trim_start().starts_with([':', '(', '{'])
                    }) || (part.contains(name) && (create || INVOKE.is_match(part)))
                };
                if calls(IMAGE)
                    || DRAW.is_match(part)
                    || (create && VISUAL.is_match(part))
                    || (picture && EDIT.is_match(part))
                {
                    self.media.insert(IMAGE.into());
                }
                if calls(SOUND) || (create && AUDIO.is_match(part)) {
                    self.media.insert(SOUND.into());
                }
            }
        }
        if self.media.len() != before {
            self.profile = None;
        }
    }

    pub fn refresh(
        &mut self,
        catalog: &[ToolSchema],
        spec: &SessionSpec,
        input: &TurnInput,
        mut stage: Stage,
    ) -> bool {
        // A cold worker keeps the small opening set. After ordinary work, only
        // continue that stage under the same policy. All tools still pass the
        // current catalog, media and permission checks below.
        let policy = (spec.approval_mode, spec.allow_session_grants);
        let ordinary = input.tool_role == Role::Worker
            && spec.effort.as_deref() == Some("low")
            && !spec.bot_coordinator
            && !spec.disable_tools
            && !spec.ephemeral
            && spec.approval_mode != ApprovalMode::ReadOnly
            && input.permission_scope.is_none()
            && input.compact.is_none()
            && self.media.is_empty();
        if ordinary && stage == Stage::Start && self.worker_policy == Some(policy) {
            stage = Stage::Work;
        }
        self.worker_policy = (ordinary && stage == Stage::Work).then_some(policy);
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
        };
        let mut session = self.session.relock();
        let loaded = &mut session.loaded;
        // The local budget has no MCP schemas yet. Stop or a restricted turn can
        // skip discovery entirely, so only a completed listing may prune those names.
        if !profile.read_only && profile.scoped.is_none() {
            loaded.retain(|name, _| {
                (spec.user_mcp.is_some() && name.starts_with("mcp__"))
                    || catalog.iter().any(|tool| tool.name == *name)
            });
        }
        let old_profile = self.profile.replace(profile);
        let old_schemas = std::mem::take(&mut self.schemas);
        self.deferred.clear();
        // Don't shadow a custom tool. A lone schema is cheaper than a round trip.
        let defer = catalog.len() > 1 && !catalog.iter().any(|t| t.name == LOAD);
        let searchable = catalog.iter().any(|t| t.name == "momo_find");
        let mut descriptions = String::new();
        // The economical opening set is common to every stage and effort.
        // Order the optional schemas and loader hints deterministically too.
        // This only chooses positions. Admission still uses the live profile.
        let base = Profile {
            stage: Stage::Start,
            economical: true,
            ..profile
        };
        let mut ordered: Vec<_> = catalog.iter().collect();
        ordered.sort_by_key(|tool| (!base.primary(&tool.name), &tool.name));
        self.stable_count = 0;
        for tool in ordered {
            let name = tool.name.as_str();
            if spec.disable_tools
                || (profile.read_only
                    && !is_read_only_tool(name)
                    && !(spec.hosted && !spec.ephemeral && super::super::home_read_tool(name)))
                || (spec.bot_coordinator && crate::agent::bot_guard::mcp_writer(name))
                || input
                    .permission_scope
                    .is_some_and(|scope| !permission_scope::offers(scope, name))
                || name == LEGACY_MOMO_UI
                || (name == MOMO_UI
                    && matches!(profile.role, Role::Worker | Role::Review | Role::FastHelper))
            {
                continue;
            }
            if !defer
                || input.permission_scope.is_some()
                || profile.primary(name)
                || self.media.contains(name)
                || loaded.contains_key(name)
            {
                if base.primary(name) {
                    self.stable_count += 1;
                }
                self.schemas.push(tool.clone());
            } else {
                use std::fmt::Write as _;
                self.deferred.insert(name.to_owned());
                // Momo names already appear in the enum. Keep hints when there is
                // no index (e.g. a custom executor) and for external tools.
                if searchable && name.starts_with("momo_") {
                    continue;
                }
                let summary = Capability::summary(&tool.description);
                let _ = write!(descriptions, "\n{name} — {summary}");
            }
        }
        if !profile.read_only && !profile.disabled && profile.scoped.is_none() {
            for (name, summary) in &self.mcp_hints {
                if spec.bot_coordinator && crate::agent::bot_guard::mcp_writer(name) {
                    continue;
                }
                self.deferred.insert(name.clone());
                if !searchable {
                    use std::fmt::Write as _;
                    let _ = write!(descriptions, "\n{name} — {summary}");
                }
            }
        }
        if !self.deferred.is_empty() {
            if searchable {
                descriptions.insert_str(0, " Search Momo and MCP tools with momo_find.");
            }
            self.schemas.push(ToolSchema {
                name: LOAD.into(),
                description: format!("Load only needed tools without running them. Media lasts one turn, others this session.{descriptions}"),
                input_schema: json!({
                    "type":"object", "additionalProperties":false, "required":["names"],
                    "properties":{"names":{"type":"array","minItems":1,"items":{"type":"string","enum":self.deferred}}}
                }),
            });
        }
        old_profile != Some(profile) || old_schemas != self.schemas
    }

    pub fn selected_servers(&self) -> BTreeSet<String> {
        self.session
            .relock()
            .loaded
            .values()
            .flatten()
            .cloned()
            .collect()
    }

    pub fn finish_discovery(&mut self, catalog: &[ToolSchema], mcp: &DirectMcp) -> bool {
        self.mcp_hints.clone_from(&mcp.deferred);
        let mut session = self.session.relock();
        let before = session.loaded.len();
        session.loaded.retain(|name, server| {
            if catalog.iter().any(|tool| tool.name == *name) {
                return mcp.server_fingerprint(name) == server.as_deref();
            }
            // An outage keeps the selection, never a schema or a callable route.
            server.as_deref().is_some_and(|s| mcp.discovery_failed(s))
        });
        session.loaded.len() != before
    }

    pub fn is_loader(&self, name: &str) -> bool {
        name == LOAD && !self.deferred.is_empty()
    }

    /// Only the local catalog changes. Each subsequent actual call takes the normal authorization path.
    pub fn load(&mut self, args: &Value, mcp: &DirectMcp) -> ToolExecutionResult {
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
        let mut session = self.session.relock();
        for name in names.iter().filter_map(Value::as_str) {
            if matches!(name, IMAGE | SOUND) {
                self.media.insert(name.to_owned());
            } else {
                session.loaded.insert(
                    name.to_owned(),
                    mcp.server_fingerprint(name).map(str::to_owned),
                );
            }
        }
        self.profile = None;
        ToolExecutionResult {
            is_error: false,
            output: "Tools loaded.".into(),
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
    fn home_discovery_is_role_aware_and_restricted_turns_cannot_load_proposals() {
        let catalog = [
            "momo_find",
            "momo_home_search",
            "momo_home_read",
            "momo_home_links",
            "momo_home_propose",
        ]
        .map(|name| ToolSchema {
            name: name.into(),
            description: name.into(),
            input_schema: json!({"type":"object"}),
        });
        let mut input = TurnInput::text("inspect");
        let mut spec = SessionSpec::new("home", ".");
        spec.hosted = true;
        let mut tools = Toolset::new(Default::default(), &input);
        for role in [
            Role::Chat,
            Role::Worker,
            Role::FastHelper,
            Role::Review,
            Role::Coordinator,
        ] {
            input.tool_role = role;
            tools.refresh(&catalog, &spec, &input, Stage::Start);
            assert_eq!(has(&tools.schemas, "momo_home_search"), role != Role::Chat);
            assert_eq!(
                has(&tools.schemas, "momo_home_propose"),
                role == Role::Coordinator
            );
            for name in ["momo_home_read", "momo_home_links"] {
                assert!(tools.deferred.contains(name));
            }
        }
        let request = json!({"names":["momo_home_propose"]});
        let mcp = DirectMcp::default();
        input.tool_role = Role::Worker;
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(!tools.load(&request, &mcp).is_error);
        for (mode, scope) in [
            (ApprovalMode::ReadOnly, None),
            (
                ApprovalMode::FullAccess,
                Some(TurnPermissionScope::MemoryUpkeep),
            ),
        ] {
            spec.approval_mode = mode;
            input.permission_scope = scope;
            tools.refresh(&catalog, &spec, &input, Stage::Recovery);
            if mode == ApprovalMode::ReadOnly {
                assert!(has(&tools.schemas, "momo_home_search"));
                assert!(tools.deferred.contains("momo_home_links"));
                assert!(tools.deferred.contains("momo_home_read"));
            }
            assert!(
                !json!(tools.schemas)
                    .to_string()
                    .contains("momo_home_propose")
            );
            assert!(tools.load(&request, &mcp).is_error);
        }
    }

    #[test]
    fn preview_follows_the_visualize_budget_and_stays_out_of_restricted_turns() {
        let catalog = ["gui_visualize", "gui_preview"].map(|name| ToolSchema {
            name: name.into(),
            description: name.into(),
            input_schema: json!({"type":"object"}),
        });
        let mut spec = SessionSpec::new("chat", ".");
        let mut input = TurnInput::text("inspect the preview");
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(has(&tools.schemas, "gui_preview"));
        spec.effort = Some("low".into());
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        let request = json!({"names":["gui_preview"]});
        assert!(tools.deferred.contains("gui_preview"));
        assert!(!tools.load(&request, &DirectMcp::default()).is_error);
        tools.refresh(&catalog, &spec, &input, Stage::Work);
        assert!(has(&tools.schemas, "gui_preview"));
        spec.approval_mode = ApprovalMode::ReadOnly;
        tools.refresh(&catalog, &spec, &input, Stage::Recovery);
        assert!(!has(&tools.schemas, "gui_preview"));
        assert!(tools.load(&request, &DirectMcp::default()).is_error);
        spec.approval_mode = ApprovalMode::FullAccess;
        input.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        tools.refresh(&catalog, &spec, &input, Stage::Recovery);
        assert!(!has(&tools.schemas, "gui_preview"));
        assert!(tools.load(&request, &DirectMcp::default()).is_error);
    }

    struct MediaTools;

    impl ToolExecutor for MediaTools {
        fn list_tools(&self) -> Vec<ToolSchema> {
            ["momo_find", IMAGE, SOUND, "momo_skill"]
                .map(|name| ToolSchema {
                    name: name.into(),
                    description: format!("Full schema of {name}"),
                    input_schema: json!({"type":"object"}),
                })
                .to_vec()
        }

        fn execute(
            &self,
            call: ToolInvocation,
        ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
            panic!("loading or denying a tool must never execute {}", call.name)
        }
    }

    #[test]
    fn media_is_optional_even_on_recovery_and_only_requested_schemas_leave_the_loader() {
        let catalog = MediaTools.list_tools();
        let spec = SessionSpec::new("media", ".");
        for (prompt, picture, image, sound) in [
            ("check active sessions", false, false, false),
            (
                "review the image decoder and audio tests",
                false,
                false,
                false,
            ),
            (
                "Review momo_generate_image and momo_generate_sound schemas",
                false,
                false,
                false,
            ),
            (
                "Check this code\n```\nuse momo_generate_sound\n```",
                false,
                false,
                false,
            ),
            ("> Draw a cat\nCheck the logs.", false, false, false),
            ("Create a test. Inspect this photo.", false, false, false),
            ("Generate tests for the image API", false, false, false),
            ("효과음 모듈 테스트를 만들어줘", false, false, false),
            (
                "이미지 생성 기능을 검토하고 효과음 파일을 찾아줘",
                false,
                false,
                false,
            ),
            ("Inspect the screenshot", true, false, false),
            (
                "Check tests\n<momo-bot-note>\nDraw a cat",
                false,
                false,
                false,
            ),
            (
                "Review\n<momo-routed-skills>\nGenerate sound",
                false,
                false,
                false,
            ),
            ("Generate a picture of a cat", false, true, false),
            ("Use momo_generate_image for a cat", false, true, false),
            ("momo_generate_image: watercolor cat", false, true, false),
            (
                "momo_generate_sound {\"prompt\":\"chime\"}",
                false,
                false,
                true,
            ),
            ("momo_generate_sound를 호출해 줘", false, false, true),
            ("Edit this", true, true, false),
            ("사진을 보정해줘", false, true, false),
            ("이미지를 수정해 줘", false, true, false),
            ("고양이를 그려줘", false, true, false),
            ("이미지 만들어줘", false, true, false),
            ("Create a sound effect", false, false, true),
            ("배경음악을 만들어 줘", false, false, true),
            ("효과음 생성", false, false, true),
            ("Generate an image and synthesize speech", false, true, true),
            (IMAGE, false, true, false),
            (SOUND, false, false, true),
        ] {
            let mut input = TurnInput::text(prompt);
            input.system_prompt = Some("Use momo_generate_image and momo_generate_sound.".into());
            if picture {
                input.attachments = crate::agent::attachments::pictures();
            }
            let mut tools = Toolset::new(SessionTools::default(), &input);
            for stage in [Stage::Start, Stage::Recovery] {
                tools.refresh(&catalog, &spec, &input, stage);
                assert_eq!(tools.stable_count, 1);
                assert_eq!(tools.schemas[0].name, "momo_find");
                let loader = tools.schemas.last().unwrap();
                assert_eq!(loader.name, LOAD);
                let names = loader.input_schema["properties"]["names"]["items"]["enum"]
                    .as_array()
                    .unwrap();
                for (name, offered) in [(IMAGE, image), (SOUND, sound)] {
                    assert_eq!(has(&tools.schemas, name), offered, "{prompt}: {name}");
                    assert_eq!(names.contains(&json!(name)), !offered, "{prompt}: {name}");
                    assert!(
                        !loader
                            .description
                            .contains(&format!("Full schema of {name}"))
                    );
                }
            }
        }
    }

    #[test]
    fn media_role_requests_and_loads_cannot_bypass_admission_or_expand_the_session() {
        let catalog = MediaTools.list_tools();
        let mut spec = SessionSpec::new("media", ".");
        let session = SessionTools::default();
        let mut input = TurnInput::text("sunset");
        input.tool_role = Role::Worker;
        input.image_session = true;
        let mut tools = Toolset::new(session.clone(), &input);
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(has(&tools.schemas, IMAGE));
        assert!(!has(&tools.schemas, SOUND));
        let mcp = DirectMcp::default();
        assert!(
            tools
                .load(&json!({"names":[SOUND, "unknown"]}), &mcp)
                .is_error
        );
        tools.refresh(&catalog, &spec, &input, Stage::Work);
        assert!(!has(&tools.schemas, SOUND));
        assert!(
            !tools
                .load(&json!({"names":[SOUND, "momo_skill"]}), &mcp)
                .is_error
        );
        tools.refresh(&catalog, &spec, &input, Stage::Work);
        assert!(has(&tools.schemas, SOUND) && has(&tools.schemas, IMAGE));
        assert!(has(&tools.schemas, "momo_skill"));
        for (disabled, mode, scope) in [
            (true, ApprovalMode::FullAccess, None),
            (false, ApprovalMode::ReadOnly, None),
            (
                false,
                ApprovalMode::FullAccess,
                Some(TurnPermissionScope::MemoryUpkeep),
            ),
        ] {
            spec.disable_tools = disabled;
            spec.approval_mode = mode;
            input.permission_scope = scope;
            tools.refresh(&catalog, &spec, &input, Stage::Recovery);
            for name in [IMAGE, SOUND] {
                assert!(!json!(tools.schemas).to_string().contains(name));
                assert!(tools.load(&json!({"names":[name]}), &mcp).is_error);
            }
        }
        let next = TurnInput::text("inspect");
        let mut tools = Toolset::new(session, &next);
        tools.refresh(&catalog, &spec, &next, Stage::Start);
        assert!(has(&tools.schemas, "momo_skill"));
        assert!(!has(&tools.schemas, IMAGE) && !has(&tools.schemas, SOUND));
    }

    #[tokio::test]
    async fn media_steers_and_loads_reach_the_same_approval_card_without_leaking_to_later_turns() {
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[]),
            scripted_round(&[("sound", SOUND, r#"{"prompt":"chime"}"#)]),
            scripted_round(&[]),
            scripted_round(&[("load", LOAD, r#"{"names":["momo_generate_image"]}"#)]),
            scripted_round(&[("image", IMAGE, r#"{"prompt":"cat"}"#)]),
            scripted_round(&[]),
            scripted_round(&[]),
        ]));
        let adapter = DirectApiAdapter::new(DirectApiProvider::Anthropic, Arc::new(MediaTools))
            .with_api_key("test")
            .with_transport(transport.clone());
        let mut session = adapter.start(SessionSpec::new("media", ".")).await.unwrap();
        let mut events = session.take_events().unwrap();
        let mut approvals = vec![];
        for turn in 1..=3 {
            let mut input = TurnInput::text("inspect");
            input.turn_gen = Some(turn);
            adapter.send_turn(&session, input).await.unwrap();
            if turn == 1 {
                let mut steer = TurnInput::text("효과음 만들어줘");
                steer.turn_gen = Some(turn);
                adapter.steer(&session, steer).await.unwrap();
            }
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
        }
        adapter.stop(&mut session).await.unwrap();
        assert_eq!(approvals, [SOUND, IMAGE]);
        let offered: Vec<_> = transport
            .captured()
            .iter()
            .map(|r| {
                let has = |name: &str| {
                    r.body["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["name"] == name)
                };
                (has(IMAGE), has(SOUND))
            })
            .collect();
        let none = (false, false);
        let image = (true, false);
        let sound = (false, true);
        assert_eq!(offered, [none, sound, sound, none, image, image, none]);
    }

    #[test]
    fn only_completed_ordinary_low_worker_rounds_carry_work_into_the_next_turn() {
        let mut catalog = builtin_tool_schemas(true);
        catalog.extend(MediaTools.list_tools());
        for name in ["gui_terminal_read", "momo_recall"] {
            let mut tool = catalog[0].clone();
            tool.name = name.into();
            catalog.push(tool);
        }
        let mut spec = SessionSpec::new("worker", ".");
        spec.effort = Some("low".into());
        let mut worker = TurnInput::text("inspect");
        worker.tool_role = Role::Worker;
        let open = |session: SessionTools, spec: &SessionSpec, input: &TurnInput, stage| {
            let mut tools = Toolset::new(session, input);
            tools.refresh(&catalog, spec, input, stage);
            tools
        };
        let cold = open(SessionTools::default(), &spec, &worker, Stage::Start);
        let warm = open(SessionTools::default(), &spec, &worker, Stage::Work);
        for name in ["apply_patch", "gui_terminal_read"] {
            assert!(!has(&cold.schemas, name) && has(&warm.schemas, name));
        }
        for stage in [
            Stage::Start,
            Stage::Work,
            Stage::Recovery,
            Stage::Delegating,
        ] {
            let session = SessionTools::default();
            let first = open(session.clone(), &spec, &worker, stage);
            first.completed();
            let second = open(session.clone(), &spec, &worker, Stage::Start);
            let expected = if stage == Stage::Work { &warm } else { &cold };
            assert_eq!(second.schemas, expected.schemas);
            // The second turn was interrupted.
            assert_eq!(
                open(session, &spec, &worker, Stage::Start).schemas,
                cold.schemas
            );
        }
        let mut image = worker.clone();
        image.image_session = true;
        let mut scoped = worker.clone();
        scoped.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        let mut review = worker.clone();
        review.tool_role = Role::Review;
        let mut policy = spec.clone();
        policy.allow_session_grants = false;
        let mut restricted = spec.clone();
        restricted.approval_mode = ApprovalMode::ReadOnly;
        for (other, input) in [
            (&spec, &image),
            (&spec, &scoped),
            (&spec, &review),
            (&policy, &worker),
            (&restricted, &worker),
        ] {
            let session = SessionTools::default();
            open(session.clone(), &spec, &worker, Stage::Work).completed();
            let changed = open(session.clone(), other, input, Stage::Start);
            let fresh = open(SessionTools::default(), other, input, Stage::Start);
            assert_eq!(changed.schemas, fresh.schemas);
            changed.completed();
            assert_eq!(
                open(session, &spec, &worker, Stage::Start).schemas,
                cold.schemas
            );
        }
    }

    #[test]
    fn cache_prefix_survives_catalog_order_stage_and_loading() {
        let mut catalog = builtin_tool_schemas(true);
        for name in ["mcp__notes__save", "mcp__notes__find", "momo_report"] {
            let mut tool = catalog[0].clone();
            tool.name = name.into();
            catalog.push(tool);
        }
        let mut spec = SessionSpec::new("one", "/agent-1");
        spec.effort = Some("low".into());
        let mut turn = TurnInput::text("inspect");
        turn.tool_role = Role::Worker;
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &turn, Stage::Start);
        let first = tools.schemas.clone();
        let core = &first[..first.len() - 1];
        let bytes = |schemas: &[ToolSchema]| {
            build_http_request(
                DirectApiProvider::OpenAi,
                &spec,
                &[],
                schemas,
                Some("test"),
                None,
            )
            .unwrap()
            .body["tools"]
                .to_string()
        };
        catalog.reverse();
        tools.refresh(&catalog, &spec, &turn, Stage::Start);
        let reordered = tools.schemas.clone();
        tools.refresh(&catalog, &spec, &turn, Stage::Work);
        assert_eq!(bytes(&first), bytes(&reordered));
        assert_eq!(tools.stable_count, core.len());
        assert!(tools.schemas.starts_with(core));
        assert!(
            !tools
                .load(
                    &json!({"names":["mcp__notes__find"]}),
                    &DirectMcp::default()
                )
                .is_error
        );
        tools.refresh(&catalog, &spec, &turn, Stage::Recovery);
        assert_eq!(tools.stable_count, core.len());
        assert!(tools.schemas.starts_with(core));
        assert!(has(&tools.schemas, "mcp__notes__find"));
        catalog.retain(|t| t.name != "mcp__notes__find");
        tools.refresh(&catalog, &spec, &turn, Stage::Recovery);
        assert!(!bytes(&tools.schemas).contains("mcp__notes__find"));
        spec.approval_mode = ApprovalMode::ReadOnly;
        tools.refresh(&catalog, &spec, &turn, Stage::Recovery);
        assert!(tools.schemas.iter().all(|t| is_read_only_tool(&t.name)));
    }

    #[test]
    fn every_provider_gets_the_loader_but_never_a_blocked_mcp_writer() {
        let mut catalog = builtin_tool_schemas(true);
        catalog.extend(MediaTools.list_tools());
        let mut writer = catalog[0].clone();
        writer.name = "mcp__files__write_file".into();
        catalog.push(writer);
        let mut spec = SessionSpec::new("bot", ".");
        spec.bot_coordinator = true;
        let turn = TurnInput::text("delegate");
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &turn, Stage::Start);
        let request_media = TurnInput::text("Generate an image");
        let mut media = Toolset::new(SessionTools::default(), &request_media);
        media.refresh(&catalog, &spec, &request_media, Stage::Start);
        assert!(
            tools
                .load(
                    &json!({"names":["mcp__files__write_file"]}),
                    &DirectMcp::default()
                )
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
            assert!(!sent.to_string().contains("Full schema of momo_generate"));
            let loader = sent.as_array().unwrap().last().unwrap();
            let function = loader.get("function").unwrap_or(loader);
            assert_eq!(function["name"], LOAD);
            let schema = function
                .get("parameters")
                .unwrap_or(&function["input_schema"]);
            let names = schema["properties"]["names"]["items"]["enum"]
                .as_array()
                .unwrap();
            for name in ["write_file", IMAGE, SOUND] {
                assert!(names.contains(&json!(name)));
            }
            let explicit =
                build_http_request(provider, &spec, &[], &media.schemas, Some("test"), None)
                    .unwrap();
            let offered = explicit.body["tools"].to_string();
            assert!(offered.contains("Full schema of momo_generate_image"));
            assert!(!offered.contains("Full schema of momo_generate_sound"));
            assert!(!offered.contains("mcp__files__write_file"));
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
                assert!(has(&tools.schemas, "momo_find"));
                for name in [IMAGE, SOUND] {
                    assert!(!has(&tools.schemas, name));
                    assert!(tools.deferred.contains(name));
                }
                assert!(has(&tools.schemas, "momo_ui"));
                if stage == Stage::Start {
                    assert!(!has(&tools.schemas, "momo_room"));
                    let loader = tools.schemas.iter().find(|t| t.name == LOAD).unwrap();
                    assert!(!loader.description.contains("momo_room"));
                    assert!(loader.input_schema.to_string().contains("momo_room"));
                }
                let deferred = control
                    .iter()
                    .filter(|name| !has(&tools.schemas, name))
                    .collect::<Vec<_>>();
                // Each one is offered, or the loader lists it and loading it offers it.
                if !deferred.is_empty() {
                    assert!(
                        !tools
                            .load(&json!({ "names": deferred }), &DirectMcp::default())
                            .is_error,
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
        assert!(!tools.load(&load, &DirectMcp::default()).is_error);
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
            assert!(tools.load(&load, &DirectMcp::default()).is_error);
        };
        spec.disable_tools = true;
        restricted(&spec, &turn);
        spec.disable_tools = false;
        spec.approval_mode = ApprovalMode::ReadOnly;
        restricted(&spec, &turn);
        spec.approval_mode = ApprovalMode::FullAccess;
        turn.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        restricted(&spec, &turn);
    }

    #[test]
    fn projection_uses_cost_stage_and_new_mcp_schemas_and_keeps_the_scope() {
        let mut catalog = builtin_tool_schemas(true);
        for name in ["momo_generate_image", "momo_generate_sound"] {
            let mut tool = catalog[0].clone();
            tool.name = name.into();
            catalog.push(tool);
        }
        let mut spec = SessionSpec::new("chat", ".");
        let mut turn = TurnInput::text("inspect");
        let mut tools = Toolset::default();
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Start));
        let full = json!(tools.schemas).to_string().len();
        spec.effort = Some("low".into());
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Start));
        assert!(json!(tools.schemas).to_string().len() < full);
        assert!(!has(&tools.schemas, "run_command"));
        for role in [
            Role::Chat,
            Role::Coordinator,
            Role::Worker,
            Role::Review,
            Role::FastHelper,
        ] {
            let mut first = TurnInput::text("Create an image and a sound effect");
            first.tool_role = role;
            let mut opening = Toolset::new(SessionTools::default(), &first);
            opening.refresh(&catalog, &spec, &first, Stage::Start);
            assert!(has(&opening.schemas, "momo_generate_image"), "{role:?}");
            assert!(has(&opening.schemas, "momo_generate_sound"), "{role:?}");
        }
        assert!(!tools.refresh(&catalog, &spec, &turn, Stage::Start));
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Work));
        assert!(has(&tools.schemas, "run_command"));
        let mut discovered = catalog[0].clone();
        discovered.name = "mcp__notes__get".into();
        catalog.push(discovered);
        assert!(tools.refresh(&catalog, &spec, &turn, Stage::Work));
        assert!(
            tools
                .load(
                    &json!({"names":["mcp__notes__get", "unknown"]}),
                    &DirectMcp::default()
                )
                .is_error
        );
        assert!(tools.session.relock().loaded.is_empty());
        assert!(
            !tools
                .load(&json!({"names":["mcp__notes__get"]}), &DirectMcp::default())
                .is_error
        );
        tools.refresh(&catalog, &spec, &turn, Stage::Work);
        assert!(has(&tools.schemas, "mcp__notes__get"));
        spec.approval_mode = ApprovalMode::ReadOnly;
        tools.refresh(&catalog, &spec, &turn, Stage::Recovery);
        assert!(tools.schemas.iter().all(|t| is_read_only_tool(&t.name)));
        assert!(
            tools
                .load(&json!({"names":["run_command"]}), &DirectMcp::default())
                .is_error
        );

        turn.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        spec.approval_mode = ApprovalMode::FullAccess;
        let mut scoped = Toolset::default();
        scoped.refresh(&catalog, &spec, &turn, Stage::Start);
        assert!(has(&scoped.schemas, "run_command"));
        assert!(!has(&scoped.schemas, "edit_file"));
        assert!(!has(&scoped.schemas, "momo_generate_image"));
        assert!(!has(&scoped.schemas, "momo_generate_sound"));
        assert!(!has(&scoped.schemas, "mcp__notes__get"));
        assert!(scoped.deferred.is_empty());
    }

    #[test]
    fn deferred_mcp_summary_is_one_line_and_at_most_96_characters() {
        let mut catalog = builtin_tool_schemas(true);
        let name = "mcp__notes__find";
        catalog.push(ToolSchema {
            name: name.into(),
            description: format!("  Find\n  notes\t{}end", "한".repeat(99)),
            input_schema: json!({"type":"object","title":"hidden-schema"}),
        });
        let mut tools = Toolset::default();
        tools.refresh(
            &catalog,
            &SessionSpec::new("description", "."),
            &TurnInput::text("go"),
            Stage::Start,
        );
        let loader = tools.schemas.iter().find(|tool| tool.name == LOAD).unwrap();
        let summary = loader
            .description
            .lines()
            .find(|line| line.contains(name))
            .unwrap();
        assert_eq!(
            summary.split_once("Find").unwrap().1,
            format!(" notes {}", "한".repeat(85))
        );
        assert!(!json!(loader).to_string().contains("hidden-schema"));
    }

    #[test]
    fn mcp_load_survives_local_budgeting_and_restricted_turns_until_removed() {
        let local = builtin_tool_schemas(true);
        let mut catalog = local.clone();
        let name = "mcp__notes__find";
        let mut tool = catalog[0].clone();
        tool.name = name.into();
        catalog.push(tool);
        let dir = tempfile::tempdir().unwrap();
        let mut spec = crate::agent::user_mcp::tests::hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        let input = TurnInput::text("start");
        let session = SessionTools::default();
        let mut first = Toolset::new(session.clone(), &input);
        first.refresh(&local, &spec, &input, Stage::Start);
        first.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(
            !first
                .load(&json!({"names":[name]}), &DirectMcp::default())
                .is_error
        );

        let mut scoped = input.clone();
        scoped.permission_scope = Some(TurnPermissionScope::MemoryUpkeep);
        let mut restricted = Toolset::new(session.clone(), &scoped);
        restricted.refresh(&local, &spec, &scoped, Stage::Start);
        assert!(!has(&restricted.schemas, name));

        let mut next = Toolset::new(session.clone(), &input);
        next.refresh(&local, &spec, &input, Stage::Start);
        next.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(has(&next.schemas, name));

        // A removed server adds no schemas and hence causes no second refresh.
        let mut missing = Toolset::new(session.clone(), &input);
        missing.refresh(&local, &spec, &input, Stage::Start);
        missing.finish_discovery(&local, &DirectMcp::default());
        drop(missing);
        let mut restored = Toolset::new(session, &input);
        restored.refresh(&local, &spec, &input, Stage::Start);
        restored.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(!has(&restored.schemas, name));
    }

    #[test]
    fn the_same_tool_name_does_not_freeze_an_old_schema_or_loader_hint() {
        let mut catalog = builtin_tool_schemas(true);
        let mut notes = catalog[0].clone();
        notes.name = "mcp__notes__find".into();
        catalog.push(notes);
        let spec = SessionSpec::new("changed", ".");
        let input = TurnInput::text("inspect");
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        catalog[0].input_schema["title"] = json!("updated");
        catalog.last_mut().unwrap().description = "new server hint".into();
        assert!(tools.refresh(&catalog, &spec, &input, Stage::Start));
        assert!(tools.schemas.contains(&catalog[0]));
        assert!(
            tools
                .schemas
                .last()
                .unwrap()
                .description
                .contains("new server hint")
        );
    }

    #[test]
    fn replacing_a_tool_even_at_the_same_catalog_size_forgets_loaded_names() {
        let mut catalog = builtin_tool_schemas(true);
        let name = "mcp__notes__find";
        let mut tool = catalog[0].clone();
        tool.name = name.into();
        catalog.push(tool);
        let spec = SessionSpec::new("replaced", ".");
        let input = TurnInput::text("start");
        let mut tools = Toolset::default();
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(
            !tools
                .load(&json!({"names":[name]}), &DirectMcp::default())
                .is_error
        );
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(has(&tools.schemas, name));
        catalog.last_mut().unwrap().name = "mcp__notes__new".into();
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(!has(&tools.schemas, name));
        catalog.last_mut().unwrap().name = name.into();
        tools.refresh(&catalog, &spec, &input, Stage::Start);
        assert!(!has(&tools.schemas, name));
    }

    #[cfg(unix)]
    const FIND: &str = "mcp__local__find";

    #[cfg(unix)]
    fn offers_find(request: &DirectApiHttpRequest) -> bool {
        request.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == FIND)
    }

    #[cfg(unix)]
    async fn loaded_mcp_session(
        mut rounds: Vec<String>,
    ) -> (
        tempfile::TempDir,
        DirectApiAdapter,
        AgentSession,
        Arc<ScriptedSseTransport>,
    ) {
        use crate::agent::user_mcp::tests::{LIST_NOTES, agent_dir, hosted_spec};
        let dir = agent_dir(
            &json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",LIST_NOTES]}}}),
            &[],
        );
        let mut first = vec![
            scripted_round(&[("load", LOAD, r#"{"names":["mcp__local__find"]}"#)]),
            scripted_round(&[]),
        ];
        first.append(&mut rounds);
        let transport = Arc::new(ScriptedSseTransport::new(first));
        let adapter = DirectApiAdapter::new(
            DirectApiProvider::Anthropic,
            Arc::new(LocalToolExecutor::with_root(dir.path())),
        )
        .with_api_key("test")
        .with_transport(transport.clone());
        let mut spec = hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.approval_mode = ApprovalMode::AutoApprove;
        spec.bot_coordinator = true;
        spec.user_mcp.as_mut().unwrap().allowed = Some(vec!["local".into(), "other".into()]);
        let mut session = adapter.start(spec).await.unwrap();
        adapter
            .send_turn(&session, TurnInput::text("load"))
            .await
            .unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        assert!(offers_find(&transport.captured()[1]));
        (dir, adapter, session, transport)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconfigured_server_cannot_inherit_a_loaded_tool_even_under_the_same_name() {
        let (dir, adapter, mut session, transport) =
            loaded_mcp_session(vec![scripted_round(&[])]).await;
        let path = dir.path().join("mcp.json");
        let mut config: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        config["mcpServers"]["local"]["env"] = json!({"VERSION":"changed"});
        std::fs::write(path, config.to_string()).unwrap();
        adapter
            .send_turn(&session, TurnInput::text("next"))
            .await
            .unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        let next = &transport.captured()[2];
        assert!(next.body["tools"].to_string().contains(FIND));
        assert!(!offers_find(next));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn each_request_rechecks_the_server_catalog_even_in_the_same_turn() {
        let (dir, adapter, mut session, transport) = loaded_mcp_session(vec![
            scripted_round(&[("pending", FIND, "{}")]),
            scripted_round(&[]),
        ])
        .await;
        adapter
            .set_approval_mode(&session, ApprovalMode::Ask)
            .await
            .unwrap();
        adapter
            .send_turn(&session, TurnInput::text("inspect"))
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        while let Some(event) = events.recv().await {
            match event {
                AgentEvent::ApprovalRequested { request_id, .. } => {
                    // Revocation during a card must also remove the loader hint
                    // from the very next request, even a recovery round.
                    std::fs::write(dir.path().join("mcp.json"), "{}").unwrap();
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
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        assert!(offers_find(&requests[2]));
        assert!(!requests[3].body["tools"].to_string().contains(FIND));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bot_mcp_revocation_blocks_the_next_turn_and_forgets_its_loaded_tool() {
        let (dir, adapter, mut session, transport) = loaded_mcp_session(vec![
            scripted_round(&[("stale", FIND, "{}")]),
            scripted_round(&[]),
            scripted_round(&[]),
        ])
        .await;
        let permissions = crate::agent::user_mcp::tests::bot_permissions(dir.path());
        // An already discovered route must also honor a revocation before its call.
        let mut spec = crate::agent::user_mcp::tests::hosted_spec(dir.path());
        spec.cwd = dir.path().to_owned();
        spec.bot_coordinator = true;
        let mut pending = DirectMcp::discover(&spec, adapter.id(), &mut vec![]).await;
        assert!(pending.has_tools());
        std::fs::write(&permissions, "[]").unwrap();
        adapter
            .send_turn(&session, TurnInput::text("revoked"))
            .await
            .unwrap();
        let events = finished_turn(session.events_mut().unwrap()).await;
        let stale = pending.call(FIND, &json!({})).await.unwrap();
        let launches = || {
            std::fs::read_to_string(dir.path().join("launches"))
                .unwrap()
                .lines()
                .count()
        };
        assert_eq!(launches(), 1);
        std::fs::write(&permissions, "null").unwrap();
        adapter
            .send_turn(&session, TurnInput::text("restored"))
            .await
            .unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        assert!(stale.is_error && stale.output.contains("not_allowed"));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallFinished {
            is_error: true, output: Some(output), ..
        } if output.contains("not_allowed")))
        );
        // Without a finder, regrant must discover fresh names.
        assert_eq!(launches(), 2);
        assert!(!requests[2].body["tools"].to_string().contains(FIND));
        assert!(requests[4].body["tools"].to_string().contains(FIND));
        assert!(!offers_find(&requests[4]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn transient_mcp_failure_hides_tools_but_only_a_confirmed_removal_forgets_them() {
        let (dir, adapter, mut session, transport) =
            loaded_mcp_session(vec![scripted_round(&[]); 4]).await;
        let path = dir.path().join("mcp.json");
        let original = std::fs::read(&path).unwrap();
        let offline = json!({"command":"/bin/sh","args":["-c","exit 1"]});
        let bad_list = dir.path().join("bad-list");
        std::fs::write(&bad_list, "").unwrap();
        crate::agent::user_mcp::tests::expire_stdio_listing(dir.path());
        // Another unavailable server must not mask a confirmed removal from local.
        let empty = crate::agent::user_mcp::tests::LIST_NOTES.replace(
            "read -r list",
            r#"read -r list
            echo '{"jsonrpc":"2.0","id":3,"result":{"tools":[]}}'
            exit"#,
        );
        let removed = json!({"mcpServers":{"local":{"command":"/bin/sh","args":["-c",empty]},"other":offline}}).to_string();
        for (turn, config) in [
            original.as_slice(),
            &original,
            removed.as_bytes(),
            &original,
        ]
        .into_iter()
        .enumerate()
        {
            if turn == 1 {
                std::fs::remove_file(&bad_list).unwrap();
            }
            std::fs::write(&path, config).unwrap();
            adapter
                .send_turn(&session, TurnInput::text("next"))
                .await
                .unwrap();
            finished_turn(session.events_mut().unwrap()).await;
        }
        adapter.stop(&mut session).await.unwrap();
        let requests = transport.captured();
        assert!(!requests[2].body["tools"].to_string().contains(FIND));
        assert!(offers_find(&requests[3]));
        assert!(!offers_find(&requests[5]));
        assert!(requests[5].body["tools"].to_string().contains(FIND));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stop_during_mcp_discovery_preserves_the_last_loaded_selection() {
        let (dir, adapter, mut session, transport) =
            loaded_mcp_session(vec![scripted_round(&[])]).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = dir.path().join("mcp.json");
        let original = std::fs::read(&path).unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        std::fs::write(
            &path,
            json!({"mcpServers":{"local":{"type":"http","url":url}}}).to_string(),
        )
        .unwrap();
        adapter
            .send_turn(&session, TurnInput::text("cancel"))
            .await
            .unwrap();
        let _connection =
            tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
        adapter.interrupt(&session).await.unwrap();
        let events = finished_turn(session.events_mut().unwrap()).await;
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                reason: TurnFinishReason::Interrupted,
                ..
            })
        ));
        std::fs::write(path, original).unwrap();
        adapter
            .send_turn(&session, TurnInput::text("resume"))
            .await
            .unwrap();
        finished_turn(session.events_mut().unwrap()).await;
        adapter.stop(&mut session).await.unwrap();
        assert!(offers_find(&transport.captured()[2]));
    }

    #[tokio::test]
    async fn loading_exposes_a_schema_across_turns_and_never_grants_approval() {
        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(ScriptedSseTransport::new(vec![
            scripted_round(&[("load", LOAD, r#"{"names":["write_file"]}"#)]),
            scripted_round(&[("write", "write_file", r#"{"path":"blocked","content":"x"}"#)]),
            scripted_round(&[]),
            scripted_round(&[]),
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
        adapter.send_turn(&session, turn.clone()).await.unwrap();
        finished_turn(&mut events).await;
        // Replacement and original can overlap, even with identical session specs.
        let mut replacement = adapter
            .start(SessionSpec::new("review", dir.path()))
            .await
            .unwrap();
        let mut other_events = replacement.take_events().unwrap();
        adapter.send_turn(&replacement, turn.clone()).await.unwrap();
        finished_turn(&mut other_events).await;
        adapter.stop(&mut replacement).await.unwrap();
        adapter.send_turn(&session, turn).await.unwrap();
        finished_turn(&mut events).await;
        adapter.stop(&mut session).await.unwrap();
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
        assert_eq!(offered, [false, true, true, true, false, true]);
    }
}

#[cfg(all(test, unix))]
mod discovery;
