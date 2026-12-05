/**
 * Sidecar lifecycle manager: main's client of a tab's lane in the core (`native/momo/crates/core/src/sidecar`, which
 * spawns the system `omp --mode rpc-ui` with the gui-bridge extension, owns its stdio and bridge socket and handles
 * ready, restart and stop) and the mirror of what the lane says. Main keeps how a spawn is made, the routing of
 * frames to the EventBatcher and the pool's events, and the GUI-side commands (src/main/local) it answers in-process.
 */

import { randomUUID } from "node:crypto";
import { EventEmitter } from "node:events";
import { closeSync, constants as fsConstants, fstatSync, lstatSync, openSync, readSync } from "node:fs";
import { basename, join } from "node:path";
import { MAIL_CUSTOM_TYPE } from "../../resources/gui-bridge/agent-control-contracts";
import type { McpLiveChange } from "../../resources/gui-bridge/extensions/mcp-contracts";
import { type AutoTitleSettings, titleSuppressedByEnv } from "../../resources/gui-bridge/modes/auto-title-contracts";
import type { DelegationMode } from "../../resources/gui-bridge/modes/delegation-contracts";
import { JUDGE_ASSIST_SET } from "../../resources/gui-bridge/modes/judge-assist-contracts";
import type { NextPromptSettings } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import type { UserProfile } from "../../resources/gui-bridge/modes/user-profile-contracts";
import type { PromptOriginEnv } from "../../resources/gui-bridge/prompt-origin-contracts";
import type { AccountRotationMode } from "../shared/account-rotation";
import type { AgentBrowser } from "../shared/default-browser";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { parseModelRestoreFailure } from "../shared/model-restore";
import { resumeOwnerOf } from "../shared/native-session";
import type { SpeedMode } from "../shared/orchestration";
import type {
	AgentSessionEvent,
	RpcCommand,
	RpcResponse,
	SidecarStatus,
	SidecarStatusPayload,
} from "../shared/rpc-types";
import { BTW_FRAME_TYPES, LIVE_FRAME_TYPES } from "../shared/rpc-types";
import type { RpcTurnEdits } from "../shared/turn-edits";
import { AGENT_CONTROL_DEFINITIONS } from "./agent-control/tools";
import { agentDir } from "./agent-paths";
import { isNoModelBootFailure } from "./boot-model";
import { withoutControlEnv } from "./control-socket/env";
import { type CoreCallOptions, CoreError, core } from "./core/process";
import { desktopExitReceipt } from "./desktop-slot-exit";
import { EventBatcher } from "./event-batcher";
import { withoutFrameBookkeeping } from "./frame-bookkeeping";
import { mainT } from "./i18n";
import { localHandlerFor, localResponse, runLocalCommand } from "./local";
import { type AgentHostContext, agentHostCommand } from "./local/agent-host";
import { workspaceGit } from "./local/git";
import { promptHistoryWithoutOmp, switchAccountForModel } from "./local/settings";
import { type BridgeClient, type LocalCommandContext, LocalCommandError, type OmpRuntime } from "./local/types";
import { nativeBinPath } from "./native-bin";
import { parseNativeSessionOwner } from "./native-session-delete";
import {
	type BuiltinLaunch,
	type OmpLaunch,
	ompArgs,
	type SessionOpen,
	type SessionSettings,
	sessionEnv,
	sessionPath,
	withCreditSpendRuns,
	withoutSessionEnv,
} from "./omp-launch";
import { ompLogTail } from "./omp-log-tail";
import { OMP_TELEMETRY_OFF, type OmpResolution, ompBunDefaults, ompPathEnv } from "./omp-runtime";
import { VISUALIZE_DEFINITION } from "./preview/visuals";
import { createLinkEventDecoder } from "./remote/link-events";
import { RpcClient, RpcTimeoutError } from "./rpc-client";
import type { SessionProcesses, SessionProcessHandle } from "./session-processes";
import type { BotLaunch, DesktopSlotProcess } from "./sidecar-types";
import { tookStep } from "./slow-steps";
import { needsShell, spawnArgs, spawnCommand } from "./spawn";
import { stockHelperRequest } from "./stock-helper";
import { TERMINAL_READ_DEFINITION } from "./terminal/agent-tool";

/** `ctx.send` from GUI-side handlers: stock commands such as `get_entries` on a long session. */
const LOCAL_SEND_TIMEOUT_MS = 120_000;
/** R10 P2-10: Maximum byte size accepted when inspecting isolated AWS config/credentials synchronously. */
export const MAX_ISOLATED_AWS_CONFIG_BYTES = 64 * 1024;

/**
 * R10 P2-10: Opens an isolated AWS config/credentials file non-blockingly (`O_NONBLOCK` + `O_NOFOLLOW`
 * when supported), verifies `fstatSync(fd).isFile()` (refusing FIFOs/sockets/devices/directories),
 * and reads at most `MAX_ISOLATED_AWS_CONFIG_BYTES` bytes. Returns `null` when the file does not exist.
 */
export function readIsolatedAwsConfigBounded(filePath: string): string | null {
	const flags =
		fsConstants.O_RDONLY |
		(typeof fsConstants.O_NONBLOCK === "number" ? fsConstants.O_NONBLOCK : 0) |
		(typeof fsConstants.O_NOFOLLOW === "number" ? fsConstants.O_NOFOLLOW : 0);
	let fd: number;
	try {
		fd = openSync(filePath, flags);
	} catch (err) {
		if ((err as NodeJS.ErrnoException)?.code === "ENOENT") return null;
		throw err;
	}
	try {
		const st = fstatSync(fd);
		if (!st.isFile()) {
			throw new Error(`Refusing to read non-regular isolated AWS config: ${filePath}`);
		}
		if (st.size > MAX_ISOLATED_AWS_CONFIG_BYTES) {
			throw new Error(`Isolated AWS config exceeds ${MAX_ISOLATED_AWS_CONFIG_BYTES} byte safety cap: ${filePath}`);
		}
		const buf = Buffer.allocUnsafe(MAX_ISOLATED_AWS_CONFIG_BYTES + 1);
		let offset = 0;
		while (offset < buf.length) {
			const n = readSync(fd, buf, offset, buf.length - offset, null);
			if (n === 0) break;
			offset += n;
		}
		if (offset > MAX_ISOLATED_AWS_CONFIG_BYTES) {
			throw new Error(`Isolated AWS config exceeds ${MAX_ISOLATED_AWS_CONFIG_BYTES} byte safety cap: ${filePath}`);
		}
		return buf.subarray(0, offset).toString("utf8");
	} finally {
		closeSync(fd);
	}
}
const GUI_BRIDGE_COMMANDS: Record<string, true> = {
	get_advisor_stats: true,
	get_checkout_peers: true,
	get_autopilot: true,
	get_directories: true,
	regenerate_session_title: true,
	abort_maintenance: true,
	get_force_tool: true,
	get_context_report: true,
	preview_share_session: true,
	get_copy_targets: true,
	get_last_link: true,
	get_settings_schema: true,
	get_model_role_metadata: true,
	get_model_setup_facts: true,
	get_session_spend: true,
	get_recent_models: true,
	get_next_prompt: true,
	worktree_lifecycle_settings: true,
};
const QUEUE_COMMANDS: Record<string, true> = {
	get_queue: true,
	queue_remove: true,
	queue_clear: true,
	queue_edit: true,
	queue_move: true,
	dequeue: true,
	queue_take_held: true,
	queue_hold: true,
};
/** A request the core answers when it is done (the longest a timer may be set for): the call has no deadline of its own. */
const NO_DEADLINE_MS = 2 ** 31 - 1;
/** The lane's own deadline of a bridge request, and what main's wait for its answer sits behind it. */
const CORE_ANSWER_SLACK_MS = 10_000;
/**
 * How long a started omp may stay silent before its tab says so. Stock omp answers `get_state` within seconds; past this
 * the tab reads `starting` with `slow` and the omp's stderr tail, its place in the start queue goes to the next tab, and
 * the omp is still waited for. A live omp is never stopped or failed for being slow (the owner's rule, 9 Nov 2026: the
 * 45 s stop-and-retry of 0.119.7 killed every omp of a MacBook before it could answer); only Restart stops it.
 */
const START_SLOW_MS = 20_000;
/** How long a recovering tab's start may wait on its resolve before the inputs it still waits on are logged. */
const RECOVERY_SLOW_MS = 30_000;
/**
 * How long a start waits on one input it resolves (omp, the proxy, the login shell's environment, the built-in
 * extensions, the browsers) before it goes on as if that input had failed, logged (`reportStartInput`). Each is
 * seconds at most when it works (the login shell's probe has 4 s); past `RECOVERY_SLOW_MS`, so a recovering tab's
 * `resolve-slow` line still names what it waits on first.
 */
const START_INPUT_MS = 45_000;
/**
 * How long after a lost core a tab may go without a new omp before the person and its opener are told (once). Every
 * input of the start is bounded (`START_INPUT_MS`), the start queue holds a place 15 s, and the session's owner is
 * waited for 60 s: past three minutes something no bound covers holds the tab.
 */
const RECOVERY_NOTICE_MS = 180_000;

/** A step of a tab's way back after a lost core (`SidecarOptions.reportRecovery`). */
export type LaneRecoveryStep = "lane-lost" | "resolve-slow" | "resolved" | "launch" | "spawned" | "ready" | "stuck";

/**
 * The environment a spawn gets, as node's `spawn` hands it to the child: values that are undefined are left out and,
 * on Windows, where names are case-insensitive, the first of a name's spellings in sorted order is the only one.
 */
function childEnv(env: NodeJS.ProcessEnv): Record<string, string> {
	const out: Record<string, string> = {};
	const seen = new Set<string>();
	for (const key of Object.keys(env).sort()) {
		if (process.platform === "win32") {
			const name = key.toUpperCase();
			if (seen.has(name)) continue;
			seen.add(name);
		}
		const value = env[key];
		if (value !== undefined) out[key] = value;
	}
	return out;
}

/** `ctx.send` over the stock path: resolves with `response.data`, rejects with `response.error`. */
function stockSender(client: RpcClient, timeoutMs: number): LocalCommandContext["send"] {
	return async <T>(command: { type: string; [k: string]: unknown }): Promise<T> => {
		// GUI-side handlers speak stock command names; RpcCommand only types the renderer's set.
		const stockCommand = command as RpcCommand;
		const response = await client.stock(stockCommand, timeoutMs);
		if (!response.success) throw new Error(response.error);
		// The caller names the stock response shape it asked for.
		return response.data as T;
	};
}

/** Event types routed to the EventBatcher. Hoisted: one lookup table for the
 * process, not one allocation per frame. */
const AGENT_EVENT_TYPES: Record<string, true> = {
	agent_start: true,
	agent_end: true,
	turn_start: true,
	turn_end: true,
	message_start: true,
	message_update: true,
	message_end: true,
	tool_execution_start: true,
	tool_execution_update: true,
	tool_execution_end: true,
	auto_compaction_start: true,
	auto_compaction_end: true,
	manual_compaction_start: true,
	manual_compaction_end: true,
	auto_retry_start: true,
	auto_retry_end: true,
	retry_fallback_applied: true,
	retry_fallback_succeeded: true,
	model_changed: true,
	ttsr_triggered: true,
	todo_reminder: true,
	todo_auto_clear: true,
	irc_message: true,
	notice: true,
	thinking_level_changed: true,
	goal_updated: true,
	// The bridge's goal time limit (modes/goal.ts): the renderer toasts it, main pauses (sidecar-factory.ts).
	goal_time_limit_reached: true,
	// The bridge's autopilot status (modes/autopilot.ts), overlaid by main's coordinator first (`frameTransform`).
	// Its other frames (`autopilot_cycle_end`, `autopilot_stop_requested`, `autopilot_settled`) are for main only:
	// they leave through `frame` and reach no window.
	autopilot_update: true,
	// The built-in prompt suggestions (bridge modes/next-prompt.ts): candidates, and the feature's state/availability.
	next_prompt_update: true,
	next_prompt_config: true,
	// The other live sessions in this session's worktree or repository (modes/checkout-peers.ts): the board's row.
	checkout_peers: true,
	queue_update: true,
	token_rate: true,
	// The main loop's provider request went out / was answered (bridge turn-stages.ts): the working cue's model wait.
	model_request: true,
	read_group_metadata: true,
};

/**
 * Stock frame type → the event that re-emits the frame itself (pool wiring,
 * remote hosts). Every frame also goes out as `frame`; `ready`, `response`,
 * `available_commands_update` (emits its `commands`) and the batched agent
 * events are dispatched on their own.
 */
const FRAME_EVENTS: Record<string, string> = {
	extension_ui_request: "extensionUi",
	host_tool_call: "hostToolCall",
	host_uri_request: "hostUriRequest",
	subagent_lifecycle: "subagentFrame",
	subagent_progress: "subagentFrame",
	subagent_event: "subagentFrame",
	model_catalog_update: "modelCatalogUpdate",
	config_update: "configUpdate",
	prompt_result: "promptResult",
	session_settled: "sessionSettled",
	command_output: "commandOutput",
	session_info_update: "sessionInfoUpdate",
	extension_error: "extensionError",
	...Object.fromEntries([...LIVE_FRAME_TYPES].map(type => [type, "liveFrame"])),
	...Object.fromEntries(Object.keys(BTW_FRAME_TYPES).map(type => [type, "btwFrame"])),
};

/**
 * Frames that settle a run: the pool turns them into the tab's status, which a window reads as the run's end. Agent
 * events batched before one leave first, so a window has the run's agent_end (and its committed messages) by then.
 */
const RUN_SETTLE_FRAMES: Record<string, true> = { prompt_result: true, session_settled: true };

type Frame = Record<string, unknown>;

/** The live session's identity as last reported by `get_state`. */
export interface SidecarSessionIdentity {
	sessionId?: string;
	sessionFile?: string;
	/** The session's name; read only when the id changes, since a rename arrives as session_info_update. */
	sessionName?: string;
}

/** Host-only. The receiver rechecks immediately before an effect, after any asynchronous work. */
export interface BotCallSource {
	recheck(): Promise<string | null>;
}

