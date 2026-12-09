/**
 * RPC protocol types for momo's sidecar connection.
 * Hand-written from verified source (rpc-types.ts, rpc-mode.ts).
 * These are the wire types — no runtime dependency on @oh-my-pi/*.
 */

import type { DesktopSlotState } from "../../resources/gui-bridge/desktop-slot-contracts";
import type { McpOffReason } from "../../resources/gui-bridge/extensions/mcp-contracts";
import type { SkippedPreferred } from "../../resources/gui-bridge/model-role-contracts";
import type { TitleRegenerateResult } from "../../resources/gui-bridge/modes/auto-title-contracts";
import type { AutopilotAction, AutopilotStatus } from "../../resources/gui-bridge/modes/autopilot-contracts";
import type { BotContext } from "../../resources/gui-bridge/modes/bots-contracts";
import type { CheckoutPeers } from "../../resources/gui-bridge/modes/checkout-peers-contracts";
import type { DelegationMode } from "../../resources/gui-bridge/modes/delegation-contracts";
import type {
	InlineCompletion,
	NextPromptChild,
	NextPromptConfigFrame,
	NextPromptRefreshReason,
	NextPromptState,
	NextPromptUpdate,
} from "../../resources/gui-bridge/modes/next-prompt-contracts";
import type { TodoDriftState } from "../../resources/gui-bridge/todo-drift-contracts";
import type { ModelRequestFrame } from "../../resources/gui-bridge/turn-stages-contracts";
import type { GithubRequest } from "./github";
import type { GitlabRequest } from "./gitlab";
import type { RemovalIdentity, RemovalWork } from "./ipc-types";

export type { DesktopSlotState };

// ============================================================================
// RPC Commands (GUI → omp stdin)
// ============================================================================

/** The renderer control a Stop came from. */
export type StopSurface =
	| "stop-button"
	| "send-menu"
	| "esc"
	| "status-row"
	| "palette"
	| "agents-page"
	| "handoff"
	| "retry";

/**
 * Who asked for a Stop (`abort`, `abort_and_restore_queue`, `abort_and_prompt`): main writes it to the runtime log
 * (src/main/turn-stop-log.ts) and takes it off before the command reaches omp. `agentControl` is the calling tab of
 * an Momo control tool.
 */
export interface StopOrigin {
	surface?: StopSurface;
	agentControl?: string;
	/** A routine's wake stop (`ScheduleService`, agent-control `wakeSession`), e.g. `"routine-stop"`. */
	schedule?: string;
}

