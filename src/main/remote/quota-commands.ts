/**
 * Which RPC commands spend a model request on this computer (D65). A paired device's
 * `tab.command` goes to the host's omp verbatim, so the daily limit has to know every
 * command type: `RpcCommand["type"]` must appear in exactly one of the three lists
 * below, and the type check at the end of the file (plus `quota-commands.test.ts`,
 * which reads the union out of `src/shared/rpc-types.ts`) fails when a new command
 * is added without deciding whether it calls a model.
 *
 * Not covered: terminals (`terminal.request` runs the user's shell, where a device can
 * type `omp -p …` itself) and the agent's own `bash`/`eval`. They run arbitrary
 * programs on the host, which a request count cannot meter. `host.previewRelay.*` (agent browsing's tunnel, see
 * app-protocol.ts) is no model call either: `browser_relay_start`/`_stop` below are free commands and the tunnel only
 * carries the browser relay's frames, so none of it counts against a device's limit.
 */
import type { RpcCommand } from "../../shared/rpc-types";

type RpcType = RpcCommand["type"];

/** Commands that always start a model call (a turn, an ephemeral turn, a background job, a draft, speech). */
export const MODEL_COMMAND_TYPES = [
	"prompt",
	"abort_and_prompt",
	"steer",
	"follow_up",
	"steer_subagent",
	"btw",
	"compact",
	"retry",
	"handoff",
	"security_validate",
	// Bridge `modes/actions.ts`: `/omfg` runs `session.runEphemeralTurn` up to three times; `/tan` dispatches a background job.
	"omfg",
	"tan",
	// Stock `restoreSession` continues the turn the last process was cut off in.
	"restore_interrupted",
	// The security coordinator runs scan agents; `guided_goal` sends the kickoff turn.
	"security_start",
	"guided_goal",
	// Speech to text, text to speech and the realtime session go through a model provider.
	"transcribe_audio",
	// A live take: one per take, however much audio it is fed (`stt_stream_audio` below is free).
	"stt_stream_start",
	// The person's opt-in cleanup of dictated words: one request on a small model.
	"dictation_cleanup",
	"synthesize_speech",
	"live_start",
	// Main-side local handlers that run a model through stock `omp` (PR text, `omp commit --dry-run`).
	"pr_draft",
	"git_commit_message",
	// The built-in prompt suggestions (bridge modes/next-prompt.ts): a cheap request on the `smol` role model.
	"complete_inline",
	"refresh_next_prompt",
	// The automatic title (bridge modes/auto-title.ts): `/rename` without a title runs the cheap title model.
	"regenerate_session_title",
	// Judge-model assists (bridge modes/judge-assist.ts): one judge request when a native judge resolves, else none.
	"judge_preview_check",
	// `momo_compare` with criteria (bridge agent-control.ts): one judge request on the `advisor` role, else `slow`,
	// preferring a model family other than the caller's.
	"agent_control_judge",
	// A report from another session (bridge agent-control.ts): `triggerTurn` wakes the receiver for a turn.
	"agent_control_mail",
	"agent_control_item_mail",
	// Another session's message joining a running turn (bridge agent-control.ts): read at its next model request.
	"agent_control_aside",
	// The new task sheet's name from its first prompt (bridge auto-title-engine.ts `suggest_title`): one title request.
	"worktree_name_suggest",
] as const satisfies readonly RpcType[];

/** Commands that call a model only for some arguments; `commandUsesModel` decides. */
export const CONDITIONAL_MODEL_COMMAND_TYPES = [
	// `summarize: true` summarizes the abandoned branch (`navigateTree`).
	"switch_leaf",
	// An objective or a resume starts a goal turn; budgets, limits, pause and drop do not.
	"set_goal",
	// Start and resume run model turns; every other action (stop, pause, notes, ship queue) does not.
	"set_autopilot",
] as const satisfies readonly RpcType[];