export interface SidecarOptions {
	/** Resolves the system omp (path + version gate); consulted on every start(). */
	omp: () => Promise<OmpResolution>;
	/** The gui-bridge extension directory. Absent: no `-e`, no bridge (tests). */
	bridgeDir?: string;
	wslProject?: {
		profile: string;
		bridgeDir: string;
		choiceCwd?: string;
		tabTag: string;
		parent?: string;
		parentUnknown?: true;
		resumePending?: true;
	};
	wslFallbackText?: (reason: "notRegistered" | "notReady" | "noAuth" | "unavailable") => string;
	/** Recomputes host-specific launch options (such as `wslProject` / `wslFallbackText`) whenever the backend changes. */
	recomputeHostOptions?: (
		backend: IpcAgentBackendId | undefined,
	) => Pick<SidecarOptions, "wslProject" | "wslFallbackText">;
	/**
	 * Optional async initial-backend resolver for unspecified fresh local tabs created before machine
	 * setup's first backend detection finishes (prevents pinning CLI-only first runs to OMP).
	 */
	resolveInitialBackend?: () => Promise<IpcAgentBackendId | undefined>;
	/** Optional app-only MCP root, resolved before a spawn; never touches stock config. */
	builtinMcp?: () => Promise<BuiltinLaunch>;
	botLaunch?: (cwd: string) => Promise<BotLaunch>;
	/** Whether the Momo control tools are registered with the GUI's host tools (Settings switch); default off. */
	hostTools?: () => boolean;
	cwd: string;
	/** Only the dedicated, local Bots opener supplies this grant. Never a renderer launch option. */
	botChatId?: string;
	botChatPort?: number;
	botChatSessionPath?: string;
	extraFlags?: string[];
	/** Fresh GUI tabs must not inherit the CLI's persistent autoResume setting. */
	fresh?: boolean;
	/** Execution backend for this tab; omitted defaults to stock OMP in Rust `sidecar.open`. */
	backend?: IpcAgentBackendId;
	/** Registered account id bound to this tab (Account-First multi-account isolation). */
	accountId?: string;
	/** Optional sub-provider bound to this tab (e.g. OMP/OpenRouter upstream provider). */
	subProvider?: string | null;
	/** Per-account isolated environment overrides merged into spawn env and `sidecar.open` (never sent over IPC). */
	accountEnv?: Record<string, string>;
	/**
	 * When true (clean-slate 0 registered accounts), refuse to open a lane or spawn stock OMP
	 * against the host environment; hold in `waiting` (`needs_account`) until an account is bound.
	 */
	deferUntilAccount?: boolean;
	/**
	 * A held tab's own account, asked again on a restart: the account its resume handle records as its owner while it
	 * is enabled here with the handle's backend (sidecar-factory.ts), else none and the tab keeps waiting.
	 */
	resolveHeldAccount?: () =>
		| {
				accountId: string;
				backend: IpcAgentBackendId;
				modelSpec: string;
				subProvider: string | null;
				env: Record<string, string>;
		  }
		| undefined;
	/** Import a legacy stock session into its replacement backend on first open. */
	restoreStockHistory?: boolean;
	/** Backend-neutral resume handle persisted across hibernation and restarts. */
	resumeHandle?: unknown;
	/** A restored non-OMP tab's title and its source the saved layout kept (a title on `resumeHandle` wins). */
	sessionTitle?: { text: string; source: string };
	/** Optional model identifier for non-OMP backends. */
	model?: string;
	/** The orchestration role's speed tier for a lane that has no resume handle yet (the handle keeps the chat's own). */
	speed?: SpeedMode;
	/** The orchestration role's reasoning effort for a lane that has no resume handle yet (the handle keeps its own). */
	effort?: string;
	/** Optional prior conversation history handed off on account/backend switch (`sidecar.open`). */
	initialHistory?: Array<{ role: string; content: string }>;
	/** Optional Direct LLM API configuration when `backend` is `direct_api`. */
	directApi?: unknown;
	/**
	 * Session kind: "agent" (default) or "chat" (a conversation outside any
	 * project). Both spawn the same argv with omp's full tool set; omp itself
	 * has no notion of the kind, so the GUI records chat sessions in its own
	 * metadata (session-kinds.ts) for the sidebar's Chats section.
	 */
	kind?: "agent" | "chat";
	/**
	 * Resolves proxy env vars (PI_PROXY / HTTPS_PROXY / …) injected at spawn —
	 * the GUI proxy pref or the macOS system proxy. Finder-launched apps have
	 * no shell env, so without this a proxy-only network (e.g. codex's
	 * chatgpt.com backend behind a firewall) hangs every provider request.
	 * Called on every start()/restart(); crash-loop respawns reuse the last
	 * result. Resolution failure degrades to no proxy env, never a spawn block.
	 */
	proxyEnv?: () => Promise<Record<string, string>>;
	/**
	 * Resolves the login-shell PATH overlay injected at spawn. Finder-launched
	 * apps inherit launchd's bare PATH, so agent-spawned tools configured by
	 * bare name (MCP servers, CLI helpers) die with ENOENT while the terminal
	 * TUI works. Same point-of-use pattern as proxyEnv: called on every
	 * start()/restart(), failure degrades to the inherited PATH.
	 */
	shellEnv?: () => Promise<Record<string, string>>;
	/**
	 * Waits until no other live omp owns the stored session this start opens (session-free.ts): one that still owns it
	 * would make the new omp move the session to another file. `owned` (still held when the wait ran out) opens
	 * nothing: the tab is `error` with `sessionOwnedText`, and Restart waits again. Absent (tests): no wait.
	 */
	sessionFree?: (sessionPath: string) => Promise<"free" | "owned">;
	/** The localized reason a start gave up on a session another omp holds. */
	sessionOwnedText?: () => string;
	/**
	 * The reply language's English name (`Korean`; the Settings choice, else the
	 * device language), passed to omp as `MOMO_REPLY_LANGUAGE` for the
	 * gui-bridge's reply-language instruction. Same point-of-use pattern as
	 * proxyEnv: read on every spawn, and by `syncReplyLanguage()` for the live
	 * session. Undefined: no instruction.
	 */
	replyLanguage?: () => string | undefined;
	/**
	 * The browser agents use (`ego` or `builtin`: the Default browser pref met with whether ego-browser is
	 * installed), passed to omp as `MOMO_BROWSER` for the gui-bridge's browser section. Resolved on every
	 * `start()` (a restart after an exit reuses it) and by `syncDefaultBrowser()` for the live session. Absent: no
	 * variable, the section stays off.
	 */
	defaultBrowser?: () => Promise<AgentBrowser> | AgentBrowser;
	defaultBrowserFallback?: () => AgentBrowser | undefined;
	/**
	 * ego-browser's folder when it is installed (null when not): added to the session's PATH, since the browser
	 * section has agents run a bare `ego-browser` and it is also found where the login shell's PATH may not look
	 * (`~/.local/bin`). Added whatever the choice, so a live switch to ego-browser finds it too.
	 */
	egoBrowserDir?: () => Promise<string | null>;
	/**
	 * Settings › General › Profile (how the agent addresses the user, their
	 * development experience), passed to omp as JSON in `MOMO_USER_PROFILE`
	 * and pushed by `syncUserProfile()` (same point-of-use pattern as
	 * replyLanguage). Absent or empty: no profile section.
	 */
	userProfile?: () => UserProfile;
	/**
	 * The prompt-suggestion switches (prefs `nextPromptSuggestions`,
	 * `nextPromptInline`), passed to omp as JSON in `MOMO_NEXT_PROMPT` on
	 * every spawn and pushed by `syncNextPrompt()` (same point-of-use pattern as
	 * replyLanguage). Absent: the bridge's default (on).
	 */
	nextPrompt?: () => NextPromptSettings;
	/**
	 * The automatic-title switches (prefs `autoTitle`, `autoTitleEvolve`), passed to omp as JSON in
	 * `MOMO_AUTO_TITLE` on every spawn and pushed by `syncAutoTitle()` (same point-of-use pattern as
	 * nextPrompt). The spawn adds `suppressed`, read from the environment omp is started with.
	 * Absent: the bridge's default (on).
	 */
	autoTitle?: () => AutoTitleSettings;
	/**
	 * Whether judge-model assists are on (pref `judgeAssist`, default on), passed as `MOMO_JUDGE_ASSIST` ("0" or
	 * "1") on every spawn and pushed by `syncJudgeAssist()`. The bridge still asks the judge only while stock's
	 * `hasNativeJudge` holds. Absent: the bridge's default (on).
	 */
	judgeAssist?: () => boolean;
	/**
	 * The paired device a host tab runs for (and this host's name), passed as
	 * JSON in `MOMO_PROMPT_ORIGIN`: the bridge journals it per user message
	 * (prompt-origin.ts). Absent for this machine's own tabs.
	 */
	promptOrigin?: PromptOriginEnv;
	/**
	 * What this tab's omp is told about the control socket (`controlEnv`, src/main/control-socket/env.ts): its
	 * address, for this computer's own tabs and the ones it runs for a paired device or the phone page alike.
	 * Read on every spawn. Absent: nothing.
	 */
	controlEnv?: () => Record<string, string>;
	/** Pool's tab id, not this process's private lane id. */
	itemWorkerTab?: string;
	itemWorkerPeer?: string;
	itemsFile?: string;
	/**
	 * The delegation strength this tab starts with (prefs `delegationMode`, the
	 * composer chip's last choice), passed as `MOMO_DELEGATION` on every
	 * spawn; a live change goes straight to the tab's bridge. Absent or
	 * `default`: the user's own task settings.
	 */
	delegation?: () => DelegationMode;
	/**
	 * The Settings › Models & providers account-rotation mode, passed to omp as
	 * `MOMO_ACCOUNT_ROTATION` and pushed by `syncAccountRotation()` (same
	 * point-of-use pattern as replyLanguage). Absent: stock selection.
	 */
	accountRotation?: () => AccountRotationMode;
	/** The even-rotation ledger every local omp shares (`MOMO_ACCOUNT_ROTATION_STATE`). */
	accountRotationLedger?: string;
	/**
	 * Settings › Models & accounts › Credit use (prefs `creditSpend`, default off), passed as `MOMO_CREDIT_SPEND` on
	 * every spawn and pushed by `syncCreditSpend()`. Absent: the bridge's default (off).
	 */
	creditSpend?: () => boolean;
	/** The Momo model-role picks every local omp shares (`MOMO_MOMO_ROLES`, momo-role-contracts.ts). */
	momoRolesFile?: string;
	/**
	 * The flags the tab cwd's launch profile adds (`launchFlags` of the core's prefs), read at every spawn. Absent: no
	 * profile flags, and no prefs file is touched.
	 */
	launchFlags?: (cwd: string) => string[];
	/** How long a closed tab's omp gets to end on its own (stdin closed) before its stop's SIGTERM; 0 or absent: none. */
	gracefulStopMs?: () => number;
	/**
	 * Rewrites a frame before anything sees it (Autopilot's coordinator adds the children and the ship queue to
	 * `autopilot_update`). Must be synchronous and return a frame of the same type.
	 */
	frameTransform?: (frame: Record<string, unknown>) => Record<string, unknown>;
	/**
	 * Persists a crash report (reason + stderr tail) for post-mortem diagnosis.
	 * Same point-of-use injection as `proxyEnv`/`shellEnv`: the real
	 * implementation is `writeRuntimeLog`, which resolves its path through
	 * Electron's `app`, so the manager must keep working without it.
	 */
	reportFailure?: (report: SidecarFailureReport) => void;
	/** Logs a start that has not answered after `START_SLOW_MS`, with what it said so far; once per spawn. */
	reportSlowStart?: (report: SlowStartReport) => void;
	/**
	 * Each step of the tab's way back after the core that ran its lane ended (source `core-loss`): `lane-lost`, then
	 * `resolve-slow` (what the start still waits on after `RECOVERY_SLOW_MS`), `resolved`, `launch` and `spawned`, each
	 * with how long since the loss. Nothing is reported outside a recovery.
	 */
	reportRecovery?: (step: LaneRecoveryStep, details: Record<string, string | number | boolean>) => void;
	/** The last lines omp `pid` wrote to its own log (default `ompLogTail`; tests inject). */
	readOmpLog?: (pid: number, spawnedAt: Date) => Promise<string[]>;
	/** The core could not lower its child's scheduling priority; the spawn still succeeded. */
	reportPriorityFailure?: (reason: string) => void;
	/**
	 * A catalog `provider/model` selector for `runtime` (src/main/boot-model.ts).
	 * Absent: a spawn that exits for lack of a usable model just crash-loops.
	 */
	bootModel?: (runtime: OmpRuntime) => Promise<string>;
	/**
	 * The app's one queue of omp starts (the core's, `sidecar/queue.rs`: two at once, a place held 15 s at most). Present:
	 * this tab's starts go through it, and a field here reconfigures it for the starts after (tests). Absent (tests):
	 * every start goes at once.
	 */
	startQueue?: { startsAtOnce?: number; startSlotCapMs?: number };
	/** The file that names the omps the app runs for the next launch's reap (`omp-processes.ts`); the lane writes it. Absent (tests): none kept. */
	ledgerFile?: string;
	/** The journal of the person's queued messages (`<userData>/held-queue.json`, core `sidecar/held_queue.rs`); the lane writes it. Absent (tests): kept in memory. */
	heldQueueFile?: string;
	/** A tab on another backend's last prompt suggestion, kept across a relaunch (`<userData>/next-prompt-kept.json`, core `sidecar/suggest_kept.rs`); the lane writes it. Absent (tests): not kept. */
	suggestFile?: string;
	/**
	 * Momo's `<userData>/prefs.json`: a tab on another backend keeps its approval mode there (core
	 * `prefs::powers::momo_approval_mode`), never in omp's `config.yml`, which it only reads once while the pref is unset.
	 * Absent (tests): not kept.
	 */
	prefsFile?: string;
	/** How long `agent_end` (and every frame behind it) may wait for its entry ids (the lane's default: 5 s). */
	entryIdTimeoutMs?: number;
	/** Test seam, the lane's clocks: `stopGraceMs`, `killWaitMs`, `stderrDrainMs`, `restartDelaysMs`. */
	tuning?: { stopGraceMs?: number; killWaitMs?: number; stderrDrainMs?: number; restartDelaysMs?: number[] };
	/**
	 * Whose the processes this tab's omps start are (`session-processes.ts`): the tab's tag goes into every spawn's
	 * environment, and what still carries it ends once the tab is disposed. Absent (tests): no tag.
	 */
	sessionProcesses?: Pick<SessionProcesses, "open">;
	/** How long a started omp may stay silent before its tab reads slow (`START_SLOW_MS`; tests shorten it). */
	startSlowMs?: number;
	/** How long a recovering start may wait on its resolve before `resolve-slow` (`RECOVERY_SLOW_MS`; tests shorten it). */
	recoverySlowMs?: number;
	/** How long a start may wait on one input it resolves before it goes on without it (`START_INPUT_MS`; tests shorten it). */
	startInputMs?: number;
	/** Logs an input a start went on without, past `START_INPUT_MS` (source `omp-start-input`). */
	reportStartInput?: (input: string, details: Record<string, string | number | boolean>) => void;
	/** Optional orchestration role this tab executes under (drives role-specific failover chains). */
	orchestrationRole?: "defaultCoordinator" | "worker" | "review" | "fastHelper";
	/** How long after a lost core a tab without a new omp is told (`RECOVERY_NOTICE_MS`; tests shorten it). */
	recoveryNoticeMs?: number;
	/**
	 * A tab the core's loss took is not ready `RECOVERY_NOTICE_MS` later; once per loss. Answers the message the tab's
	 * status shows meanwhile (an `error` with Restart), or nothing.
	 */
	onRecoveryStuck?: (stuck: RecoveryStuck) => string | undefined;
}

/** A tab not ready `RECOVERY_NOTICE_MS` after the core that ran it was lost, as handed to `onRecoveryStuck`. */
export interface RecoveryStuck {
	/** The tab's lane id, as its `core-loss` lines name it. */
	lane: string;
	sessionPath: string | null;
	waitedMs: number;
}

/** A start past `START_SLOW_MS`, as handed to `reportSlowStart`. */
export interface SlowStartReport {
	waitedMs: number;
	stderr: string[];
	/** The omp's own log tail (`ompLogTail`): what it said when stderr says nothing. */
	ompLog: string[];
	/** omp printed `ready` (it reached its RPC loop's setup), so the wait is in what follows. */
	ready: boolean;
	/** The stock commands sent and not answered, oldest first: the one omp is held in leads. */
	unanswered: string[];
	cwd: string;
}

/** One crash-loop step, as handed to `reportFailure`. */
export interface SidecarFailureReport {
	/** Exit/signal reason with the leading stderr line appended. */
	reason: string;
	/** Respawn about to be scheduled, or the exhausted count on the final error. */
	attempt: number;
	maxAttempts: number;
	/** stderr tail captured from this spawn (up to STDERR_TAIL_LINES). */
	stderr: string[];
	cwd: string;
}

/**
 * The workspace's launch profile flags. Any failure (prefs unreadable, the core away) degrades to no flags, never a
 * spawn block. Profile changes require a sidecar restart: flags are spawn-time argv, there is no live apply.
 */
function loadLaunchProfileFlags(read: ((cwd: string) => string[]) | undefined, cwd: string): string[] {
	if (!read) return [];
	try {
		return read(cwd);
	} catch {
		return [];
	}
}

/**
 * Runs once, between a fresh tab's first bridge connect and its `ready`, while
 * the tab still reports `starting` (src/main/worktree-lifecycle.ts). Resolves
 * the cwd the tab must restart in as a fresh session, or null to report ready
 * where it is. A rejection counts as null.
 */
export type SidecarStartGate = (bridge: BridgeClient, cwd: string) => Promise<string | null>;

/**
 * What a lane of the core says (`native/momo/crates/core/src/sidecar`): every event names its tab and `cmd`, the
 * highest message of that tab the lane had applied when it sent the event. An ask also names itself (`ask`) and is
 * answered by the request of the same name in the past tense, carrying that number.
 */
interface LaneEvent {
	tab: string;
	cmd: number;
}
interface FrameEvent extends LaneEvent {
	botCallSpawn?: number;
	desktopSpawnId?: number;
}
interface LaneAsk extends LaneEvent {
	ask: number;
	/** The generation of the core that asked (`CoreProcess.generation`), added when the ask is taken from the listener. */
	generation: number;
}
interface ResolveAsk extends LaneAsk {
	sessionPath: string | null;
}
interface LaunchAsk extends LaneAsk {
	open: SessionOpen;
	model?: string;
	bridgeAddress?: string | null;
}
interface ExitAsk extends LaneAsk {
	stderr: string;
	booted: boolean;
	/** This spawn already carried `--model @default` / a catalog model: the matching recovery is spent (one respawn each). */
	fallbackArmed: boolean;
	noModelArmed: boolean;
}
interface SlowAsk extends LaneAsk {
	pid: number;
	spawnedAt: number | string;
}
interface SessionWaitAsk extends LaneAsk {
	sessionPath: string;
}
interface StatusEvent extends LaneEvent {
	payload: SidecarStatusPayload;
}
interface PidEvent extends LaneEvent {
	pid?: number;
	executionHost?: "wsl" | "agent";
	spawnId: number;
	wrapped: boolean;
	priorityError?: string;
}
interface SessionEvent extends LaneEvent {
	identity: SidecarSessionIdentity | null;
}
interface TabSessionEvent extends LaneEvent {
	sessionPath: string | null;
	isNew: boolean;
}
interface BridgeStateEvent extends LaneEvent {
	connected: boolean;
	error?: string;
}
interface TextEvent extends LaneEvent {
	text: string;
}
interface FailureEvent extends LaneEvent {
	report: SidecarFailureReport;
}
interface SlowReportEvent extends LaneEvent {
	report: SlowStartReport;
}

interface AnswerEvent extends LaneEvent {
	/** The number of the message (`sidecar.command`, `sidecar.barrier`) this answers. */
	seq: number;
}

type LaneListener = (name: string, data: LaneEvent, bin: Uint8Array | null, generation: number) => void;

/** Every live manager by its tab id: the core's events name the tab they are for. */
const lanes = new Map<string, LaneListener>();
/** Every manager not yet disposed: a tab on another backend asks a ready omp tab of this computer (`#ompTab`). */
const managers = new Set<SidecarManager>();
let listening = false;

const LANE_EVENTS = [
	"resolve",
	"launch",
	"exit",
	"gateAsk",
	"slow",
	"sessionWait",
	"status",
	"wslFallback",
	"spawned",
	"exited",
	"frame",
	"answer",
	"session",
	"tabSession",
	"bridgeState",
	"bridgeLost",
	"stderr",
	"failure",
	"slowReport",
	"agentEvent",
	"agentBackend",
	"speed",
	"resumeHandle",
	"disposed",
] as const;

/** Subscribes once, across every core this app starts: the listeners belong to the process object, not to a start. */
function listen(): void {
	if (listening) return;
	listening = true;
	for (const name of LANE_EVENTS) {
		core().on(`sidecar.${name}`, (data, bin, generation) => {
			const event = data as LaneEvent;
			lanes.get(event.tab)?.(name, event, bin, generation);
		});
	}
}

/** The core's own failures: a request it could not answer. The lane's and the bridge's faults are told apart by code. */
const CORE_CODES: Record<string, true> = { core_exited: true, core_unavailable: true, timeout: true };

/**
 * Rebuilds what `GuiBridgeClient.request` rejected with from the lane's fault: a bridge that sent a code gives a
 * `LocalCommandError` of it (the codes the GUI explains: `unsupported_omp`), one that sent none a plain error.
 */
function bridgeError(error: unknown): unknown {
	if (!(error instanceof CoreError) || CORE_CODES[error.code] === true) return error;
	if (error.code === "bridge_error") return new Error(error.message);
	if (error.code === "bridge_disconnected")
		return new LocalCommandError("GUI bridge is not connected", "bridge_unavailable");
	return new LocalCommandError(error.message, error.code);
}

/** The tab's omp's gui-bridge, as main's code knows it: each request goes through the tab's lane in the core. */
class BridgeRelay implements BridgeClient {
	connected = false;
	#closed = false;
	readonly #tab: string;
	readonly #nextSeq: () => number;

	readonly generation: number;
	readonly spawnId: number;

	constructor(
		tab: string,
		nextSeq: () => number,
		generation: number,
		spawnId: number,
		readonly wrapped: boolean,
	) {
		this.#tab = tab;
		this.#nextSeq = nextSeq;
		this.generation = generation;
		this.spawnId = spawnId;
	}

	/** The omp this relay was made for is gone: a request no longer reaches the tab's next omp. */
	close(): void {
		this.#closed = true;
		this.connected = false;
	}

	/**
	 * `options.timeoutMs`: a request the bridge has not answered by then rejects (`bridge_timeout`). Without it a
	 * request waits as long as the bridge takes (a user prompt, a login).
	 */
	request<T = unknown>(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<T> {
		return this.#request("sidecar.bridge", { method, params }, options);
	}

	guiCommand(command: RpcCommand["type"]): Promise<unknown> {
		return this.#request("sidecar.guiBridge", { command });
	}

	async turnEdits(signal: AbortSignal): Promise<RpcTurnEdits> {
		signal.throwIfAborted();
		const turn = await this.#request<
			Pick<RpcTurnEdits, "cwd" | "messages"> & { startedAt: unknown; endedAt: unknown }
		>("sidecar.turnEdits", undefined, { signal });
		// Legacy journal dates used this host's Date.parse, not the bridge's Bun parser.
		const epochMs = (stamp: unknown) => {
			const ms = typeof stamp === "string" ? Date.parse(stamp) : stamp;
			return typeof ms === "number" && Number.isFinite(ms) ? ms : null;
		};
		return { ...turn, startedAt: epochMs(turn.startedAt), endedAt: epochMs(turn.endedAt) };
	}

	queueCommand(command: RpcCommand): Promise<unknown> {
		return this.#request("sidecar.queue", { command, bridgeConnected: this.connected });
	}

	async #request<T>(
		route: "sidecar.bridge" | "sidecar.guiBridge" | "sidecar.queue" | "sidecar.turnEdits",
		target?:
			| { method: string; params: unknown }
			| { command: string }
			| { command: RpcCommand; bridgeConnected: boolean },
		{ timeoutMs, signal }: { timeoutMs?: number; signal?: AbortSignal } = {},
	): Promise<T> {
		if (this.#closed || core().generation !== this.generation) {
			if (route === "sidecar.queue") throw new Error("Sidecar disconnected");
			throw new LocalCommandError("GUI bridge closed", "bridge_unavailable");
		}
		try {
			// `seq` is taken before the first await: messages leave in the order main makes them.
			const { result } = await core().call<{ result: T }>(
				route,
				{
					tab: this.#tab,
					seq: this.#nextSeq(),
					spawnId: this.spawnId,
					...target,
					...(timeoutMs === undefined ? {} : { timeoutMs }),
				},
				{
					timeoutMs: timeoutMs === undefined ? NO_DEADLINE_MS : timeoutMs + CORE_ANSWER_SLACK_MS,
					generation: this.generation,
					signal,
				},
			);
			return result.result;
		} catch (error) {
			if (
				route === "sidecar.queue" &&
				error instanceof CoreError &&
				(error.code === "queue_error" || error.code === "sidecar_disconnected")
			)
				throw new Error(error.message);
			throw bridgeError(error);
		}
	}
}