export type RpcCommand =
	| { id?: string; type: "negotiate_protocol"; protocolVersion: number }
	| {
			id?: string;
			type: "prompt";
			message: string;
			images?: ImageContent[];
			streamingBehavior?: "steer" | "followUp";
			/**
			 * A message a page or a paired computer held while its link was down (renderer lib/outbox-delivery.ts): every
			 * try of it carries the same id, and the computer running the tab hands it to omp once (main delivery-ledger.ts).
			 */
			deliveryId?: string;
	  }
	| { id?: string; type: "steer"; message: string; images?: ImageContent[] }
	| { id?: string; type: "follow_up"; message: string; images?: ImageContent[] }
	| { id?: string; type: "abort"; origin?: StopOrigin }
	| { id?: string; type: "abort_and_prompt"; message: string; images?: ImageContent[]; origin?: StopOrigin }
	// Stock queue edits (queued messages are identified by chip text + lane, as
	// in `queue_update`); the renderer reaches them through the id-keyed
	// queue_* commands below, which main resolves to chip text.
	| { id?: string; type: "remove_queued_message"; message: string; queue: "steering" | "followUp" }
	| { id?: string; type: "promote_queued_message"; message: string }
	// TUI Esc parity: withdraw queued user input, then abort; returns the input.
	| { id?: string; type: "abort_and_restore_queue"; origin?: StopOrigin }
	| { id?: string; type: "new_session"; parentSession?: string }
	// `brief`: without `systemPrompt` and `dumpTools` (the page reads neither; a large session's pair is ~750 KB).
	| { id?: string; type: "get_state"; brief?: boolean }
	| { id?: string; type: "get_last_assistant_text" }
	| { id?: string; type: "set_fast_mode"; enabled: boolean }
	| { id?: string; type: "set_slow_mode"; enabled: boolean }
	| { id?: string; type: "set_ultrafast_mode"; enabled: boolean }
	| { id?: string; type: "get_available_commands" }
	| { id?: string; type: "set_todos"; phases: TodoPhase[] }
	| { id?: string; type: "set_subagent_subscription"; level: SubagentSubscriptionLevel }
	| { id?: string; type: "set_event_filter"; events: string[] | null }
	/** Opts the host into upstream's `ask` extension-dialog protocol (`answers` responses). */
	| { id?: string; type: "set_ask_dialog"; enabled: boolean }
	| { id?: string; type: "project_ask_form"; html: string; answers?: FormFieldAnswer[] }
	/** Registers GUI-executed tools (stock `set_host_tools`); calls arrive as `host_tool_call`. */
	| { id?: string; type: "set_host_tools"; tools: HostToolDefinition[] }
	| { id?: string; type: "get_subagents" }
	| {
			id?: string;
			type: "get_subagent_messages";
			subagentId?: string;
			sessionFile?: string;
			fromByte?: number;
			/** Answer only the first user message (main trims it where the omp runs): a subagent's assignment. */
			firstPrompt?: boolean;
			/** Leave stock's `blob:sha256:` image references for the caller to read (`read_image_blob`): a paired device. */
			imageRefs?: boolean;
			/** Answer the journal's `tail` (`SubagentTailCheck`): a paired device that keeps what it read. */
			tails?: boolean;
			/** The `tail` the caller holds at `fromByte`: a journal that no longer has it is read from its start (`reset`). */
			knownTail?: string;
	  }
	| {
			id?: string;
			type: "set_model";
			provider: string;
			modelId: string;
			subProvider?: string | null;
			accountId?: string;
	  }
	| { id?: string; type: "set_claude_api_auto_model"; modelId: string }
	| { id?: string; type: "cycle_model"; direction?: "forward" | "backward" }
	| { id?: string; type: "get_available_models"; forceRefresh?: boolean }
	| { id?: string; type: "get_model_release_dates" }
	| { id?: string; type: "set_thinking_level"; level: ThinkingLevel | "auto" }
	| { id?: string; type: "cycle_thinking_level" }
	| { id?: string; type: "set_steering_mode"; mode: "all" | "one-at-a-time" }
	| { id?: string; type: "set_follow_up_mode"; mode: "all" | "one-at-a-time" }
	| { id?: string; type: "set_interrupt_mode"; mode: "immediate" | "wait" }
	| { id?: string; type: "compact"; customInstructions?: string }
	| { id?: string; type: "set_auto_compaction"; enabled: boolean }
	| { id?: string; type: "set_auto_retry"; enabled: boolean }
	| { id?: string; type: "abort_retry" }
	| { id?: string; type: "bash"; command: string; excluded?: boolean }
	/** Stops the user's running `!` bash (stock `session.abortBash()`); the agent's bash tool is unaffected. */
	| { id?: string; type: "abort_bash" }
	| { id?: string; type: "eval"; language?: "python" | "js" | "ruby" | "julia"; code: string; excluded?: boolean }
	| { id?: string; type: "abort_eval" }
	/** Cancels a running manual `/compact` or handoff (stock `abortCompaction`/`abortHandoff`); `{aborted}`. */
	| { id?: string; type: "abort_maintenance" }
	| { id?: string; type: "dequeue" }
	// Queue management (answered in main over stock omp's text lanes, see
	// src/main/local/queue.ts): queueId is the stable id main assigns each chip;
	// queue_edit re-queues the new text at the end of its lane; queue_move only
	// switches lanes (same-lane reorder is refused); queue_clear drops
	// user-restorable entries only.
	| { id?: string; type: "get_queue" }
	| { id?: string; type: "queue_edit"; queueId: string; text: string }
	| { id?: string; type: "queue_remove"; queueId: string }
	| { id?: string; type: "queue_move"; queueId: string; toIndex: number; toLane?: "steering" | "followUp" }
	| { id?: string; type: "queue_clear"; lane?: "steering" | "followUp" }
	// The person's queued messages kept past their omp's death (core `sidecar/held_queue.rs`): `queue_take_held` takes
	// the tab session's held messages once (an `RpcAbortAndRestoreQueueResult`); `queue_hold` holds the message the field
	// edits (`lane` and `text`, renewed while the edit lasts) or lets it go (no `text`).
	| { id?: string; type: "queue_take_held" }
	| { id?: string; type: "queue_hold"; token: string; lane?: "steering" | "followUp"; text?: string }
	| { id?: string; type: "get_session_stats" }
	| { id?: string; type: "export_html"; outputPath?: string }
	// Stock's `/dump all|anon` zip (gui-bridge session-dump.ts) repacked with every member redacted in os.tmpdir() (local/session-dump.ts); the answer is a `SessionArchive` (shared/diagnostic-bundle.ts), an error `no_messages` while the session is empty.
	| { id?: string; type: "dump_session_archive"; anonymized?: boolean }
	// Deletes an archive `dump_session_archive` produced once it has been copied; only those paths.
	| { id?: string; type: "discard_session_archive"; path: string }
	| { id?: string; type: "switch_session"; sessionPath: string; provider?: string; modelId?: string }
	| { id?: string; type: "branch"; entryId: string }
	| { id?: string; type: "fork" }
	| { id?: string; type: "get_branch_messages" }
	| { id?: string; type: "set_session_name"; name: string; sessionPath?: string }
	// The editor's auto button: stock's `/rename` without a title on the live session; gui-bridge modes/auto-title.ts
	| { id?: string; type: "regenerate_session_title" }
	// Judge-model assists (gui-bridge modes/judge-assist.ts): does a capture of a page the agent opened show an error
	// or a blank page. `judged: false` when no native judge decided: the caller keeps its code rule. `judge_available`
	// asks first whether a native judge that takes images would answer at all (no model call), so a caller without
	// one skips its extra work. The needs-you notification is not a command: main asks the bridge (notify-triage.ts).
	| { id?: string; type: "judge_preview_check"; image: { data: string; mimeType: string } }
	| { id?: string; type: "judge_available" }
	// An Momo control tool's confirmation card (main/agent-control, gui-bridge agent-control.ts); never from a renderer
	| { id?: string; type: "agent_control_confirm"; title: string; message: string }
	| { id?: string; type: "agent_control_a2ui_form"; toolCallId?: string; surfaceIds?: string[] }
	| { id?: string; type: "agent_control_note"; text: string }
	| { id?: string; type: "agent_control_worker"; from: string; managed?: true }
	// A bot chat's context (main/agent-control's core, gui-bridge modes/bots.ts `agent_control.bot`)
	| { id?: string; type: "agent_control_bot"; context: BotContext; kickoff?: string }
	| { id?: string; type: "agent_control_turn" }
	// A host-issued turn scope (the core's Look around wake, gui-bridge turn-scope.ts): its start with the wake-up, its
	// release by token, and the stop of that token's turn alone. Host-only: refused from a window, a page and a paired device (`hostOnlyCommandRefusal`).
	| {
			id?: string;
			type: "agent_turn_scope";
			action: "start";
			scope: "read_only_look_around";
			bot: string;
			token: string;
			content: string;
			details: Record<string, unknown>;
	  }
	| { id?: string; type: "agent_turn_scope"; action: "clear"; token: string }
	| { id?: string; type: "agent_turn_scope"; action: "stop"; token: string }
	| { id?: string; type: "agent_control_judge"; system: string; user: string }
	| {
			id?: string;
			type: "agent_control_mail";
			/** Text, or text blocks and the pictures a report carries (`momo_report` attachments). */
			content: string | (TextContent | ImageContent)[];
			details: Record<string, unknown>;
			triggerTurn: boolean;
			deliverAs?: "aside";
	  }
	| {
			id?: string;
			type: "agent_control_item_mail";
			item: string;
			generation: number;
			session: string;
			key: string;
			message: string;
	  }
	// Another session's message to this one while it works (main/agent-control, gui-bridge agent-control.ts): stock's
	// aside, read at the next step boundary with every other one waiting; `{idle: true}` when it sent nothing.
	| { id?: string; type: "agent_control_aside"; message: string; images?: ImageContent[] }
	// Which message markers main sent this session its journal holds, and which omp process answers
	// (main/agent-control/send-outbox.ts): `{instance, journaled}`.
	| { id?: string; type: "agent_control_sent"; marks: string[] }
	// An answer that carries attachments, made in one step where the answered session runs
	// (main/agent-control/target-answer.ts): the note first, then the answer.
	| {
			id?: string;
			type: "agent_control_answer";
			requestId: string;
			companion: {
				content: string | (TextContent | ImageContent)[];
				details: Record<string, unknown>;
				delivery: { triggerTurn: boolean; deliverAs?: "aside" };
			};
			askId: string;
			response: ExtensionUIResponse;
	  }
	// One attachment of `momo_session_send` / `momo_report` read where this session's omp runs
	// (gui-bridge agent-control.ts `agent_control.attachment`): `{path}` a file, `{image}` the n-th newest picture of
	// its conversation (1 = newest). Answers `{name, mimeType, dataBase64, sha256}`.
	| { id?: string; type: "agent_control_attachment"; path?: string; image?: number }
	// The other live sessions in this session's worktree or repository (gui-bridge modes/checkout-peers.ts);
	// `checkout_peers` frames keep the value current. Answers `{peers}` (null: the session works alone).
	| { id?: string; type: "get_checkout_peers" }
	// The work board's opened-session list (main/agent-control/host.ts): answered in main, never reaches omp. `live`:
	// a board showing the list asks its running children's step and cost again (pushed when they moved; answers null).
	| { id?: string; type: "agent_control_review"; live?: boolean }
	// What the sessions a session opened changed (shared/turn-edits.ts `FamilyEdits`), answered in main like the list
	// above; `since` also brings those closed after their work landed since then (the board's turn start).
	| { id?: string; type: "agent_control_family_edits"; since?: number }
	| { id?: string; type: "set_entry_label"; entryId: string; label?: string }
	| { id?: string; type: "handoff"; customInstructions?: string }
	| { id?: string; type: "get_login_providers" }
	| { id?: string; type: "login"; providerId: string }
	/** Ends the browser sign-in whose authorization URL this is, through its callback's denial (local handler). */
	| { id?: string; type: "login_cancel"; url: string }
	/** One stored account (stock `logout`), or every account of the provider with `all`. */
	| { id?: string; type: "logout"; providerId: string; credentialId: number }
	| { id?: string; type: "logout"; providerId: string; all: true }
	/** `refresh`: stock `usage.invalidate` (`omp usage invalidate`) whatever the age of the reports, so it is probed now. */
	| { id?: string; type: "get_provider_accounts"; providerId: string; refresh?: boolean }
	/** Spend one of the account's saved rate-limit resets (stock `/usage reset`); `creditId` = the pass the user confirmed. */
	| { id?: string; type: "redeem_reset_pass"; providerId: string; credentialId: number; creditId?: string }
	/** `refresh`: stock `usage.invalidate` (`omp usage invalidate`) for each provider with a report, whatever its age. */
	| { id?: string; type: "get_usage"; refresh?: boolean }
	| { id?: string; type: "get_settings_schema" }
	| { id?: string; type: "get_settings"; paths?: string[] }
	| { id?: string; type: "set_setting"; path: string; value: unknown }
	| { id?: string; type: "get_providers"; forceRefresh?: boolean; retryKey?: string }
	// Plan mode was removed (src/main/local/modes.ts `removedModeRefusal`): an older client may still send this; only
	// "off" is answered, since plan mode is never on.
	| { id?: string; type: "set_plan_mode"; enabled: false }
	/** `compact`: candidates as indexes into one `candidateModels` list (`model-role-contracts.ts`); the RPC client expands it. */
	| { id?: string; type: "get_model_roles"; compact?: boolean }
	| { id?: string; type: "set_model_role"; role: string; modelId: string | null }
	| { id?: string; type: "get_model_role_metadata" }
	| { id?: string; type: "get_model_setup_facts" }
	| { id?: string; type: "get_session_spend" }
	/** `selector` (`provider/id`): that model's point alone and no roles; an older host answers the whole table. */
	| { id?: string; type: "get_compaction_points"; selector?: string }
	| { id?: string; type: "compaction_limits"; values?: unknown; key?: string; input?: string }
	| { id?: string; type: "get_recent_models" }
	| { id?: string; type: "set_output_style"; style: string }
	| { id?: string; type: "set_idle_compaction_draft"; empty: boolean }
	| { id?: string; type: "history_recent"; limit?: number; cwd?: string }
	| { id?: string; type: "history_search"; query: string; limit?: number; cwd?: string }
	| { id?: string; type: "history_record"; prompt: string; cwd?: string }

	// Domain inspection (read-only)
	| { id?: string; type: "get_skills" }
	| { id?: string; type: "get_skill_detail"; name: string }
	| { id?: string; type: "get_agent_definitions" }
	| { id?: string; type: "get_agent_definition"; name: string }
	| { id?: string; type: "get_agent_authoring" }
	// Agent definition files (main process; user / project agents directories only)
	| { id?: string; type: "read_agent_file"; filePath: string }
	| {
			id?: string;
			type: "write_agent_file";
			scope: AgentFileScope;
			name: string;
			content: string;
			replacePath?: string;
	  }
	| { id?: string; type: "delete_agent_file"; filePath: string }
	| { id?: string; type: "install_agent_templates"; scope: AgentFileScope; names?: string[] }
	| { id?: string; type: "get_hooks" }
	| { id?: string; type: "get_context_files" }
	| { id?: string; type: "get_mcp_servers" }
	/** A tab on another backend: the person's omp MCP servers as its backend gets them (`RpcSessionMcpResult`). */
	| { id?: string; type: "get_session_mcp" }
	| { id?: string; type: "get_gui_themes" }
	| { id?: string; type: "get_plugins" }
	| { id?: string; type: "get_marketplaces" }
	| { id?: string; type: "get_prompt_templates" }
	| { id?: string; type: "get_security_dashboard" }
	| { id?: string; type: "get_security_scan"; scanId: string }
	| { id?: string; type: "get_ssh_hosts" }
	| { id?: string; type: "get_omp_update" }
	| { id?: string; type: "get_plugin_doctor" }
	| { id?: string; type: "get_agent_worktrees" }
	| { id?: string; type: "clear_agent_worktrees" }

	// Session reports (structured TUI /context /share /jobs parity; /tools rides get_active_tools)
	| { id?: string; type: "get_context_report" }
	// `entries: false`: category totals only (the Insights card); the inspector sheet takes every entry.
	| { id?: string; type: "get_context_inspect"; entries?: boolean }
	| { id?: string; type: "get_context_entry"; entryId: string }
	| { id?: string; type: "get_active_tools" }
	| { id?: string; type: "preview_share_session" }
	| { id?: string; type: "share_session"; snapshotId?: string }
	| { id?: string; type: "get_jobs" }
	| { id?: string; type: "cancel_job"; jobId: string }
	| { id?: string; type: "set_session_pinned"; sessionId: string; pinned: boolean }

	// One-shot session actions (TUI /prewalk /fresh /shake /reload-plugins
	// /force parity). set_force_tool takes exactly one of `tool` or
	// `clear: true`; fresh is refused with code "busy" while streaming.
	| { id?: string; type: "set_prewalk"; enabled: boolean }
	| { id?: string; type: "fresh" }
	| { id?: string; type: "shake_context"; mode: "elide" | "images" | "thinking" }
	| { id?: string; type: "reload_plugins" }
	| { id?: string; type: "set_force_tool"; tool?: string; clear?: boolean }
	| { id?: string; type: "get_force_tool" }
	| { id?: string; type: "get_session_tree" }
	| { id?: string; type: "get_theme_colors"; name: string }
	| { id?: string; type: "get_transcript" }
	| { id?: string; type: "get_messages" }
	| {
			id?: string;
			type: "get_transcript_page";
			cursor?: string;
			limit?: number;
			fromEnd?: boolean;
			/**
			 * A tail read (`fromEnd`, no cursor) of a transcript the caller holds at this `MessagesPage.version`: one
			 * that has not changed since is answered `unchanged`, with no messages.
			 */
			ifVersion?: string;
			/** The page's pictures as stock's `blob:sha256:` references for the caller to read (`read_image_blob`): a paired device. */
			imageRefs?: boolean;
	  }
	| { id?: string; type: "get_copy_targets" }
	/** The newest http(s) link in an assistant message (stock `extractLastLink`), for `/open`. */
	| { id?: string; type: "get_last_link" }
	// What the tab's processes on its computer listen on (`SessionProcesses`, the core's `procs.ports`): a
	// `SessionPortProcess[]`. `end_session_port` ends one of them by its id and start; `{ended}`.
	| { id?: string; type: "get_session_ports" }
	| { id?: string; type: "end_session_port"; pid: number; startedMs: number }

	// Modes
	| { id?: string; type: "get_goal" }
	| { id?: string; type: "guided_goal"; initial?: string }
	| { id?: string; type: "set_agents_paused"; enabled: boolean }
	// Autopilot (Settings: Mode tab "Autopilot"): gui-bridge modes/autopilot.ts + main's coordinator (src/main/autopilot.ts)
	| { id?: string; type: "get_autopilot"; allCycles?: boolean }
	| ({ id?: string; type: "set_autopilot" } & AutopilotAction)
	/** Commits the autopilot branch is ahead of / behind `base` (read-only git in the worktree). */
	| { id?: string; type: "autopilot_branch_status"; root: string; base: string; branch: string }
	/** Main's own calls into the bridge's autopilot module (src/main/local/autopilot.ts allow-lists the methods); never sent by a renderer. */
	| { id?: string; type: "autopilot_bridge"; method: string; params?: unknown }
	// The desktop slot (one session at a time drives the screen; src/main/desktop-slot.ts): main answers both, never omp.
	| { id?: string; type: "get_desktop_slot" }
	| { id?: string; type: "desktop_slot_stop" }
	| { id?: string; type: "desktop_slot_retry" }
	| { id?: string; type: "desktop_slot_kill" }
	// Links a person or an agent attached to a session (src/main/local/session-links.ts): main answers them, never omp.
	// A window's are this computer's, and its `session_links` without `sessionPath` lists every session; through a tab
	// (an agent's) they go to the computer the session runs on, a missing `sessionPath` naming the tab's own session.
	| { id?: string; type: "session_links"; sessionPath?: string; all?: true }
	| { id?: string; type: "session_link_add"; sessionPath?: string; url: string }
	| { id?: string; type: "session_link_remove"; sessionPath?: string; url: string }
	/** Main's own calls into the bridge's desktop slot module (src/main/local/desktop-slot.ts allow-lists the methods); never sent by a renderer. */
	| { id?: string; type: "desktop_slot_bridge"; method: string; params?: unknown }
	// Delegation strength (composer chip): gui-bridge modes/delegation.ts
	| { id?: string; type: "get_delegation" }
	| { id?: string; type: "set_delegation"; mode: DelegationMode }
	// This session's advisor spend, calls and delivered advisories (gui-bridge advisor-stats.ts → `AdvisorUsage`)
	| { id?: string; type: "get_advisor_stats" }
	// Preview agent browsing: stock's browser relay in the tab's omp (gui-bridge browser-relay.ts)
	| { id?: string; type: "browser_relay_start" }
	| { id?: string; type: "browser_relay_stop" }
	// Side questions (/btw); answers stream as `btw_delta` / `btw_record` frames
	| { id?: string; type: "btw"; question: string; recordId?: string }
	| { id?: string; type: "btw_cancel"; recordId?: string }
	| { id?: string; type: "get_btw_history" }
	| { id?: string; type: "tan"; work: string }
	| { id?: string; type: "omfg"; complaint: string }
	| {
			id?: string;
			type: "set_goal";
			objective?: string;
			/** Agent-opened goal: its attributed first prompt, separate from the saved objective. */
			message?: string;
			tokenBudget?: number | null;
			/** Momo's goal time limit in minutes (stock goals only have a token budget); `null` clears it. */
			timeLimitMinutes?: number | null;
			action?: "pause" | "resume" | "drop";
	  }
	// Built-in prompt suggestions: gui-bridge modes/next-prompt.ts
	| { id?: string; type: "get_next_prompt" }
	| { id?: string; type: "set_next_prompt_draft"; empty: boolean }
	| { id?: string; type: "refresh_next_prompt"; reason: NextPromptRefreshReason }
	| { id?: string; type: "set_next_prompt_children"; children: NextPromptChild[] }
	| { id?: string; type: "cancel_next_prompt"; scope: "suggest" | "inline" | "all" }
	| { id?: string; type: "complete_inline"; draft: string; requestId: string }
	// Main only, to a tab on another backend (no bridge; its lane makes the suggestions, core `sidecar/suggest.rs`): the
	// switches (`next_prompt_set` on the bridge) and whether any window or device shows it (`next_prompt_shown`).
	| { id?: string; type: "next_prompt_set"; suggestions: boolean; inline: boolean }
	| { id?: string; type: "next_prompt_shown"; shown: boolean }
	// Main only (host-only), to a tab on another backend: Settings › General's conversation language and profile as the
	// sections omp's bridge puts in its system prompt, for the lane's standing instructions (core `PersonSections`).
	| { id?: string; type: "standing_sections_set"; replyLanguage: string | null; userProfile: string | null }
	// Which device typed the next prompt of a tab several windows show: gui-bridge prompt-origin.ts (main only)
	| { id?: string; type: "prompt_origin_set"; origin: { deviceId: string; name: string }; text: string }
	// A person typed the message about to go in, meant to join the running turn (`steer`): gui-bridge typed-prompts.ts
	// (memory recall, answer-first; main only)
	| { id?: string; type: "typed_prompt"; text: string; steer: boolean }

	// Domain actions (mutating)
	| { id?: string; type: "set_skill_enabled"; name: string; enabled: boolean }
	| {
			id?: string;
			type: "manage_skill";
			action: "create" | "update" | "delete";
			name: string;
			description?: string;
			body?: string;
	  }
	| { id?: string; type: "set_hook_enabled"; hookId: string; enabled: boolean }
	| { id?: string; type: "set_context_file_enabled"; contextFileId: string; enabled: boolean }
	| { id?: string; type: "set_plugin_enabled"; pluginId: string; enabled: boolean; scope?: "user" | "project" }
	| {
			id?: string;
			type: "mcp_action";
			name: string;
			/** `adopt`: copy a server another tool's user config declares into omp's own user mcp.json, so omp uses it. */
			action: "enable" | "disable" | "reconnect" | "remove" | "adopt";
			scope?: "user" | "project";
	  }
	| { id?: string; type: "security_start"; target: RpcSecurityTargetInput }
	| { id?: string; type: "security_cancel"; operationId: string }
	| { id?: string; type: "security_validate"; scanId: string; findingId: string }
	| {
			id?: string;
			type: "security_set_disposition";
			scanId: string;
			findingId: string;
			status: RpcSecurityDispositionStatus;
			rationale?: string;
	  }
	| {
			id?: string;
			type: "ssh_manage";
			action: "create" | "update" | "delete";
			scope: "user" | "project";
			name: string;
			previousName?: string;
			previousScope?: "user" | "project";
			host?: RpcSshHostInput;
	  }
	| { id?: string; type: "ssh_test"; host: RpcSshHostInput & { name: string } }

	// Voice (speech in/out). `transcribe_audio.audioBase64` carries a canonical
	// RIFF/WAVE buffer — PCM16, mono, 16 kHz (the STT pipeline's native rate);
	// `mimeType` is informational ("audio/wav"). `requestId` names the take for `transcribe_cancel`, which ends its
	// request to the person's transcription service at once (stock's own transcription has no cancel).
	| { id?: string; type: "transcribe_audio"; audioBase64: string; mimeType: string; requestId?: string }
	| { id?: string; type: "transcribe_cancel"; requestId: string }
	| { id?: string; type: "synthesize_speech"; text: string }
	// The model the speech's language needs (`language`: a tag; default the conversation language): starts its download
	// into omp's model cache without waiting, so the call asks again until it answers `ready` or `failed`.
	| { id?: string; type: "stt_prepare"; language?: string }
	// Stock's `#warmModel`: load the language's dictation model into the speech worker when its weights are here.
	| { id?: string; type: "stt_warm"; language?: string }
	// A live take on stock's streaming session: `start` answers `{id}` (null while the model downloads: transcribe the
	// take whole instead), `audio` feeds 16 kHz mono PCM16 (little-endian, base64, no header) and answers the words so
	// far (`SttStreamWords`), `stop` answers the whole transcript, `cancel` drops it.
	| { id?: string; type: "stt_stream_start"; language?: string }
	| { id?: string; type: "stt_stream_audio"; streamId: string; audioBase64: string }
	| { id?: string; type: "stt_stream_stop"; streamId: string }
	| { id?: string; type: "stt_stream_cancel"; streamId: string }
	// The person's opt-in cleanup of dictated words on a small model (`tiny`, then `smol`): answers `{text}`.
	| { id?: string; type: "dictation_cleanup"; text: string; terms: string[] }
	| { id?: string; type: "retry" }
	/** Stock `restoreSession` (what `omp --restore` runs): go on with the turn the last process was cut off in. Main-only; the renderer never sends it. */
	| { id?: string; type: "restore_interrupted" }
	| { id?: string; type: "clear_context" }
	| { id?: string; type: "abort_subagent"; agentId: string }
	| { id?: string; type: "revive_subagent"; agentId: string }
	/** Steer a running subagent this session owns (stock RPC `steer_subagent`). */
	| { id?: string; type: "steer_subagent"; subagentId: string; message: string }
	/** A settled subagent's transcript from the session's artifacts dir, after stock's registry forgot it (relaunch). */
	| {
			id?: string;
			type: "get_subagent_transcript";
			subagentId: string;
			fromByte?: number;
			firstPrompt?: boolean;
			imageRefs?: boolean;
			tails?: boolean;
			knownTail?: string;
	  }
	/** One image's bytes (base64) behind stock's `blob:sha256:` reference, or `data: null` once the blob is gone. */
	| { id?: string; type: "read_image_blob"; ref: string }
	| { id?: string; type: "write_local_paste"; content: string }
	| { id?: string; type: "resolve_local_url"; url: string }
	| { id?: string; type: "list_foreign_sessions"; source: "claude" | "codex" }
	| { id?: string; type: "import_foreign_session"; source: "claude" | "codex"; foreignId: string }
	| { id?: string; type: "fork_from"; entryId: string }
	| { id?: string; type: "switch_leaf"; entryId: string; summarize?: boolean; customInstructions?: string }
	| { id?: string; type: "get_command_arg_completions"; command: string; prefix: string }
	| { id?: string; type: "mcp_add"; name: string; config: RpcMcpServerInput; scope?: "user" | "project" }
	| { id?: string; type: "mcp_test"; name?: string; config?: RpcMcpServerInput }
	| { id?: string; type: "mcp_reauth"; name: string }
	| { id?: string; type: "mcp_reauth_cancel"; name: string }
	/** `/mcp reload` for the GUI: rediscover and reconnect every MCP server of this session, then every live tab. */
	| { id?: string; type: "mcp_reload" }
	| {
			id?: string;
			type: "marketplace_action";
			action: "add" | "remove" | "update" | "install" | "uninstall" | "upgrade" | "list_available";
			marketplace?: string;
			plugin?: string;
			source?: string;
	  }
	| { id?: string; type: "get_plugin_detail"; pluginId: string }
	/** Plugin UI contributions (`shared/plugin-ui.ts`): the tab's plugins' panels and editors with their consent state. */
	| { id?: string; type: "get_plugin_ui" }
	/** The owner's decision on one contribution, as it is declared now; answers the new listing. */
	| {
			id?: string;
			type: "plugin_ui_consent";
			plugin: string;
			contribution: string;
			decision: "approve" | "decline";
			acknowledgeWildcard?: boolean;
	  }
	/** An approved contribution's surface; refused (`not_approved`) for anything else. */
	| { id?: string; type: "read_plugin_ui_surface"; plugin: string; contribution: string }
	| { id?: string; type: "set_plugin_features"; pluginId: string; features: string[] }
	| { id?: string; type: "set_plugin_setting"; pluginId: string; key: string; value: unknown }
	| { id?: string; type: "delete_plugin_setting"; pluginId: string; key: string }
	| { id?: string; type: "live_start"; voice?: string; instructions?: string }
	| { id?: string; type: "live_stop" }
	| { id?: string; type: "live_mute"; muted?: boolean }
	| { id?: string; type: "debug"; params: RpcDebugParams }

	// Workspace directories (TUI /dirs /add-dir /remove-dir /move parity).
	// add_directory/remove_directory return the post-mutation directory list;
	// remove_directory refuses the primary (cwd) directory; move_session
	// relocates the session file's cwd association on disk.
	| { id?: string; type: "get_directories" }
	| { id?: string; type: "add_directory"; path: string }
	| { id?: string; type: "remove_directory"; path: string }
	| { id?: string; type: "move_session"; path: string }
	// Git worktrees (tab × worktree binding, plan/20). get_git_status feeds the
	// footer git segment; worktree_create materializes branch <branchPrefix ?? momo/><name> at
	// ~/momo/workspaces/<repo>/<name> (prefix rules: shared/worktree-branch.ts); worktree_remove refuses dirty unless force.
	| { id?: string; type: "get_git_status" }
	| { id?: string; type: "get_git_changes" }
	// Changes since the session started (its own commits included): the work board's "Changed" row. Answered in main.
	| { id?: string; type: "get_git_unlanded" }
	// The current (or last) turn's file-changing calls (shared/turn-edits.ts): the opener's work board counts a child's
	// edits with them. Answered in main from the session's own transcript.
	| { id?: string; type: "get_turn_edits" }
	| { id?: string; type: "get_git_fingerprint"; root?: string }
	| { id?: string; type: "get_git_diff"; path: string; against?: string }
	// The Files viewer's Blame toggle (core git/blame.rs): `path` relative to the tab's folder. Answered in main.
	| { id?: string; type: "get_git_blame"; path: string }
	// The Changes panel's "Against base" range (core git/compare.rs): null without a base that shares history.
	| { id?: string; type: "get_git_compare" }
	// A changed picture as `against` (else HEAD) holds it at `path` (a rename's origin): the image diff's before side.
	| { id?: string; type: "get_git_image"; path: string; against?: string }
	// The repositories inside the tab's folder when it is no repository itself (core git/nested.rs). The Changes panel's
	// commands then name one with `repo` (its folder relative to the tab's), which main checks is a checkout inside it.
	| { id?: string; type: "get_nested_repos" }
	// A changed submodule opened in the Changes panel (core git/submodule.rs): the files its pointer move changes and
	// its own uncommitted ones; `path` relative to the checkout's root, the pointer measured from `against` or HEAD.
	| { id?: string; type: "get_git_submodule"; path: string; against?: string }
	// One file of that expansion: across the pointer move (`pointer`), else against the submodule's HEAD.
	| {
			id?: string;
			type: "get_git_submodule_diff";
			submodule: string;
			path: string;
			pointer?: boolean;
			against?: string;
	  }
	// Pins the repository's base (`momo.baseRef` in its config); null goes back to the automatic one.
	| { id?: string; type: "git_set_base"; base: string | null }
	| {
			id?: string;
			type: "worktree_create";
			name: string;
			baseCwd?: string;
			/** null uses the target repository's worker base. Otherwise HEAD (default), default, or an explicit ref. */
			baseRef?: string | null;
			branchPrefix?: string;
			/**
			 * The exact branch the worktree gets instead of `<branchPrefix><name>` (Autopilot's picker, a Linear issue's
			 * `branchName`): `new` cuts it at the create's base, `local` checks out an existing local branch, `reuse` takes
			 * the local branch when it exists and cuts it otherwise (a work item started again), `remote` tracks
			 * `<remote>/<name>`. Never renamed with a suffix; a name that cannot be used fails.
			 */
			branch?: { name: string; mode: "new" | "local" | "remote" | "reuse"; remote?: string; from?: string };
			/** One per dialog opening: a retried request (an answer lost on the way) gets the same worktree, never a second one. */
			requestId?: string;
			/** A preset of the repository's `.momo/sparse`: only its folders are checked out. */
			sparse?: string;
			/** False: no seed or setup hook now; the caller runs `worktree_prepare` as its own step. */
			prepare?: boolean;
	  }
	// `force` approves exactly the work `worktree_removal_preview` pinned when the close dialog opened.
	| {
			id?: string;
			type: "worktree_remove";
			path: string;
			force?: boolean;
			branch?: string;
			approvedIdentity?: RemovalIdentity;
			approvedWork?: RemovalWork;
	  }
	// What a forced close would remove, read when the close dialog opens (`{identity, work}`).
	| { id?: string; type: "worktree_removal_preview"; path: string; branch?: string }
	// The worktree dialog fetches the remote default branch when it opens, so a `default`-based create finds it fresh.
	| { id?: string; type: "worktree_prefetch"; baseCwd?: string }
	// The seed and setup hook of a worktree `worktree_create {prepare: false}` made (`RpcWorktreePrepared`).
	| { id?: string; type: "worktree_prepare"; baseCwd: string; path: string; requestId?: string }
	// The repository's sparse checkout presets (`RpcSparsePreset[]`).
	| { id?: string; type: "worktree_sparse_presets"; baseCwd?: string }
	// A setup hook drafted from another tool's config, when the repository has none (`RpcSetupDraft | null`).
	| { id?: string; type: "worktree_setup_draft"; baseCwd?: string }
	// Saves the person's setup hook in the main checkout; refused (`setup_exists`) over an existing one.
	| { id?: string; type: "worktree_setup_save"; baseCwd?: string; text: string }
	// A short name for a new task from its first prompt, by the session's title model (`{title: string | null}`).
	| { id?: string; type: "worktree_name_suggest"; text: string }
	// The tab's own placeholder branch renamed while never published (`{branch: string | null}`, FS91).
	| { id?: string; type: "worktree_rename_branch"; from: string; to: string }
	// Orphaned worktrees: Momo-made linked worktrees no open session uses, listed for the repository of the tab's
	// cwd; removal re-checks everything and only takes a landed or untouched one (`LocalCommandError` codes
	// `not_orphan`, `not_removable`).
	| { id?: string; type: "get_orphan_worktrees" }
	| { id?: string; type: "remove_orphan_worktree"; path: string }
	// Worktrees disk care saved and removed (src/main/disk/saved-worktrees.ts), for the repository of the tab's cwd;
	// a restore puts the folder, its branch, its uncommitted work and its private archive back (`LocalCommandError`
	// codes `not_saved`, `path_exists`).
	| { id?: string; type: "get_saved_worktrees" }
	| { id?: string; type: "restore_saved_worktree"; savedId: string }
	// omp's `worktree.onStart` / `worktree.onExit` as the live session resolves them (omp 18.8.6+).
	| { id?: string; type: "worktree_lifecycle_settings" }
	// Pull requests (PR Center, plan/21). pr_diff is per-file (lazy), pr_draft
	// is a model call, pr_checkout lands the PR in a worktree (plan/20 scheme).
	| { id?: string; type: "pr_repo" }
	// `background`: an automatic re-read (core `gh/gate.rs` holds it behind GitHub's rate limit and pace).
	| {
			id?: string;
			type: "pr_list";
			state?: "open" | "closed" | "merged" | "all";
			limit?: number;
			view?: RpcPrListView;
			filter?: RpcPrListFilter;
			background?: boolean;
	  }
	| { id?: string; type: "pr_get"; number: number; background?: boolean }
	| { id?: string; type: "pr_diff"; number: number; path: string }
	| { id?: string; type: "pr_draft"; base?: string; head?: string }
	| { id?: string; type: "pr_create"; title: string; body: string; base?: string; head?: string; draft?: boolean }
	| { id?: string; type: "pr_checkout"; number: number }
	| { id?: string; type: "pr_merge"; number: number; method: RpcPrMergeMethod; deleteBranch?: boolean }
	| { id?: string; type: "pr_review"; number: number; event: RpcPrReviewEvent; body: string }
	| { id?: string; type: "pr_comment"; number: number; body: string }
	| { id?: string; type: "pr_comments"; number: number }
	| { id?: string; type: "pr_edit"; number: number; title?: string; body?: string; base?: string }
	// Agents › GitHub over gh (src/main/local/git/github.ts; contract src/shared/github.ts).
	| { id?: string; type: "github"; request: GithubRequest; background?: boolean }
	// Agents › GitHub › GitLab over glab (src/main/local/git/gitlab.ts; contract src/shared/gitlab.ts).
	| { id?: string; type: "gitlab"; request: GitlabRequest }
	// What a web page says about itself, for a conversation link's hover card (core `webPeek.get`,
	// native/momo/crates/base/src/web_peek.rs: https only, public addresses only, 5 s, 256 KiB).
	| { id?: string; type: "web_peek"; url: string }
	// Source control in the Changes panel (src/main/local/git/scm.ts): plain git
	// mutations on the session checkout; git_commit_message runs stock
	// `omp commit --dry-run` and never commits.
	| { id?: string; type: "git_stage"; paths: string[] | "all" }
	| { id?: string; type: "git_unstage"; paths: string[] | "all" }
	| { id?: string; type: "git_discard"; paths: string[] }
	| { id?: string; type: "git_commit"; message: string; amend?: boolean }
	| { id?: string; type: "git_commit_message" }
	| { id?: string; type: "git_last_commit_message" }
	| { id?: string; type: "git_undo_commit" }
	// `rebase`: how a Pull joins a branch that diverged from its upstream (the diverged-pull choice); none = git's config.
	| { id?: string; type: "git_remote"; action: "push" | "pull" | "fetch" | "sync"; rebase?: boolean }
	| { id?: string; type: "git_stash"; action: "push" | "pop"; message?: string }
	| { id?: string; type: "git_operation"; action: "continue" | "skip" | "abort" }
	// `git rebase --autostash <base>`: the Changes panel's "Rebase onto base" (core scm.rs rebase_onto).
	| { id?: string; type: "git_rebase_onto"; base: string }
	// One conflicted file of a stopped operation: keep HEAD's side, the incoming side, or both, then stage it.
	| { id?: string; type: "git_resolve_conflict"; path: string; side: "ours" | "theirs" | "both" }
	| { id?: string; type: "git_branches" }
	| {
			id?: string;
			type: "git_branch";
			action: "switch" | "create" | "rename" | "delete" | "merge";
			name: string;
			newName?: string;
			base?: string;
			force?: boolean;
	  }
	// `branch`: "--all" for every ref's history, one branch name, or none for HEAD's.
	| { id?: string; type: "git_log"; limit?: number; skip?: number; query?: string; branch?: string }
	| { id?: string; type: "git_commit_detail"; sha: string }
	| { id?: string; type: "git_commit_diff"; sha: string; path: string }
	| {
			id?: string;
			type: "git_history_action";
			/** `move_earlier`/`move_later` swap the commit with its parent / its child on HEAD's line (C77). */
			action:
				| "checkout"
				| "branch"
				| "cherry_pick"
				| "revert"
				| "reset"
				| "tag"
				| "delete_tag"
				| "move_earlier"
				| "move_later";
			sha: string;
			mode?: "soft" | "mixed" | "hard";
			name?: string;
	  };