/**
 * Commands only main sends, to a tab on another backend (whose lane makes the prompt suggestions, core `suggest.rs`):
 * the Settings switch `nextPromptSuggestions` and whether any window or device shows the tab. They follow this
 * computer's preference and viewers, so a paired computer (`remote/host-services.ts`) or a paired page
 * (`web/ws-router.ts`) that sends one is refused: neither may turn suggestions on, or make model requests, against the
 * owner's switch. A device says whether it shows a tab with `tab.shown`.
 */
export const HOST_ONLY_COMMANDS: ReadonlySet<string> = new Set<RpcCommand["type"]>([
	"agent_control_a2ui_form",
	"next_prompt_set",
	"next_prompt_shown",
]);

/** Whether `type` is one of {@link HOST_ONLY_COMMANDS}. */
export function isHostOnlyCommand(type: string): boolean {
	return HOST_ONLY_COMMANDS.has(type);
}

/** Commands that never call a model: reads, settings, git, files, queue edits, session moves. */
export const QUOTA_FREE_COMMAND_TYPES = [
	// Judge-model assists: whether a native judge would answer (bridge modes/judge-assist.ts, stock `hasNativeJudge`); no model call.
	"judge_available",
	// An Momo control tool's confirmation card: a stock extension-UI confirm, no model.
	"agent_control_confirm",
	"agent_control_a2ui_form",
	"agent_control_note",
	"agent_control_worker",
	// A bot chat's context journaled in its omp (bridge `agent_control.bot`): no model.
	"agent_control_bot",
	"agent_control_turn",
	// A Look around's read-only turn scope held or cleared in the tab's omp (bridge turn-scope.ts): no model.
	"agent_turn_scope",
	// Which messages a session's journal holds (main's durable sends): a journal read, no model.
	"agent_control_sent",
	// One attachment's bytes read where the session's omp runs (`momo_session_send` / `momo_report`): a file or
	// conversation picture read, no model.
	"agent_control_attachment",
	// The answer of `momo_session_answer` with attachments: a note and an extension-UI response, no model.
	"agent_control_answer",
	"autopilot_bridge",
	"agent_control_review",
	"agent_control_family_edits",
	"abort",
	"abort_and_restore_queue",
	"abort_bash",
	"abort_eval",
	"abort_maintenance",
	"abort_retry",
	"abort_subagent",
	"add_directory",
	"bash",
	"branch",
	"browser_relay_start",
	"browser_relay_stop",
	"btw_cancel",
	"cancel_job",
	"cancel_next_prompt",
	"clear_agent_worktrees",
	"clear_context",
	"compaction_limits",
	"cycle_model",
	"cycle_thinking_level",
	"debug",
	"delete_agent_file",
	"delete_plugin_setting",
	"dequeue",
	// Stock's `/dump` archive and its cleanup (bridge session-dump.ts): file work on this computer, no model.
	"discard_session_archive",
	"dump_session_archive",
	"eval",
	"end_session_port",
	"export_html",
	"fork",
	"fork_from",
	"fresh",
	"get_active_tools",
	"get_agent_authoring",
	"get_agent_definition",
	"get_agent_definitions",
	"get_agent_worktrees",
	"get_available_commands",
	"get_available_models",
	"get_branch_messages",
	"get_btw_history",
	"get_command_arg_completions",
	"get_compaction_points",
	"get_context_entry",
	"get_context_files",
	"get_context_inspect",
	"get_context_report",
	"get_copy_targets",
	"get_autopilot",
	// The other sessions in this session's checkout (bridge modes/checkout-peers.ts): no model.
	"get_checkout_peers",
	"autopilot_branch_status",
	"get_desktop_slot",
	"desktop_slot_stop",
	"desktop_slot_retry",
	"desktop_slot_kill",
	"desktop_slot_bridge",
	// A session's attached links (local/session-links.ts): a preference file, no model.
	"session_links",
	"session_link_add",
	"session_link_remove",
	// Reads stock's advisor ledger and the session journal (bridge advisor-stats.ts): no model.
	"get_advisor_stats",
	"get_delegation",
	"get_directories",
	"get_force_tool",
	"get_git_changes",
	"get_git_blame",
	"get_git_compare",
	"get_git_diff",
	"get_git_submodule",
	"get_git_submodule_diff",
	"get_git_fingerprint",
	"get_git_image",
	"get_git_unlanded",
	"get_nested_repos",
	// A turn's file-changing calls from its own transcript (local/sessions.ts): no model.
	"get_turn_edits",
	"get_git_status",
	"get_goal",
	"get_gui_themes",
	"get_hooks",
	"get_jobs",
	"get_last_link",
	"get_login_providers",
	"get_marketplaces",
	"get_mcp_servers",
	"get_model_release_dates",
	"get_model_role_metadata",
	"get_model_roles",
	"get_model_setup_facts",
	"get_next_prompt",
	"get_omp_update",
	"get_orphan_worktrees",
	// A tab on another backend: which of the person's MCP servers its backend gets, read from disk; no model.
	"get_session_mcp",
	"get_saved_worktrees",
	"get_plugin_detail",
	// Plugin UI contributions (local/plugin-ui.ts): the bridge's manifest read and the core's consent record, no model.
	"get_plugin_ui",
	"get_plugin_doctor",
	"get_plugins",
	"get_prompt_templates",
	"get_provider_accounts",
	"pin_provider_account",
	"set_claude_key_enabled",
	"get_providers",
	"get_queue",
	"get_recent_models",
	"get_security_dashboard",
	"get_security_scan",
	"get_session_stats",
	"get_session_ports",
	"get_session_tree",
	"get_settings",
	"get_settings_schema",
	"get_skill_detail",
	"get_skills",
	"get_ssh_hosts",
	"get_session_spend",
	"get_state",
	"get_last_assistant_text",
	"get_messages",
	"get_subagent_messages",
	"get_subagent_transcript",
	"get_subagents",
	"get_theme_colors",
	"get_transcript",
	"get_transcript_page",
	"get_usage",
	"git_branch",
	"git_branches",
	"git_commit",
	"git_commit_detail",
	"git_commit_diff",
	"git_discard",
	"git_history_action",
	"git_set_base",
	"git_last_commit_message",
	"git_log",
	"git_operation",
	"git_rebase_onto",
	"git_resolve_conflict",
	"git_remote",
	"git_stage",
	"git_stash",
	"git_undo_commit",
	"git_unstage",
	"github",
	"gitlab",
	"history_recent",
	"history_record",
	"history_search",
	"import_foreign_session",
	"install_agent_templates",
	"list_foreign_sessions",
	"live_mute",
	"live_stop",
	"login",
	"login_cancel",
	"logout",
	"manage_skill",
	"marketplace_action",
	"mcp_action",
	"mcp_add",
	"mcp_reauth",
	"mcp_reauth_cancel",
	"mcp_reload",
	"mcp_test",
	"move_session",
	"negotiate_protocol",
	"new_session",
	// Main tells a tab on another backend its prompt-suggestion switch and whether anyone shows it (core `suggest.rs`).
	"next_prompt_set",
	"next_prompt_shown",
	"plugin_ui_consent",
	"pr_checkout",
	"pr_comment",
	"pr_comments",
	"pr_create",
	"pr_diff",
	"pr_edit",
	"pr_get",
	"pr_list",
	"pr_merge",
	"pr_repo",
	"pr_review",
	"preview_share_session",
	"promote_queued_message",
	"prompt_origin_set",
	"project_ask_form",
	"queue_clear",
	"queue_edit",
	"queue_hold",
	"queue_move",
	"queue_remove",
	"queue_take_held",
	"read_agent_file",
	// One image's bytes from stock's blob store (local/extensions.ts): no model.
	"read_image_blob",
	"read_plugin_ui_surface",
	"redeem_reset_pass",
	"reload_plugins",
	"remove_directory",
	"remove_orphan_worktree",
	"restore_saved_worktree",
	"remove_queued_message",
	"resolve_local_url",
	// Stock `AgentLifecycleManager.ensureLive` rebuilds a parked subagent's session from its file; no prompt is sent.
	"revive_subagent",
	"security_cancel",
	"security_set_disposition",
	"set_agents_paused",
	"set_ask_dialog",
	"set_auto_compaction",
	"set_auto_retry",
	"set_context_file_enabled",
	"set_delegation",
	"set_entry_label",
	"set_event_filter",
	"set_fast_mode",
	"set_follow_up_mode",
	"set_force_tool",
	"set_hook_enabled",
	"set_host_tools",
	"set_idle_compaction_draft",
	"set_interrupt_mode",
	"set_model",
	"set_claude_api_auto_model",
	"set_model_role",
	"set_next_prompt_children",
	"set_next_prompt_draft",
	"set_output_style",
	"set_plan_mode",
	"set_plugin_enabled",
	"set_plugin_features",
	"set_plugin_setting",
	"set_prewalk",
	"set_session_name",
	"set_session_pinned",
	"set_setting",
	"set_skill_enabled",
	"set_slow_mode",
	"set_steering_mode",
	"set_subagent_subscription",
	"set_thinking_level",
	"set_todos",
	"set_ultrafast_mode",
	"shake_context",
	"share_session",
	"ssh_manage",
	"ssh_test",
	// Main's own push of the conversation language and profile to a tab on another backend (host-only).
	"standing_sections_set",
	// `stt_prepare` only checks or downloads the speech model's weights, polled while they download; `stt_warm` loads
	// weights already here. A live take's audio, stop and cancel belong to the take `stt_stream_start` counted.
	"stt_prepare",
	"stt_stream_audio",
	"stt_stream_cancel",
	"stt_stream_stop",
	"stt_warm",
	"switch_session",
	// A take's cancel ends the request `transcribe_audio` counted.
	"transcribe_cancel",
	"typed_prompt",
	// A conversation link's hover card: one bounded read of a public web page in the core, no model.
	"web_peek",
	"worktree_create",
	"worktree_lifecycle_settings",
	"worktree_prefetch",
	"worktree_prepare",
	"worktree_remove",
	"worktree_removal_preview",
	"worktree_rename_branch",
	"worktree_setup_draft",
	"worktree_setup_save",
	"worktree_sparse_presets",
	"write_agent_file",
	"write_local_paste",
] as const satisfies readonly RpcType[];

type Classified =
	| (typeof MODEL_COMMAND_TYPES)[number]
	| (typeof CONDITIONAL_MODEL_COMMAND_TYPES)[number]
	| (typeof QUOTA_FREE_COMMAND_TYPES)[number];

/** A compile error naming the command types no list covers. */
const everyCommandClassified: [Exclude<RpcType, Classified>] extends [never] ? true : Exclude<RpcType, Classified> =
	true;
void everyCommandClassified;

/**
 * Whether the command costs the device one model request. A type no list knows (a client
 * newer than this host) counts: the limit fails closed.
 */
export function commandUsesModel(command: RpcCommand): boolean {
	switch (command.type) {
		case "switch_leaf":
			return command.summarize === true;
		case "set_autopilot":
			return command.action === "start" || command.action === "resume";
		case "set_goal":
			return (
				(typeof command.objective === "string" && command.objective.trim() !== "") || command.action === "resume"
			);
		default:
			return (
				(MODEL_COMMAND_TYPES as readonly string[]).includes(command.type) ||
				!(QUOTA_FREE_COMMAND_TYPES as readonly string[]).includes(command.type)
			);
	}
}