/** Which of the lane's messages change what the mirror predicts at once (see the fences in `SidecarManager`). */
interface Fences {
	/** The omp is gone from the mirror's view: what the lane says of an omp before it applied this is of the old one. */
	life?: boolean;
	/** The status is predicted: a status the lane sent before it applied this describes what came before. */
	status?: boolean;
	/** The cwd is predicted. */
	cwd?: boolean;
}

/**
 * A conversation in stock's transcript shape (`get_messages`, a journal or session file the core read), as the compact
 * `{role, content}` text a switch hands the next account: user and assistant text only, the last 40 messages. Another
 * session's mail (stock's `custom` message `momo.mail`) is a user turn: a mail that woke the tab carries the prior
 * conversation it was handed (R16 B5) and the question the reply answers.
 */
function compactHistory(rawMessages: unknown[]): Array<{ role: string; content: string }> {
	const history: Array<{ role: string; content: string }> = [];
	for (const entry of rawMessages) {
		if (!entry || typeof entry !== "object") continue;
		const row = entry as Record<string, unknown>;
		const stockRole = typeof row.role === "string" ? row.role.trim().toLowerCase() : "";
		const role = stockRole === "custom" && row.customType === MAIL_CUSTOM_TYPE ? "user" : stockRole;
		if (role !== "user" && role !== "assistant") continue;
		let text = "";
		if (typeof row.content === "string") {
			text = row.content.trim();
		} else if (Array.isArray(row.content)) {
			text = row.content
				.map(part => {
					if (!part || typeof part !== "object") return "";
					const block = part as Record<string, unknown>;
					return typeof block.text === "string" ? block.text : "";
				})
				.filter(Boolean)
				.join("\n")
				.trim();
		}
		if (text) history.push({ role, content: text });
	}
	return history.slice(-40);
}

/**
 * One tab's omp: the client of its lane in the core (`native/momo/crates/core/src/sidecar`, which spawns omp,
 * owns its stdio and its bridge socket and runs the ready/restart/stop state machine) and the mirror of what the lane
 * says, written from its events and, for the few calls whose effect the TypeScript always had at once, from the call.
 *
 * What stays here is main's: how a spawn is made (the lane asks, `#onLaunch`), the frames' routing (`#onFrame`), the
 * GUI-side commands (`RpcClient`) and everything a caller reads synchronously.
 *
 * Mirror and predictions: `start()` and `restart()` read `starting`, `restart()`/`kill()`/`sleep()`/`dispose()` read
 * the omp gone, `sleep()` of a live omp reads `asleep`, `restart(cwd)`/`adoptCwd(cwd)` the cwd, all before the lane
 * answers. The lane's own event for one of those is kept out by a fence (`cmd` lower than the message's number: it
 * describes the state before it), and the status it echoes is not emitted a second time.
 */
export class SidecarManager extends EventEmitter {
	#tab: string = randomUUID();
	/** The number of the last message main sent the lane; each message of the tab takes the next one. */
	#seq = 0;
	/** Monotonic generation incremented on every lane open/reopen so stale open completions cannot clean up a newer lane. */
	#openGen = 0;
	/** Monotonic lifecycle generation incremented on every open, start, restart, wake, kill, spawn, backend switch, or dispose so delayed sleep confirmations cannot retire a newer RPC handle. */
	#lifecycleGen = 0;
	/** `#lifecycleGen` of a `wake()` that resolved with `woke: false` (did not spawn a replacement). */
	#noopWakeGen = 0;
	/** `#lifecycleGen` observed when a superseded `sleep()` confirmed in the core. */
	#sleptDuringGen = 0;
	/** R13: This tab is known to hold a conversation (opened with a handoff, a completed message, a read history). */
	#heldConversation = false;
	/** R11 P1-1: Bumped only by a genuinely newer account/backend switch (or account invalidation), never by a normal spawn. */
	#switchEpoch = 0;
	/** R15-11: The read of the conversation of a tab whose account went away, made before its omp stopped. */
	#invalidationRead: Promise<void> | undefined;
	/** R16 B2: The session file a restored tab reopens, known before it ever starts (`rememberSessionFile`, `restart`). */
	#savedSessionFile: string | null = null;
	/** R16 B2a: The last saved session file named to the core (`#keepSavedSession`). */
	#keptSessionFile: string | null = null;
	/** The lane exists in the core (`sidecar.open` was sent and has not ended). */
	#opened = false;
	#openingPolicy?: Promise<unknown>;
	#botLaunch: { id: string; port: number; path: string | null } | undefined;
	#botLane = false;
	#guestExitUnknown = false;
	#alive = false;
	#pid: number | undefined;
	#rpcClient: RpcClient | null = null;
	#desktopProcess: (DesktopSlotProcess & { owner: number }) | null = null;
	/** The running omp's bridge; null while none runs. */
	#bridge: BridgeRelay | null = null;
	/** The spawned process is a tab on another backend (`executionHost: "agent"`): no bridge, the core's lane answers. */
	#agentLane = false;
	/** What the lane of a tab on another backend was last told of prompt suggestions (null: an OMP lane). */
	#laneTold: { suggestions: boolean; shown: boolean } | null = null;
	/** A {@link #tellLane} send is in flight. */
	#laneTelling = false;
	#batcher: EventBatcher | null = null;
	/** Who shows the tab now (`setShown`): the pool's windows, paired devices, views. */
	readonly #shownBy = new Set<string>();
	/**
	 * The lane sends every `message_update` after the first of its message reduced (`sidecar/stream.rs`); this rebuilds
	 * them whole, as a paired device rebuilds a host's. The lane sends whole again wherever this may lack the base.
	 */
	readonly #rebuild = createLinkEventDecoder();
	/** What waits for the lane's answer event of a message (`seq`): a stock command's response, a barrier. */
	readonly #answers = new Map<number, (bin: Uint8Array | null) => void>();
	#lifeFence = 0;
	#statusFence = 0;
	#cwdFence = 0;
	/** The JSON of the status last predicted: the lane's echo of it is not emitted again. */
	#echo: string | null = null;
	/**
	 * `asleep` until something calls start(): a restored background tab costs nothing until it is shown. start() flips
	 * to `starting` at once, so "is a spawn already under way?" is answerable from this field alone.
	 */
	#status: SidecarStatus = "asleep";
	/**
	 * The last `status` event's detail. An early failure (e.g. omp not found) fires before the window subscribes; the
	 * renderer's boot snapshot (SIDECAR_STATUS_GET) reads this so the reason is not lost.
	 */
	#statusDetail: Omit<SidecarStatusPayload, "status" | "cwd"> = {};
	#options: SidecarOptions;
	#runtime: OmpRuntime | null = null;
	#proxyEnvVars: Record<string, string> = {};
	#builtinMcp: BuiltinLaunch = { args: [] };
	#defaultBrowser: AgentBrowser | undefined;
	#egoBrowserDir: string | null = null;
	#shellEnvVars: Record<string, string> = {};
	/** The session this tab is on, for every spawn of it: the lane's, told by `sidecar.tabSession` (a lost core opens a lane on it). */
	#sessionPath: string | null = null;
	#isNew: boolean;
	#pendingDefaultBackend: boolean;
	#resolvingDefaultBackend = false;
	#resolveBackendToken = 0;
	#deferUntilAccount: boolean;
	#accountId: string | undefined;
	#subProvider: string | null | undefined;
	#accountEnv: Record<string, string> | undefined;
	/** The user's own environment turned stock's automatic titles off for this spawn (see AutoTitleSettings). */
	#titleSuppressed = false;
	/** Last session identity `get_state` reported; null when a session change made it unknown. */
	#session: SidecarSessionIdentity | null = null;
	/** The native session id a tab on another backend last named as its `"session"` (its verified resume handle's). */
	#nativeSession: string | null = null;
	#disposed = false;
	/** One-shot gate held until the first spawn's `ready` (see SidecarStartGate). */
	#startGate: SidecarStartGate | null = null;
	/** True when `setStartGate` arrived before initial backend resolution opened the lane, so `#ensureOpen` must send `sidecar.gate`. */
	#startGatePending = false;
	/** The tab's process tag, made at its first spawn and kept for every later one. */
	#processes: SessionProcessHandle | null = null;
	/** When the core that ran this tab's lane ended, until the tab is ready again (`reportRecovery`). */
	#lostAt: number | null = null;
	/** `RECOVERY_NOTICE_MS` after a loss that started this tab again (`#armStuck`). */
	#stuckTimer: NodeJS.Timeout | undefined;
	/** The start under way since the lane asked for its inputs, and when each stage of it was reached (`#startStep`). */
	#opening: { at: number; steps: string[] } | null = null;