// ============================================================================
// RPC Responses (omp stdout → GUI)
// ============================================================================

export interface RpcResponseSuccess {
	id?: string;
	type: "response";
	command: string;
	success: true;
	data?: unknown;
}

/** Only this host can attest the call never reached a model; JSON from an omp or a peer cannot carry it. */
export const MODEL_NOT_STARTED = Symbol("modelNotStarted");

export function modelNotStarted<const T extends object>(result: T): T {
	return Object.defineProperty(result, MODEL_NOT_STARTED, { value: true });
}

export interface RpcResponseError {
	id?: string;
	type: "response";
	command: string;
	success: false;
	[MODEL_NOT_STARTED]?: true;
	error: string;
	code?: string;
	/**
	 * Optional structured details for machine-handled failures. Defined codes:
	 * `session_owned_elsewhere` (F-OWN switch_session refusal) carries
	 * `{ ownerTabId: string; ownerWinId: number }`.
	 */
	data?: unknown;
}

// ============================================================================
// Session Report Results (/context /share /jobs parity)
// ============================================================================

/** Provider-anchored token breakdown, mirroring the agent's ContextUsageBreakdown. */
export interface RpcContextUsageBreakdown {
	contextWindow: number;
	anchored: boolean;
	usedTokens: number;
	systemPromptTokens: number;
	systemToolsTokens: number;
	systemContextTokens: number;
	/** Context files (AGENTS.md, CLAUDE.md, …); not part of `systemContextTokens`. */
	instructionFilesTokens: number;
	skillsTokens: number;
	messagesTokens: number;
}

/** get_context_report result. `contextWindow` 0 (and `model` empty) = no model selected. */
export interface RpcContextReportResult {
	breakdown?: RpcContextUsageBreakdown;
	contextWindow: number;
	model: string;
	/** Stock's `getPromptCacheStatus()` when it was read; absent on an omp without it or when it knows no entry. */
	promptCache?: RpcPromptCacheStatus;
}

/**
 * What the next request finds in the prompt cache, as stock computes it (pi-tui `status-line/host` `PromptCacheStatus`,
 * the TUI's `cache` segment): the GUI only words it, never judges expiry itself.
 */
export interface RpcPromptCacheStatus {
	state: "warm" | "cold";
	/** Why it is cold (`expired`, `model`, `tools`, …); absent while warm. */
	reason?: { kind: string; at?: number };
	/** Read off a reopened transcript, not a response this omp saw. */
	inferred: boolean;
	/** Send time of the last request that read or wrote the entry. */
	touchedAt: number;
	/** Lifetime after the last touch; absent when the provider never expires the entry. */
	ttlMs?: number;
	warming?: { state: "scheduled" | "refreshing" | "inactive" };
}

/** Context inspector categories: stock's five, tools split by source, context files out of system context. */
export type RpcContextCategory =
	| "systemPrompt"
	| "systemContext"
	| "memoryFiles"
	| "builtinTools"
	| "mcpTools"
	| "extensionTools"
	| "skills"
	| "messages";

/** One entry of get_context_inspect: a tool, skill, context file, system prompt block or message. */
export interface RpcContextEntry {
	/** Pass to get_context_entry for the text. */
	id: string;
	category: RpcContextCategory;
	label: string;
	/** Stock message role, for `messages` entries. */
	role?: string;
	/** Estimated with the session's tokenizer. */
	tokens: number;
	/** An xd:// mounted tool: only its name is in the prompt until it is used. */
	deferred?: true;
}

/** get_context_inspect result (bridge context-inspect.ts). Category totals are stock's anchored figures. */
export interface RpcContextInspectResult {
	model: string;
	contextWindow: number;
	usedTokens: number;
	anchored: boolean;
	categories: Record<RpcContextCategory, number>;
	entries: RpcContextEntry[];
}

/** get_context_entry result: the entry's text as the provider gets it, capped at 32k characters. */
export interface RpcContextEntryPreview {
	text: string;
	totalChars: number;
	truncated: boolean;
}

/** share_session result. `truncated` rides only when content was trimmed to fit the share budget. */
export interface RpcShareSessionPreview {
	/** The local preview already reflects upload size limits. */
	truncated?: boolean;
	snapshotId: string;
	preview: string;
	serverUrl: string;
	store: "blob" | "gist";
	redactionEnabled: boolean;
}

export interface RpcShareSessionResult {
	url: string;
	truncated?: boolean;
}

/** Provenance of one active tool (get_active_tools). Plugin-shipped tools surface as `extension`. */
export type RpcToolSource = "builtin" | "mcp" | "extension" | "plugin";

export interface RpcActiveTool {
	name: string;
	description?: string;
	source: RpcToolSource;
}

/** Result of get_active_tools: active top-level tools, then xd:// mounted entries. */
export interface RpcActiveToolsResult {
	tools: RpcActiveTool[];
}

/** Result of reload_plugins: post-reload inventory counts. */
export interface RpcReloadPluginsResult {
	plugins: number;
	skills: number;
	commands: number;
}

/** Result of set_force_tool / get_force_tool: the pending forced tool, or null. */
export interface RpcForceToolState {
	tool: string | null;
}

/** One async background job, as carried by the agent's job snapshot. */
export interface RpcAsyncJobItem {
	id: string;
	type: "bash" | "task" | "eval";
	status: "running" | "completed" | "failed" | "cancelled";
	label: string;
	/** Epoch ms when the job started. */
	startTime: number;
	endedAt?: number;
	agentId?: string;
	cancellationPending?: boolean;
	resultPreview?: string;
	errorPreview?: string;
	previewTruncated?: boolean;
}

/**
 * One row of the jobs tree. A job row's `cancellable` is stock's rule (the session's agent owns the job); an agent
 * row heads a subagent whose task job is no longer listed. `depth` 0 is the session's own level.
 */
export type RpcJobRow =
	| { kind: "job"; job: RpcAsyncJobItem; depth: number; cancellable: boolean }
	| { kind: "agent"; agentId: string; depth: number };

/** get_jobs result: the session's jobs and its subagents' as stock's tree rows (`/jobs` order and nesting). */
export interface RpcJobsResult {
	rows: RpcJobRow[];
}

export type RpcResponse = RpcResponseSuccess | RpcResponseError;

export type RpcDebugAction =
	| "launch"
	| "attach"
	| "set_breakpoint"
	| "remove_breakpoint"
	| "set_instruction_breakpoint"
	| "remove_instruction_breakpoint"
	| "data_breakpoint_info"
	| "set_data_breakpoint"
	| "remove_data_breakpoint"
	| "continue"
	| "step_over"
	| "step_in"
	| "step_out"
	| "pause"
	| "evaluate"
	| "stack_trace"
	| "threads"
	| "scopes"
	| "variables"
	| "disassemble"
	| "read_memory"
	| "write_memory"
	| "modules"
	| "loaded_sources"
	| "custom_request"
	| "output"
	| "terminate"
	| "sessions";

export interface RpcDebugParams {
	action: RpcDebugAction;
	program?: string;
	args?: string[];
	adapter?: string;
	cwd?: string;
	file?: string;
	line?: number;
	function?: string;
	name?: string;
	condition?: string;
	hit_condition?: string;
	expression?: string;
	context?: string;
	frame_id?: number;
	scope_id?: number;
	variable_ref?: number;
	pid?: number;
	port?: number;
	host?: string;
	levels?: number;
	memory_reference?: string;
	instruction_reference?: string;
	instruction_count?: number;
	instruction_offset?: number;
	count?: number;
	data?: string;
	data_id?: string;
	access_type?: "read" | "write" | "readWrite";
	command?: string;
	arguments?: Record<string, unknown>;
	offset?: number;
	resolve_symbols?: boolean;
	allow_partial?: boolean;
	start_module?: number;
	module_count?: number;
	timeout?: number;
}

export type RpcLivePhase = "connecting" | "listening" | "working" | "speaking" | "muted" | "error";

/** Live session phase change. */
export interface RpcLivePhaseFrame {
	type: "live_phase";
	phase: RpcLivePhase;
}

/** Microphone/speaker RMS in [0, 1], at most one frame per 100 ms. */
export interface RpcLiveLevelsFrame {
	type: "live_levels";
	input: number;
	output: number;
}

/** Incremental (`final: false`) or final transcript of one realtime turn; coalesce on `role` + `turn`. */
export interface RpcLiveTranscriptFrame {
	type: "live_transcript";
	role: "user" | "assistant";
	turn: number;
	text: string;
	final: boolean;
}

/** Emitted exactly once per live session when it has ended; `error` carries the failure cause. */
export interface RpcLiveEndFrame {
	type: "live_end";
	error?: string;
}

export type RpcLiveFrame = RpcLivePhaseFrame | RpcLiveLevelsFrame | RpcLiveTranscriptFrame | RpcLiveEndFrame;

export const LIVE_FRAME_TYPES: ReadonlySet<string> = new Set<RpcLiveFrame["type"]>([
	"live_phase",
	"live_levels",
	"live_transcript",
	"live_end",
]);

/** One question/answer turn of a `/btw` side-question topic. */
export interface BtwHistoryTurn {
	question: string;
	answer: string;
	status: "running" | "complete" | "cancelled" | "error" | "interrupted";
	createdAt: number;
	updatedAt: number;
	error?: string;
}

/** A `/btw` topic: its first turn plus any follow-ups, shared with the TUI's BTW history. */
export interface BtwHistoryRecord extends BtwHistoryTurn {
	id: string;
	leafId: string | null;
	followUps?: readonly BtwHistoryTurn[];
}

/** Text appended to the running side question's latest answer. */
export interface RpcBtwDeltaFrame {
	type: "btw_delta";
	recordId: string;
	delta: string;
}

/** Full side-question record on every lifecycle change; the last one per id wins. */
export interface RpcBtwRecordFrame {
	type: "btw_record";
	record: BtwHistoryRecord;
}

export type RpcBtwFrame = RpcBtwDeltaFrame | RpcBtwRecordFrame;

export const BTW_FRAME_TYPES: Record<string, true> = {
	btw_delta: true,
	btw_record: true,
} satisfies Record<RpcBtwFrame["type"], true>;

export interface RpcLiveStartResult {
	voice: string;
}

export interface RpcLiveMuteResult {
	muted: boolean;
}

// ============================================================================
// Queue Management (get_queue / queue_edit / queue_remove / queue_move / queue_clear)
// ============================================================================

/**
 * One user-restorable queued message surfaced by get_queue. `id` is the
 * stable per-entry queue id assigned at enqueue time, valid for queue
 * operations until the entry is consumed or removed. `editable` distinguishes
 * plain user prompts from structured command payloads.
 */
export interface RpcQueuedMessage {
	id: string;
	text: string;
	images?: ImageContent[];
	editable: boolean;
	timestamp: number;
}

/** get_queue result: both lanes in visible execution order. */
export interface RpcGetQueueResult {
	steering: RpcQueuedMessage[];
	followUp: RpcQueuedMessage[];
}

/** queue_move result: the entry's lane and final visible index. */
export interface RpcQueueMoveResult {
	lane: "steering" | "followUp";
	index: number;
}

/** One queued message stock handed back: its chip text and attached images. */
export interface RpcRestoredQueuedMessage {
	text: string;
	images?: ImageContent[];
}

/** Stock `remove_queued_message` result. */
export interface RpcRemoveQueuedMessageResult {
	removed: boolean;
	images?: ImageContent[];
	/** The removal happened, but the images exceeded the transport limit. */
	imagesDropped?: true;
}

/** Stock `promote_queued_message` result. */
export interface RpcPromoteQueuedMessageResult {
	promoted: boolean;
}

/** Stock `abort_and_restore_queue` result: the withdrawn user input, oldest first. */
export interface RpcAbortAndRestoreQueueResult {
	steering: RpcRestoredQueuedMessage[];
	followUp: RpcRestoredQueuedMessage[];
	/** Every entry's images were omitted to fit the transport limit. */
	imagesDropped?: true;
	/** Only an oldest-first prefix (steering, then follow-ups) fit the transport limit. */
	truncated?: true;
}

// ============================================================================
// Domain inspection results (read-only)
// ============================================================================

/** A discoverable skill with its session enable state. */
export interface RpcSkillInfo {
	name: string;
	description: string;
	/** "<provider>:<level>", e.g. "native:project", "claude:user". */
	source: string;
	enabled: boolean;
	location: string;
	provider: string;
	providerName: string;
	level: "user" | "project" | "native";
	managed: boolean;
	hidden: boolean;
}
export interface RpcSkillsResult {
	skills: RpcSkillInfo[];
}
export interface RpcSkillDetail extends RpcSkillInfo {
	body: string;
}

/** A discovered pre/post tool hook. */
export interface RpcHookInfo {
	/** Stable id used by `disabledExtensions`: "hook:<type>:<tool>:<name>". */
	id: string;
	name: string;
	/** Hook event: "<pre|post>:<tool>", e.g. "pre:bash". */
	event: string;
	enabled: boolean;
	source: string;
	path: string;
}
export interface RpcHooksResult {
	hooks: RpcHookInfo[];
}
/**
 * Instruction files stock loads into the system prompt, one row per stock
 * disable id `context-file:<level>:<basename>` (it covers every file of that
 * name at that level, listed in `files`).
 */
export interface RpcContextFileInfo {
	id: string;
	name: string;
	level: "user" | "project";
	enabled: boolean;
	files: { path: string; provider: string }[];
}
export interface RpcContextFilesResult {
	files: RpcContextFileInfo[];
}

/** A configured or discovered MCP server with live connection state. */
export interface RpcMcpServerInfo {
	name: string;
	transport: "stdio" | "http" | "sse" | "unknown";
	status: "connected" | "connecting" | "disconnected";
	toolCount: number;
	enabled: boolean;
	authed: boolean;
	/** Config provenance (C1). */
	scope?: "user" | "project";
	/** stdio only. */
	command?: string;
	/** http/sse only. */
	url?: string;
	/** The last connection failure this session saw (cleared when it connects). */
	lastError?: string;
	/** `required` also when the server answered the last connect with an OAuth challenge (HTTP 401). */
	authState?: "none" | "authorized" | "expired" | "required";
	/** Why the server is not used (only while `enabled` is false). */
	offReason?: McpOffReason;
	/** omp's own config declares it and another tool's user config does too (the copy `adopt` made, or by hand). */
	alsoIn?: string;
	/**
	 * A tab on another backend (Claude Code, Codex CLI, Antigravity): whether that backend hands the server to its agent
	 * (from its next turn on), else why not. `status` is then what a live test showed, not this session's connection.
	 */
	session?: RpcSessionMcpServer & { backend: string };
}
/** Why a tab on another backend leaves a server out (`agent::user_mcp` `UserMcpSkip::code`). */
export type RpcSessionMcpSkip =
	| "reserved"
	| "disabled"
	| "not_allowed"
	| "sign_in_needed"
	| "sign_in_expired"
	| "credential_sealed"
	| "command_value"
	| "invalid"
	| "unsupported";
export interface RpcSessionMcpServer {
	name: string;
	/** The backend hands it to its agent. */
	passed: boolean;
	transport?: "stdio" | "http" | "sse";
	reason?: RpcSessionMcpSkip;
}
export interface RpcSessionMcpResult {
	/** The tab's backend (`claude_code`, `codex`, `antigravity`, …). */
	backend: string;
	servers: RpcSessionMcpServer[];
}
export interface RpcMcpServersResult {
	servers: RpcMcpServerInfo[];
}

/** Input for adding an MCP server (C1 wizard). */
export interface RpcMcpServerInput {
	transport: "stdio" | "http" | "sse";
	command?: string;
	args?: string[];
	env?: Record<string, string>;
	url?: string;
	headers?: Record<string, string>;
	timeoutMs?: number;
}

/** One plugin listed by marketplace_action list_available (cache-backed). */
export interface RpcMarketplacePluginInfo {
	name: string;
	description?: string;
	version?: string;
	installed: boolean;
	/** Catalog metadata; each field is absent when the catalog entry omits it. */
	author?: string;
	license?: string;
	repository?: string;
	homepage?: string;
	category?: string;
	tags?: string[];
}

/** Plugin detail for the config editor (C1). Secret values are never included in `values`. */
export interface RpcPluginDetail {
	id: string;
	enabled: boolean;
	features: Array<{ id: string; description?: string; enabled: boolean }>;
	settingsSchema?: unknown;
	values: Record<string, unknown>;
	/** Keys with persisted values, including write-only secret settings. */
	configuredKeys: string[];
}

/** An installed plugin (npm package or marketplace install). */
export interface RpcPluginInfo {
	name: string;
	marketplace: string;
	enabled: boolean;
	version: string;
	id?: string;
	scope?: "user" | "project";
	shadowedBy?: "project";
}
export interface RpcPluginsResult {
	plugins: RpcPluginInfo[];
}

/** One session workspace root. Exactly one entry — the session cwd — is primary. */
export interface RpcWorkspaceDirectory {
	path: string;
	primary: boolean;
}

/**
 * Result of get_directories / add_directory / remove_directory: the session's
 * workspace roots, primary (cwd) first, additional directories in order.
 */
export interface RpcWorkspaceDirectoriesResult {
	directories: RpcWorkspaceDirectory[];
}

/**
 * Result of get_git_status: footer git segment state for the session cwd.
 * `isRepo` false outside a repository (counts zeroed, branch null).
 */
/** Result of get_git_fingerprint: changes whenever the checkout's `get_git_changes` answer may have. */
export interface RpcGitFingerprint {
	fingerprint: string;
}

/** Net changes from the current HEAD to this checkout, including untracked files. */
/**
 * A changed path that is a submodule: `from` the commit the base records, `to` the one checked out (else the index's);
 * a moved pointer is `from !== to`, apart from tracked (`modified`) or untracked files changed inside it.
 */
export interface RpcGitSubmoduleMark {
	from: string | null;
	to: string | null;
	modified: boolean;
	untracked: boolean;
	/** Checked out; an uninitialized submodule has no files to list. */
	initialized: boolean;
}

export interface RpcGitChanges {
	isRepo: boolean;
	root: string | null;
	base: string | null;
	files: {
		path: string;
		oldPath?: string;
		status: string;
		added?: number;
		removed?: number;
		submodule?: RpcGitSubmoduleMark;
	}[];
	truncated: boolean;
	/** Branch, upstream and in-progress operation of the checkout, for the source-control header. */
	head?: RpcGitHead;
}

/** `get_git_compare`: the checkout against its base, from the merge-base (`base`), committed and uncommitted alike. */
export interface RpcGitCompare extends RpcGitChanges {
	/** The ref compared against (`origin/main`). */
	baseRef: string;
	/** Why this base: the repository's pick, the branch's upstream (another branch), or the remote's default branch. */
	source: "pinned" | "upstream" | "default";
	/** The repository's pick, also when it no longer resolves. */
	pinned?: string;
	/** HEAD the range was read at. */
	headOid: string;
	/** Commits HEAD has that the base lacks, and the reverse. */
	ahead: number;
	behind: number;
	/** Files that would conflict when the base's commits come in (`merge-tree`, only when both sides moved). */
	conflicts: string[];
}

/** `get_git_image`: the before side of a changed picture as a data URL; null when that commit holds no such picture. */
export interface RpcGitImage {
	before: string | null;
}

/** `get_git_submodule`: a changed submodule's pointer move and its own uncommitted files. */
export interface RpcGitSubmodule {
	/** `/`-separated, relative to the checkout's root. */
	path: string;
	initialized: boolean;
	from: string | null;
	to: string | null;
	/** The files the pointer move changes (`from..to` inside the submodule). */
	pointer: RpcGitChanges["files"];
	/** The pointer names a commit the submodule does not have (not fetched, or not checked out). */
	pointerUnavailable: boolean;
	/** Uncommitted changes inside the submodule. */
	files: RpcGitChanges["files"];
	truncated: boolean;
}

/** `get_nested_repos`: repository folders relative to the tab's, shallow first; `truncated` when the walk stopped early. */
export interface RpcNestedRepos {
	repos: string[];
	truncated: boolean;
}

/** `get_git_unlanded`: what a branch has not landed in the default branch yet (git/unlanded.ts). */
export interface RpcGitUnlanded {
	branch: string;
	/** The default branch's short name (`main`). */
	target: string;
	files: RpcGitChanges["files"];
	truncated: boolean;
}

export interface RpcGitHead {
	/** Current branch, or null on a detached HEAD. */
	branch: string | null;
	/** `remote/branch` the branch tracks, or null when it has none. */
	upstream: string | null;
	ahead: number;
	behind: number;
	/** A merge, rebase, cherry-pick or revert that stopped and waits for continue/abort. */
	operation: "merge" | "rebase" | "cherry-pick" | "revert" | null;
	/** Entries in `git stash list`. */
	stashes: number;
	/** Whether the repository has at least one remote to push to. */
	hasRemote: boolean;
}

/** git_remote result: what the push/pull/fetch did, as git printed it. */
export interface RpcGitRemoteResult {
	/** The branch push published with `--set-upstream` (no upstream before). */
	published?: string;
	output: string;
}

/** git_branch merge / git_operation / git_history_action results that may stop on conflicts. */
export interface RpcGitMutationResult {
	conflicts: number;
}

/** git_rebase_onto result: where it stopped, and whether the uncommitted work it set aside stayed in the stash. */
export interface RpcGitRebased {
	conflicts: number;
	autostashKept: boolean;
}

export interface RpcGitBranch {
	/** Short ref name: `main`, or `origin/main` for a remote-tracking branch. */
	name: string;
	remote: boolean;
	current: boolean;
	upstream: string | null;
	/** Another worktree that has this branch checked out (absolute path). */
	worktree: string | null;
	sha: string;
	/** Committer date, epoch seconds. */
	date: number;
}

export interface RpcGitCommit {
	sha: string;
	shortSha: string;
	author: string;
	/** Author date, epoch seconds. */
	date: number;
	subject: string;
	/** Branch and tag names pointing here (`git log %D`, `HEAD -> ` stripped). */
	refs: string[];
	tags: string[];
	/** Parent commits (`%P`): one for a plain commit, two or more for a merge, none for a root. */
	parents: string[];
}

export interface RpcGitLog {
	commits: RpcGitCommit[];
	/** More commits exist past this page. */
	more: boolean;
	/** Web URL of a commit on the hosted remote, with `{sha}` to substitute; null without one. */
	commitUrl: string | null;
}

export interface RpcGitCommitDetail extends RpcGitCommit {
	body: string;
	files: { path: string; oldPath?: string; status: string; added?: number; removed?: number }[];
}

/** `get_git_blame`: each commit once, and per line (`lines[i]` is line `i + 1`) the index of the one that last changed it. */
export interface RpcGitBlame {
	commits: {
		sha: string;
		shortSha: string;
		author: string;
		/** Author time, epoch milliseconds. */
		date: number;
		summary: string;
		/** The working tree's own change, not committed yet. */
		uncommitted: boolean;
	}[];
	lines: number[];
	/** The file is longer than the lines answered. */
	truncated: boolean;
}

export interface RpcGitDiff {
	path: string;
	diff: string;
	kind: "text" | "binary" | "large" | "symlink" | "directory";
	truncated: boolean;
}

export interface RpcGitStatus {
	/** Commits ahead of upstream. Older paired hosts omit this count. */
	ahead?: number;
	isRepo: boolean;
	branch: string | null;
	staged: number;
	unstaged: number;
	untracked: number;
}

/** What `.worktreeinclude` copied into a new worktree (`src/main/local/git/worktree-seed.ts`). */
export interface WorktreeSeedReport {
	copied: number;
	bytes: number;
	/** The filesystem cloned the files (reflink), so only the file count bounded the seed, not its bytes. */
	cloned: boolean;
	/** Matches left out: `not_ignored` (tracked or not ignored), `budget`, `symlink_outside`, `exists`, a refused pattern. */
	skipped: { path: string; reason: string }[];
}