	constructor(options: SidecarOptions) {
		super();
		if (options.botChatId !== undefined) {
			const { botChatId, botChatPort, botChatSessionPath, ...ordinary } = options;
			this.#options = ordinary;
			if (botChatPort !== undefined)
				this.#botLaunch = { id: botChatId, port: botChatPort, path: botChatSessionPath ?? null };
		} else this.#options = options;
		this.#isNew = options.fresh === true;
		this.#deferUntilAccount = options.deferUntilAccount === true;
		this.#accountId = options.accountId;
		this.#subProvider = options.subProvider;
		this.#accountEnv = options.accountEnv ? { ...options.accountEnv } : undefined;
		// A reopened tab on another backend already holds its session: a later ⌘N must clear it for its listeners.
		this.#nativeSession = this.#verifiedNativeId(options.resumeHandle);
		this.#pendingDefaultBackend =
			!this.#deferUntilAccount && options.backend === undefined && options.resolveInitialBackend !== undefined;
		lanes.set(this.#tab, (name, data, bin, generation) => this.#onLane(name, data, bin, generation));
		managers.add(this);
		listen();
	}

	get status(): SidecarStatus {
		return this.#status;
	}

	/** Last status with its message/restart detail, for late subscribers. */
	get statusPayload(): SidecarStatusPayload {
		return { status: this.#status, cwd: this.#options.cwd, ...this.#statusDetail };
	}

	get wslTabTag(): string | undefined {
		return this.#options.wslProject?.tabTag;
	}

	get cwd(): string {
		return this.#options.cwd;
	}

	get kind(): "agent" | "chat" {
		return this.#options.kind ?? "agent";
	}

	get backend(): IpcAgentBackendId | undefined {
		return this.#options.backend;
	}

	get resumeHandle(): unknown {
		return this.#options.resumeHandle;
	}

	get accountId(): string | undefined {
		return this.#accountId;
	}

	get model(): string | undefined {
		return this.#options.model;
	}

	get subProvider(): string | null | undefined {
		return this.#subProvider;
	}

	get orchestrationRole(): "defaultCoordinator" | "worker" | "review" | "fastHelper" {
		return this.#options.orchestrationRole ?? "defaultCoordinator";
	}

	get needsAccount(): boolean {
		return this.#deferUntilAccount;
	}

	applyAccountSelection(selection: {
		accountId: string;
		backend: IpcAgentBackendId;
		model?: string | null;
		subProvider?: string | null;
		env?: Record<string, string>;
		reopen?: boolean;
		preserveSession?: boolean;
		initialHistory?: Array<{ role: string; content: string }>;
	}): boolean {
		if (this.#disposed) return false;
		const wasDeferred = this.#deferUntilAccount;
		const prevBackend = this.#options.backend;
		const backendChanged =
			prevBackend === undefined ||
			prevBackend.kind !== selection.backend.kind ||
			(prevBackend.kind !== "omp" &&
				selection.backend.kind !== "omp" &&
				prevBackend.provider !== selection.backend.provider);
		const accountChanged = this.#accountId !== selection.accountId;
		// R9 P2-15: Explicit `model: null` (or switching account/backend without a new model) MUST
		// clear the previous backend/account's stale model instead of carrying it across!
		const nextModel =
			selection.model === null
				? undefined
				: selection.model !== undefined
					? selection.model
					: accountChanged || backendChanged
						? undefined
						: this.#options.model;
		const modelChanged = this.#options.model !== nextModel;
		const subProviderChanged =
			selection.subProvider !== undefined && (this.#subProvider ?? null) !== (selection.subProvider ?? null);
		const nextEnv = selection.env ? { ...selection.env } : undefined;
		const envChanged = JSON.stringify(this.#accountEnv ?? null) !== JSON.stringify(nextEnv ?? null);

		this.#accountId = selection.accountId;
		this.#subProvider = selection.subProvider ?? null;
		this.#accountEnv = nextEnv;
		this.#options = {
			...this.#options,
			accountId: selection.accountId,
			subProvider: selection.subProvider ?? null,
			accountEnv: nextEnv,
			model: nextModel,
			...(selection.initialHistory && selection.initialHistory.length > 0
				? { initialHistory: selection.initialHistory }
				: {}),
		};
		if (selection.reopen === false) {
			return false;
		}
		this.#deferUntilAccount = false;

		if (
			wasDeferred ||
			backendChanged ||
			accountChanged ||
			envChanged ||
			!this.#opened ||
			((modelChanged || subProviderChanged) && this.#status !== "ready")
		) {
			// R7 P1-5: Never carry profile-private CLI/OMP resume handles across different accounts. The account a
			// handle records as its owner is not another one: a held tab picked onto it resumes its own thread.
			const canPreserveSession =
				selection.preserveSession === true &&
				!backendChanged &&
				(!accountChanged ||
					selection.backend.kind === "direct_api" ||
					resumeOwnerOf(this.#options.resumeHandle) === selection.accountId);
			this.switchBackend(selection.backend, {
				preserveSession: canPreserveSession,
				preserveAccount: true,
			});
			if (!this.#opened) {
				if (wasDeferred && this.#botLaunch?.path) this.restart(undefined, this.#botLaunch.path);
				else this.start();
			}
			return true;
		}
		return false;
	}

	/**
	 * R9/R10 P1-3: Captures compact conversation history from a live ready lane before a reopening
	 * account/backend switch so the replacement lane receives prior context via `sidecar.open`.
	 * Returns `{ ok: false, error }` on timeout, disposal, or RPC failure so callers abort the
	 * switch instead of silently wiping conversation history!
	 */
	async snapshotHistoryForSwitch(
		timeoutMs = 5000,
	): Promise<{ ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string }> {
		if (this.#disposed) {
			return { ok: false, error: "Tab was closed before snapshotting conversation history" };
		}
		// R11 P1-5 / R13: A switch never discards a conversation it did not read. The one rule, by status:
		// - asleep: wake it on its session, then read it (a failed wake refuses the switch);
		// - starting / restarting: wait until it is ready, then read it;
		// - error / exited: it cannot be read (Core wakes only an asleep lane), so a tab that holds a conversation
		//   refuses the switch; one that never had any (e.g. its first launch failed) switches with no history;
		// - no account (waiting; or an error/exit after its account was disabled or removed, R16 B1; or the core's
		//   "No account configured", R16 B4): nothing runs that could be read. The conversation read when its account
		//   went away (`invalidateAccount`), else the one it saved (journal or session file, R16 B2), else none.
		if (
			this.#status === "waiting" ||
			this.#deferUntilAccount ||
			(this.#status === "error" && this.#statusDetail.needsAccount === true)
		) {
			await this.#invalidationRead;
			const staged = this.#options.initialHistory ?? [];
			if (staged.length > 0) return { ok: true, history: staged };
			return this.#readSaved();
		}
		const unread = "Could not read the tab's conversation before switching; restart the tab and try again";
		if (this.#status === "asleep") {
			const woke = await this.wake();
			if (!woke || this.#status === "asleep") return { ok: false, error: unread };
		}
		if (this.#status === "starting" || this.#status === "restarting") {
			const ready = await this.waitForSwitchSettlement(timeoutMs * 3);
			if (!ready.ok) return { ok: false, error: ready.error ?? unread };
		}
		if (this.#status === "error" || this.#status === "exited") {
			const holdsConversation =
				!this.#isNew ||
				this.#sessionPath !== null ||
				this.#options.resumeHandle !== undefined ||
				this.#heldConversation;
			return holdsConversation
				? { ok: false, error: this.#statusDetail.message ?? unread }
				: { ok: true, history: [] };
		}
		if (this.#status !== "ready" || !this.#rpcClient) {
			return { ok: true, history: [] };
		}
		return this.#readHistory(this.#rpcClient, timeoutMs);
	}

	async #readHistory(
		client: RpcClient,
		timeoutMs: number,
	): Promise<{ ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string }> {
		const TIMEOUT = Symbol("snapshot_timeout");
		try {
			const response = await Promise.race([
				// R11 P1-2/P1-4: `get_messages` reaches Core on every host (no local session-file read): WSL's allow-list
				// permits it, and an OMP lane answers with the handoff it has not delivered yet before its first prompt.
				client.command({ type: "get_messages" }),
				new Promise<typeof TIMEOUT>(resolve => setTimeout(() => resolve(TIMEOUT), timeoutMs)),
			]);
			if (response === TIMEOUT) {
				return { ok: false, error: "Timed out reading conversation history before switching account" };
			}
			if (response?.success !== true) {
				return {
					ok: false,
					error: response?.error ?? "Failed to read conversation history before switching account",
				};
			}
			const data = response.data as { messages?: unknown; entries?: unknown } | undefined;
			const history = compactHistory(
				Array.isArray(data?.messages) ? data.messages : Array.isArray(data?.entries) ? data.entries : [],
			);
			if (history.length > 0) this.#heldConversation = true;
			return { ok: true, history };
		} catch (err) {
			return {
				ok: false,
				error: err instanceof Error ? err.message : String(err),
			};
		}
	}

	/** R16 B2: What the tab saved and could resume: its journal (another backend) or its session file (stock OMP). */
	#savedReference(): { resumeHandle: unknown } | { sessionPath: string } | null {
		if (this.#options.backend && this.#options.backend.kind !== "omp" && this.#options.resumeHandle !== undefined) {
			return { resumeHandle: this.#options.resumeHandle };
		}
		const file = this.#sessionPath ?? this.#savedSessionFile;
		return file ? { sessionPath: file } : null;
	}

	/**
	 * R16 B2: The conversation a tab that runs nothing saved (it never started in this launch, or its account went away
	 * first), read by the core from disk (`agent.persistedHistory`) without starting anything. A failed read refuses the
	 * switch: a switch never discards a conversation it did not read.
	 */
	async #readSaved(): Promise<
		{ ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string }
	> {
		const reference = this.#savedReference();
		if (!reference) return { ok: true, history: [] };
		try {
			const { result } = await core().call<{ messages?: unknown }>("agent.persistedHistory", reference);
			const history = compactHistory(Array.isArray(result?.messages) ? result.messages : []);
			if (history.length > 0) this.#heldConversation = true;
			return { ok: true, history };
		} catch (err) {
			return { ok: false, error: err instanceof Error ? err.message : String(err) };
		}
	}

	/** R16 B2: The session file a restored tab reopens when it starts (the pool knows it before anything runs). */
	rememberSessionFile(path: string): void {
		if (!path) return;
		this.#savedSessionFile = path;
		this.#keepSavedSession(path);
	}

	/**
	 * R16 B2a: The core keeps what this saved session file holds if its account's isolated profile is removed (deleted
	 * before this tab hears of it), so `#readSaved` still reads the conversation. Once per file.
	 */
	#keepSavedSession(path: string | null): void {
		if (!path || path === this.#keptSessionFile) return;
		this.#keptSessionFile = path;
		void core()
			.call("agent.keepSavedSession", { sessionPath: path })
			.catch(() => {});
	}

	/** Stages prior conversation history to be delivered on the next `sidecar.open` call. */
	setPendingInitialHistory(history: Array<{ role: string; content: string }>): void {
		if (this.#disposed) return;
		this.#options = {
			...this.#options,
			initialHistory: history.length > 0 ? [...history] : undefined,
		};
	}

	/**
	 * R9 P1-3: Waits for a newly reopened lane to settle into `"ready"` (success) or `"error"` /
	 * `"waiting"` / dispose / timeout (failure) so callers never report success before launch.
	 */
	waitForSwitchSettlement(timeoutMs = 15_000): Promise<{ ok: boolean; error?: string }> {
		if (this.#disposed) return Promise.resolve({ ok: false, error: "Tab was closed while switching" });
		if (this.#status === "ready") return Promise.resolve({ ok: true });
		if (this.#status === "error" || this.#status === "waiting") {
			return Promise.resolve({
				ok: false,
				error: this.#statusDetail.message ?? `Replacement runtime failed (${this.#status})`,
			});
		}
		const targetEpoch = this.#switchEpoch;
		return new Promise(resolve => {
			let done = false;
			const finish = (outcome: { ok: boolean; error?: string }) => {
				if (done) return;
				done = true;
				clearTimeout(timer);
				this.off("status", onStatus);
				resolve(outcome);
			};
			const onStatus = (payload: SidecarStatusPayload) => {
				if (this.#disposed) {
					finish({ ok: false, error: "Tab was closed while switching" });
					return;
				}
				if (this.#switchEpoch !== targetEpoch) {
					finish({ ok: false, error: "Tab switch was superseded" });
					return;
				}
				if (payload.status === "ready") {
					finish({ ok: true });
				} else if (payload.status === "error" || payload.status === "waiting") {
					finish({
						ok: false,
						error:
							payload.message ?? this.#statusDetail.message ?? `Replacement runtime failed (${payload.status})`,
					});
				}
			};
			const timer = setTimeout(() => {
				finish({ ok: false, error: "Timed out waiting for replacement runtime to become ready" });
			}, timeoutMs);
			this.on("status", onStatus);
		});
	}

	/**
	 * Detach and stop a live sidecar whose bound account was disabled or removed so it never
	 * continues executing with stale credentials. Transitions back to `needs_account` waiting state.
	 */
	invalidateAccount(accountId: string): boolean {
		if (this.#disposed || this.#accountId !== accountId) return false;
		// R15-11: The person picks another account next, of any backend: read the conversation before the omp stops,
		// so that account continues it (staged as the next open's `initialHistory`).
		const reader = this.#status === "ready" && this.#opened ? this.#rpcClient : null;
		this.#switchEpoch += 1;
		const epoch = this.#switchEpoch;
		this.#accountId = undefined;
		this.#subProvider = null;
		this.#accountEnv = undefined;
		this.#deferUntilAccount = true;
		this.#options = {
			...this.#options,
			accountId: undefined,
			subProvider: null,
			accountEnv: undefined,
			deferUntilAccount: true,
		};
		if (reader) {
			this.#invalidationRead = this.#readHistory(reader, 5000).then(read => {
				// A newer switch replaced the lane meanwhile: it stopped the omp itself.
				if (this.#switchEpoch !== epoch) return;
				if (read.ok && read.history.length > 0) this.setPendingInitialHistory(read.history);
				if (this.#opened) this.kill();
			});
		} else {
			// R16 B2: Nothing runs that could be read (a restored tab that never started): what it saved is read now.
			if (this.#opened) this.kill();
			this.#invalidationRead = this.#savedReference()
				? this.#readSaved().then(read => {
						if (this.#switchEpoch === epoch && read.ok && read.history.length > 0)
							this.setPendingInitialHistory(read.history);
					})
				: undefined;
		}
		this.#setStatus("waiting", { needsAccount: true });
		return true;
	}

	switchBackend(backend: IpcAgentBackendId, opts?: { preserveSession?: boolean; preserveAccount?: boolean }): void {
		if (this.#disposed) return;
		this.#switchEpoch += 1;
		const prevBackend = this.#options.backend ?? { kind: "omp" as const };
		const backendChanged =
			prevBackend.kind !== backend.kind ||
			(prevBackend.kind !== "omp" && backend.kind !== "omp" && prevBackend.provider !== backend.provider);
		// R7 P1-2: Switching to a different backend without an explicit target account MUST clear
		// the previous backend's accountId/subProvider/accountEnv so stale account identity never lingers.
		if (backendChanged && !opts?.preserveAccount) {
			this.#accountId = undefined;
			this.#subProvider = null;
			this.#accountEnv = undefined;
		}
		const wasDeferred = this.#deferUntilAccount;
		this.#deferUntilAccount = false;
		const wasResolving = this.#resolvingDefaultBackend;
		this.#pendingDefaultBackend = false;
		if (this.#resolvingDefaultBackend) {
			this.#resolvingDefaultBackend = false;
			this.#resolveBackendToken += 1;
		}
		const hostOptions = this.#options.recomputeHostOptions
			? this.#options.recomputeHostOptions(backend)
			: backend.kind === "omp"
				? { wslProject: this.#options.wslProject, wslFallbackText: this.#options.wslFallbackText }
				: { wslProject: undefined, wslFallbackText: undefined };
		this.#options = {
			...this.#options,
			backend,
			...(backendChanged && !opts?.preserveAccount
				? { accountId: undefined, subProvider: null, accountEnv: undefined, model: undefined }
				: {}),
			deferUntilAccount: false,
			...(opts?.preserveSession ? {} : { resumeHandle: undefined }),
			wslProject: hostOptions.wslProject,
			wslFallbackText: hostOptions.wslFallbackText,
		};
		this.#guestExitUnknown = false;
		if (!opts?.preserveSession) {
			this.#sessionPath = null;
			this.#savedSessionFile = null;
			this.#isNew = true;
			this.#session = null;
			this.#heldConversation = false;
			this.#nativeSessionChanged(null);
		}
		if (!this.#opened) {
			this.#openGen += 1;
			this.#lifecycleGen += 1;
			if (wasResolving || wasDeferred || this.#status === "starting") this.start();
			return;
		}
		const oldTab = this.#tab;
		const disposeSeq = ++this.#seq;
		this.#openGen += 1;
		this.#lifecycleGen += 1;
		this.#opened = false;
		this.#markGone();
		this.#batcher?.dispose();
		this.#batcher = null;
		lanes.delete(oldTab);
		void this.#callLane("sidecar.dispose", { tab: oldTab, seq: disposeSeq }, { timeoutMs: NO_DEADLINE_MS }).catch(
			() => undefined,
		);
		this.#tab = randomUUID();
		this.#seq = 0;
		this.#lifeFence = 0;
		this.#statusFence = 0;
		this.#cwdFence = 0;
		lanes.set(this.#tab, (name, data, bin, generation) => this.#onLane(name, data, bin, generation));
		this.start();
	}

	/**
	 * Adopts a newly detected non-OMP default backend when a fresh local tab was opened before
	 * backend detection settled and ended up waiting/errored without OMP installed.
	 */
	adoptDefaultBackend(backend: IpcAgentBackendId): boolean {
		if (this.#disposed || this.#deferUntilAccount || backend.kind === "omp") return false;
		if (this.#options.backend !== undefined || !this.#isNew || this.#alive) return false;
		if (this.#status !== "waiting" && this.#status !== "error") return false;
		this.switchBackend(backend);
		this.emit("backendResolved", backend);
		return true;
	}

	/** Non-null exactly while an omp runs (as the child and its client were set together). */
	get rpcClient(): RpcClient | null {
		return this.#rpcClient;
	}

	/** A child process is running (whatever `status` says — a failed health check reports `error` over a live child). */
	get processAlive(): boolean {
		return this.#alive;
	}

	/** The running omp's pid, for its process tree's measured footprint (memory-sampler.ts). */
	get pid(): number | undefined {
		return this.#pid;
	}

	/** The core lane this tab runs now (`sidecar.open`'s `tab`): a provider CLI's children are registered under it. */
	get laneTab(): string {
		return this.#tab;
	}

	/** The tab's process tag (`SessionProcesses`), once its first omp was started; its control row's ports read by it. */
	get processTag(): string | undefined {
		return this.#processes?.tag;
	}

	start(): void {
		if (this.#disposed) return;
		if (this.#deferUntilAccount) {
			// Strict clean-slate gate: 0 registered accounts must NEVER open a lane or spawn stock OMP.
			this.#setStatus("waiting", { needsAccount: true });
			return;
		}
		if (this.#resolvingDefaultBackend) return;
		if (this.#pendingDefaultBackend && this.#options.resolveInitialBackend) {
			const resolve = this.#options.resolveInitialBackend;
			this.#pendingDefaultBackend = false;
			this.#resolvingDefaultBackend = true;
			const resolveToken = ++this.#resolveBackendToken;
			this.#lifecycleGen += 1;
			const openGen = this.#openGen;
			this.#predict("starting");
			void resolve()
				.catch(() => undefined)
				.then(resolved => {
					if (this.#disposed || this.#openGen !== openGen || this.#resolveBackendToken !== resolveToken) return;
					this.#resolvingDefaultBackend = false;
					if (this.#opened) {
						if (resolved && resolved.kind !== "omp" && this.#options.backend === undefined) {
							if (this.#startGate !== null) this.#startGatePending = true;
							this.switchBackend(resolved);
							this.emit("backendResolved", resolved);
							return;
						}
						this.#lifecycleGen += 1;
						this.#tell("sidecar.start", {}, { status: true });
						this.#predict("starting");
						return;
					}
					if (resolved && resolved.kind !== "omp" && this.#options.backend === undefined) {
						const hostOptions = this.#options.recomputeHostOptions
							? this.#options.recomputeHostOptions(resolved)
							: { wslProject: undefined, wslFallbackText: undefined };
						this.#options = {
							...this.#options,
							backend: resolved,
							wslProject: hostOptions.wslProject,
							wslFallbackText: hostOptions.wslFallbackText,
						};
						this.emit("backendResolved", resolved);
					}
					this.#lifecycleGen += 1;
					this.#ensureOpen(null);
					this.#tell("sidecar.start", {}, { status: true });
					this.#predict("starting");
				})
				.finally(() => {
					if (this.#resolveBackendToken === resolveToken) {
						this.#resolvingDefaultBackend = false;
					}
				});
			return;
		}
		this.#lifecycleGen += 1;
		this.#ensureOpen(null);
		this.#tell("sidecar.start", {}, { status: true });
		this.#predict("starting");
	}

	/** Creates the tab's lane in the core: at the first call that needs it, so a restored tab that is never shown costs nothing. */
	#ensureOpen(initialPath?: string | null): void {
		if (this.#opened) return;
		this.#opened = true;
		const openGen = ++this.#openGen;
		// Opening the lane directly (e.g. via `restart()` or `wake()`) supersedes any in-flight
		// initial backend detection so `#resolvingDefaultBackend` never remains stuck `true`.
		this.#pendingDefaultBackend = false;
		if (this.#resolvingDefaultBackend) {
			this.#resolvingDefaultBackend = false;
			this.#resolveBackendToken += 1;
		}
		this.#lifecycleGen += 1;
		const openedTab = this.#tab;
		const options = this.#options;
		const initialHistory = options.initialHistory;
		const stockHistoryPath = options.restoreStockHistory ? this.#savedSessionFile : null;
		if (options.restoreStockHistory) this.#options = { ...this.#options, restoreStockHistory: false };
		if ((initialHistory?.length ?? 0) > 0) this.#heldConversation = true;
		if (initialHistory) {
			this.#options = { ...this.#options, initialHistory: undefined };
		}
		const bot = this.#botLaunch?.path === initialPath ? this.#botLaunch : undefined;
		this.#botLaunch = undefined;
		this.#botLane = bot !== undefined;
		if (bot) this.#sessionPath = bot.path;
		const stops = core().stops;
		// An OMP lane's bridge hears the suggestion switches; another backend's lane is told by `sidecar.open` below.
		this.#laneTold = null;
		this.#laneTelling = false;
		const tuning = { ...(options.startQueue ?? { startsAtOnce: 0 }), ...options.tuning };
		this.#postOpen(
			bot ? "sidecar.openBot" : "sidecar.open",
			{
				...(bot ? { botId: bot.id, botChatPort: bot.port } : {}),
				tab: openedTab,
				seq: ++this.#seq,
				cwd: options.cwd,
				kind: this.kind,
				fresh: options.fresh === true,
				isNew: this.#isNew,
				sessionPath: this.#sessionPath,
				eventFilter: Object.keys(AGENT_EVENT_TYPES),
				controlEnv: options.controlEnv?.(),
				itemWorkerTab: options.itemWorkerTab,
				itemWorkerPeer: options.itemWorkerPeer,
				itemsFile: options.itemsFile,
				bridge: Boolean(options.bridgeDir),
				...(options.backend ? { backend: options.backend } : {}),
				...(options.backend && options.backend.kind !== "omp" ? { agentDir: agentDir() } : {}),
				...(options.prefsFile && options.backend && options.backend.kind !== "omp"
					? { prefsFile: options.prefsFile }
					: {}),
				...(options.backend && options.backend.kind !== "omp" ? this.#laneSuggestions() : {}),
				...(this.#accountId ? { accountId: this.#accountId } : {}),
				...(options.resumeHandle ? { resumeHandle: options.resumeHandle } : {}),
				...(options.sessionTitle && options.backend && options.backend.kind !== "omp"
					? { sessionTitle: options.sessionTitle.text, sessionTitleSource: options.sessionTitle.source }
					: {}),
				...(options.model ? { model: options.model } : {}),
				...(options.speed && !options.resumeHandle ? { speed: options.speed } : {}),
				...(options.effort && !options.resumeHandle ? { effort: options.effort } : {}),
				...(initialHistory && initialHistory.length > 0 ? { initialHistory } : {}),
				...(stockHistoryPath ? { stockHistoryPath } : {}),
				...(this.#subProvider ? { subProvider: this.#subProvider } : {}),
				...(this.#accountEnv && Object.keys(this.#accountEnv).length > 0 ? { isolatedEnv: this.#accountEnv } : {}),
				...(options.directApi ? { directApi: options.directApi } : {}),
				...(options.wslProject ? { wslProject: options.wslProject } : {}),
				...(options.ledgerFile ? { ledgerFile: options.ledgerFile } : {}),
				...(options.heldQueueFile ? { heldQueueFile: options.heldQueueFile } : {}),
				...(options.suggestFile && options.backend && options.backend.kind !== "omp"
					? { suggestFile: options.suggestFile }
					: {}),
				startSlowMs: options.startSlowMs ?? START_SLOW_MS,
				...(options.entryIdTimeoutMs === undefined ? {} : { entryIdTimeoutMs: options.entryIdTimeoutMs }),
				tuning,
			},
			// The lane answers when the tab is disposed and every omp it started has exited: this request is how main
			// learns of a core that ended with omps running.
			openGen,
		).then(
			() => {
				if (this.#openGen !== openGen || this.#tab !== openedTab) {
					if (openedTab !== this.#tab) lanes.delete(openedTab);
					return;
				}
				this.#opened = false;
				lanes.delete(openedTab);
			},
			(error: unknown) => {
				if (this.#openGen !== openGen || this.#tab !== openedTab) {
					if (openedTab !== this.#tab) lanes.delete(openedTab);
					return;
				}
				this.#laneLost(error, stops, openGen, openedTab);
			},
		);
		if (this.#startGatePending && this.#startGate !== null) {
			this.#startGatePending = false;
			this.#tell("sidecar.gate");
		}
	}

	#postOpen(method: string, params: { cwd: string } & Record<string, unknown>, gen: number) {
		const open = (mode?: BotLaunch["approvalMode"]) =>
			core().call(method, mode ? { ...params, approvalMode: mode } : params, { timeoutMs: NO_DEADLINE_MS });
		const { backend, botLaunch } = this.#options;
		if (!backend || backend.kind === "omp" || !botLaunch) {
			this.#openingPolicy = undefined;
			return open();
		}
		// Keep commands in main until open is posted: the core expires commands received before open.
		const pending = botLaunch(params.cwd).then(launch => {
			if (this.#disposed || gen !== this.#openGen) throw new Error("Tab closed during bot policy lookup");
			this.#openingPolicy = undefined;
			return { closed: open(launch.approvalMode) };
		});
		this.#openingPolicy = pending;
		return pending.then(({ closed }) => closed);
	}

	/**
	 * The core ended while this tab's lane lived (its omps went with it: stdin's end on POSIX, the job on Windows): a
	 * lane opens again on the session the tab is on, and starts, unless the tab slept or was closed. A core that
	 * `stop()` ended on purpose (the quit) is not started again.
	 */
	#laneLost(error: unknown, stops: number, openGen: number, openedTab: string): void {
		if (this.#openGen !== openGen || this.#tab !== openedTab) return;
		this.#opened = false;
		this.#botLane = false;
		if (this.#options.wslProject) this.#guestExitUnknown = true;
		this.#markGone();
		this.#batcher?.dispose();
		this.#batcher = null;
		const message = error instanceof Error ? error.message : String(error);
		if (this.#disposed) {
			this.#closeProcesses();
			lanes.delete(openedTab);
			return;
		}
		const code = error instanceof CoreError ? error.code : "unknown";
		if (error instanceof CoreError && error.code === "core_exited") {
			if (core().stops !== stops) return;
			const asleep = this.#status === "asleep";
			console.warn(`[sidecar] ${message}: opening the tab's lane again`);
			this.#lostAt = Date.now();
			this.#recovered("lane-lost", { code, start: !asleep });
			// A tab that slept starts when shown: its start is no part of this loss.
			if (asleep) this.#endRecovery();
			else this.#armStuck(this.#lostAt);
			this.#setStatus("restarting", { message });
			this.#ensureOpen();
			if (!asleep) this.start();
			return;
		}
		this.#lostAt = Date.now();
		this.#recovered("lane-lost", { code, start: false });
		this.#endRecovery();
		this.#setStatus("error", { message });
	}

	/**
	 * One step of the way back after a lost core, with how long since the loss; nothing outside a recovery. `lane` is
	 * this manager's own lane id (no pool or host tab id); `session` is the session file's name, which carries its id
	 * (as `session-owner` lines name it), so a loss of several tabs at once reads per session.
	 */
	#recovered(step: LaneRecoveryStep, details: Record<string, string | number | boolean> = {}): void {
		const lostAt = this.#lostAt;
		if (lostAt === null) return;
		this.#options.reportRecovery?.(step, {
			lane: this.#tab,
			...(this.#sessionPath ? { session: basename(this.#sessionPath) } : {}),
			ms: Date.now() - lostAt,
			...details,
		});
	}

	/** A stage of the start under way; at `ready` the whole start goes to the slow-step probe (`tab-open`). */
	#startStep(step: string): void {
		const opening = this.#opening;
		if (!opening) return;
		const ms = Date.now() - opening.at;
		opening.steps.push(`${step} ${ms}ms`);
		if (step !== "ready") return;
		this.#opening = null;
		tookStep("tab-open", "start", ms, { lane: this.#tab, stages: opening.steps.join(" > ") });
	}

	/** The way back after a lost core is over: the next omp spawned, or the tab shows why it waits. */
	#endRecovery(): void {
		this.#lostAt = null;
		clearTimeout(this.#stuckTimer);
		this.#stuckTimer = undefined;
	}

	/**
	 * A tab the core's loss took that is not ready again `RECOVERY_NOTICE_MS` later (no omp, or one that never
	 * answered) is told once (`onRecoveryStuck`): the person and the session that opened it learn it from one notice,
	 * not from a tab that reads `starting` for hours (the Mac mini, 18 Nov 2026). The start goes on meanwhile.
	 */
	#armStuck(lostAt: number): void {
		clearTimeout(this.#stuckTimer);
		this.#stuckTimer = setTimeout(() => {
			this.#stuckTimer = undefined;
			if (this.#lostAt !== lostAt || this.#disposed) return;
			this.#recovered("stuck");
			// The tab's own banner says it, in every window, a paired computer's view and the phone (its Restart starts
			// it again); the start goes on and its next status replaces this one.
			const message = this.#options.onRecoveryStuck?.({
				lane: this.#tab,
				sessionPath: this.#sessionPath,
				waitedMs: Date.now() - lostAt,
			});
			// A tab already failed (its crash budget spent) keeps the reason it shows.
			if (message && this.#status !== "error") this.#setStatus("error", { message });
		}, this.#options.recoveryNoticeMs ?? RECOVERY_NOTICE_MS);
		this.#stuckTimer.unref?.();
	}

	#callLane<T>(method: string, params: object, options: CoreCallOptions = {}) {
		const send = () => core().call<T>(method, params, options);
		return this.#openingPolicy ? this.#openingPolicy.then(send) : send();
	}

	/** One message to the tab's lane, numbered in the order main sends them; the lane applies them in that order. */
	#send(method: string, params: object = {}, fences: Fences = {}, timeoutMs?: number): Promise<unknown> {
		const seq = ++this.#seq;
		if (fences.life) this.#lifeFence = seq;
		if (fences.status) this.#statusFence = seq;
		if (fences.cwd) this.#cwdFence = seq;
		return this.#callLane(
			method,
			{ tab: this.#tab, seq, ...params },
			timeoutMs === undefined ? {} : { timeoutMs },
		).then(answer => answer.result);
	}

	/** `#send` that nobody waits for: a failure is a note (a lane that is gone has nothing left to do). */
	#tell(method: string, params: object = {}, fences: Fences = {}): void {
		this.#send(method, params, fences).catch((error: unknown) =>
			console.warn(`[sidecar] ${method}: ${error instanceof Error ? error.message : String(error)}`),
		);
	}

	/**
	 * An answer to one of the lane's asks (it drops one it no longer waits for). It goes only to the core that asked:
	 * the next core numbers its asks from 1 again, and the tab may have a lane there.
	 */
	#answer(method: string, { ask, generation }: LaneAsk, params: object = {}): void {
		core()
			.call(method, { tab: this.#tab, ask, ...params }, { generation })
			.catch(() => {
				// A core that ended meanwhile took the lane with it.
			});
	}

	/** The mirror's own status, emitted at once; `echoes`: the lane's event of the same payload is not emitted again. */
	#setStatus(status: SidecarStatus, detail: Omit<SidecarStatusPayload, "status" | "cwd"> = {}, echoes = false): void {
		this.#status = status;
		this.#statusDetail = detail;
		const payload = { status, cwd: this.#options.cwd, ...detail };
		this.#echo = echoes ? JSON.stringify(payload) : null;
		this.emit("status", payload);
	}

	#predict(status: SidecarStatus): void {
		this.#setStatus(status, {}, true);
	}

	/** The omp is gone from the mirror's view (stopped, or the core that ran it ended). */
	#markGone(): void {
		this.#alive = false;
		this.#desktopProcess = null;
		this.#pid = undefined;
		this.#rpcClient?.retire();
		this.#rpcClient = null;
		this.#bridge?.close();
		this.#bridge = null;
		// Frames the lane releases after the stop (an `agent_end` held for its entry ids) still go through the batcher.
		this.#batcher?.flushNow();
	}

	// ---- What the lane says -------------------------------------------------------------------------------------

	#onLane(name: string, data: LaneEvent, bin: Uint8Array | null, generation: number): void {
		switch (name) {
			case "resolve":
				return this.#onResolve({ ...(data as ResolveAsk), generation });
			case "launch":
				return this.#onLaunch({ ...(data as LaunchAsk), generation });
			case "exit":
				return this.#onExit({ ...(data as ExitAsk), generation });
			case "gateAsk":
				return this.#onGate({ ...(data as LaneAsk), generation });
			case "slow":
				return this.#onSlow({ ...(data as SlowAsk), generation });
			case "sessionWait":
				return this.#onSessionWait({ ...(data as SessionWaitAsk), generation });
			case "status":
				return this.#onStatus(data as StatusEvent);
			case "wslFallback": {
				if (this.#staleAsk(data.cmd) || !this.#options.wslFallbackText) return;
				const { reason } = data as LaneEvent & { reason?: unknown };
				const message = this.#options.wslFallbackText(
					reason === "notRegistered" || reason === "notReady" || reason === "noAuth" ? reason : "unavailable",
				);
				this.emit("events", [{ type: "notice", level: "warning", message }]);
				return;
			}
			case "spawned":
				return this.#onSpawned(data as PidEvent, generation);
			case "exited":
				return this.#onExited(data);
			case "frame":
				return this.#onFrame(data as FrameEvent, bin, generation);
			case "answer":
				return this.#onAnswer(data as AnswerEvent, bin);
			case "session":
				return this.#onSession(data as SessionEvent);
			case "tabSession":
				return this.#onTabSession(data as TabSessionEvent);
			case "bridgeState":
				return this.#onBridgeState(data as BridgeStateEvent);
			case "bridgeLost":
				if (!this.#staleOmp(data.cmd) && this.#bridge) this.#bridge.connected = false;
				return;
			case "stderr":
				return this.#onStderr(data as TextEvent);
			case "failure":
				if (!this.#disposed) this.#options.reportFailure?.((data as FailureEvent).report);
				return;
			case "slowReport":
				if (!this.#disposed) this.#options.reportSlowStart?.((data as SlowReportEvent).report);
				return;
			case "agentEvent":
				if (!this.#disposed && !this.#staleOmp(data.cmd)) this.emit("agentEvent", data);
				return;
			case "speed": {
				if (!this.#disposed && !this.#staleOmp(data.cmd))
					this.#options.speed = (data as LaneEvent & { speed: SpeedMode }).speed;
				return;
			}
			case "agentBackend": {
				if (this.#disposed || this.#staleOmp(data.cmd)) return;
				// R7 P1-10: Sync host Main's `#accountId`/`#subProvider`/`#options` whenever the
				// Rust lane commits a backend/account switch (e.g. remote native `set_model`) so
				// disabling or removing the new account invalidates this tab immediately!
				const info = data as LaneEvent & {
					quotaSwitchLabel?: string;
					speed?: SpeedMode;
					backend?: IpcAgentBackendId;
					accountId?: string | null;
					model?: string | null;
					subProvider?: string | null;
				};
				if (info.speed) this.#options.speed = info.speed;
				if (typeof info.accountId === "string" && info.accountId) {
					this.#accountId = info.accountId;
					this.#options = { ...this.#options, accountId: info.accountId };
				}
				if (info.backend) {
					this.#options = { ...this.#options, backend: info.backend };
				}
				if (typeof info.model === "string" && info.model) {
					this.#options = { ...this.#options, model: info.model };
				}
				if (info.subProvider !== undefined) {
					this.#subProvider = info.subProvider;
					this.#options = { ...this.#options, subProvider: info.subProvider };
				}
				if (info.quotaSwitchLabel) {
					this.#accountEnv = undefined;
					this.#options = { ...this.#options, accountEnv: undefined };
					this.emit("events", [
						{
							type: "notice",
							level: "info",
							source: "account_rotation",
							message: mainT("accounts.quotaSwitched", undefined, { label: info.quotaSwitchLabel }),
						},
					]);
				}
				this.emit("agentBackend", data);
				return;
			}
			case "resumeHandle": {
				if (this.#disposed || this.#staleOmp(data.cmd)) return;
				const handle = (data as LaneEvent & { resumeHandle?: unknown }).resumeHandle;
				// `null`: the tab started a new conversation (⌘N) that has no handle yet; the old one must not come back
				// on a respawn or after a restart, so main and the pool forget it.
				if (handle === null) {
					this.#options = { ...this.#options, resumeHandle: undefined };
					this.#savedSessionFile = null;
					this.emit("resumeHandle", null);
					this.#nativeSessionChanged(null);
				} else if (handle !== undefined) {
					this.#options = { ...this.#options, resumeHandle: handle };
					this.emit("resumeHandle", handle);
					const nativeId = this.#verifiedNativeId(handle);
					if (nativeId) this.#nativeSessionChanged(nativeId);
				}
				return;
			}
			case "disposed":
				if (data.tab !== this.#tab) return;
				this.#guestExitUnknown = (data as LaneEvent & { wslStopConfirmed?: boolean }).wslStopConfirmed === false;
				this.#closeProcesses();
				lanes.delete(this.#tab);
				return;
		}
	}

	/** The native id `handle` names when it is this tab's backend's own handle (`parseNativeSessionOwner`), else null. */
	#verifiedNativeId(handle: unknown): string | null {
		const nativeId = (handle as { nativeId?: unknown } | null | undefined)?.nativeId;
		if (typeof nativeId !== "string") return null;
		return (
			parseNativeSessionOwner(nativeId, { backend: this.#options.backend, resumeHandle: handle })?.resumeHandle
				.nativeId ?? null
		);
	}

	/**
	 * A tab on another backend names its session only by its resume handle (its lane sends no `sidecar.session`): what
	 * follows a session (a paired device's tab, its reopen after the grace close, the pool's owner) hears it as a
	 * `"session"` whose id and file are the native id, and an empty one when ⌘N or a backend switch dropped it. A stock
	 * omp's tab never names one here, so its own `sidecar.session` stays the only source of its `"session"`.
	 */
	#nativeSessionChanged(nativeId: string | null): void {
		if (nativeId === this.#nativeSession) return;
		this.#nativeSession = nativeId;
		this.emit("session", nativeId ? { sessionId: nativeId, sessionFile: nativeId } : {});
	}

	/**
	 * The session a CLI tab's prompt is recorded under: its lane names no `sidecar.session`, so it is the native id of
	 * the resume handle the lane last reported (`sidecar.resumeHandle`, the `sessionId` its `get_state` answers).
	 */
	#agentSessionId(): string | undefined {
		if (this.#session?.sessionId) return this.#session.sessionId;
		const handle = this.#options.resumeHandle;
		const nativeId =
			typeof handle === "object" && handle !== null ? (handle as { nativeId?: unknown }).nativeId : undefined;
		return typeof nativeId === "string" && nativeId ? nativeId : undefined;
	}

	/** What the tab's omps started ends once they have exited, so an omp's own cleanup of its tools comes first. */
	#closeProcesses(): void {
		const processes = this.#processes;
		this.#processes = null;
		void processes?.close();
	}

	/** What the lane says of the omp it ran before a later `restart`/`kill`/`sleep`/`dispose` is of that omp, gone. */
	#staleOmp(cmd: number): boolean {
		return this.#disposed || cmd < this.#lifeFence;
	}

	/** An ask a later start, restart, stop or close superseded needs no answer: the lane has dropped it. */
	#staleAsk(cmd: number): boolean {
		return this.#staleOmp(cmd) || cmd < this.#statusFence;
	}

	#onStatus(event: StatusEvent): void {
		if (this.#staleAsk(event.cmd)) return;
		const { status, cwd, ...detail } = event.payload;
		this.#status = status;
		this.#statusDetail = detail;
		if (status === "ready") this.#startStep("ready");
		// The way back ends when the tab can work again: a spawned omp that never answers is still a tab not back.
		if (status === "ready" && this.#lostAt !== null) {
			this.#recovered("ready");
			this.#endRecovery();
		}
		// A cwd the lane sent before it applied a predicted one (`restart(cwd)`, `adoptCwd`) is the old one.
		if (cwd !== undefined && event.cmd >= this.#cwdFence && cwd !== this.#options.cwd)
			this.#options = { ...this.#options, cwd };
		const payload = { status, cwd: this.#options.cwd, ...detail };
		const echo = this.#echo === JSON.stringify(payload);
		this.#echo = null;
		if (!echo) this.emit("status", payload);
	}

	#onSpawned(event: PidEvent, generation: number): void {
		if (this.#staleOmp(event.cmd)) return;
		this.#lifecycleGen += 1;
		const { pid } = event;
		this.#markGone();
		this.#batcher?.dispose();
		const runtime = this.#runtime;
		if (event.priorityError) this.#options.reportPriorityFailure?.(event.priorityError);
		this.#alive = true;
		this.#pid = pid;
		this.#session = null;
		this.#processes?.setPid(pid);
		// Guest bridge admission and non-OMP agent backends have no OMP GUI bridge.
		const relay =
			event.executionHost === "wsl" || event.executionHost === "agent"
				? null
				: new BridgeRelay(this.#tab, () => ++this.#seq, generation, event.spawnId, event.wrapped);
		this.#bridge = relay;
		this.#batcher = new EventBatcher(events => {
			this.emit("events", events);
		});
		const client: RpcClient = new RpcClient({
			send: (command, timeoutMs, signal) => this.#command(command, timeoutMs, signal),
			local: (command, timeoutMs) => {
				if (event.executionHost === "agent") {
					if (Object.hasOwn(workspaceGit, command.type)) {
						return localResponse(command, () =>
							workspaceGit[command.type](command, {
								cwd: this.cwd,
								worktreeWait: frame => this.emit("worktreeWait", frame),
							}),
						);
					}
					const host = agentHostCommand(command, this.#agentHost(), timeoutMs);
					if (host) return host;
					if (command.type === "set_model") {
						const switched = switchAccountForModel(command, this.#selectionContext());
						if (switched)
							return switched.then(
								data => ({ type: "response", command: command.type, success: true, data }) as RpcResponse,
							);
					}
					const history = Object.hasOwn(promptHistoryWithoutOmp, command.type)
						? promptHistoryWithoutOmp[command.type]
						: undefined;
					if (history) return localResponse(command, () => history(command, this.#agentSessionId()));
				}
				if (!relay) return undefined;
				const type = command.type;
				const read = type === "get_turn_edits" ? new AbortController() : undefined;
				// ✨ on an OMP tab carries an id its caller can call it off by (a timeout, a paired device's dropped link):
				// the bridge then writes no title after the caller was told it failed.
				const titleRequest = type === "regenerate_session_title" ? `title-${randomUUID()}` : undefined;
				const handler = titleRequest
					? () => relay.request("regenerate_title", { requestId: titleRequest })
					: GUI_BRIDGE_COMMANDS[type] === true
						? () => relay.guiCommand(type)
						: read
							? () => relay.turnEdits(read.signal)
							: QUEUE_COMMANDS[type] === true
								? () => relay.queueCommand(command)
								: localHandlerFor(type);
				if (!handler || !runtime) return undefined;
				const response = this.#localContext(client, runtime, relay)
					.then(ctx => runLocalCommand(handler, command, ctx))
					.then(async response => {
						// Same as an omp response: the frames omp sent before it go first, an `agent_end` held for its
						// entry ids and its tail included.
						await this.#barrier();
						return response;
					});
				if (titleRequest)
					return {
						response,
						cancel: () =>
							void relay.request("regenerate_title_cancel", { requestId: titleRequest }).catch(() => {}),
					};
				return read ? { response, cancel: () => read.abort() } : response;
			},
		});
		this.#rpcClient = client;
		this.#agentLane = event.executionHost === "agent";
		// A tab on another backend has no bridge to connect: its lane hears what changed since its open.
		this.#tellLane();
		this.#recovered("spawned");
		this.#startStep("spawned");
		this.emit("spawned");
	}

	/** What a tab on another backend answers the app's host-level asks with (`local/agent-host.ts`). */
	#agentHost(): AgentHostContext {
		return {
			cwd: this.#options.cwd,
			ompTab: sameFolder => this.#ompTab(sameFolder),
			omp: () =>
				this.#options.omp().then(
					resolution => (resolution.ok ? resolution.runtime : null),
					() => null,
				),
			stock: (method, params) => stockHelperRequest(method, params),
			core: async (method, params) => (await core().call(method, params)).result as never,
		};
	}

	/**
	 * A ready omp tab of this computer other than this one: one in this tab's folder first, else (unless `sameFolder`)
	 * the first other. A WSL guest's omp is not this computer's.
	 */
	#ompTab(sameFolder: boolean): RpcClient | null {
		let other: RpcClient | null = null;
		for (const manager of managers) {
			const client = manager.#rpcClient;
			if (
				manager === this ||
				manager.#disposed ||
				manager.#bridge === null ||
				manager.#status !== "ready" ||
				!client
			)
				continue;
			if (manager.cwd === this.#options.cwd) return client;
			other ??= client;
		}
		return sameFolder ? null : other;
	}

	/**
	 * A stock command to the tab's lane: the lane writes it to omp and answers with an event (`sidecar.answer`), in order
	 * with the frames omp wrote before and after the response, so the frames before it have been delivered when the
	 * caller gets it and none behind it has. The request settles behind that event.
	 */
	async #command(command: RpcCommand, timeoutMs: number, signal?: AbortSignal): Promise<RpcResponse> {
		// `seq` is taken before the first await: messages leave in the order main makes them.
		const seq = ++this.#seq;
		const answered = Promise.withResolvers<RpcResponse>();
		this.#answers.set(seq, bin => {
			if (!bin) return;
			const frame = JSON.parse(Buffer.from(bin.buffer, bin.byteOffset, bin.byteLength).toString("utf8")) as Frame;
			const response = this.#transform(withoutFrameBookkeeping(frame));
			this.#flushBeforeResponse();
			answered.resolve(response as unknown as RpcResponse);
		});
		const finite = Number.isFinite(timeoutMs);
		const call = this.#callLane(
			"sidecar.command",
			{ tab: this.#tab, seq, command, ...(finite ? { timeoutMs } : {}) },
			// A caller that stopped waiting (a paired device's ✨ whose link dropped) cancels it in the lane, as a timeout does.
			{ timeoutMs: finite ? timeoutMs : NO_DEADLINE_MS, ...(signal ? { signal } : {}) },
		);
		try {
			// Settled by the answer event, in its place among the frames: the request's own reply comes from another task
			// of the core and may overtake a later command's answer.
			return await Promise.race([answered.promise, call.then(() => answered.promise)]);
		} catch (error) {
			if (!(error instanceof CoreError)) throw error;
			if (error.code === "timeout") throw new RpcTimeoutError(timeoutMs, command.type);
			// A refusal before dispatch is a command answer, including when a paired device called it.
			if (
				["prompt", "steer", "follow_up", "compact"].includes(command.type) &&
				[
					"unsupported_capability",
					"unsupported_backend_command",
					"invalid_params",
					"invalid_spec",
					"invalid_resume_handle",
					"session_not_ready",
					"not_installed",
					"spawn_failed",
					"no_matching_backend",
					"busy",
				].includes(error.code)
			)
				return {
					type: "response",
					command: command.type,
					id: command.id,
					success: false,
					code: error.code,
					error: error.message,
				};
			throw new Error(error.message);
		} finally {
			this.#answers.delete(seq);
		}
	}

	/** Resolves once every frame omp sent before now, an `agent_end` held for its entry ids and its tail included, was delivered. */
	async #barrier(): Promise<void> {
		const seq = ++this.#seq;
		const released = Promise.withResolvers<void>();
		this.#answers.set(seq, () => {
			this.#flushBeforeResponse();
			released.resolve();
		});
		const call = this.#callLane("sidecar.barrier", { tab: this.#tab, seq }, { timeoutMs: NO_DEADLINE_MS });
		try {
			await Promise.race([released.promise, call]);
		} catch {
			this.#flushBeforeResponse();
		} finally {
			this.#answers.delete(seq);
		}
	}

	/** The answer to a message of main's, in its place among the frames: what waits for it takes it as it is read. */
	#onAnswer(event: AnswerEvent, bin: Uint8Array | null): void {
		this.#answers.get(event.seq)?.(bin);
	}

	#onExited(event: LaneEvent): void {
		if (this.#staleOmp(event.cmd)) return;
		this.#markGone();
		this.#batcher?.dispose();
		this.#batcher = null;
	}

	#onStderr(event: TextEvent): void {
		// omp's own words, also those of an omp that was stopped meanwhile.
		console.error(`[sidecar stderr] ${event.text}`);
		if (!this.#disposed) this.emit("stderr", event.text);
	}

	#onSession(event: SessionEvent): void {
		if (this.#staleOmp(event.cmd)) return;
		const previous = this.#session;
		const next = event.identity;
		this.#session = next;
		if (!next) return;
		if (next.sessionFile) this.#processes?.update({ sessionPath: next.sessionFile });
		if (previous?.sessionId !== next.sessionId || previous?.sessionFile !== next.sessionFile) {
			this.emit("session", next);
		}
	}

	#onTabSession(event: TabSessionEvent): void {
		if (this.#disposed) return;
		this.#sessionPath = event.sessionPath;
		this.#isNew = event.isNew;
		this.#keepSavedSession(event.sessionPath);
	}

	#onBridgeState(event: BridgeStateEvent): void {
		if (this.#staleOmp(event.cmd)) return;
		const relay = this.#bridge;
		if (!relay) return;
		const ompVersion = this.#runtime?.version ?? "unknown";
		if (!event.connected) {
			const error = event.error ?? "GUI bridge is not connected";
			console.warn(`[sidecar] gui-bridge unavailable: ${error}`);
			this.emit("bridge", { connected: false, ompVersion, error });
			return;
		}
		relay.connected = true;
		this.emit("bridge", { connected: true, ompVersion, bridge: relay });
		// generate_image is off in stock; the bridge turns it on while the user
		// hasn't decided and a connected account can make images.
		this.syncImageGeneration();
		// The setting may have changed between spawn (env) and connect.
		this.syncReplyLanguage();
		this.syncDefaultBrowser();
		this.syncUserProfile();
		this.syncNextPrompt();
		this.#syncShown();
		this.syncAutoTitle();
		this.syncJudgeAssist();
		this.syncAccountRotation();
		this.syncCreditSpend();
		void relay.request("stream_metadata.start").catch(error => {
			// An omp that ended or restarted meanwhile closed its bridge: nothing is missing.
			if (this.#bridge === relay) console.warn("[sidecar] stock stream metadata unavailable:", error);
		});
	}

	/** A frame omp wrote, or the bridge pushed, as the lane delivers it: after its hold, in order. */
	#onFrame(event: FrameEvent, bin: Uint8Array | null, generation: number): void {
		if (this.#staleOmp(event.cmd) || !bin) return;
		let frame: unknown;
		try {
			frame = JSON.parse(Buffer.from(bin.buffer, bin.byteOffset, bin.byteLength).toString("utf8"));
		} catch {
			return;
		}
		if (typeof frame !== "object" || frame === null) return;
		// Request bookkeeping no window reads leaves here, before any copy of the frame is made (frame-bookkeeping.ts).
		let obj = withoutFrameBookkeeping(frame as Frame);
		if (
			obj.type === "desktop_slot_acquire" ||
			obj.type === "desktop_slot_touch" ||
			obj.type === "desktop_slot_release"
		) {
			const relay = this.#bridge;
			if (!relay || relay.spawnId !== event.desktopSpawnId || relay.generation !== generation) return;
		}
		if (obj.type === "message_end") this.#heldConversation = true;
		// Before anything in main reads it.
		if (obj.type === "message_update")
			[obj] = this.#rebuild.events([obj as unknown as AgentSessionEvent]) as unknown as Frame[];
		const relay = this.#bridge;
		const source: BotCallSource | undefined =
			obj.type === "host_tool_call" &&
			relay &&
			relay.spawnId === event.botCallSpawn &&
			relay.generation === generation
				? { recheck: () => this.#checkBotCall(relay) }
				: undefined;
		this.#dispatchFrame(obj, source);
	}

	#transform(frame: Frame): Frame {
		return this.#options.frameTransform?.(frame) ?? frame;
	}

	/**
	 * Frames omp sent before a response go out first: it can be a snapshot
	 * (`get_state`, a transcript page, a subagent's messages) that already holds
	 * them, and a batch would deliver them after it, replayed on top of that
	 * snapshot in the renderer. Agent events leave the batcher here;
	 * `beforeResponse` lets the pool send the subagent frames it batches.
	 */
	#flushBeforeResponse(): void {
		this.#batcher?.flushNow();
		this.emit("beforeResponse");
	}

	#dispatchFrame(frame: Frame, source?: BotCallSource): void {
		const obj = this.#transform(frame);
		const type = obj.type as string;
		// A response nobody waits for (its caller timed out) is a frame, as it always was.
		if (type === "response") this.#flushBeforeResponse();
		if (AGENT_EVENT_TYPES[type] === true) {
			this.#batcher?.push(obj as AgentSessionEvent);
		} else if (type === "available_commands_update") {
			this.emit("commandsUpdate", obj.commands);
		} else if (Object.hasOwn(FRAME_EVENTS, type)) {
			// A fast ask must see the user message that started its turn before the pool decides who answers it.
			if (
				RUN_SETTLE_FRAMES[type] === true ||
				(type === "extension_ui_request" && (obj.method === "ask" || obj.method === "form"))
			)
				this.#batcher?.flushNow();
			// A tab of another backend's title as the core last named it: a lane opened again (a restart of the core,
			// ⌘N's untitled session) starts from it, not from the title the tab was restored with.
			if (type === "session_info_update" && "titleSource" in obj && this.#options.backend?.kind !== "omp") {
				const { title, titleSource } = obj as { title?: unknown; titleSource?: unknown };
				this.#options = {
					...this.#options,
					sessionTitle:
						typeof title === "string" && title && typeof titleSource === "string"
							? { text: title, source: titleSource }
							: undefined,
				};
			}
			if (type === "host_tool_call" && source) this.emit("hostToolCall", obj, source);
			else this.emit(FRAME_EVENTS[type], obj);
		}
		this.emit("frame", obj);
	}

	// ---- What the lane asks -------------------------------------------------------------------------------------

	/**
	 * omp + env resolution takes up to a few seconds: the lane asks, main runs what a start has always resolved and
	 * keeps the results for the spawn's launch ask.
	 */
	#onResolve(ask: ResolveAsk): void {
		this.#opening = { at: Date.now(), steps: [] };
		const { omp, proxyEnv, shellEnv } = this.#options;
		const fallback = () => ({}) as Record<string, string>;
		const browserFallback = this.#options.defaultBrowserFallback?.();
		const bound = this.#options.startInputMs ?? START_INPUT_MS;
		// What the start still waits on, named for a recovery's `resolve-slow` report.
		const pending = new Set<string>();
		// Every input but the session's owner has a bound, past which the start goes on with what it would take for a
		// failed one (logged): the Tauri host answered none of its calls for 6 h while its main thread hung, and every
		// recovering tab sat in `resolve-slow pending proxyEnv` (the Mac mini, 18 Nov 2026). The owner's wait has its
		// own bound (`SESSION_FREE_WAIT_MS`) and a held session is a state the tab shows, not a start that hangs.
		const waited = <T>(name: string, value: Promise<T> | T, otherwise: (() => T) | null): Promise<T> => {
			pending.add(name);
			const settled = Promise.resolve(value);
			if (otherwise === null) return settled.finally(() => pending.delete(name));
			const { promise, resolve } = Promise.withResolvers<T>();
			const timer = setTimeout(() => {
				pending.delete(name);
				this.#options.reportStartInput?.(name, {
					lane: this.#tab,
					...(this.#sessionPath ? { session: basename(this.#sessionPath) } : {}),
					ms: bound,
				});
				resolve(otherwise());
			}, bound);
			timer.unref?.();
			void settled.then(resolve).finally(() => {
				clearTimeout(timer);
				pending.delete(name);
			});
			return promise;
		};
		const slow =
			this.#lostAt === null
				? undefined
				: setTimeout(
						() => this.#recovered("resolve-slow", { pending: [...pending].join(",") }),
						this.#options.recoverySlowMs ?? RECOVERY_SLOW_MS,
					);
		slow?.unref?.();
		const noOmp = (error: string): OmpResolution => ({ ok: false, error });
		void Promise.all([
			waited(
				"omp",
				omp().catch((err: unknown): OmpResolution => noOmp(err instanceof Error ? err.message : String(err))),
				() => noOmp(`omp was not found within ${bound / 1000} s`),
			),
			waited("proxyEnv", proxyEnv ? proxyEnv().catch(fallback) : {}, fallback),
			waited("shellEnv", shellEnv ? shellEnv().catch(fallback) : {}, fallback),
			waited("builtinMcp", this.#options.builtinMcp?.().catch(() => ({ args: [] })) ?? { args: [] }, () => ({
				args: [],
			})),
			waited(
				"sessionFree",
				ask.sessionPath && this.#options.sessionFree
					? this.#options.sessionFree(ask.sessionPath).catch(() => "free" as const)
					: ("free" as const),
				null,
			),
			waited(
				"defaultBrowser",
				Promise.resolve(this.#options.defaultBrowser?.()).catch(() => browserFallback),
				() => browserFallback,
			),
			waited("egoBrowserDir", this.#options.egoBrowserDir?.().catch(() => null) ?? null, () => null),
		]).then(([resolution, proxyVars, shellVars, builtinMcp, session, defaultBrowser, egoBrowserDir]) => {
			clearTimeout(slow);
			// A start that a restart or a stop superseded while this resolved must not spawn.
			if (this.#staleAsk(ask.cmd)) {
				this.#recovered("resolved", { outcome: "superseded" });
				return;
			}
			if (session === "owned") {
				this.#recovered("resolved", { outcome: "owned" });
				// A held session is a wait the tab shows (`sessionHeld`), not a way back that hangs.
				this.#endRecovery();
				this.#answer("sidecar.resolved", ask, {
					outcome: "owned",
					message: this.#options.sessionOwnedText?.() ?? "This session is still open in another omp process.",
				});
				return;
			}
			if (!resolution.ok) {
				this.#recovered("resolved", { outcome: "waiting" });
				// No usable omp: nothing ran, nothing failed. Machine setup installs it and main starts this tab then.
				this.#answer("sidecar.resolved", ask, { outcome: "waiting", message: resolution.error });
				return;
			}
			this.#runtime = resolution.runtime;
			this.#proxyEnvVars = proxyVars;
			this.#shellEnvVars = shellVars;
			this.#builtinMcp = builtinMcp;
			this.#defaultBrowser = defaultBrowser;
			this.#egoBrowserDir = egoBrowserDir;
			this.#recovered("resolved", { outcome: "ok" });
			this.#startStep("resolved");
			this.#answer("sidecar.resolved", ask, { outcome: "ok" });
		});
	}

	/** The Momo settings this spawn starts with, each read now (the same closures the `sync*` pushes read). */
	#settings(): SessionSettings {
		const options = this.#options;
		this.#titleSuppressed = titleSuppressedByEnv({ ...process.env, ...this.#shellEnvVars });
		const autoTitle = options.autoTitle?.();
		return {
			replyLanguage: options.replyLanguage?.(),
			userProfile: options.userProfile?.(),
			nextPrompt: options.nextPrompt?.(),
			autoTitle: autoTitle ? { ...autoTitle, suppressed: this.#titleSuppressed } : undefined,
			judgeAssist: options.judgeAssist?.(),
			delegation: options.delegation?.(),
			accountRotation: options.accountRotation?.(),
			accountRotationLedger: options.accountRotationLedger,
			creditSpend: options.creditSpend?.(),
			momoRolesFile: options.momoRolesFile,
			browser: this.#defaultBrowser,
		};
	}

	/** How the next omp starts: what `ompArgs`/`sessionEnv` and the spawn's environment make of the settings read now. */
	#onLaunch(ask: LaunchAsk): void {
		if (this.#staleAsk(ask.cmd)) return;
		const runtime = this.#runtime;
		try {
			if (!runtime) throw new Error("omp is not resolved");
			const { bridgeDir, cwd, extraFlags } = this.#options;
			const whose = {
				cwd,
				sessionPath: this.#sessionPath ?? undefined,
				...(this.#options.promptOrigin ? { device: this.#options.promptOrigin.name } : {}),
			};
			if (this.#processes) this.#processes.update(whose);
			else this.#processes = this.#options.sessionProcesses?.open(whose) ?? null;
			const launchModel = ask.model ?? this.#options.model;
			const launch: OmpLaunch = {
				open: ask.open,
				effort: this.#options.effort,
				...(bridgeDir && ask.bridgeAddress ? { bridge: { dir: bridgeDir, address: ask.bridgeAddress } } : {}),
				...(launchModel ? { model: launchModel } : {}),
				builtin: this.#builtinMcp,
				userFlags: [...(extraFlags ?? []), ...loadLaunchProfileFlags(this.#options.launchFlags, cwd)],
				settings: this.#settings(),
				...(this.#options.promptOrigin ? { origin: this.#options.promptOrigin } : {}),
				...(this.#processes ? { processTag: this.#processes.tag } : {}),
				...(this.#processes?.scratch ? { scratchDir: this.#processes.scratch } : {}),
				...(this.#processes ? { keepCli: nativeBinPath("momo") } : {}),
				...(this.#accountId ? { accountId: this.#accountId } : {}),
			};
			const args = ompArgs(launch);
			const bin = runtime.bin;
			console.log(`[sidecar] spawning omp ${runtime.version} (${args.length} args, cwd: ${cwd})`);
			const owned = sessionEnv(launch);
			const inheritedEnv = withoutControlEnv(withoutSessionEnv({ ...process.env, ...this.#shellEnvVars }));
			// R5 P1-8: When launching an isolated OMP account, scrub ALL stock OMP/provider ambient
			// host auth env vars case-insensitively (including Azure, Bedrock, Vertex, Mistral, Groq,
			// DeepSeek, xAI, Together, Fireworks, Perplexity, Cohere, HuggingFace, etc.) so Windows
			// mixed-case keys cannot leak across isolated accounts!
			if (
				this.#accountEnv &&
				Object.keys(this.#accountEnv).some(
					k => k.toUpperCase() === "OMP_AGENT_DIR" || k.toUpperCase() === "PI_CODING_AGENT_DIR",
				)
			) {
				const AMBIENT_AUTH_UPPER = new Set([
					"ANTHROPIC_API_KEY",
					"ANTHROPIC_AUTH_TOKEN",
					"ANTHROPIC_BASE_URL",
					"ANTHROPIC_FOUNDRY_API_KEY",
					"ANTHROPIC_OAUTH_TOKEN",
					"OPENAI_API_KEY",
					"OPENAI_BASE_URL",
					"OPENAI_ORG_ID",
					"OPENAI_PROJECT",
					"OPENAI_API_TYPE",
					"OPENAI_CODEX_OAUTH_TOKEN",
					"OPEN_AI_API_KEY",
					"AZURE_OPENAI_API_KEY",
					"AZURE_OPENAI_ENDPOINT",
					"AZURE_OPENAI_AD_TOKEN",
					"AZURE_OPENAI_API_VERSION",
					"AZURE_OPENAI_DEPLOYMENT",
					"GEMINI_API_KEY",
					"GOOGLE_API_KEY",
					"GOOGLE_APPLICATION_CREDENTIALS",
					"GOOGLE_CLOUD_API_KEY",
					"GOOGLE_CLOUD_PROJECT",
					"GOOGLE_CLOUD_LOCATION",
					"GOOGLE_VERTEX_LOCATION",
					"GCLOUD_PROJECT",
					"GCP_PROJECT",
					"CLOUDSDK_AUTH_ACCESS_TOKEN",
					"AWS_ACCESS_KEY_ID",
					"AWS_SECRET_ACCESS_KEY",
					"AWS_SESSION_TOKEN",
					"AWS_SECURITY_TOKEN",
					"AWS_PROFILE",
					"AWS_DEFAULT_PROFILE",
					"AWS_SHARED_CREDENTIALS_FILE",
					"AWS_CONFIG_FILE",
					"AWS_ROLE_ARN",
					"AWS_ROLE_SESSION_NAME",
					"AWS_SDK_LOAD_CONFIG",
					"AWS_WEB_IDENTITY_TOKEN_FILE",
					"AWS_CONTAINER_AUTHORIZATION_TOKEN",
					"AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
					"AWS_CONTAINER_CREDENTIALS_FULL_URI",
					"AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
					"AWS_EC2_METADATA_SERVICE_ENDPOINT",
					"AWS_EC2_METADATA_DISABLED",
					"AWS_BEARER_TOKEN_BEDROCK",
					"AWS_CREDENTIAL_EXPIRATION",
					"AWS_CA_BUNDLE",
					"OPENROUTER_API_KEY",
					"ABLITERATION_API_KEY",
					"ABLIT_KEY",
					"AIAND_API_KEY",
					"AIMLAPI_API_KEY",
					"AI_GATEWAY_API_KEY",
					"VERCEL_AI_GATEWAY_API_KEY",
					"ALIBABA_CODING_PLAN_API_KEY",
					"ALIBABA_TOKEN_PLAN_API_KEY",
					"ALIYUN_API_KEY",
					"ARK_API_KEY",
					"ARKANECLOUD_API_KEY",
					"BAILIAN_API_KEY",
					"BAILIAN_TOKEN_PLAN_API_KEY",
					"BASETEN_API_KEY",
					"BIFROST_API_KEY",
					"BRAVE_API_KEY",
					"CEREBRAS_API_KEY",
					"CHARM_HYPER_API_KEY",
					"CHUTES_API_KEY",
					"CLINE_API_KEY",
					"CLOUDFLARE_ACCOUNT_ID",
					"CLOUDFLARE_AI_GATEWAY_API_KEY",
					"CLOUDFLARE_API_TOKEN",
					"CLOUDFLARE_AUTH_TOKEN",
					"CLOUDFLARE_GATEWAY_ID",
					"COHERE_API_KEY",
					"COMMANDCODE_API_KEY",
					"COMMAND_CODE_API_KEY",
					"COPILOT_GITHUB_TOKEN",
					"CORAL_API_KEY",
					"CORALBRICKS_API_KEY",
					"COREWEAVE_API_KEY",
					"CURSOR_ACCESS_TOKEN",
					"CURSOR_API_KEY",
					"DASHSCOPE_API_KEY",
					"DEEPINFRA_API_KEY",
					"DEEPSEEK_API_KEY",
					"DEVIN_API_KEY",
					"EXA_API_KEY",
					"FIRECRAWL_API_KEY",
					"FIREPASS_API_KEY",
					"FIREWORKS_API_KEY",
					"FUGU_API_KEY",
					"GITLAB_TOKEN",
					"GITLAB_ACCESS_TOKEN",
					"GLM_API_KEY",
					"GMI_API_KEY",
					"GROQ_API_KEY",
					"HELMCODE_API_KEY",
					"HF_TOKEN",
					"HUGGINGFACE_API_KEY",
					"HUGGINGFACE_HUB_TOKEN",
					"HUGGING_FACE_HUB_TOKEN",
					"HYPER_API_KEY",
					"INCEPTION_API_KEY",
					"JINA_API_KEY",
					"KAGI_API_KEY",
					"KEENABLE_API_KEY",
					"KILO_API_KEY",
					"KIMI_API_KEY",
					"KIMI_CODE_GLOBAL_API_KEY",
					"KIRO_API_KEY",
					"LIQUID_API_KEY",
					"LITELLM_API_KEY",
					"LITELLM_BASE_URL",
					"LM_STUDIO_API_KEY",
					"META_API_KEY",
					"MINIMAX_API_KEY",
					"MINIMAX_CODE_API_KEY",
					"MINIMAX_CODE_CN_API_KEY",
					"MISTRAL_API_KEY",
					"MODAL_PROXY_TOKEN",
					"MODEL_API_KEY",
					"MODULAR_API_KEY",
					"MOONSHOT_API_KEY",
					"NACE_API_KEY",
					"NANO_GPT_API_KEY",
					"NEBIUS_API_KEY",
					"NOVITA_API_KEY",
					"NVIDIA_API_KEY",
					"OLLAMA_API_KEY",
					"OLLAMA_CLOUD_API_KEY",
					"OMP_AUTH_BROKER_TOKEN",
					"OMP_AUTH_BROKER_URL",
					"OPENCODE_API_KEY",
					"OTARI_API_KEY",
					"OTARI_BASE_URL",
					"PERPLEXITY_API_KEY",
					"QIANFAN_API_KEY",
					"QWEN_OAUTH_TOKEN",
					"QWEN_PORTAL_API_KEY",
					"REFUSELESS_API_KEY",
					"REPLICATE_API_TOKEN",
					"SAKANA_API_KEY",
					"SAMBANOVA_API_KEY",
					"SCW_API_KEY",
					"SCW_SECRET_KEY",
					"SILICONFLOW_API_KEY",
					"SILICONFLOW_CN_API_KEY",
					"SINGULARITYAPI_DEV_API_KEY",
					"SINGULARITYAPI_TECH_API_KEY",
					"SNOWFLAKE_ACCOUNT",
					"SNOWFLAKE_PAT",
					"SOFYA_API_KEY",
					"STEPFUN_API_KEY",
					"SYNTHETIC_API_KEY",
					"TAVILY_API_KEY",
					"TINYFISH_API_KEY",
					"TOGETHER_API_KEY",
					"TYPESAFE_API_KEY",
					"UMANS_AI_CODING_PLAN_API_KEY",
					"VENICE_API_KEY",
					"VLLM_API_KEY",
					"VOLCENGINE_API_KEY",
					"VOYAGE_API_KEY",
					"WAFER_SERVERLESS_API_KEY",
					"WANDB_API_KEY",
					"XAI_API_KEY",
					"XAI_OAUTH_TOKEN",
					"XIAOMI_API_KEY",
					"XIAOMI_TOKEN_PLAN_AMS_API_KEY",
					"XIAOMI_TOKEN_PLAN_CN_API_KEY",
					"XIAOMI_TOKEN_PLAN_SGP_API_KEY",
					"YOLO_AUTO_API_KEY",
					"ZAI_API_KEY",
					"ZENMUX_API_KEY",
					"ZHIPU_API_KEY",
					"CLAUDE_CODE_OAUTH_TOKEN",
					"CLAUDE_CONFIG_DIR",
					"CODEX_HOME",
					"ANTIGRAVITY_HOME",
					"OMP_AGENT_DIR",
					"PI_CODING_AGENT_DIR",
				]);
				const AMBIENT_AUTH_PREFIXES = [
					"VERTEX_",
					"BEDROCK_",
					"AZURE_OPENAI_",
					"AZURE_AI_",
					"ANTHROPIC_",
					"OPENAI_",
					"GEMINI_",
					"GOOGLE_API_",
					"GOOGLE_APPLICATION_",
					"GOOGLE_CLOUD_",
					"GOOGLE_GENAI_",
					"GOOGLE_VERTEX_",
					"OPENROUTER_",
					"AWS_ACCESS_KEY_",
					"AWS_SECRET_ACCESS_",
					"AWS_BEARER_TOKEN_",
					"AWS_CONTAINER_CREDENTIALS_",
					"AWS_SSO_",
					"CLOUDFLARE_AI_GATEWAY_",
					"OMP_AUTH_BROKER_",
				];
				for (const key of Object.keys(inheritedEnv)) {
					const upper = key.toUpperCase();
					if (AMBIENT_AUTH_UPPER.has(upper) || AMBIENT_AUTH_PREFIXES.some(prefix => upper.startsWith(prefix))) {
						delete inheritedEnv[key];
					}
				}
			}
			// R8 P1-7, R9 P1-9/P1-10, & R10 P1-8/P2-10: Defense-in-depth lifetime AWS credential & SSO
			// cache isolation for isolated OMP profiles:
			// - Pin `HOME` and `USERPROFILE` inside `isolatedHomeDir` (and scrub `HOMEDRIVE`/`HOMEPATH`)
			//   so stock `omp`'s `os.homedir()/.aws/sso/cache` stays isolated for the entire process
			//   lifetime even if `aws-config` changes after startup!
			// - Refuse symlinked leaf files, and inspect AWS config/credentials via non-blocking regular-file
			//   bounded reads (at most 64 KiB, never hanging on FIFOs or OOMing on huge files).
			const isolatedHomeDir = this.#accountEnv?.OMP_AGENT_DIR || this.#accountEnv?.PI_CODING_AGENT_DIR || undefined;
			const awsIsolationPin: Record<string, string> = {};
			if (isolatedHomeDir) {
				for (const key of Object.keys(inheritedEnv)) {
					const upper = key.toUpperCase();
					if (upper === "HOME" || upper === "USERPROFILE" || upper === "HOMEDRIVE" || upper === "HOMEPATH") {
						delete inheritedEnv[key];
					}
				}
				const awsCredsPath =
					this.#accountEnv?.AWS_SHARED_CREDENTIALS_FILE ?? join(isolatedHomeDir, "aws-credentials");
				const awsConfigPath = this.#accountEnv?.AWS_CONFIG_FILE ?? join(isolatedHomeDir, "aws-config");
				const awsSsoCachePath = this.#accountEnv?.AWS_SSO_CACHE_DIR ?? join(isolatedHomeDir, "aws-sso-cache");
				const dotAwsDir = join(isolatedHomeDir, ".aws");
				const dotAwsSsoDir = join(dotAwsDir, "sso");
				const dotAwsSsoCacheDir = join(dotAwsSsoDir, "cache");
				for (const leaf of [
					awsCredsPath,
					awsConfigPath,
					awsSsoCachePath,
					dotAwsDir,
					dotAwsSsoDir,
					dotAwsSsoCacheDir,
				]) {
					try {
						if (lstatSync(leaf).isSymbolicLink()) {
							throw new Error(`Refusing to follow symlink at isolated AWS path: ${leaf}`);
						}
					} catch (err) {
						if ((err as NodeJS.ErrnoException)?.code !== "ENOENT") throw err;
					}
				}
				for (const cfgPath of [awsConfigPath, awsCredsPath]) {
					const content = readIsolatedAwsConfigBounded(cfgPath);
					if (content === null) continue;
					for (const rawLine of content.split(/\r?\n/)) {
						const line = rawLine.trim();
						if (!line || line.startsWith("#") || line.startsWith(";")) continue;
						const lower = line.toLowerCase();
						if (lower.startsWith("[sso-session")) {
							throw new Error("Isolated AWS config contains unisolatable [sso-session] directive");
						}
						const eq = lower.indexOf("=");
						if (eq > 0) {
							const k = lower.slice(0, eq).trim();
							if (
								k === "sso_session" ||
								k === "sso_start_url" ||
								k === "sso_account_id" ||
								k === "sso_role_name" ||
								k === "sso_region" ||
								k === "sso_registration_scopes"
							) {
								throw new Error(`Isolated AWS config contains unisolatable AWS SSO directive: ${k}`);
							}
						}
					}
				}
				awsIsolationPin.HOME = isolatedHomeDir;
				awsIsolationPin.USERPROFILE = isolatedHomeDir;
				awsIsolationPin.AWS_SHARED_CREDENTIALS_FILE = awsCredsPath;
				awsIsolationPin.AWS_CONFIG_FILE = awsConfigPath;
				awsIsolationPin.AWS_SSO_CACHE_DIR = awsSsoCachePath;
				awsIsolationPin.AWS_EC2_METADATA_DISABLED = "true";
			}
			const env = childEnv({
				// Bun's own defaults for omp first, so the user's environment still wins (`ompBunDefaults`).
				...ompBunDefaults(),
				// Login-shell env over the app's own, then the GUI proxy pref (and inherited proxy env) over
				// rc-file proxy exports. What another Momo session left in either is never this tab's
				// (`SESSION_OWNED_ENV`), nor another Momo's control socket (`withoutControlEnv`).
				...inheritedEnv,
				...this.#proxyEnvVars,
				PATH: sessionPath(
					ompPathEnv(
						bin,
						this.#shellEnvVars.PATH ?? process.env.PATH ?? "",
						this.#egoBrowserDir ? [this.#egoBrowserDir] : [],
					),
					owned,
				),
				...owned,
				...this.#options.controlEnv?.(),
				...(this.#accountEnv ?? {}),
				...awsIsolationPin,
				// Stock sets it for the agent's tool calls only; one inherited from the shell Momo was started in (a dev
				// run from a session's shell) would make the person's `!` commands look like an agent's to the gh guard.
				PI_TOOL_CALL_ID: "",
				PI_RPC_EMIT_TITLE: "1",
				PI_NO_PTY: "1",
				PI_NOTIFICATIONS: "off",
				...OMP_TELEMETRY_OFF,
			});
			this.#answer("sidecar.launched", ask, {
				start: { bin: spawnCommand(bin), args: spawnArgs(bin, args), env, cwd, shell: needsShell(bin) },
				hostTools: this.#hostTools(),
			});
			this.#recovered("launch", { ok: true });
			this.#startStep("launch");
		} catch (err) {
			this.#recovered("launch", { ok: false });
			this.#answer("sidecar.launched", ask, { error: err instanceof Error ? err.message : String(err) });
		}
	}

	/**
	 * An omp exited before `ready` for a reason that is no clean exit: a session whose saved model cannot be restored
	 * would fail identically on every retry (one respawn on `--model @default`, outside the crash budget); stock exits
	 * for lack of a usable model when none has credentials (one respawn on an explicit catalog model, so onboarding can
	 * connect a provider). Anything else is a crash.
	 */
	#onExit(ask: ExitAsk): void {
		if (this.#staleAsk(ask.cmd)) return;
		const answer = (plan: "restart" | { fallback: string } | { bootModel: string }) =>
			this.#answer("sidecar.exitPlan", ask, { plan });
		if (ask.booted) return answer("restart");
		const missing = ask.fallbackArmed ? null : parseModelRestoreFailure(ask.stderr);
		if (missing) {
			console.warn(`[sidecar] session model ${missing} unavailable at boot — resuming on the default model`);
			return answer({ fallback: missing });
		}
		const resolve = this.#options.bootModel;
		const runtime = this.#runtime;
		if (!resolve || !runtime || ask.noModelArmed || !isNoModelBootFailure(ask.stderr)) return answer("restart");
		resolve(runtime).then(
			selector => {
				console.warn(`[sidecar] omp has no usable model — booting on ${selector} so onboarding can connect one`);
				answer({ bootModel: selector });
			},
			(error: unknown) => {
				console.warn("[sidecar] no catalog model to boot on:", error);
				answer("restart");
			},
		);
	}

	/** Runs the tab's start gate between the first bridge connect and `ready` (worktree-lifecycle.ts). */
	#onGate(ask: LaneAsk): void {
		if (this.#staleAsk(ask.cmd)) return;
		const gate = this.#startGate;
		this.#startGate = null;
		const bridge = this.#bridge;
		const run = gate && bridge?.connected ? gate(bridge, this.#options.cwd).catch(() => null) : Promise.resolve(null);
		void run.then(cwd => this.#answer("sidecar.gated", ask, { cwd }));
	}

	/** The omp's own log tail, for a start that has not answered (`reportSlowStart`, the slow tab's message). */
	#onSlow(ask: SlowAsk): void {
		if (this.#staleAsk(ask.cmd)) return;
		const read = this.#options.readOmpLog ?? ompLogTail;
		void read(ask.pid, new Date(ask.spawnedAt))
			.catch(() => [] as string[])
			.then(lines => this.#answer("sidecar.slowLog", ask, { lines }));
	}

	/**
	 * A tab left `error` because another omp keeps its session starts by itself once that omp lets go (it may close
	 * minutes later: a terminal, or a last launch still finishing a long tool), so the person never has to notice and
	 * press Restart. Each round is another `sessionFree` wait.
	 */
	#onSessionWait(ask: SessionWaitAsk): void {
		if (this.#staleAsk(ask.cmd)) return;
		const sessionFree = this.#options.sessionFree;
		void (
			sessionFree ? sessionFree(ask.sessionPath).catch(() => "free" as const) : Promise.resolve("free" as const)
		).then(outcome => this.#answer("sidecar.sessionFreed", ask, { outcome }));
	}

	#selectionContext() {
		return {
			...(this.#accountId ? { accountId: this.#accountId } : {}),
			...(this.#options.itemWorkerTab ? { tabId: this.#options.itemWorkerTab } : {}),
			currentSelection: () => ({
				accountId: this.accountId,
				backend: this.backend,
				model: this.model,
				subProvider: this.subProvider ?? null,
			}),
			applyAccountSelection: (selection: Parameters<SidecarManager["applyAccountSelection"]>[0]) =>
				this.applyAccountSelection(selection),
			snapshotHistoryForSwitch: (timeoutMs?: number) => this.snapshotHistoryForSwitch(timeoutMs),
			waitForSwitchSettlement: (timeoutMs?: number) => this.waitForSwitchSettlement(timeoutMs),
			invalidateAccount: (accountId: string) => this.invalidateAccount(accountId),
		};
	}

	/** Context for one GUI-side command; learns the session identity first when a session change left it unknown. */
	async #localContext(client: RpcClient, runtime: OmpRuntime, bridge: BridgeRelay): Promise<LocalCommandContext> {
		const send = stockSender(client, LOCAL_SEND_TIMEOUT_MS);
		if (!this.#session) await client.stock({ type: "get_state" }).catch(() => undefined);
		const { bridgeDir, creditSpend } = this.#options;
		return {
			cwd: this.#options.cwd,
			...this.#selectionContext(),
			sessionFile: this.#session?.sessionFile,
			// A PR draft and the commit-message button run an omp beside the session, with no bridge: the Credit use
			// switch goes with the first and is checked by this tab's omp before the second.
			omp: bridgeDir
				? withCreditSpendRuns(runtime, {
						bridgeDir,
						enabled: () => creditSpend?.() ?? false,
						commitCheck: () => bridge.request("credit_spend_commit_check"),
					})
				: runtime,
			send,
			bridge,
			worktreeWait: frame => this.emit("worktreeWait", frame),
			...(this.#processes ? { leftProcesses: this.#processes.leftover, processes: this.#processes } : {}),
		};
	}

	// ---- Pushes to the live omp ---------------------------------------------------------------------------------

	/**
	 * Ask this omp to re-read credentials and switch its image tool to match
	 * (gui-bridge `image_generation_sync`). Fire-and-forget: a tab without a
	 * connected bridge simply catches up on its next connect.
	 */
	syncImageGeneration(): void {
		void this.#bridge?.request("image_generation_sync").catch(() => {});
	}

	/**
	 * An extension update landed or another session changed MCP servers: the live session reloads plugin state,
	 * stock reconnects the MCP servers whose package changed, and the bridge's `mcp_sync` follows the MCP
	 * configuration and credentials on disk. Rejects on a bridge failure (the caller ignores it).
	 */
	async reloadExtensions(plan: { reload: boolean; reconnect: string[]; mcp?: McpLiveChange }): Promise<void> {
		const bridge = this.#bridge;
		if (!bridge) throw new Error("Bridge is disconnected");
		if (plan.reload) await bridge.request("extension_update.reload");
		if (plan.reconnect.length > 0) await bridge.request("extension_update.reconnect", { names: plan.reconnect });
		if (plan.mcp) await bridge.request("mcp_sync", plan.mcp.all ? {} : { names: plan.mcp.names });
	}

	/**
	 * (Re-)register the GUI-executed host tools on this omp (stock `set_host_tools` replaces the set): the
	 * terminals and visuals always, the Momo control tools while their Settings switch is on. Sent once the
	 * protocol is negotiated (the lane sends the launch answer's set), and again here when the switch changes on a
	 * ready omp; one that is not ready yet gets the current set from its own spawn.
	 */
	syncHostTools(): void {
		if (!this.#rpcClient || this.#status !== "ready") return;
		void this.#rpcClient.command({ type: "set_host_tools", tools: this.#hostTools() }).catch(() => {});
	}

	/** The GUI-executed tools: the lane registers them with the omp's protocol negotiation (the launch answer), before its first `get_state`. */
	#hostTools() {
		return [
			TERMINAL_READ_DEFINITION,
			VISUALIZE_DEFINITION,
			...(this.#options.hostTools?.() ? AGENT_CONTROL_DEFINITIONS : []),
		];
	}

	/**
	 * Push the current reply language to this omp (gui-bridge
	 * `reply_language_set`); its next turn's system prompt follows. Fire-and-
	 * forget like syncImageGeneration: an unconnected bridge syncs on connect.
	 */
	syncReplyLanguage(): void {
		const language = this.#options.replyLanguage?.() ?? null;
		void this.#bridge?.request("reply_language_set", { language }).catch(() => {});
	}

	/**
	 * Push the resolved default browser to this omp (gui-bridge `default_browser_set`); its next turn's system
	 * prompt follows. Fire-and-forget like syncReplyLanguage: an unconnected bridge syncs on connect.
	 */
	syncDefaultBrowser(): void {
		const bridge = this.#bridge;
		const resolve = this.#options.defaultBrowser;
		if (!bridge || !resolve) return;
		void Promise.resolve(resolve())
			.then(browser => bridge.request("default_browser_set", { browser }))
			.catch(() => {});
	}

	/**
	 * Push the current profile to this omp (gui-bridge `user_profile_set`);
	 * its next turn's system prompt follows. Fire-and-forget like
	 * syncReplyLanguage: an unconnected bridge syncs on connect.
	 */
	syncUserProfile(): void {
		const profile = this.#options.userProfile?.();
		if (profile) void this.#bridge?.request("user_profile_set", profile).catch(() => {});
	}

	/**
	 * Push the current prompt-suggestion switches to this omp (gui-bridge
	 * `next_prompt_set`); the bridge starts or stops suggesting and answers
	 * with a `next_prompt_config` frame. Fire-and-forget like syncReplyLanguage:
	 * an unconnected bridge syncs on connect, and an omp without the feature
	 * refuses it and stays stock. A tab on another backend has no bridge: its
	 * lane in the core makes the suggestions (`sidecar/suggest.rs`) and is told
	 * by {@link #tellLane}.
	 */
	syncNextPrompt(): void {
		if (this.#laneTold) return this.#tellLane();
		const settings = this.#options.nextPrompt?.();
		if (settings) {
			void this.#bridge
				?.request("next_prompt_set", { suggestions: settings.suggestions, inline: settings.inline })
				.catch(() => {});
		}
	}

	/** A tab on another backend's suggestion switch and viewers, as `sidecar.open` hands them to its lane. */
	#laneSuggestions(): { suggestions: boolean; suggestShown: boolean } {
		const suggestShown = this.#shownBy.size > 0;
		const suggestions = this.#options.nextPrompt?.().suggestions ?? true;
		this.#laneTold = { suggestions, shown: suggestShown };
		return { suggestions, suggestShown };
	}

	/**
	 * What changed since the lane of a tab on another backend last heard it (at its open, or here), sent as the same
	 * commands the bridge takes (`next_prompt_set`, `next_prompt_shown`) once it spawned; a change before that waits
	 * for the spawn. The lane has heard a value only once it accepted the command: one in flight holds the next send
	 * (then the newest goes), and a refused or lost one stays untold, sent again at the next change or spawn; a change
	 * made while it was in flight is such a change, so it still goes once that send failed.
	 */
	#tellLane(): void {
		const told = this.#laneTold;
		const client = this.#rpcClient;
		if (!told || !client || !this.#agentLane || this.#laneTelling) return;
		const sends: Promise<void>[] = [];
		const accepted = (response: RpcResponse) => {
			if (!response.success) throw new Error(response.error);
		};
		const settings = this.#options.nextPrompt?.();
		let sentSuggestions: boolean | undefined;
		if (settings && settings.suggestions !== told.suggestions) {
			const { suggestions, inline } = settings;
			sentSuggestions = suggestions;
			sends.push(
				client.command({ type: "next_prompt_set", suggestions, inline }).then(response => {
					accepted(response);
					told.suggestions = suggestions;
				}),
			);
		}
		const shown = this.#shownBy.size > 0;
		const sentShown = shown !== told.shown ? shown : undefined;
		if (shown !== told.shown) {
			sends.push(
				client.command({ type: "next_prompt_shown", shown }).then(response => {
					accepted(response);
					told.shown = shown;
				}),
			);
		}
		if (sends.length === 0) return;
		this.#laneTelling = true;
		void Promise.allSettled(sends).then(results => {
			// A lane opened since has its own record (and sends).
			if (this.#laneTold !== told) return;
			this.#laneTelling = false;
			// What changed meanwhile goes now; after a refusal, at the next change or spawn (no loop on a lane that
			// refuses): a value other than the one refused, set while it was in flight, is that change.
			const suggestionsNow = this.#options.nextPrompt?.().suggestions;
			const shownNow = this.#shownBy.size > 0;
			const changedMeanwhile =
				(suggestionsNow !== undefined &&
					suggestionsNow !== told.suggestions &&
					suggestionsNow !== sentSuggestions) ||
				(shownNow !== told.shown && shownNow !== sentShown);
			if (changedMeanwhile || results.every(result => result.status === "fulfilled")) this.#tellLane();
		});
	}

	setShown(viewer: string, shown: boolean): void {
		const before = this.#shownBy.size > 0;
		if (shown) this.#shownBy.add(viewer);
		else this.#shownBy.delete(viewer);
		if (before !== this.#shownBy.size > 0) this.#syncShown();
	}

	/** Fire-and-forget like syncNextPrompt: an unconnected bridge hears it on connect, an older omp refuses it. */
	#syncShown(): void {
		if (this.#laneTold) return this.#tellLane();
		void this.#bridge?.request("next_prompt_shown", { shown: this.#shownBy.size > 0 }).catch(() => {});
	}

	/**
	 * Push the current automatic-title switches to this omp (gui-bridge `auto_title_set`); it also hands the
	 * bridge the live session to watch. Fire-and-forget like syncNextPrompt: an unconnected bridge syncs on
	 * connect, and an omp without the feature refuses it and stays stock.
	 */
	syncAutoTitle(): void {
		const settings = this.#options.autoTitle?.();
		if (settings) {
			void this.#bridge
				?.request("auto_title_set", {
					enabled: settings.enabled,
					evolve: settings.evolve,
					suppressed: this.#titleSuppressed,
				})
				.catch(() => {});
		}
	}

	/**
	 * Push the judge-assist switch to this omp (gui-bridge `judge_assist_set`). Fire-and-forget like syncAutoTitle:
	 * an unconnected bridge syncs on connect, and an omp without the feature refuses it and stays stock.
	 */
	syncJudgeAssist(): void {
		const enabled = this.#options.judgeAssist?.();
		if (enabled !== undefined) void this.#bridge?.request(JUDGE_ASSIST_SET, { enabled }).catch(() => {});
	}

	/**
	 * A direct request to this omp's own bridge, not through the RPC client: main-side assists that must not meter a
	 * paired device's quota or name it the tab's driver (notify-triage.ts). Rejects while no bridge is connected.
	 */
	bridgeRequest(method: string, params?: unknown, timeoutMs?: number): Promise<unknown> {
		return this.#bridge
			? this.#bridge.request(method, params, timeoutMs === undefined ? undefined : { timeoutMs })
			: Promise.reject(new Error("gui-bridge not connected"));
	}

	/**
	 * Push the current account-rotation mode to this omp (gui-bridge
	 * `account_rotation_set`); its next prompt follows. Fire-and-forget like
	 * syncReplyLanguage: an unconnected bridge syncs on connect, and an omp
	 * without the feature refuses it (`unsupported_omp`) and stays stock.
	 */
	syncAccountRotation(): void {
		const mode = this.#options.accountRotation?.();
		if (mode) void this.#bridge?.request("account_rotation_set", { mode }).catch(() => {});
	}

	/** Push the credit-use switch to this omp (gui-bridge `credit_spend_set`); its next request follows. */
	syncCreditSpend(): void {
		const enabled = this.#options.creditSpend?.();
		if (enabled !== undefined) void this.#bridge?.request("credit_spend_set", { enabled }).catch(() => {});
	}

	/** Send a side-channel frame (bypasses command queue). */
	sendSideChannel(frame: object): void {
		if (this.#alive) this.#tell("sidecar.send", { frame });
	}

	/**
	 * Adopt a new logical cwd WITHOUT a respawn. `switch_session` onto a file
	 * rooted in another workspace re-roots the agent with no main-observable
	 * event, leaving `get cwd()` (and the tab chip reading it) frozen at the
	 * spawn cwd. The RPC passthrough reports the post-switch cwd here so every
	 * consumer — status payloads, future plain `restart()` spawns,
	 * launch-profile lookup — follows the live session. Project switch goes
	 * through `restart(cwd)` instead (explicit re-root). Returns true when the
	 * cwd actually changed.
	 */
	adoptCwd(cwd: string): boolean {
		if (cwd === this.#options.cwd) return false;
		this.#botLaunch = undefined;
		this.#options = { ...this.#options, cwd };
		if (this.#opened) this.#tell("sidecar.cwd", { cwd }, { cwd: true });
		return true;
	}

	/** Hold the first spawn at `starting` until `gate` settles (set before that spawn's `ready`). */
	setStartGate(gate: SidecarStartGate): void {
		this.#startGate = gate;
		if ((this.#pendingDefaultBackend || this.#resolvingDefaultBackend) && !this.#opened) {
			this.#startGatePending = true;
			return;
		}
		this.#startGatePending = false;
		this.#ensureOpen();
		this.#tell("sidecar.gate");
	}

	/** For focusing an already dedicated tab, not for attributing a tool call. */
	async currentBotChatId(): Promise<string | null> {
		if (!this.#botLane || !this.#opened || this.#disposed) return null;
		const generation = core().generation;
		const answer = await this.#callLane<string | null>(
			"sidecar.currentBotChat",
			{ tab: this.#tab, seq: ++this.#seq },
			{ generation },
		).catch(() => null);
		return !this.#disposed && this.#botLane && core().generation === generation ? (answer?.result ?? null) : null;
	}

	async #checkBotCall(relay: BridgeRelay): Promise<string | null> {
		if (this.#bridge !== relay || core().generation !== relay.generation) return null;
		const seq = ++this.#seq;
		const answer = await core()
			.call<string | null>(
				"sidecar.recheckBotCall",
				{ tab: this.#tab, seq, spawnId: relay.spawnId },
				{ generation: relay.generation },
			)
			.catch(() => null);
		// A newer command may already have switched the session while the lane's answer travelled back.
		return this.#seq === seq && this.#bridge === relay && core().generation === relay.generation
			? (answer?.result ?? null)
			: null;
	}

	desktopSlotProcess(owner: number, acquire: boolean): DesktopSlotProcess | null {
		if (this.#desktopProcess) return this.#desktopProcess.owner === owner ? this.#desktopProcess : null;
		if (!acquire) return null;
		const relay = this.#bridge;
		const client = this.#rpcClient;
		const pid = this.#pid;
		const corePid = core().pid;
		if (!relay || !client || !pid || !corePid || core().generation !== relay.generation) return null;
		const call = async (action: "watch" | "abort" | "restart"): Promise<boolean> => {
			if (this.#bridge !== relay || !core().pid || core().generation !== relay.generation) return false;
			const answer = await core().call<boolean>(
				"sidecar.desktopProcess",
				{ tab: this.#tab, seq: ++this.#seq, spawnId: relay.spawnId, action },
				{ generation: relay.generation, timeoutMs: NO_DEADLINE_MS },
			);
			return answer.result;
		};
		const receipt = desktopExitReceipt(
			{ launcher: pid, owner, core: corePid, wrapped: relay.wrapped },
			call("watch"),
			() => core().generation !== relay.generation,
		);
		this.#desktopProcess = {
			client,
			owner,
			...receipt,
			stop: restart => {
				void call(restart ? "restart" : "abort").catch(() => undefined);
			},
		};
		return this.#desktopProcess;
	}

	/** Resolves once the current omp and every one this tab stopped before it have exited (at once when none runs). */
	async whenExited(): Promise<void> {
		if (this.#opened) {
			try {
				await this.#send("sidecar.whenExited", {}, {}, NO_DEADLINE_MS);
				return;
			} catch (error) {
				if (error instanceof CoreError && error.code === "wsl_stop_unknown") throw error;
				if (!this.#options.wslProject) return;
				this.#guestExitUnknown = true;
			}
		}
		if (this.#guestExitUnknown && this.#options.wslProject) {
			const { profile } = this.#options.wslProject;
			const { result } = await core().call<string[]>("sessions.wslIssuedFolders", { profile });
			if (result.includes(this.#options.cwd))
				throw new CoreError("wsl_stop_unknown", "WSL session exit is unconfirmed.");
		}
	}

	/**
	 * Stop the tab's omp and start it again: in `cwd` when given (a session there, `resumeSessionPath` or a new one),
	 * else on `resumeSessionPath` or the session the tab is on.
	 */
	restart(cwd?: string, resumeSessionPath?: string): void {
		if (
			!this.#disposed &&
			!this.#opened &&
			cwd === undefined &&
			resumeSessionPath &&
			this.#botLaunch?.path === resumeSessionPath
		) {
			// The pool's first open of a saved file is normally spelled restart(undefined, file).
			if (this.#deferUntilAccount) {
				if (!this.#bindHeldAccount()) this.#setStatus("waiting", { needsAccount: true });
				return;
			}
			this.#ensureOpen(resumeSessionPath);
			this.start();
			return;
		}
		if (cwd) this.#options = { ...this.#options, cwd };
		if (this.#disposed) return;
		if (resumeSessionPath) {
			this.#savedSessionFile = resumeSessionPath;
			this.#keepSavedSession(resumeSessionPath);
		}
		if (this.#deferUntilAccount) {
			// Strict 0-account deferral applies to restored tabs too: never spawn OMP without a registered account.
			if (!this.#bindHeldAccount()) this.#setStatus("waiting", { needsAccount: true });
			return;
		}
		this.#pendingDefaultBackend = false;
		if (this.#resolvingDefaultBackend) {
			this.#resolvingDefaultBackend = false;
			this.#resolveBackendToken += 1;
		}
		this.#lifecycleGen += 1;
		this.#ensureOpen();
		this.#tell(
			"sidecar.restart",
			{ ...(cwd ? { cwd } : {}), ...(resumeSessionPath ? { resumeSessionPath } : {}) },
			{ life: true, status: true, cwd: cwd !== undefined },
		);
		this.#markGone();
		this.#predict("starting");
	}

	kill(): void {
		this.#botLaunch = undefined;
		if (!this.#opened || this.#disposed) return;
		this.#lifecycleGen += 1;
		this.#tell("sidecar.kill", {}, { life: true });
		this.#markGone();
	}

	/**
	 * Stop the omp / hibernate the agent of an idle tab and read `asleep`, as a restored tab reads before its first start:
	 * the pool restarts it on its session file when it is shown or messaged (`idle-release.ts`). Awaits checkpoint/sleep
	 * confirmation from the core BEFORE retiring the RPC handle or marking `asleep`; if checkpoint fails, the lane stays
	 * live with its RPC handle intact and the error propagates.
	 */
	async sleep(): Promise<void> {
		this.#botLaunch = undefined;
		if (this.#disposed || (!this.#alive && !(this.#opened && this.#botLane))) return;
		const openGen = this.#openGen;
		const lifecycleGen = this.#lifecycleGen;
		const sleepingRpc = this.#rpcClient;
		const pending = this.#send("sidecar.sleep", {});
		const seq = this.#seq;
		await pending;
		if (this.#disposed || this.#openGen !== openGen) return;
		const superseded = this.#lifecycleGen !== lifecycleGen || this.#lifeFence > seq || this.#statusFence > seq;
		if (superseded) {
			// A concurrent `wake()` (or other lifecycle transition) bumped `#lifecycleGen`/fences before `sleep()`
			// confirmed. Never touch a newer generation's live RPC handle or record a stale sleep confirmation onto a
			// newer wake generation; only if the exact handle stopped by this `sleep()` is still attached do we retire
			// it cleanly and move to `asleep` when a racing `wake()` returned `woke: false`.
			if (sleepingRpc !== null && this.#rpcClient === sleepingRpc) {
				this.#markGone();
				this.#sleptDuringGen = this.#lifecycleGen;
				if (this.#noopWakeGen === this.#lifecycleGen && this.#status !== "asleep") {
					this.#predict("asleep");
				}
			}
			return;
		}
		this.#lifeFence = Math.max(this.#lifeFence, seq);
		this.#statusFence = Math.max(this.#statusFence, seq);
		this.#markGone();
		if (this.#status !== "asleep") this.#predict("asleep");
	}

	/**
	 * A held tab restarted after the account that owns its session was enabled again: bind that account and resume the
	 * tab's own thread or journal, the pool's binding following it (`agentBackend`). False when none is there.
	 */
	#bindHeldAccount(): boolean {
		const held = this.#options.resolveHeldAccount?.();
		if (!held) return false;
		// Its own session resumes: nothing read for another account to continue is handed over.
		this.setPendingInitialHistory([]);
		const bound = this.applyAccountSelection({
			accountId: held.accountId,
			backend: held.backend,
			model: held.modelSpec,
			subProvider: held.subProvider,
			env: held.env,
			preserveSession: true,
		});
		if (bound)
			this.emit("agentBackend", {
				backend: held.backend,
				accountId: held.accountId,
				model: held.modelSpec,
				subProvider: held.subProvider,
			});
		return bound;
	}

	/**
	 * Transparently wake a hibernated (`asleep`) tab on its preserved session handle through the core's `sidecar.wake`
	 * RPC; idempotent when the lane is already starting or ready.
	 */
	async wake(): Promise<{ woke: boolean; status: SidecarStatus; sessionPath?: string; cwd: string } | null> {
		if (this.#disposed) return null;
		if (this.#deferUntilAccount) {
			this.#setStatus("waiting", { needsAccount: true });
			return { woke: false, status: "waiting", cwd: this.#options.cwd };
		}
		this.#ensureOpen();
		const openGen = this.#openGen;
		const wakeGen = ++this.#lifecycleGen;
		const rpcAtWake = this.#rpcClient;
		if (this.#status === "asleep") this.#predict("starting");
		try {
			const result = (await this.#send("sidecar.wake", {}, { life: true, status: true })) as {
				woke: boolean;
				status: SidecarStatus;
				sessionPath?: string;
				cwd: string;
			};
			if (!this.#disposed && this.#openGen === openGen && this.#lifecycleGen === wakeGen && result?.woke === false) {
				this.#noopWakeGen = wakeGen;
				if (result.status === "asleep" || this.#sleptDuringGen === wakeGen) {
					if (rpcAtWake !== null && this.#rpcClient === rpcAtWake) {
						this.#markGone();
					}
					if (this.#status !== "asleep") this.#predict("asleep");
				}
			}
			return result;
		} catch {
			return null;
		}
	}

	dispose(): void {
		if (!this.#disposed) {
			this.#disposed = true;
			managers.delete(this);
			this.#resolvingDefaultBackend = false;
			this.#resolveBackendToken += 1;
			this.#startGatePending = false;
			this.#lifecycleGen += 1;
			clearTimeout(this.#stuckTimer);
			if (this.#opened) {
				// Stock omp emits `session_shutdown` (ai-memory's `session-end` hook, which makes the handoff) only when its
				// stdin ends; SIGTERM kills it before. With a grace period its stdin closes first.
				this.#tell("sidecar.dispose", { stdinGraceMs: this.#options.gracefulStopMs?.() ?? 0 }, { life: true });
			} else {
				lanes.delete(this.#tab);
			}
			this.#markGone();
			this.#batcher?.dispose();
			this.#batcher = null;
		}
		this.removeAllListeners();
	}
}