/** The repository's `.momo/worktree-setup` run in a new worktree; a failure never undoes the worktree. */
export interface WorktreeSetupReport {
	script: string;
	ok: boolean;
	exitCode: number | null;
	timedOut: boolean;
	durationMs: number;
	logPath: string;
	outputTail: string;
}

/** Result of worktree_create: the materialized worktree + its new branch + the repo it forked from. */
export interface RpcWorktreeCreateResult {
	path: string;
	branch: string;
	baseCwd: string;
	/** Present when the repo has a `.worktreeinclude`. */
	seed?: WorktreeSeedReport;
	/** Present when the repo has a `.momo/worktree-setup`. */
	setup?: WorktreeSetupReport;
	/** Present for base `default`: what fetching the remote default branch first brought, or why it could not. */
	base?: WorktreeBaseFetch;
}

/** worktree_prepare: what the seed and the setup hook did (each absent when the repository has neither file). */
export type RpcWorktreePrepared = Pick<RpcWorktreeCreateResult, "seed" | "setup">;

/** worktree_sparse_presets: one `[name]` of the repository's `.momo/sparse` and its folders. */
export interface RpcSparsePreset {
	name: string;
	folders: string[];
}

/**
 * worktree_setup_draft: a setup hook drafted from another tool's config (`source`, read from `file` in the main
 * checkout): its `commands`, and the hook's text for the computer it would run on, saved as `script`.
 */
export interface RpcSetupDraft {
	source: string;
	file: string;
	commands: string[];
	script: string;
	text: string;
}

/** `ref`: `origin/<default>`; `behind`: commits the fetch brought (`subjects`: the newest three); `fetched` false when a fetch under 30 s old was reused or it failed. */
export interface WorktreeBaseFetch {
	ref: string;
	fetched: boolean;
	behind: number;
	subjects: string[];
	error?: string;
}

/**
 * `landed`: its branch's work is in the parent's HEAD or upstream (ancestry, or a squash/rebase that left nothing new);
 * `untouched`: the branch has no commit of its own; `unlanded`: commits nothing holds; `dirty`: uncommitted or
 * untracked files (wins over the others).
 */
export type OrphanWorktreeState = "landed" | "untouched" | "unlanded" | "dirty";

/** One linked worktree no open session uses (get_orphan_worktrees). */
export interface RpcOrphanWorktree {
	/** Real path of the linked worktree. */
	path: string;
	/** Null: detached HEAD. */
	branch: string | null;
	/** The primary checkout. */
	repo: string;
	state: OrphanWorktreeState;
	/** Landed by content (squash merge, rebase, cherry-pick), not by ancestry. */
	squashed?: true;
	/** Commits of its own not in the base (0 when landed/untouched). */
	commitsAhead: number;
	/** Tracked changes + untracked files. */
	dirtyFiles: number;
	/** Last commit time of its HEAD (epoch ms). */
	modifiedAt: number;
}

/** get_orphan_worktrees: the worktree root and what lives there for the calling tab's repository, newest first. */
export interface RpcOrphanWorktrees {
	root: string;
	worktrees: RpcOrphanWorktree[];
}

/**
 * What became of a session branch's copy on origin when its worktree or merge went (`drop_landed_remote` in the core's
 * `git/branches.rs`): deleted because its tip is in `origin/<base>` (by ancestry or by content), or kept and why;
 * `message` says it in one sentence that names the branch.
 */
export interface RpcRemoteCopy {
	outcome: "deleted" | "not-landed" | "moved" | "base" | "no-base" | "refused" | "failed";
	message: string;
}

/**
 * A safe removal of a session's or an orphaned worktree (`removeSafeWorktree`, remove_orphan_worktree): the worktree is
 * gone; `branch-kept` when its branch stayed (asked to, or it moved meanwhile). `remote`: what became of the branch's
 * copy on origin, absent when origin holds none.
 */
export interface RpcSafeRemoval {
	removal: "removed" | "branch-kept";
	remote?: RpcRemoteCopy;
}

/** web_peek: a page's `<title>` (or `og:title`), `og:description`/`description` and `og:site_name`; null when it names none. */
export interface RpcWebPeek {
	title: string | null;
	description: string | null;
	siteName?: string;
}

/** pr_repo: gh availability + the session cwd's GitHub repo, or the typed reason it's unusable. */
/** Where a checkout's pull requests live (core `forge/`); absent means GitHub. */
export type RpcPrProvider = "github" | "gitlab" | "gitea" | "bitbucket" | "azure-devops";

export type RpcPrRepo =
	| { available: true; repo: string; defaultBranch: string | null; provider?: RpcPrProvider }
	| {
			available: false;
			reason:
				| "gh_missing"
				| "gh_unauthenticated"
				| "not_a_repo"
				| "no_github_remote"
				// Another host: its sign-in is missing or refused, the account may not read it, or glab is not installed.
				| "host_unauthenticated"
				| "host_forbidden"
				| "glab_missing";
			provider?: RpcPrProvider;
			/** The host's own account of the refusal (which variable to set); never a token. */
			detail?: string;
	  };

/** pr_list row: one PR with rollup CI counts. */
export interface RpcPrListItem {
	number: number;
	title: string;
	url: string;
	isDraft: boolean;
	authorLogin: string;
	headRefName: string;
	baseRefName: string;
	additions: number;
	deletions: number;
	updatedAt: string;
	reviewDecision: string | null;
	checks: { success: number; failure: number; pending: number };
}

/** pr_get detail: everything rendered except per-file diff text (lazy pr_diff). */
export interface RpcPrDetail {
	number: number;
	title: string;
	url: string;
	isDraft: boolean;
	authorLogin: string;
	body: string;
	baseRefName: string;
	headRefName: string;
	mergeStateStatus: string;
	/** gh's `state`: OPEN, CLOSED or MERGED. */
	state?: string;
	additions: number;
	deletions: number;
	reviewDecision: string | null;
	files: Array<{ path: string; changeType: string; additions: number; deletions: number }>;
	checks: RpcPrCheck[];
	/** The PR's GraphQL node id (viewed marks). */
	id?: string;
	headRefOid?: string;
	/** While auto-merge is on: the method it will merge with and who turned it on. */
	autoMerge?: { method: RpcPrMergeMethod; by: string } | null;
	/** Requested reviewers: a user's login, a team's slug. */
	reviewRequests?: string[];
	assignees?: string[];
	labels?: string[];
}

/** One check of a PR's rollup. */
export interface RpcPrCheck {
	name: string;
	status: string;
	conclusion: string | null;
	/** Its details page: an Actions job's `…/actions/runs/<run>/job/<job>`, or a status's target. */
	url?: string;
	workflow?: string;
	startedAt?: string;
	completedAt?: string;
}

export type RpcPrMergeMethod = "merge" | "squash" | "rebase";
/** PR Center list view: every PR, those waiting on your review, or yours. */
export type RpcPrListView = "all" | "review" | "mine";
/** PR Center list filters past the view: gh's `--author`, `--label`, `--assignee`, `--draft`. */
export interface RpcPrListFilter {
	author?: string;
	label?: string;
	assignee?: string;
	draft?: boolean;
}
export type RpcPrReviewEvent = "approve" | "request_changes" | "comment";

export interface RpcPrComments {
	entries: Array<{
		kind: "comment" | "review" | "inline";
		author: string;
		body: string;
		createdAt: string;
		url?: string;
		/** Review verdict: APPROVED, CHANGES_REQUESTED, COMMENTED, DISMISSED. */
		state?: string;
		/** File and line an inline review comment sits on. */
		path?: string;
		line?: number;
	}>;
}

/** pr_draft / pr_create results. */
export interface RpcPrDraftResult {
	title: string;
	body: string;
}
export interface RpcPrCreateResult {
	url: string;
	number: number;
}

/** A configured marketplace source. */
export interface RpcMarketplaceInfo {
	name: string;
	source: string;
	pluginCount?: number;
}
export interface RpcMarketplacesResult {
	marketplaces: RpcMarketplaceInfo[];
}

/** A file-based prompt template. */
export interface RpcPromptTemplateInfo {
	name: string;
	description: string;
	source: string;
	argumentHint?: string;
}
export interface RpcPromptTemplatesResult {
	templates: RpcPromptTemplateInfo[];
}

export type RpcSecurityDispositionStatus = "open" | "false_positive" | "accepted_risk" | "fixed" | "wont_fix";
export type RpcSecuritySeverityLevel = "critical" | "high" | "medium" | "low" | "informational";
export type RpcSecurityTargetInput =
	| { kind: "repository" }
	| { kind: "working_tree" }
	| { kind: "ref_diff"; baseRevision: string; headRevision: string };
export interface RpcSecurityFindingInfo {
	id: string;
	scanId: string;
	title: string;
	summary: string;
	severity: RpcSecuritySeverityLevel;
	confidence: "high" | "medium" | "low";
	path?: string;
	line?: number;
	disposition: RpcSecurityDispositionStatus;
	validation: "unvalidated" | "validated" | "rejected" | "partial" | "error";
	remediation?: string;
	evidence: Array<{ label: string; explanation: string; excerpt?: string; path?: string; line?: number }>;
}
export interface RpcSecurityScanInfo {
	id: string;
	status: "planned" | "running" | "completed" | "partial" | "cancelled" | "failed";
	createdAt: string;
	completedAt?: string;
	producer: string;
	findingCount: number;
	target: {
		kind: "repository" | "scoped_path" | "ref_diff" | "working_tree" | "imported";
		displayName: string;
		revision?: string;
		baseRevision?: string;
		headRevision?: string;
	};
}
export interface RpcSecurityOperationInfo {
	operationId: string;
	planId: string;
	scanId: string;
	phase: "queued" | "preparing" | "reviewing" | "publishing" | "completed" | "partial" | "cancelled" | "failed";
	createdAt: string;
	updatedAt: string;
	findingCount: number;
	error?: string;
}
export interface RpcSecurityDashboardResult {
	enabled: boolean;
	modelReady: boolean;
	modelLabel?: string;
	repositoryRoot: string;
	revision?: string;
	scans: RpcSecurityScanInfo[];
	operations: RpcSecurityOperationInfo[];
	latest?: RpcSecurityScanResult;
}
export interface RpcSecurityScanResult {
	scan: RpcSecurityScanInfo;
	findings: RpcSecurityFindingInfo[];
}
export interface RpcSshHostInput {
	host: string;
	username?: string;
	port?: number;
	keyPath?: string;
	description?: string;
	compat?: boolean;
}
export interface RpcSshHostInfo extends RpcSshHostInput {
	name: string;
	scope: "user" | "project" | "native";
	editable: boolean;
	source: string;
	os?: "windows" | "linux" | "macos" | "unknown";
	shell?: "cmd" | "powershell" | "bash" | "zsh" | "sh" | "unknown";
	compatShell?: "bash" | "sh";
	transferShell?: "sh" | "bash" | "zsh";
}
export interface RpcSshHostsResult {
	openSshAvailable: boolean;
	hosts: RpcSshHostInfo[];
	warnings: string[];
}
export interface RpcSshTestResult {
	name: string;
	ok: boolean;
	checkedAt: string;
	os?: RpcSshHostInfo["os"];
	shell?: RpcSshHostInfo["shell"];
	compatShell?: RpcSshHostInfo["compatShell"];
	transferShell?: RpcSshHostInfo["transferShell"];
	error?: string;
	/** After a failure: OpenSSH's `-v` trace of one fresh attempt (last 200 lines), unredacted. */
	log?: string;
}
export interface RpcOmpUpdateResult {
	/** False: that computer has no omp (it runs only provider CLIs): nothing to check or update, versions empty. */
	installed?: false;
	currentVersion: string;
	latestVersion: string;
	updateAvailable: boolean;
	checkedAt: string;
	/** The user's system-installed omp CLI. */
	distribution: "system";
	/** Read from `omp update --check`; installing goes through the machine's OmpUpdater, not an RPC. */
	installStrategy: "omp-update";
}
/** One row of stock `omp plugin doctor --json` (`DoctorCheck`). */
export interface RpcDoctorCheck {
	name: string;
	status: "ok" | "warning" | "error";
	message: string;
}
export interface RpcPluginDoctorResult {
	checks: RpcDoctorCheck[];
	checkedAt: string;
}
/** One entry of stock `omp worktree list --json` (`WorktreeEntry`, cli/worktree-cli.ts). */
export interface RpcAgentWorktree {
	path: string;
	kind: "pr-checkout" | "task-isolation" | "empty" | "stray";
	parentRepo?: string;
	branch?: string;
	/** Set when stock's `omp worktree clear` would remove it. */
	orphanReason?: string;
}
/** Stock `omp worktree clear --json` (orphaned entries only, never `--all`). */
export interface RpcAgentWorktreeClear {
	removed: number;
	failed: number;
	results: { path: string; ok: boolean; error?: string }[];
}
export interface RpcAgentWorktreeList {
	entries: RpcAgentWorktree[];
}

/** A node in the session's branch tree (visual session navigation). */
export interface RpcSessionTreeNode {
	entryId: string;
	parentId: string | null;
	role: "user" | "assistant" | "system";
	textPreview: string;
	timestamp: number;
	label?: string;
	onActiveBranch: boolean;
	isLeaf: boolean;
}
export interface RpcSessionTreeResult {
	tree: RpcSessionTreeNode[];
	activeLeafId: string | null;
}

/** A UI theme's resolved colors as CSS hex strings, keyed by theme token (accent, statusLineBg, …). */
export interface RpcThemeColorsResult {
	name: string;
	colors: Record<string, string>;
}

export interface RpcGoalState {
	enabled: boolean;
	status?: string;
	objective?: string;
	tokenBudget?: number | null;
	tokensUsed?: number;
	timeUsedSeconds?: number;
	/** Momo's time limit for this goal (bridge modes/goal.ts); the goal pauses once its used time reaches it. */
	timeLimitSeconds?: number | null;
	mode?: string;
}
/** `get_next_prompt` response data. */
export type RpcNextPromptState = NextPromptState;
/** `complete_inline` response data. */
export type RpcInlineCompletion = InlineCompletion;
/** `regenerate_session_title` response data: the new title (already saved), or why there is none. */
export type RpcTitleRegeneration = TitleRegenerateResult;

// ============================================================================
// Ready Frame
// ============================================================================

export interface RpcReadyFrame {
	type: "ready";
	protocolVersion: number;
	supportedProtocolVersions: number[];
	maxFrameBytes: number;
	maxReassembledFrameBytes: number;
}

// ============================================================================
// Chunk Frame (v2 transport)
// ============================================================================

export interface RpcChunkFrame {
	type: "rpc_chunk";
	chunkId: string;
	index: number;
	count: number;
	byteLength: number;
	data: string; // base64
}

// ============================================================================
// Session State
// ============================================================================

export interface ContextUsage {
	tokens: number;
	contextWindow: number;
	percent: number;
}

/** Per-million-token rate card, as carried by the catalog model on the wire. */
export interface ModelCost {
	input?: number;
	output?: number;
	cacheRead?: number;
	cacheWrite?: number;
}

export interface ModelInfo {
	provider: string;
	id: string;
	name?: string;
	subProvider?: string | null;
	reasoning?: boolean;
	description?: string;
	/** A live route may serve through a key; it is not proof of subscription access after reopening. */
	pickerAvailability?: "account-verified" | "account-unverified" | "live-route";
	isNew?: boolean;
	isBeta?: boolean;
	isRecommended?: boolean;
	int?: number | null;
	tps?: number | null;
	/** Present on the wire (get_available_models / get_state carry full Model
	 * objects) — used by the picker to flag over-context switches. */
	contextWindow?: number | null;
	/** Below the catalog these are reported only for models with a rate card. */
	maxTokens?: number | null;
	cost?: ModelCost;
}

export interface RpcSessionState {
	backend?: import("./ipc-types").IpcAgentBackendId;
	model?: ModelInfo | null;
	/** Registered account id bound to this tab (returned by non-OMP lanes in Rust Core `get_state`). */
	accountId?: string | null;
	/**
	 * Momo's own: the person's model while stock runs the session on a stand-in (a retry fallback), read by the
	 * bridge from the session's journal (`model_choice`). The composer shows it as the chosen model and every restart
	 * starts on it; `model` stays the model that answers. Absent while `model` is the person's own.
	 */
	chosenModel?: ModelInfo | null;
	claudeApiRoute?: ClaudeApiRoute;
	thinkingLevel: ThinkingLevel | undefined;
	/** Configured selector: "auto" while auto mode is active, else the effective level. */
	thinkingConfigured?: ThinkingLevel | "auto";
	/** Configured selector reported by stock omp. */
	configuredThinkingLevel?: ThinkingLevel | "auto";
	/** Levels the active model supports (empty = no reasoning); the picker must not offer unsupported values. */
	availableThinkingLevels?: ThinkingLevel[];
	isStreaming: boolean;
	/**
	 * Momo's own, from a non-omp lane while its turn runs: the calls running now. A step's other calls without a
	 * result have not started (they run one at a time), so a window that opens the tab mid-turn shows them waiting.
	 * Absent from stock omp, whose unanswered trailing calls all run.
	 */
	runningToolCallIds?: string[];
	/**
	 * Momo's own, from a non-omp lane (core `agent/turn_state.rs`): the turn's state as the backend's events showed it,
	 * what Momo cannot do there (`unsupported`) and what the backend does not say (`unknown`, `null`). Absent from omp.
	 */
	turnState?: RpcTurnState;
	isCompacting: boolean;
	steeringMode: "all" | "one-at-a-time";
	followUpMode: "all" | "one-at-a-time";
	interruptMode: "immediate" | "wait";
	sessionFile?: string | null;
	cwd: string;
	sessionId: string;
	sessionName?: string | null;
	fastModeEnabled: boolean;
	fastModeActive: boolean;
	/** Stock `/fast` realizes a faster service tier on the active model (priority / Claude fast mode). */
	fastModeSupported?: boolean;
	/** Stock `/fast ultra` applies to the active model (OpenAI's ultrafast tier). */
	ultrafastSupported?: boolean;
	/** The active model runs on the ultrafast tier (implies `fastModeEnabled`). */
	ultrafastEnabled?: boolean;
	/** `/slow` applies to the active model (flex tier on OpenAI/Google, low priority on Claude subscriptions). */
	slowModeSupported?: boolean;
	/** `/slow` is on for the active model; always false when unsupported. */
	slowModeEnabled?: boolean;
	/** `global` (persisted config, e.g. Claude low priority) or `session` (this session's flex tier). */
	slowModeScope?: "session" | "global";
	tokensPerSecond: number | null;
	autoCompactionEnabled: boolean;
	autoRetryEnabled: boolean;
	messageCount: number;
	queuedMessageCount: number;
	/** Background jobs or deliveries can still inject a follow-up and wake the session. */
	hasPendingAsyncWork?: boolean;
	/** True only when the session is idle with no queued or pending async work. */
	isSettled?: boolean;
	todoPhases: TodoPhase[];
	/** When the todo list last changed and whether it is behind the work (bridge todo-drift.ts); absent without the bridge. */
	todoDrift?: TodoDriftState;
	systemPrompt?: string[];
	dumpTools?: ToolDump[];
	contextUsage?: ContextUsage | null;
	/** Whether a prewalk model switch is armed and waiting for the first edit/write. */
	prewalkArmed?: boolean;
	agentsPaused: boolean;
	agentsPausedAt?: number;
	/** Session kind. Absent = agent; a chat is the same full agent outside any project. */
	kind?: "chat";
}

/** Whether Momo can use a feature on a non-omp backend; `unknown`: the backend has it or not and does not say. */
export type RpcTurnSupport = "supported" | "unsupported" | "unknown";

/** A non-omp turn's state (`RpcSessionState.turnState`). */
export interface RpcTurnState {
	phase:
		| "idle"
		| "starting"
		| "thinking"
		| "responding"
		| "tool_running"
		| "awaiting_approval"
		| "compacting"
		| "rate_limited"
		| "cancelling"
		| "error"
		| "aborted";
	active: boolean;
	turnGeneration: number | null;
	turnId: string | null;
	pendingApprovals: number;
	cancelRequested: boolean;
	/** Observed compaction; `null` where the backend never reports compaction. */
	compacting: boolean | null;
	/** When the backend last confirmed a compaction finished (epoch ms). */
	lastCompactionAt: number | null;
	rateLimit: {
		code: string;
		message: string;
		/** The backend waits and retries by itself; otherwise the limit ended the turn. */
		retrying: boolean;
		retryAfterMs?: number;
		/** When the provider said the limit resets (epoch ms). */
		resetsAtMs?: number;
		atMs: number;
	} | null;
	lastError: { code: string; message: string } | null;
	lastOutcome: "completed" | "aborted" | "error" | "interrupted" | null;
	capabilities: {
		compact: RpcTurnSupport;
		autoCompaction: RpcTurnSupport;
		autoRetry: RpcTurnSupport;
		messageQueue: RpcTurnSupport;
		compactionObservable: boolean;
	};
}

/** Authoritative selector/effective pair returned after set_thinking_level. */
export interface RpcThinkingLevelState {
	thinkingLevel: ThinkingLevel | undefined;
	thinkingConfigured: ThinkingLevel | "auto" | undefined;
}

export interface ToolDump {
	name: string;
	description: string;
	parameters: unknown;
}

export interface CopyTarget {
	id: string;
	label: string;
	hint?: string;
	preview: string;
	language?: string;
	content?: string;
	copyMessage?: string;
	children?: CopyTarget[];
}

// ============================================================================
// Extension UI
// ============================================================================

export interface ExtensionAskDialogOption {
	label: string;
	description?: string;
	preview?: string;
}
export interface ExtensionAskDialogQuestion {
	id: string;
	question: string;
	header?: string;
	options: ExtensionAskDialogOption[];
	multi?: boolean;
	recommended?: number;
	/**
	 * Momo's own: Markdown the card draws above the question, before anything is picked. The bridge's ask form
	 * (resources/gui-bridge/ask-form.ts) puts an `ask` form's paragraphs, tables and pictures here; stock never sets it.
	 */
	context?: string;
	formField?: { custom: boolean; multiline: boolean; initialText: string; checked: string[] };
}
export type FormFieldAnswer = { id: string; selectedOptions: string[]; customInput?: string };
export type FormDataReply = { data: Record<string, string | number | string[]> };
export interface ExtensionAskDialogResultItem {
	id: string;
	question: string;
	options: string[];
	multi: boolean;
	selectedOptions: string[];
	customInput?: string;
	note?: string;
	timedOut?: boolean;
}
/** The ask dialog's outcome; the `ask` response maps a submit to `answers` and a chat redirect to a cancel. */
export interface ExtensionAskDialogSubmitResult {
	kind: "submit";
	results: ExtensionAskDialogResultItem[];
}
export interface ExtensionAskDialogChatResult {
	kind: "chat";
}
export type ExtensionAskDialogResult = ExtensionAskDialogSubmitResult | ExtensionAskDialogChatResult;

export interface ExtensionUISelectOptionDetail {
	description?: string;
}

export type ExtensionUIRequest =
	| {
			type: "extension_ui_request";
			id: string;
			method: "select";
			title: string;
			options: string[];
			optionDetails?: ExtensionUISelectOptionDetail[];
			timeout?: number;
	  }
	| { type: "extension_ui_request"; id: string; method: "confirm"; title: string; message: string; timeout?: number }
	| {
			type: "extension_ui_request";
			id: string;
			method: "ask";
			questions: ExtensionAskDialogQuestion[];
			timeout?: number;
	  }
	| { type: "extension_ui_request"; id: string; method: "form"; html: string; timeout?: number }
	| {
			type: "extension_ui_request";
			id: string;
			method: "input";
			title: string;
			placeholder?: string;
			timeout?: number;
	  }
	| {
			type: "extension_ui_request";
			id: string;
			method: "editor";
			title: string;
			prefill?: string;
			promptStyle?: boolean;
	  }
	| {
			type: "extension_ui_request";
			id: string;
			method: "notify";
			message: string;
			notifyType?: "info" | "warning" | "error";
	  }
	| { type: "extension_ui_request"; id: string; method: "setStatus"; statusKey: string; statusText?: string }
	| {
			type: "extension_ui_request";
			id: string;
			method: "setWidget";
			widgetKey: string;
			widgetLines?: string[];
			widgetPlacement?: string;
	  }
	| { type: "extension_ui_request"; id: string; method: "setTitle"; title: string }
	| {
			type: "extension_ui_request";
			id: string;
			method: "set_editor_text";
			text: string;
			images?: ImageContent[];
			prepend?: boolean;
	  }
	| {
			type: "extension_ui_request";
			id: string;
			method: "open_url";
			url: string;
			launchUrl?: string;
			instructions?: string;
	  }
	| { type: "extension_ui_request"; id: string; method: "cancel"; targetId: string };

export type ExtensionUIResponse =
	| { type: "extension_ui_response"; id: string; value: string }
	| { type: "extension_ui_response"; id: string; confirmed: boolean }
	/** Upstream `ask` protocol: one answer per question, in request order. */
	| {
			type: "extension_ui_response";
			id: string;
			answers: Array<{ id: string; selectedOptions: string[]; customInput?: string }>;
	  }
	| ({ type: "extension_ui_response"; id: string } & FormDataReply)
	| { type: "extension_ui_response"; id: string; cancelled: true; timedOut?: boolean };

// ============================================================================
// Host Tools & URIs
// ============================================================================

/** Stock `RpcHostToolDefinition` (modes/rpc/rpc-types.ts); `parameters` is a JSON schema. */
export interface HostToolDefinition {
	name: string;
	label?: string;
	description: string;
	parameters: Record<string, unknown>;
}
export interface HostToolCallRequest {
	type: "host_tool_call";
	/** Snowflake request id the host echoes back in host_tool_result. */
	id: string;
	toolCallId: string;
	toolName: string;
	arguments: Record<string, unknown>;
	/**
	 * Not stock's: a paired host re-sends a call it had handed an earlier connection of this device (a relaunched
	 * device adopting the tab, host-services.ts `hostCalls`). The device may have carried it out already.
	 */
	resent?: boolean;
}

export interface HostToolCancelRequest {
	type: "host_tool_cancel";
	id: string;
	targetId: string;
}

export interface HostUriRequest {
	type: "host_uri_request";
	id: string;
	operation: "read" | "write";
	url: string;
	/** Present for write operations. */
	content?: string;
}

export interface HostUriCancelRequest {
	type: "host_uri_cancel";
	id: string;
	targetId: string;
}

// ============================================================================
// Subagents
// ============================================================================
export type AgentSource = "bundled" | "user" | "project";
export type SubagentSubscriptionLevel = "off" | "progress" | "events";

/**
 * `get_subagents` row. Stock omp's `RpcSubagentSnapshot` omits `live`,
 * `parentSubagentId` and `kind`: running rows are taken as live, nesting falls
 * back to `parentToolCallId` attribution (subagent-graph.ts), kind to "sub".
 */
export interface SubagentSnapshot {
	id: string;
	index: number;
	agent: string;
	agentSource?: AgentSource;
	description?: string;
	status: string;
	/** False when a registry ref claims running but has no turn in flight. */
	live?: boolean;
	task?: string;
	assignment?: string;
	sessionFile?: string;
	lastUpdate: number;
	progress?: AgentProgress;
	parentToolCallId?: string;
	/** Present when spawned by another subagent (absent = root spawn from main session). */
	parentSubagentId?: string;
	kind?: "sub" | "advisor";
	/**
	 * Set by the renderer's subagents store, never by the wire: a `failed` agent the transcript says a restart ended
	 * has status `restart-cut`, stock's own status here and what the stop cut it in below (`shared/restart-cuts.ts`).
	 */
	stockStatus?: string;
	restartCut?: { intent?: string; doing?: string };
	/**
	 * Set by the renderer's subagents store, never by the wire: which run of this agent the row shows (1 for the first
	 * the store saw, one more each time the agent starts again). The restart-cut mark belongs to a run, not to the agent.
	 */
	run?: number;
}

export interface RpcAgentDefinitionInfo {
	name: string;
	description: string;
	source: "bundled" | "user" | "project";
	filePath?: string;
	model?: string[];
	thinkingLevel?: string;
	tools?: string[];
	spawns?: string[] | "*";
	autoloadSkills?: string[];
	output?: unknown;
	blocking?: boolean;
	readSummarize?: boolean;
	prewalk?: boolean | string;
	advisor?: boolean | string;
	disabled?: boolean;
	overrideModel?: string;
	prewalkOverride?: string;
	advisorOverride?: string;
	advisorPattern?: string;
	/** Set when the file lives directly in the user or project agents directory (editable there); absent for bundled and extension agents. */
	scope?: AgentFileScope;
	defaultPatterns: string[];
	defaultResolved?: string;
	effectivePatterns: string[];
	effectiveResolved?: string;
	effectiveThinkingLevel?: string;
	prewalkPattern?: string;
	prewalkResolved?: string;
}

/** The two directories momo writes agent definitions to. */
export type AgentFileScope = "user" | "project";

/** `get_agent_authoring`: where agent files live and which tools omp offers. */
export interface RpcAgentAuthoringInfo {
	dirs: Record<AgentFileScope, string>;
	/** omp's built-in tool names, in omp's order. */
	builtinTools: string[];
	/** Every tool registered in the live session (built-ins plus MCP/extension tools). */
	registeredTools: string[];
}

/** `get_agent_definition`: one discovered definition with its instructions (system prompt). */
export interface RpcAgentDefinitionDetail
	extends Omit<RpcAgentDefinitionInfo, "defaultPatterns" | "effectivePatterns"> {
	systemPrompt: string;
}

/** Stock parseFrontmatter + parseAgentFields result, projected for authoring. */
export interface RpcParsedAgentDefinition {
	fields: Pick<
		RpcAgentDefinitionInfo,
		| "name"
		| "description"
		| "model"
		| "thinkingLevel"
		| "tools"
		| "spawns"
		| "autoloadSkills"
		| "output"
		| "blocking"
		| "readSummarize"
		| "prewalk"
		| "advisor"
	>;
	body: string;
}

/** `read_agent_file`. */
export interface RpcAgentFileContent {
	filePath: string;
	scope: AgentFileScope;
	content: string;
	parsed?: RpcParsedAgentDefinition;
	parseError?: string;
}

/** `install_agent_templates`: names written and names left alone because a file already existed. */
export interface RpcAgentTemplatesInstallResult {
	dir: string;
	installed: string[];
	skipped: string[];
}

export interface AgentProgress {
	index: number;
	id: string;
	agent: string;
	agentSource: AgentSource;
	status: "pending" | "running" | "completed" | "failed" | "aborted";
	task: string;
	assignment?: string;
	description?: string;
	lastIntent?: string;
	currentToolIntent?: string;
	currentTool?: string;
	currentToolArgs?: string;
	currentToolStartMs?: number;
	recentTools: Array<{
		tool: string;
		args: string;
		argsKey?: string;
		intent?: string;
		isError?: boolean;
		endMs: number;
	}>;
	recentOutput: string[];
	toolCount: number;
	requests: number;
	tokens: number;
	contextTokens?: number;
	contextWindow?: number;
	cost: number;
	durationMs: number;
	modelOverride?: string | string[];
	modelRole?: string;
	resolvedModel?: string;
	resolvedModelIsFallback?: boolean;
	extractedToolData?: Record<string, unknown[]>;
	retryState?: {
		attempt: number;
		maxAttempts: number;
		delayMs: number;
		errorMessage: string;
		startedAtMs: number;
	};
	retryFailure?: { attempt: number; errorMessage: string };
	inflightTaskDetails?: unknown;
}

export interface SubagentLifecyclePayload {
	id: string;
	agent: string;
	agentSource: AgentSource;
	description?: string;
	status: "started" | "completed" | "failed" | "aborted";
	sessionFile?: string;
	parentToolCallId?: string;
	parentSubagentId?: string;
	index: number;
	detached?: boolean;
}

export interface SubagentProgressPayload {
	index: number;
	agent: string;
	agentSource: AgentSource;
	task: string;
	parentToolCallId?: string;
	parentSubagentId?: string;
	assignment?: string;
	progress: AgentProgress;
	sessionFile?: string;
	detached?: boolean;
}

export interface SubagentLifecycleFrame {
	type: "subagent_lifecycle";
	payload: SubagentLifecyclePayload;
}

export interface SubagentProgressFrame {
	type: "subagent_progress";
	payload: SubagentProgressPayload;
}

export interface SubagentEventFrame {
	type: "subagent_event";
	payload: { id: string; event: AgentSessionEvent };
}

export type SubagentFrame = SubagentLifecycleFrame | SubagentProgressFrame | SubagentEventFrame;

// ============================================================================
// Shared Value Types
// ============================================================================

/**
 * `none`, `max` and `ultra` are provider CLI levels (Codex `model/list` reports `none`, `xhigh`, `max` and `ultra` for
 * one model): each travels as itself, so `xhigh`, `max` and `ultra` stay three different efforts.
 */
export type ThinkingLevel =
	| "inherit"
	| "off"
	| "none"
	| "minimal"
	| "low"
	| "medium"
	| "high"
	| "xhigh"
	| "max"
	| "ultra";

/**
 * Extension-UI methods that block until the user responds — the "waiting for
 * input" surfaces (approval/ask flows). Used by the notification gate and the
 * sidebar's waiting-for-confirmation signal.
 */
export const BLOCKING_UI_METHODS: Record<string, true> = {
	select: true,
	confirm: true,
	ask: true,
	form: true,
	input: true,
	editor: true,
	open_url: true,
};

/**
 * Requests stock's `login` sends: the sign-in or key page (`open_url`), the
 * pasted key or code (`input`) and its progress (`onProgress`, info-level
 * `notify`). Warnings and errors still toast. While a sign-in is in flight
 * they belong to its login panel (renderer `loginRequestIds`; main tags them
 * for a page that reloads mid-sign-in).
 */
export function isSignInRequest(request: ExtensionUIRequest): boolean {
	if (request.method === "notify") return (request.notifyType ?? "info") === "info";
	return request.method === "open_url" || request.method === "input";
}

/** All levels in ascending effort order (picker menus, cycle parity). */
export const THINKING_LEVEL_VALUES: readonly ThinkingLevel[] = [
	"off",
	"none",
	"minimal",
	"low",
	"medium",
	"high",
	"xhigh",
	"max",
	"ultra",
];

/** Runtime narrowing for wire values (thinking_level_changed.configured, get_state). */
export function isThinkingLevel(value: unknown): value is ThinkingLevel {
	return typeof value === "string" && (THINKING_LEVEL_VALUES as readonly string[]).includes(value);
}

export interface ImageContent {
	type: "image";
	data: string;
	mimeType: string;
	/**
	 * A paired web page's only: the host kept a picture too large for a frame behind this `/blob/<token>` URL (`data` is
	 * empty); the page loads it over HTTP with its device cookie (main/web/page-images.ts).
	 */
	blobUrl?: string;
}

export interface TodoPhase {
	name: string;
	tasks: TodoTask[];
}

export interface TodoTask {
	content: string;
	status: "pending" | "in_progress" | "completed" | "abandoned" | "blocked";
}

// ============================================================================
// Messages (simplified wire format)
// ============================================================================

export interface ClaudeApiRoute {
	provider: string;
	skipped: { provider: string; reason: "disabled" | "unavailable" | "unverified" | "not-offered" | "not-selected" }[];
	/** Account response to this turn, never a property of the session's selected key. */
	refusal?:
		| "rateLimit"
		| "spendLimit"
		| "billing"
		| "lowCredit"
		| { kind: "transient"; retryAfterSeconds: number }
		| { kind: "monthly"; resumesAt?: number }
		| { kind: "console" };
}

export interface AgentMessage {
	claudeApiRoute?: ClaudeApiRoute;
	/** Persisted OMP session-tree node id, present on user/assistant transcript messages. */
	entryId?: string;
	/** GUI-only local echo awaiting ownership by the persisted transcript. */
	optimistic?: boolean;
	/** Last committed entry when this local echo was created; null means an empty transcript. */
	optimisticAfterEntryId?: string | null;
	/** The local echo has received its wire delivery and must not match another user message. */
	optimisticDelivered?: boolean;
	role:
		| "user"
		| "assistant"
		/** Stock's synthetic context message (todo reminder, auto-continue): never typed by the user. */
		| "developer"
		| "system"
		| "toolResult"
		| "bashExecution"
		| "pythonExecution"
		| "custom"
		| "hookMessage"
		| "branchSummary"
		| "compactionSummary"
		| "fileMention";
	content?: MessageContent[] | string;
	steering?: boolean;
	/** A user prompt typed on another device than the viewing one (bridge prompt-origin, A85): that device's name. */
	promptFrom?: string;
	/**
	 * GUI-only: a user prompt another viewer of this shared tab sent (delivered live here, never echoed by
	 * this window). The host names no sender on a live delivery, so the label is generic until a reload.
	 */
	fromOtherViewer?: true;
	stopReason?: string;
	errorMessage?: string;
	errorId?: number;
	/** Stock's mark on an error its auto-retry answered past (`"recovered"`): the turn went on and did not fail. */
	retryRecovery?: { status?: string };
	timestamp?: string | number;
	command?: string;
	code?: string;
	output?: string;
	exitCode?: number;
	cancelled?: boolean;
	truncated?: boolean;
	toolCallId?: string;
	toolName?: string;
	details?: unknown;
	isError?: boolean;
	excludeFromContext?: boolean;
	/**
	 * The reasoning effort an assistant reply's request ran at, written by its host: the bridge for OMP (turn-stages-core
	 * `requestEffort`) and the lane for the other backends (`agent_lane.rs` `set_turn_effort`). Never `auto`: an auto
	 * session names the level it resolved for the turn. Absent on replies recorded before it was written.
	 */
	thinkingLevel?: string;
	/** Time to first token (ms), sibling of `duration` on assistant messages — rides the wire via event passthrough (event-controller.ts:1258). */
	ttft?: number;
	customType?: string;
	display?: boolean;
	summary?: string;
	shortSummary?: string;
	tokensBefore?: number;
	tokensAfter?: number;
	method?: string;
	files?: Array<{
		path: string;
		content: string;
		lineCount?: number;
		byteSize?: number;
		skippedReason?: "tooLarge" | "binary";
		image?: ImageContent;
	}>;
	[key: string]: unknown;
}

export type MessageContent = TextContent | ImageContent | ThinkingContent | ToolCallContent;

export interface TextContent {
	type: "text";
	text: string;
}

export interface ThinkingContent {
	type: "thinking";
	thinking: string;
	/** Prose the model addressed to the person, streamed as a thinking block (pi-ai `ThinkingContent.narration`). */
	narration?: boolean;
}

export interface ToolCallContent {
	type: "toolCall";
	id: string;
	name: string;
	arguments: Record<string, unknown>;
	partialArgs?: string;
	streamIndex?: number;
	intent?: string;
}

// ============================================================================
// Messages Page
// ============================================================================

export interface MessagesPage {
	messages: AgentMessage[];
	totalMessages: number;
	nextCursor?: string;
	startIndex?: number;
	prevCursor?: string;
	/**
	 * The transcript's state a tail page was read at (the gui-bridge's replay key): the same version is the same page.
	 * Absent from an older host's answer and from a page read by cursor.
	 */
	version?: string;
	/** A tail read asked `ifVersion` of the transcript as it is: no messages, nothing to apply. */
	unchanged?: true;
}

// ============================================================================
// Available Commands
// ============================================================================

export interface AvailableCommand {
	name: string;
	description: string;
	aliases?: string[];
	/** Input hint (ghost text) for commands that take a simple argument. */
	input?: { hint?: string };
	/** Declarative subcommands for dropdown completion (e.g. /mcp add). */
	subcommands?: Array<{ name: string; description?: string; usage?: string }>;
	/** Where the command came from (builtin, skill, extension, custom, mcp_prompt, file). */
	source?: string;
	/** Whether the command consumes text after its name (drives post-space completion). */
	allowArgs?: boolean;
	/** False for builtins that require a native GUI/TUI surface. */
	textModeExecutable?: boolean;
}

// ============================================================================
// Login Providers
// ============================================================================

export interface LoginProvider {
	id: string;
	name: string;
	available: boolean;
	authenticated: boolean;
}

// ============================================================================
// Usage (provider quotas + local session tallies)
// ============================================================================

export interface UsageLimit {
	id: string;
	label: string;
	usedFraction?: number;
	used?: number;
	limit?: number;
	unit?: string;
	remainingFraction?: number;
	/** Stock's canonical window id (`5h`, `7d`, `monthly`, …): names the window in the UI language. */
	windowId?: string;
	windowLabel?: string;
	resetsAt?: number;
	status?: string;
	notes?: string[];
}

export interface UsageReport {
	provider: string;
	fetchedAt: number;
	limits: UsageLimit[];
	notes?: string[];
	/**
	 * When every exhausted window of this account has reset, epoch ms (stock `usageResetAtMs` over every row, a model's
	 * own week included); absent while none is exhausted. What a wait for a limit reads (shared/quota-reset.ts).
	 */
	resetAt?: number;
	/**
	 * Until when the omp that read this sends the account no request, epoch ms (gui-bridge usage-standing.ts): an
	 * exhausted account-wide window, or, with that omp's Credit use off, a plan used up. A model's own week is not in it.
	 */
	limitedUntil?: number;
	/** Until when the account's plan is used up (ChatGPT and Claude), epoch ms, whether or not it runs on past it. */
	planSpentUntil?: number;
	/** What the account has left to spend beyond its plan, while above zero (ChatGPT's from the last fetch). */
	credits?: AccountCredits;
	/** The account's paid plan ("Max 20x"), when stock resolved one. */
	plan?: string;
	account?: string;
	/** Stored credential the report belongs to, when its identity names one. */
	credentialId?: number;
	/** This tab's session is pinned to that account. */
	active?: boolean;
	/**
	 * When this account last served a request, epoch ms: this session's pin, the response headers stock merged into
	 * its report, or even rotation's ledger, whichever is latest. Absent when none names it.
	 */
	lastUsedAt?: number;
	/** The account's saved rate-limit resets, when the provider reports any. */
	resetPasses?: ResetPasses;
	/**
	 * Only on the report of the account this session is pinned to (`active`): why the session is on it, the last
	 * decision of the account rotation (bridge `account-rotation-core.ts`: `why` is a `MoveWhy` or `RerankSkip` code,
	 * `moved` whether that decision moved the session, `phase` `turn-start`, `mid-turn` or `even`, `at` epoch ms).
	 * Absent before the session's first turn.
	 */
	rotation?: { why: string; moved: boolean; phase: string; at: number };
}

/**
 * One kind of reset pass an account holds: passes that reset the same limits (a Claude Fable reset, a full reset),
 * with how many are left and when the soonest expires.
 */
export interface ResetTicket {
	/** Limit ids (`UsageLimit.id`) one pass of this kind resets. */
	clears: string[];
	/** The provider's name for it. */
	title?: string;
	count: number;
	/** When the soonest pass of this kind expires, epoch ms. */
	expiresAt?: number;
	/** The provider allows spending it before a covered limit is reached. */
	early: boolean;
	/** The pass a spend of this kind names; absent while stock offers none of this kind to spend. */
	creditId?: string;
}

/**
 * An account's saved rate-limit resets ("reset passes"), projected from stock
 * toResetUsageAccounts. Stock chooses the credit, target and manual eligibility.
 */
export interface ResetPasses {
	/** Banked passes, including ones the provider won't let the account spend right now. */
	count: number;
	/** Passes the provider lets the account spend now. */
	usableCount: number;
	/** When the soonest pass expires, epoch ms. */
	expiresAt?: number;
	/** The provider's name for the next pass. */
	title?: string;
	/** Limit ids (`UsageLimit.id`) the next pass resets. */
	clears: string[];
	/** The provider allows spending the next pass before a covered limit is reached. */
	early: boolean;
	/** The pass the provider picked for the next spend (Claude); a redeem passes it back so a changed offer is refused. */
	creditId?: string;
	/** Stock offers manual redemption; redeemResetCredit decides whether a reset can actually apply. */
	redeemable: boolean;
	/** The provider's reason none can be spent now. */
	unavailableReason?: string;
	/**
	 * The kinds to choose between, only when the account holds more than one; the fields above then describe the one
	 * stock spends when nothing is chosen. An older host sends none.
	 */
	tickets?: ResetTicket[];
}

/** `redeem_reset_pass` result: stock's redeem outcome. */
export interface ResetPassRedeemResult {
	/** A reset was applied (stock code `reset`). */
	ok: boolean;
	/**
	 * Stock's outcome code (`reset`, `already_redeemed`, `no_credit`,
	 * `nothing_to_reset`, `credit_list_failed`, `offer_changed`, …) or the
	 * bridge's own refusal before spending: `stale_offer` (the provider's
	 * check failed and no read of the last 15 minutes stands in for it).
	 * An older host may still send `not_redeemable`.
	 */
	code: string;
	/** Stock's sentence for the outcome (English). */
	message: string;
	/** The provider's explanation of a refusal. */
	reason?: string;
	/** Limit ids the provider confirmed it reset. */
	cleared?: string[];
}

// ============================================================================
// Provider accounts (several sign-ins per login provider)
// ============================================================================

/** Stock omp's usage health of one account (`ModelUsageAccountHealth.state`). */
export type AccountUsageState = "healthy" | "reserve" | "depleted" | "unknown";

/**
 * What an account has left to spend beyond its plan windows, read from stock's usage report
 * (resources/gui-bridge/account-credits.ts); present only while something is left. `balance`: prepaid credits or
 * dollars (Factory, Charm Hyper, Command Code, ChatGPT). `monthlyCap`: what is left of the month's cap on extra usage
 * (Claude). `unlimited`: credits the provider does not count (a ChatGPT workspace).
 */
export type AccountCredits =
	| { kind: "balance"; limitId: string; remaining: number; unit: "usd" | "credits" }
	| { kind: "monthlyCap"; limitId: string; remaining: number; limit: number; unit: "usd" | "credits" }
	| { kind: "unlimited"; limitId: string };

export interface ProviderAccount {
	credentialId: number;
	/** Email or account id, plus the org when one email holds two subscriptions (stock `/logout` label). */
	label: string;
	detail: string;
	type: "oauth" | "api_key";
	/** This tab's session is pinned to this account. */
	inUse: boolean;
	state: AccountUsageState;
	/** Unused share of the account's tightest window, 0–1. */
	remainingFraction?: number;
	/** Set while omp skips the account after it hit a limit: when it is tried again. */
	limitedUntil?: number;
	limits: UsageLimit[];
	/** When stock last read this account's quota (its cached report's `fetchedAt`), epoch ms. */
	fetchedAt?: number;
	/**
	 * Token-free identity key `task.agentAccountPools` matches (`omp usage
	 * accounts`), on omp 18.8.1+ only; `null` when the account has none (an API
	 * key, or OAuth without identity), absent on an omp without account pools.
	 */
	identityKey?: string | null;
	/** The account's saved rate-limit resets, when the provider reports any. */
	resetPasses?: ResetPasses;
	/** What the account has left to spend, while above zero. Its stock limit is not among `limits`. */
	credits?: AccountCredits;
}

export interface ProviderAccountsResult {
	providerId: string;
	accounts: ProviderAccount[];
	/** Quotas could not be read; the accounts still list. */
	usageError?: string;
	/** Provider id account pools are keyed by (the credential provider); set only where `identityKey` is. */
	credentialProvider?: string;
}

// ============================================================================
// Settings schema
// ============================================================================

export interface SettingProvenance {
	layers: ("global" | "project" | "overlay" | "runtime")[];
	globalValue?: unknown;
	globalPath?: string;
}

export interface SettingEntry {
	provenance?: SettingProvenance;
	path: string;
	type: "boolean" | "string" | "number" | "enum" | "array" | "record";
	value: unknown;
	default: unknown;
	label?: string;
	description?: string;
	tab?: string;
	group?: string;
	options?: Array<{ value: string; label: string; description?: string }>;
	secret?: boolean;
	advanced?: boolean;
	/** Visibility gate name; hidden only when the GUI can evaluate it to false. */
	condition?: string;
	/** True when array order is meaningful and the editor supports reordering. */
	ordered?: boolean;
	/** True when the setting only affects TUI chrome — the GUI hides it. */
	tuiOnly?: boolean;
	/** True when the value is cached at session construction — edits need a sidecar restart. */
	restartRequired?: boolean;
	/** `native`: Momo's default for this setting needs a native feature this omp lacks, so it keeps stock's value. */
	note?: "native";
}

export interface SettingsSchemaResult {
	entries: SettingEntry[];
	tabs: Array<{ id: string; label: string; groups: string[] }>;
}

// ============================================================================
// Providers
// ============================================================================

export interface ProviderInfo {
	id: string;
	name: string;
	authenticated: boolean;
	authKind?: "oauth" | "apikey" | "env";
	account?: string;
	loginAvailable: boolean;
	disabled: boolean;
	baseUrl?: string;
	modelCount: number;
}

export type ProviderDiscoveryStatus = "idle" | "ok" | "empty" | "cached" | "unavailable" | "unauthenticated";

export interface ProviderDiscoveryState {
	provider: string;
	status: ProviderDiscoveryStatus;
	optional: boolean;
	stale: boolean;
	fetchedAt?: number;
	/** Timestamp of the last provider-confirmed key list when a later lookup failed. */
	lastConfirmedAt?: number;
	models: string[];
	error?: string;
}

export interface AvailableModelsResult {
	models: ModelInfo[];
	discoveryStates: ProviderDiscoveryState[];
	refreshPending: boolean;
	generation: number;
}

export interface ModelReleaseDatesResult {
	/** Exact OpenRouter ids mapped to their canonical model's first public release, as UTC epoch milliseconds. */
	dates: Record<string, number>;
}

export interface ProvidersResult {
	providers: ProviderInfo[];
	models: ModelInfo[];
	discoveryStates: ProviderDiscoveryState[];
	refreshPending: boolean;
	generation: number;
}

export interface ModelCatalogUpdateFrame extends AvailableModelsResult {
	type: "model_catalog_update";
	providers: ProviderInfo[];
}

// ============================================================================
// Model Roles
// ============================================================================

export interface ModelRoleCandidate {
	provider: string;
	id: string;
	name: string;
	kind: "chat" | "tiny" | "image" | "tts" | "stt" | "search" | "judge";
}

export interface ModelRoleEntry extends ModelRoleMetadata {
	/** Configured selector, not necessarily a catalog model id. */
	model?: string;
	source: string;
	/** What the role runs on through stock's resolution, empty-role fallbacks included. */
	effective?: ModelRoleEffective;
	/** Backend-filtered eligible models; never shared with the chat picker. */
	candidates: ModelRoleCandidate[];
}

/** `resources/gui-bridge/role-effective.ts`: the model a role really runs on. */
export interface ModelRoleEffective {
	/** `provider/id`; absent when no model resolves. */
	model?: string;
	name?: string;
	/** Only when the resolved selector names a level; otherwise the session's thinking level applies. */
	thinkingLevel?: string;
	/** configured: its own value; fallback: empty-role resolution; session: the model already running; none. */
	source: "configured" | "fallback" | "session" | "none";
	/** The role whose value answered, when it is not this one. */
	via?: string;
	/** The role holds a value no available model matches. */
	unavailable?: boolean;
	/** An empty built-in role whose stock-preferred candidate has no credentials while another kind of model answers. */
	skipped?: SkippedPreferred;
}

export interface ModelRolesResult {
	roles: ModelRoleEntry[];
}

/** One of the running omp's model roles (get_model_role_metadata, get_model_roles), with what stock knows of it, then Momo's own runtime roles; Momo lists no other custom role. */
export interface ModelRoleMetadata {
	id: string;
	name: string;
	tag?: string;
	color?: string;
	hidden?: boolean;
	section: "chat" | "kind";
	/** Stock `modelKind`s of the catalog models the role's `accepts` takes (`chat`, `tiny`, `search`, …); absent from an older bridge. */
	accepts?: string[];
	/** Stock's built-in priority list for the role when it is empty (`rolePriorityDefaults`), or an Momo role's chain; absent from an older bridge. */
	defaults?: string[];
	/** `momo`: held at runtime by Momo (momo-role-contracts.ts), never written to config.yml. */
	origin?: "stock" | "momo";
}

/** Where auto-compaction triggers for one model (stock `describeModelCompactionPoint`, omp 18.8.5+). */
export interface CompactionPoint {
	/** Context tokens that trigger auto-compaction; absent when auto-compaction is off or the window is unknown. */
	tokens?: number;
	/** The configured percentage of the window, when the trigger is percent-based. */
	percent?: number;
	/** What sets it: the matching `compaction.modelThresholds` key, `global`, or `default`. */
	source: string;
	/** The model's own exact entry as stock's input text (`90k`, `80%`); absent when it has none. */
	draft?: string;
}

export interface CompactionPointsResult {
	/** One per available catalog model, keyed `provider/id`. */
	models: Array<{ selector: string; point: CompactionPoint }>;
	/** The model each role resolves to in stock's `/models` Roles view, configured or auto-selected. */
	roles: Array<{ role: string; selector: string; autoSelected: boolean; point: CompactionPoint }>;
}

/** One of a tab's processes that listens on TCP (`get_session_ports`). */
export interface SessionPortProcess {
	pid: number;
	/** As `end_session_port` names it; absent when the OS did not say (then it cannot be ended from here). */
	startedMs?: number;
	/** Its executable's file name. */
	name: string;
	/** Ascending. */
	ports: number[];
}

// ============================================================================
// Session Stats
// ============================================================================

export interface SessionStats {
	/** Entire journal, including pre-compaction history and sibling branches. */
	history?: {
		input: number;
		output: number;
		cacheRead: number;
		cacheWrite: number;
		totalTokens: number;
		orchestrationInput: number;
		orchestrationOutput: number;
		orchestrationCacheRead: number;
		premiumRequests: number;
		cost: number;
		/** Compactions recorded in the journal (absent from a paired host running an older Momo). */
		compactions?: number;
		sampledAt: number;
	};
	sessionFile?: string;
	sessionId: string;
	userMessages: number;
	assistantMessages: number;
	toolCalls: number;
	toolResults: number;
	totalMessages: number;
	tokens: {
		input: number;
		output: number;
		reasoning: number;
		cacheRead: number;
		cacheWrite: number;
		total: number;
	};
	premiumRequests: number;
	cost: number;
	credits?: {
		cost: number;
		committedCost: number;
		acuCost: number;
	};
	routedModels?: Record<string, number>;
	contextUsage?: ContextUsage;
}

// ============================================================================
// Voice (speech in/out)
// ============================================================================

/** Result of `transcribe_audio` and `stt_stream_stop`: the recognized utterance and the language it was heard in. */
export interface TranscribeAudioResult {
	text: string;
	language?: string;
}

/** Result of `synthesize_speech`: local TTS output as base64 WAV (PCM16). */
export interface SynthesizeSpeechResult {
	audioBase64: string;
	mimeType: string;
}

// ============================================================================
// Outbound Frame Union (everything omp can emit on stdout)
// ============================================================================

export type OutboundFrame =
	| RpcReadyFrame
	| RpcResponse
	| RpcChunkFrame
	| AgentSessionEvent
	| ExtensionUIRequest
	| HostToolCallRequest
	| HostToolCancelRequest
	| HostUriRequest
	| HostUriCancelRequest
	| SubagentFrame
	| AvailableCommandsUpdateFrame
	| PromptResultFrame
	| SessionSettledFrame
	| CommandOutputFrame
	| SessionInfoUpdateFrame
	| ConfigUpdateFrame
	| RpcLiveFrame
	| ModelCatalogUpdateFrame
	| ExtensionErrorFrame;

export interface AvailableCommandsUpdateFrame {
	type: "available_commands_update";
	commands: AvailableCommand[];
}

/** Result of switch_leaf (session.navigateTree passthrough + the leaf after the move). */
export interface RpcSwitchLeafResult {
	cancelled: boolean;
	aborted?: boolean;
	editorText?: string;
	editorImages?: ImageContent[];
	activeLeafId?: string;
}

/**
 * Result of fork_from (bridge `sessions.fork_from`): the new session file. From a user prompt the copy ends
 * before it and `draft` carries the prompt for the new session's composer (stock `branch` semantics).
 */
export interface RpcForkFromResult {
	sessionPath: string;
	sessionId: string;
	draft?: { text: string; images: ImageContent[] };
}

/** Lightweight metadata of one Claude/Codex session offered for import. */
export interface RpcForeignSessionInfo {
	id: string;
	path: string;
	cwd: string;
	title?: string;
	created: string;
	modified: string;
	messageCount?: number;
	firstMessage?: string;
}
/** Prompt terminal status introduced by the upstream RPC lifecycle contract. */
export type RpcPromptStatus = "completed" | "aborted" | "error";

export interface RpcPromptError {
	message: string;
	provider?: string;
	model?: string;
	httpStatus?: number;
	retryable: boolean;
}

export interface PromptResultFrame {
	type: "prompt_result";
	id?: string;
	agentInvoked: boolean;
	status?: RpcPromptStatus;
	error?: RpcPromptError;
	/** False means background work can still wake the session. */
	sessionSettled?: boolean;
}

export interface SessionSettledFrame {
	type: "session_settled";
}

export type WorktreeWait =
	| { reason: "criticalMemory" | "growingSwap" | "hostLoad" | "unknownReservation" | "reservedVolume" | "slots" }
	| { reason: "disk"; free: number; need: number }
	| { reason: "queue"; ahead: number };

export interface WorktreeWaitFrame {
	requestId: string;
	step: "create" | "prepare";
	wait: WorktreeWait | null;
}

export interface CommandOutputFrame {
	type: "command_output";
	text: string;
}

export interface SessionInfoUpdateFrame {
	type: "session_info_update";
	title?: string | null;
	/** Momo's: the session's automatic title beside a title the person set; null: none (see `SessionInfo.autoTitle`). */
	autoTitle?: string | null;
	/**
	 * Momo's, on a tab of another backend (the core names it, `sidecar/auto_title.rs`): who set `title`, `auto` or
	 * `user`; null with a null title. The pool saves it with the tab's layout.
	 */
	titleSource?: string | null;
	sessionId?: string;
}

export interface ConfigUpdateFrame {
	type: "config_update";
	[key: string]: unknown;
}

export interface ExtensionErrorFrame {
	type: "extension_error";
	extensionPath: string;
	event: string;
	error: string;
}

/** Stock read-tool grouping for one read call (gui-bridge stream-metadata.ts `readGroupTarget`). */
export interface ReadGroupTarget {
	path: string;
	selector?: string;
}

// ============================================================================
// AgentSessionEvent (24 types)
// ============================================================================

export type AgentSessionEvent =
	| { type: "token_rate"; rate: number | null }
	| ModelRequestFrame
	| { type: "read_group_metadata"; toolCallId: string; target: ReadGroupTarget | null }
	| { type: "agent_start"; sessionId?: string }
	| { type: "agent_end"; messages?: AgentMessage[]; isTerminal?: boolean; telemetry?: unknown; coverage?: unknown }
	| { type: "turn_start" }
	| { type: "turn_end"; message?: AgentMessage; toolResults?: unknown[] }
	| { type: "message_start"; messageId?: string; message: AgentMessage }
	| { type: "message_update"; messageId?: string; message: AgentMessage; assistantMessageEvent: AssistantMessageEvent }
	| { type: "message_end"; messageId?: string; message: AgentMessage }
	| {
			type: "tool_execution_start";
			toolCallId: string;
			toolName: string;
			args: Record<string, unknown>;
			intent?: string;
	  }
	| {
			type: "tool_execution_update";
			toolCallId: string;
			toolName: string;
			args: Record<string, unknown>;
			partialResult: unknown;
	  }
	| { type: "tool_execution_end"; toolCallId: string; toolName: string; result: unknown; isError?: boolean }
	| { type: "auto_compaction_start"; reason: "threshold" | "overflow" | "idle" | "incomplete"; action: string }
	| {
			type: "auto_compaction_end";
			action: string;
			result: unknown;
			aborted: boolean;
			willRetry: boolean;
			errorMessage?: string;
			skipped?: boolean;
			/** `false`: the backend compacted its own context and the tab's transcript is unchanged (a Provider CLI). */
			transcriptRewritten?: boolean;
	  }
	/** One pair per manual compaction (RPC `compact`, `/compact`, a handoff, an extension's `ctx.compact()`), whoever asked. */
	| { type: "manual_compaction_start"; mode?: string }
	| { type: "manual_compaction_end"; result?: unknown; aborted: boolean; skipped?: boolean; errorMessage?: string }
	| {
			type: "auto_retry_start";
			attempt: number;
			maxAttempts: number;
			delayMs: number;
			errorMessage: string;
			errorId?: number;
	  }
	| { type: "auto_retry_end"; success: boolean; attempt: number; finalError?: string; recoveredErrors?: unknown[] }
	/** `reason`: why the primary model failed (stock shows it under the fallback line). */
	| { type: "retry_fallback_applied"; from: string; to: string; role: string; reason?: string }
	| { type: "retry_fallback_succeeded"; model: string; role: string }
	| { type: "model_changed" }
	/** Stock `Rule`s (capability/rule.ts); only the fields the GUI shows are named. */
	| { type: "ttsr_triggered"; rules: { name: string; description?: string }[] }
	| { type: "todo_reminder"; todos: TodoTask[]; attempt: number; maxAttempts: number }
	| { type: "todo_auto_clear" }
	/** The bridge's reading of the todo list changed (todo-drift.ts; `TODO_DRIFT_EVENT`). */
	| { type: "todo_drift"; state: TodoDriftState }
	| { type: "irc_message"; message: unknown }
	| {
			type: "notice";
			level: "info" | "warning" | "error";
			message: string;
			source?: string;
			code?: string;
			backend?:
				| { kind: "omp" }
				| { kind: "provider_cli"; provider: string }
				| { kind: "direct_api"; provider: string };
	  }
	| {
			type: "thinking_level_changed";
			thinkingLevel: ThinkingLevel | undefined;
			configured?: string;
			resolved?: string;
	  }
	| { type: "goal_updated"; goal: unknown; state?: unknown }
	| { type: "autopilot_update"; status: AutopilotStatus }
	// Main's desktop slot changed (who drives the screen, who waits); app-wide, carried by the window's active tab.
	| { type: "desktop_slot_update"; state: DesktopSlotState }
	// The other live sessions in this session's worktree or repository, null when it works alone (gui-bridge modes/checkout-peers.ts).
	| { type: "checkout_peers"; peers: CheckoutPeers | null }
	| NextPromptUpdate
	| NextPromptConfigFrame
	// Bridge modes/goal.ts paused the goal at its Momo time limit.
	| { type: "goal_time_limit_reached"; minutes: number }
	// Authoritative queue snapshot after every queue mutation (enqueue,
	// drain/consume, remove, move, clear, dequeue restore). The queue store
	// treats this as the update channel; get_queue is only a hydrate fallback.
	| { type: "queue_update"; steering: RpcQueuedMessage[]; followUp: RpcQueuedMessage[] };

/**
 * Streaming increment of a `message_update`. omp sends `partial` (the whole
 * message so far) on every delta; the core's slimmer (remote/events/slim.rs,
 * for windows) and the link's (src/main/remote/link-events.ts) drop it after the first update of each
 * message, keeping only the toolCall block a `toolcall_delta` streams into and
 * the narration block a `thinking_end` closes.
 */
export type AssistantMessageEvent =
	| { type: "text_delta"; contentIndex: number; delta: string; partial?: AgentMessage }
	| { type: "thinking_delta"; contentIndex: number; delta: string; partial?: AgentMessage }
	| { type: "thinking_end"; contentIndex: number; partial?: AgentMessage }
	| { type: "toolcall_delta"; contentIndex: number; delta: string; partial?: AgentMessage };

// ============================================================================
// Sidecar Status
// ============================================================================

/**
 * `asleep` is the state of a sidecar that was created but never spawned — a
 * restored background tab, whose process is started the first time the tab
 * becomes visible. It is distinct from `exited` (a spawn that ran and ended)
 * and from `starting` (a spawn already under way). `waiting`: omp is not
 * usable on this computer yet (missing, too old or broken), so nothing was
 * spawned; machine setup installs it and main starts the tab when it is
 * (`message` keeps the reason). Not a failure: no surface shows it as one.
 */
export type SidecarStatus = "asleep" | "starting" | "ready" | "exited" | "error" | "restarting" | "waiting";

/** Crash-loop progress carried by a `restarting` status, and by the terminal
 * `error` when the attempts ran out. Structured so the banner can render
 * "attempt N/M" without parsing main's diagnostic text. */
export interface SidecarRestartProgress {
	attempt: number;
	maxAttempts: number;
}

/** Payload of `SidecarManager`'s `status` event, forwarded to the renderer as
 * the `SIDECAR_STATUS` IPC. `message` is the raw technical reason (exit code +
 * stderr tail), never user-facing copy. */
export interface SidecarStatusPayload {
	status: SidecarStatus;
	message?: string;
	cwd: string;
	restart?: SidecarRestartProgress;
	/** On `ready`: the saved session model that could not be restored; the session resumed on the default model. */
	modelFallback?: string;
	/**
	 * On `starting`: a paired host's tab coming back after its link dropped, while the host may still run the omp
	 * the page shows. The page keeps its transcript, cards and state; a plain `starting` follows if that omp is gone.
	 */
	reconnecting?: true;
	/**
	 * On `exited`: Windows ended the session under omp (exit code 0x40010004), so its turn was cut off by the
	 * machine, not by omp. Main keeps that turn's resume marker for the next launch (`resumeFacts`).
	 */
	sessionEnded?: true;
	/**
	 * On `error`: the tab's session is still held by another live omp; the tab opens it by itself once that omp lets
	 * go (SidecarManager `#whenSessionLetGo`), so a relaunch's continuation waits for that `ready` instead of giving up.
	 */
	sessionHeld?: true;
	/** On `error`: the core holds the tab at "No account configured" (no account is bound to it): nothing ran. */
	needsAccount?: true;
	/**
	 * On `starting`: the omp has not answered its first `get_state` after `START_SLOW_MS` (sidecar.ts). It still runs and
	 * is waited for, never stopped for it; `message` is its stderr tail so far, and Restart is the person's call.
	 */
	slow?: true;
	/**
	 * On `starting`: no omp runs yet; the tab waits its turn in the computer's start queue (or for its previous omp to
	 * exit). No deadline: it starts when its place comes.
	 */
	queued?: true;
}
