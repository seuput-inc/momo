/**
 * The dev harness's `OmpTransport`: what the app's main process answers, from fixture state, so the renderer runs
 * as the web client does but before any server exists. `createOmpApi(transport)` is `window.omp`.
 *
 * The answers are only as deep as the layouts need: tabs and sessions, a transcript, the session's state, the
 * model list. Every other channel resolves `undefined` (or `{}` for an RPC command) and is logged to
 * `window.__harness.unhandled`, so a layout that needs more shows up there instead of failing silently.
 * `window.__harness.emit(channel, payload)` plays a main→renderer push (a tab status, a streaming batch, an ask).
 */

import { fixtureProviderOptions } from "../../../e2e/models-config-fixture";
import botSection from "../../../resources/gui-bridge/modes/bot-section.json";
import {
	DRIFT_CALLS,
	type TodoDriftEvent,
	todoDrift,
	todoDriftState,
} from "../../../resources/gui-bridge/todo-drift-core";
import {
	ACCOUNTS_ADD_API,
	ACCOUNTS_ADD_CLI_CANCEL,
	ACCOUNTS_ADD_CLI_START,
	ACCOUNTS_ADD_OMP,
	ACCOUNTS_LIST,
	ACCOUNTS_PROBE_HOST,
	ACCOUNTS_REMOVE,
	ACCOUNTS_UPDATE,
	ACCOUNTS_VERIFY,
	ipcBackendDisplayName,
	ORCHESTRATION_CHANGED,
	ORCHESTRATION_GET,
	ORCHESTRATION_UPDATE,
	TABS_SET_SELECTION,
} from "../../shared/account-channels";
import type {
	AccountsAddApiRequest,
	AccountsAddCliStartRequest,
	AccountsAddOmpRequest,
	AccountsRemoveRequest,
	AccountsTabSelectionRequest,
	AccountsUpdateRequest,
	AccountsVerifyRequest,
	RegisteredAccount,
} from "../../shared/accounts";
import { enabledAccounts, roleModelEffort } from "../../shared/accounts";
import {
	BOTS_COMMAND,
	type BotsRequest,
	type BotsState,
	ITEMS_V2_CHANGE,
	ITEMS_V2_CHANGED,
	ITEMS_V2_QUERY,
	ROOM_LIVE,
} from "../../shared/bots";
import { TOOLS_AUTO_UPDATE_PREF } from "../../shared/desktop-prefs";
import { EMPTY_GITHUB_AUTH_STATE } from "../../shared/github-auth";
import {
	IPC_COMMANDS,
	IPC_EVENTS,
	type IpcFsFilePreviewResult,
	type IpcFsMutation,
	type IpcFsReadImageResult,
	type IpcPrefsSetPayload,
	type IpcSessionsArtworkPayload,
	type IpcSessionsListPayload,
	type IpcSessionsTargetsPayload,
	type IpcStatsFetchPayload,
	type SessionInfo,
} from "../../shared/ipc-types";
import {
	type EndedQuestion,
	ItemChangeRequestSchema,
	ItemsV2DeviceSchema,
	type ItemsV2Request,
	ItemsV2RequestSchema,
	parseItemsV2Reply,
	projectLegacyItemsV2,
} from "../../shared/items-v2";
import type { LaunchProfile } from "../../shared/launch-profile";
import { machineResources } from "../../shared/machine-resources";
import { MAIL_ACCOUNTS_COMMAND } from "../../shared/mail-accounts";
import { MOBILE_WEB_COMMAND, MOBILE_WEB_GET_STATE, WEB_BLOCKS_LIST, WEB_DEVICES_LIST } from "../../shared/mobile-web";
import type { NotebookFrame, NotebookOperation, NotebookResult } from "../../shared/notebook-types";
import type { OmpTransport } from "../../shared/omp-api";
import {
	emptyOrchestrationConfig,
	type OrchestrationConfig,
	type OrchestrationUpdateRequest,
	pruneAccountFromOrchestration,
	roleModels,
} from "../../shared/orchestration";
import {
	EMPTY_PREVIEW,
	PREVIEW_COMMAND,
	PREVIEW_DEVICE,
	PREVIEW_HISTORY,
	PREVIEW_PROFILES,
	PREVIEW_STATE,
	PREVIEW_STREAM_COPY,
	PREVIEW_STREAM_DIALOG,
	PREVIEW_STREAM_POLL,
	type PreviewRequest,
	type PreviewStreamDialog,
	type PreviewStreamPoll,
	type PreviewStreamPollRequest,
} from "../../shared/preview";
import type {
	RpcCommand,
	RpcContextReportResult,
	RpcGitBlame,
	RpcGitBranch,
	RpcGitLog,
	SettingsSchemaResult,
	UsageReport,
} from "../../shared/rpc-types";
import { SCHEDULES_COMMAND, SCHEDULES_LOG } from "../../shared/schedule-channels";
import { readSidebarPrefs, SIDEBAR_PREFS_KEY, type SidebarChange, sidebarPatch } from "../../shared/sidebar-prefs";
import { SIDEBAR_PROJECTS_COMMAND, type SidebarProjectsRequest } from "../../shared/sidebar-projects";
import type { TerminalLeaseState, TerminalOperation, TerminalSnapshot } from "../../shared/terminal-types";
import { TRACKERS_COMMAND } from "../../shared/tracker-channels";
import { USAGE_HISTORY, USAGE_OVERVIEW, USAGE_REFRESH, type UsageSort } from "../../shared/usage-overview";
import {
	ADVISOR_USAGE,
	CONTEXT_INSPECT,
	FILE_CONTENTS,
	FILE_TREE,
	GIT_CHANGES,
	GIT_DIFFS,
	githubFixture,
	LONG_TRANSCRIPT,
	MODELS,
	PR_DETAIL,
	PR_LIST,
	PR_REPO,
	PROVIDERS,
	projectsFixture,
	SESSION_STATS,
	sessionsFixture,
	stateFixture,
	TERMINAL_OUTPUT,
	tabsFixture,
	transcriptFor,
} from "./fixture";
import { ACCOUNT_PROVIDERS, accountsFor } from "./fixture-accounts";
import {
	BOARD_BUSY,
	boardJobs,
	boardPeers,
	boardReview,
	boardSubagents,
	boardUsage,
	DOCK_WORKERS,
	familyEdits,
} from "./fixture-board";
import { groupBotHome, groupLive, groupModel, groupPost, groupState } from "./fixture-bot-group";
import { WAVE_C_WEB_PEEKS } from "./fixture-chat-wave";
import { createCliToolsFixture } from "./fixture-cli-tools";
import { createHomeRepoFixture } from "./fixture-home-repo";
import { JOB_TREE_SUBAGENTS, jobTreeRows } from "./fixture-jobs";
import { MCP_SERVERS } from "./fixture-mcp";
import { memoryAnswer } from "./fixture-memory";
import { quietBotHome, quietBots, quietItems, quietLive, quietReview, quietScenario } from "./fixture-quiet-bot";
import {
	autoCleanupFixture,
	cleanupFixture,
	hostResourceUsageFixture,
	resourceUsageFixture,
	spaceStateFixture,
} from "./fixture-resources";
import {
	ACTIVE_TOOLS,
	DIRECTORIES,
	MAIL_STATE,
	MARKETPLACES,
	MOBILE_WEB_STATE,
	MODEL_ROLES,
	MODEL_SETUP_FACTS,
	PLUGINS,
	PROMPT_TEMPLATES,
	REMOTE_STATE,
	RUNTIME_LOG_TAIL,
	SCHEDULE_LOG,
	SCHEDULES_STATE,
	SECURITY_DASHBOARD,
	SESSION_SPEND,
	SETUP_STATE,
	WEB_BLOCKS,
	WEB_DEVICES,
} from "./fixture-settings";
import { SESSION_TREE } from "./fixture-sheets";
import { statsAnswer } from "./fixture-stats";
import { artworkFixture, targetsFixture } from "./fixture-targets";
import { blockedAccountUsage, creditAccountUsage, manyWindowUsage, usageFigureReports } from "./fixture-usage";
import { fixtureUsageHistory, fixtureUsageOverview } from "./fixture-usage-overview";
import { diskCareState, orphanWorktrees, savedWorktreeRestore, savedWorktrees } from "./fixture-work-tree";
import { harnessUpload, readHarnessFile } from "./harness-files";
import { createHarnessSummaries, type HarnessSummaries } from "./summaries";

type Listener = (data: unknown) => void;

/** The harness's Automatic cleanup: its preview until Run rules now. */
let autoCleanupRan = false;

/** The Commits view's history: a side branch merged back, and another branch still open beside it. */
function harnessLog(): RpcGitLog {
	const now = Math.floor(Date.now() / 1000);
	const commit = (id: string, subject: string, parents: string[], hours: number, refs: string[] = []) => ({
		sha: id.repeat(40),
		shortSha: id.repeat(7),
		author: "Ada Lovelace",
		date: now - hours * 3600,
		subject,
		refs,
		tags: [],
		parents: parents.map(parent => parent.repeat(40)),
	});
	return {
		commits: [
			commit("a", "Sidebar: keep the gap at 4", ["b"], 1, ["omp/agent/sidebar-flake"]),
			commit("c", "Try a denser row", ["d"], 2, ["origin/row-density"]),
			commit("b", "Merge branch 'flake-fix'", ["d", "e"], 3, ["main"]),
			commit("e", "Retry the flaky sidebar test once", ["d"], 5),
			commit("d", "Changes panel: commit graph", ["f"], 30),
			commit("f", "Initial commit", [], 70),
		],
		more: false,
		commitUrl: null,
	};
}

const harnessBranch = (name: string, remote: boolean, current: boolean): RpcGitBranch => ({
	name,
	remote,
	current,
	upstream: null,
	worktree: null,
	sha: "",
	date: 0,
});
const HARNESS_BRANCHES = [
	harnessBranch("omp/agent/sidebar-flake", false, true),
	harnessBranch("main", false, false),
	harnessBranch("origin/row-density", true, false),
];

/** Blame of any opened file: three commits and the working tree's own lines, in runs. */
function harnessBlame(): RpcGitBlame {
	const now = Date.now();
	const commit = (id: string, summary: string, days: number) => ({
		sha: id.repeat(40),
		shortSha: id.repeat(7),
		author: "Ada Lovelace",
		date: now - days * 86_400_000,
		summary,
		uncommitted: false,
	});
	return {
		commits: [
			commit("f", "Initial commit", 70),
			commit("d", "Sidebar rows", 12),
			commit("a", "Keep the gap at 4", 1),
			{ ...commit("0", "", 0), author: "Not Committed Yet", uncommitted: true },
		],
		lines: Array.from({ length: 600 }, (_, line) => (line < 8 ? 0 : line % 40 < 3 ? 3 : line % 17 < 6 ? 2 : 1)),
		truncated: false,
	};
}

/**
 * `?firstrun=1`: a computer with no credential, so the first-run provider step shows. The rows are stock's
 * sign-in providers (ids as `omp /login` lists them), all signed out.
 */
const FIRST_RUN = new URLSearchParams(location.search).get("firstrun") === "1";
/** `?accounts=1`: several subscriptions with several accounts each (./fixture-accounts.ts). */
const ACCOUNTS = new URLSearchParams(location.search).get("accounts") === "1";
/** `?jobs=tree`: Background tasks lists subagents' jobs nested under them (./fixture-jobs.ts). */
const JOBS_TREE = new URLSearchParams(location.search).get("jobs") === "tree";
/** Sample usage records, selected only by this harness page's query. */
const USAGE_FIXTURES: Record<string, () => UsageReport[]> = {
	blocked: blockedAccountUsage,
	credits: creditAccountUsage,
	similar: () => blockedAccountUsage(Date.now(), true),
	windows: manyWindowUsage,
	figures: usageFigureReports,
};
const usageFixture = USAGE_FIXTURES[new URLSearchParams(location.search).get("usage") ?? ""];
/** `?usageOverview=screenshot|empty`: the usage overview's own fixtures (./fixture-usage-overview.ts). */
const USAGE_OVERVIEW_VARIANT = new URLSearchParams(location.search).get("usageOverview");
/**
 * `?accounts=antigravity`: an Antigravity CLI account first, its catalog as Rust collapses agy's effort rows (one row
 * per model, its levels beside it), the default coordinator saved on an effort row from before the collapse
 * (`gemini-4-neon-high`), and every tab an agy lane on Gemini 4 Neon at `high`.
 */
const ANTIGRAVITY_ACCOUNTS = new URLSearchParams(location.search).get("accounts") === "antigravity";
const AGY_MODELS = [
	{
		id: "gemini-4-neon",
		name: "Gemini 4 Neon",
		provider: "google",
		reasoning: true,
		reasoningEfforts: ["low", "medium", "high", "xhigh"],
	},
	{
		id: "gemini-4-carbon",
		name: "Gemini 4 Carbon",
		provider: "google",
		reasoning: true,
		reasoningEfforts: ["low", "medium", "high"],
	},
	{
		id: "gemini-4-hydrogen",
		name: "Gemini 4 Hydrogen",
		provider: "google",
		reasoning: true,
		reasoningEfforts: ["low", "medium", "high", "xhigh"],
	},
	{ id: "gemini-pro-orchestrator-neon", name: "Orchestrator (Neon)", provider: "google", reasoning: false },
	{ id: "gemini-pro-orchestrator", name: "Orchestrator (Carbon)", provider: "google", reasoning: false },
	{
		id: "claude-opus-5-5",
		name: "Claude Opus 5.5",
		provider: "google",
		reasoning: true,
		reasoningEfforts: ["low", "medium", "high"],
	},
];
/**
 * `?accounts=claude`: every tab a Claude Code lane on Opus 5.5, its accounts' catalogs as the core stores Claude Code
 * 2.1.336's (each model once under its versioned name; `default` and `opus` answer to Opus 5.5; the older versions
 * after the newest). `?accounts=single`: that Claude Code account alone (one provider: the model picker shows no
 * provider tabs). `?accounts=host`: that account beside Antigravity, as a paired phone sees a computer with both.
 * `&claudeCatalog=v074`: the catalog Momo v0.7.4 stored when Claude Code answered from its built-in list (family
 * names alone, no older version), for before/after captures.
 */
const CLAUDE_ACCOUNTS_PARAM = new URLSearchParams(location.search).get("accounts");
const HOST_ACCOUNTS = CLAUDE_ACCOUNTS_PARAM === "host";
const HARNESS_VERSION = "0.0.0-harness";
const CLAUDE_ACCOUNTS = CLAUDE_ACCOUNTS_PARAM === "claude" || CLAUDE_ACCOUNTS_PARAM === "single" || HOST_ACCOUNTS;
const SINGLE_ACCOUNT = CLAUDE_ACCOUNTS_PARAM === "single";
const CLAUDE_V074 = new URLSearchParams(location.search).get("claudeCatalog") === "v074";
const CLAUDE_EFFORTS = ["low", "medium", "high", "xhigh", "max"];
const CLAUDE_CLI_MODELS = (
	(CLAUDE_V074
		? [
				["claude-opus-5-5", "Opus", true, ["opus", "default"]],
				["claude-fable-5-2", "Fable", true, ["claude-fable-5-2[1m]"]],
				["claude-sonnet-5-5", "Sonnet", false, ["sonnet"]],
				["claude-haiku-5-5", "Haiku", false, ["haiku"]],
			]
		: [
				["claude-opus-5-5", "Opus 5.5", true, ["opus", "default"]],
				["claude-fable-5-2", "Fable 5.2", true, ["fable"]],
				["claude-sonnet-5-5", "Sonnet 5.5", false, ["sonnet"]],
				["claude-haiku-5-5", "Haiku 5.5", false, ["haiku"]],
				["claude-fable-5-1", "Fable 5.1", false, []],
				["claude-haiku-4-5-20251001", "Haiku 4.5", false, []],
				["claude-sonnet-5", "Sonnet 5", false, []],
				["claude-opus-5", "Opus 5", true, []],
			]) as [string, string, boolean, string[]][]
).map(([id, name, fast, aliases]) => ({
	id,
	name,
	provider: "anthropic",
	reasoning: true,
	reasoningEfforts: CLAUDE_EFFORTS,
	...(aliases.length ? { aliases } : {}),
	...(fast ? { serviceTiers: ["fast"] } : {}),
}));
/** `?omp=multi`: the OMP account runs models on four sub-providers (the model picker gives each its own tab). */
const OMP_SUB_PROVIDERS = new URLSearchParams(location.search).get("omp") === "multi";
const OMP_SUB_PROVIDER_MODELS = (
	[
		["anthropic", "claude-opus-5-5", "Claude Opus 5.5"],
		["anthropic", "claude-sonnet-5-5", "Claude Sonnet 5.5"],
		["openai", "gpt-6.2", "GPT-6.2"],
		["openai", "gpt-6.2-mini", "GPT-6.2 mini"],
		["google", "gemini-4-neon", "Gemini 4 Neon"],
		["openrouter", "deepseek/deepseek-v4", "DeepSeek V4"],
	] as const
).map(([subProvider, id, name]) => ({ id, name, provider: "omp", subProvider, contextWindow: 200_000 }));
/**
 * `?omp=apple`: the OMP account is an isolated profile signed in to Anthropic and Google AI Ultra whose catalog, as a
 * core before #613 stored it, still lists the on-device Apple model stock offers with no sign-in: no Apple tab shows.
 */
const OMP_UNREGISTERED_APPLE = new URLSearchParams(location.search).get("omp") === "apple";
const FIRST_RUN_PROVIDERS = [
	["anthropic", "Anthropic (Claude Pro/Max)"],
	["cerebras", "Cerebras"],
	["deepseek", "DeepSeek"],
	["github-copilot", "GitHub Copilot"],
	["google", "Gemini API key"],
	["google-ai-ultra", "Sign in with Google (AI Ultra)"],
	["groq", "Groq"],
	["mistral", "Mistral"],
	["openai-codex", "ChatGPT Plus/Pro (Codex Subscription)"],
	["openrouter", "OpenRouter"],
	["xai", "xAI API"],
	["xai-oauth", "xAI Grok OAuth (SuperGrok or X Premium+)"],
].map(([id, name]) => ({ id, name, authenticated: false, loginAvailable: true, disabled: false, modelCount: 0 }));

export interface Harness {
	emit(channel: string, payload: unknown): void;
	/** Channels and commands the fixture has no answer for, in order of first call. */
	unhandled: string[];
	/** Every `invoke` and `send`, for tests that assert what the shell asked main to do. */
	calls: { channel: string; args: unknown[] }[];
	/** The streamed preview page: dialogs the page "opens" (queue one, the next poll carries it) and the answers it got. */
	stream: { dialogs: PreviewStreamDialog[]; answers: unknown[] };
	/** The terminal's PTY size lease as the host reports it: set `other` to show the lease banner. */
	terminal: { lease: TerminalLeaseState };
	/**
	 * Sessions listed before the fixture's, on this computer and every paired host alike: push one, then emit
	 * `sessions:changed` (with `device` for a host's section) and the list reads it as a session that just appeared.
	 */
	sessions: SessionInfo[];
	/** A test host shared by several harness pages, for item reads, changes and their pushes. */
	bots?: (request: BotsRequest) => Promise<BotsState>;
	/** The ended questions each computer answers with (`""` for this one), newest first; an absent one is too old to. */
	questionHistory?: Record<string, EndedQuestion[]>;
	/**
	 * This computer's session summaries, built by main's own builder over the fixture tabs (./summaries.ts): what a row
	 * shows of a session's run, ask and subagents. Set a tab's facts, write a stock subagent frame, restart its omp.
	 */
	summaries: HarnessSummaries;
	/** `?long`: messages written to the first session's journal after it opened, as the agent would add them. */
	longAppended: Record<string, unknown>[];
	/** `?home=connected`: another device saves a home repo document. */
	homeRepoEdit: (path: string, markdown: string) => void;
	/** Attachment cards by path (`fs:file-preview`): set one to show it; any other path answers as a missing file. */
	filePreviews: Record<string, IpcFsFilePreviewResult>;
}

declare global {
	interface Window {
		__harness?: Harness;
	}
}

interface RpcPayload {
	command: RpcCommand;
	tabId?: string;
}

interface TabPayload {
	tabId: string;
}

interface ViewPayload {
	focusedTabId: string;
}

/** Channels whose answer the renderer iterates: an empty list, not `undefined`. */
const EMPTY_LISTS = [
	IPC_COMMANDS.EXTENSION_UI_OPEN,
	IPC_COMMANDS.EXTENSION_UI_STATE,
	IPC_COMMANDS.REMOTE_OPENED_TABS,
	IPC_COMMANDS.SESSIONS_HELD,
	"worktree-lifecycle:prompts-get",
	"ssh-tools:prompts",
	// The Preview start page's recent sites and running devices: none on the harness.
	PREVIEW_HISTORY,
	PREVIEW_DEVICE,
	// No persistent Preview profiles on the harness.
	PREVIEW_PROFILES,
];

/** A stock-shaped settings list (`get_settings_schema`): a few rows so a settings page shows its real layout. */
const SETTINGS_SCHEMA: SettingsSchemaResult = {
	tabs: [
		{ id: "agent", label: "Agent", groups: ["Behavior"] },
		{ id: "tools", label: "Tools", groups: ["Approvals"] },
		{ id: "lsp", label: "Language servers", groups: ["Language servers"] },
		{ id: "edit", label: "Editing", groups: ["Editing"] },
		{ id: "read", label: "Reading", groups: ["Reading"] },
		{ id: "search", label: "Search", groups: ["Interception"] },
	],
	entries: [
		{
			path: "defaultThinkingLevel",
			type: "enum",
			value: "auto",
			default: "high",
			label: "Thinking level",
			description: "How hard the model thinks before it answers.",
			tab: "agent",
			group: "Behavior",
			options: [
				{ value: "auto", label: "Auto" },
				{ value: "high", label: "High" },
				{ value: "low", label: "Low" },
			],
		},
		{
			path: "compaction.enabled",
			type: "boolean",
			value: true,
			default: true,
			label: "Compact long sessions",
			description: "Summarise older turns when the context fills up.",
			tab: "agent",
			group: "Behavior",
		},
		{
			path: "tools.approvalMode",
			type: "enum",
			value: "ask",
			default: "ask",
			label: "Approval mode",
			description: "When the agent asks before it runs a tool.",
			tab: "tools",
			group: "Approvals",
			options: [
				{ value: "ask", label: "Ask" },
				{ value: "auto", label: "Auto" },
			],
		},
		// No curated row and no owner regex: stock's own tabs `lsp`, `edit`, `read` and `search` land in Other settings.
		{
			path: "lsp.enabled",
			type: "boolean",
			value: true,
			default: true,
			label: "Language servers",
			description: "Start language servers for the files the agent edits.",
			tab: "lsp",
			group: "Language servers",
		},
		{
			path: "lsp.formatOnWrite",
			type: "boolean",
			value: false,
			default: false,
			label: "Format on write",
			description: "Run the language server's formatter after each write.",
			tab: "lsp",
			group: "Language servers",
		},
		{
			path: "lsp.diagnosticsOnEdit",
			type: "boolean",
			value: true,
			default: true,
			label: "Diagnostics on edit",
			description: "Show the agent the diagnostics an edit introduced.",
			tab: "lsp",
			group: "Language servers",
		},
		{
			path: "edit.fuzzyMatch",
			type: "boolean",
			value: true,
			default: true,
			label: "Fuzzy matching",
			description: "Accept high-confidence fuzzy matches for whitespace differences.",
			tab: "edit",
			group: "Editing",
		},
		{
			path: "edit.fuzzyThreshold",
			type: "number",
			value: 0.95,
			default: 0.95,
			label: "Fuzzy threshold",
			description: "How close a fuzzy match must be, from 0 to 1.",
			tab: "edit",
			group: "Editing",
		},
		{
			path: "read.defaultLimit",
			type: "number",
			value: 300,
			default: 300,
			label: "Default read limit",
			description: "Lines a read returns when the agent gives no limit.",
			tab: "read",
			group: "Reading",
		},
		{
			path: "bashInterceptor.enabled",
			type: "boolean",
			value: false,
			default: false,
			label: "Bash interceptor",
			description: "Block shell commands that a dedicated tool already covers.",
			tab: "search",
			group: "Interception",
		},
	],
};

interface PrefsGetPayload {
	key?: string;
}

/** The open session's subagents the fixture's flags give it (`?board=busy`, `?jobs=tree`): what its omp's `get_subagents` answers. */
const openSessionSubagents = () => (BOARD_BUSY ? boardSubagents() : JOBS_TREE ? JOB_TREE_SUBAGENTS : []);

export function createHarnessTransport(prefs: Record<string, unknown>): { transport: OmpTransport; harness: Harness } {
	const listeners = new Map<string, Set<Listener>>();
	const unhandled: string[] = [];
	const calls: Harness["calls"] = [];
	const pickerFixture = new URLSearchParams(location.search).get("picker") === "providers";
	const keyIds = ["anthropic-api-key", "anthropic-api-key-2"];
	const failureMode = pickerFixture && new URLSearchParams(location.search).get("keyQueryFailed");
	const initialFailures = failureMode === "2" ? keyIds : failureMode === "1" ? keyIds.slice(1) : [];
	const failedKeys = new Set(initialFailures);
	const models = pickerFixture
		? [
				...MODELS.filter(m => m.provider === "anthropic"),
				...keyIds.map(provider => ({ ...MODELS[0], provider, pickerAvailability: "account-verified" as const })),
				{ ...MODELS[2], provider: "openai-codex" },
			]
		: MODELS;
	const providers = pickerFixture
		? [
				{ ...PROVIDERS[0], authKind: "oauth" },
				...keyIds.map((id, i) => ({ ...PROVIDERS[0], id, name: i === 0 ? "Studio" : id, modelCount: 1 })),
				{ ...PROVIDERS[1], id: "openai-codex", name: "Codex" },
			]
		: ACCOUNTS
			? ACCOUNT_PROVIDERS
			: usageFixture === creditAccountUsage
				? [...PROVIDERS, { ...PROVIDERS[0], id: "factory-droid", name: "Factory Droid" }]
				: PROVIDERS;
	const pickedModels = new Map<string, (typeof models)[number]>();
	let activeTabId = "tab-1";
	const stalePlan = new URLSearchParams(location.search).get("todos") === "drift";
	const phases = stalePlan
		? [
				{
					name: "검증",
					tasks: Array.from({ length: 42 }, (_, i) => ({
						content: i === 36 ? "변경 사항 확인" : `작업 ${i + 1}`,
						status: i < 36 ? "completed" : i === 36 ? "in_progress" : "pending",
					})),
				},
			]
		: [];
	const changedAt = Date.now() - 2 * 3_600_000;
	const todoEvents: TodoDriftEvent[] = stalePlan
		? [
				{ kind: "list", at: changedAt, phases },
				...Array.from({ length: DRIFT_CALLS }, (_, i) => ({ kind: "call" as const, at: changedAt + i + 1 })),
			]
		: [];
	const launchProfiles = new Map<string, LaunchProfile>();
	const note = (key: string) => {
		if (!unhandled.includes(key)) unhandled.push(key);
	};
	let itemVersion = 0;
	const emit = (channel: string, data: unknown) => {
		if (channel === ITEMS_V2_CHANGED) itemVersion++;
		for (const listener of listeners.get(channel) ?? []) listener(data);
	};
	const cliTools = createCliToolsFixture(emit);
	const summaries = createHarnessSummaries({
		subagentsOf: tabId => (tabId === "tab-1" ? openSessionSubagents() : []),
		onChange: change => emit(IPC_EVENTS.SESSION_SUMMARIES_CHANGED, change),
	});
	// This computer's project list, edited in place: a project's Delete takes it out.
	let projects = projectsFixture();
	const harnessProjects = (request: SidebarProjectsRequest) => {
		if (request.action === "remove")
			projects = {
				...projects,
				projects: projects.projects.filter(entry => entry.path !== request.path),
				removed: [...projects.removed, request.path],
			};
		if (request.action === "add" && !projects.projects.some(entry => entry.path === request.path))
			projects = {
				...projects,
				projects: [...projects.projects, { path: request.path, addedAt: Date.now() }],
				removed: projects.removed.filter(entry => entry !== request.path),
			};
		return projects;
	};

	const respond = (command: RpcCommand, data: unknown = {}) => ({
		type: "response" as const,
		command: command.type,
		success: true as const,
		data,
	});

	const longAppended: Record<string, unknown>[] = [];
	let agyEffort = "high";
	const rpc = ({ command, tabId = activeTabId }: RpcPayload) => {
		if (stalePlan && tabId === "tab-1") {
			if (command.type === "get_state")
				return respond(command, {
					...stateFixture(tabId),
					todoPhases: phases,
					todoDrift: todoDriftState(todoDrift(todoEvents)),
				});
			if (command.type === "prompt" || command.type === "steer" || command.type === "follow_up") {
				todoEvents.push({ kind: "instruction", at: Date.now(), text: command.message });
				emit(IPC_EVENTS.EVENTS_BATCH, {
					tabId,
					payload: [{ type: "todo_drift", state: todoDriftState(todoDrift(todoEvents)) }],
				});
				return respond(command);
			}
		}
		if (USAGE_OVERVIEW_VARIANT === "gemini" && command.type === "get_state")
			return respond(command, {
				...stateFixture(tabId),
				backend: { kind: "omp" },
				accountId: "acct_omp_host",
				model: { id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google-ai-ultra" },
			});
		if (ANTIGRAVITY_ACCOUNTS && command.type === "get_state")
			return respond(command, {
				...stateFixture(tabId),
				backend: { kind: "provider_cli", provider: "antigravity" },
				accountId: "acct_agy",
				model: { id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google" },
				availableThinkingLevels: AGY_MODELS[0].reasoningEfforts,
				thinkingLevel: agyEffort,
				thinkingConfigured: agyEffort,
			});
		if (CLAUDE_ACCOUNTS && command.type === "get_state")
			return respond(command, {
				...stateFixture(tabId),
				backend: { kind: "provider_cli", provider: "claude_code" },
				accountId: "acct_claude_personal",
				model: { id: "claude-opus-5-5", name: "Opus 5.5", provider: "anthropic" },
				availableThinkingLevels: CLAUDE_EFFORTS,
				thinkingLevel: agyEffort,
				thinkingConfigured: agyEffort,
				fastModeSupported: true,
				fastModeEnabled: false,
				fastModeActive: false,
			});
		if ((ANTIGRAVITY_ACCOUNTS || CLAUDE_ACCOUNTS) && command.type === "set_thinking_level") {
			agyEffort = command.level;
			return respond(command, { thinkingLevel: agyEffort, thinkingConfigured: agyEffort });
		}
		switch (command.type) {
			case "get_omp_update":
				return respond(command, cliTools.ompCheck(tabsFixture().find(tab => tab.tabId === tabId)?.device));
			case "get_state":
				return respond(command, {
					...stateFixture(tabId),
					...(initialFailures.length > 0 && { model: models.find(model => model.provider === keyIds[0]) }),
					...(pickedModels.has(tabId) && { model: pickedModels.get(tabId) }),
				});
			case "set_model": {
				const model = models.find(row => row.provider === command.provider && row.id === command.modelId);
				if (!model) return { ...respond(command), success: false, error: "Unknown fixture model" };
				pickedModels.set(tabId, model);
				return respond(command, model);
			}
			case "get_transcript_page": {
				const messages = FIRST_RUN
					? []
					: [...transcriptFor(tabId), ...(LONG_TRANSCRIPT > 0 && tabId === "tab-1" ? longAppended : [])];
				// `?long`: pages of `limit` from the end, each with the cursor of the one before it.
				if (LONG_TRANSCRIPT > 0 && tabId === "tab-1") {
					const limit = typeof command.limit === "number" ? command.limit : 200;
					const end =
						typeof command.cursor === "string" ? Number(command.cursor.replace("long:", "")) : messages.length;
					const start = Math.max(0, end - limit);
					return respond(command, {
						messages: messages
							.slice(start, end)
							.map((message, i) => ({ ...message, entryId: `long-${start + i + 1}` })),
						totalMessages: messages.length,
						startIndex: start,
						...(start > 0 ? { prevCursor: `long:${start}` } : {}),
					});
				}
				return respond(command, { messages, totalMessages: messages.length });
			}
			case "get_transcript":
				return respond(command, { messages: FIRST_RUN ? [] : transcriptFor(tabId) });
			case "get_delegation":
			case "set_delegation":
				return respond(command, { mode: "assisted" });
			case "get_provider_accounts":
				return respond(command, {
					providerId: command.providerId,
					accounts: ACCOUNTS ? accountsFor(command.providerId) : [],
				});
			case "get_available_models":
			case "get_login_providers":
				return respond(command, {
					providers: FIRST_RUN_PROVIDERS.map(({ id, name }) => ({ id, name, available: true })),
				});
			case "get_providers":
				if (command.type === "get_providers" && command.retryKey) failedKeys.delete(command.retryKey);
				else if (command.forceRefresh) failedKeys.clear();
				return respond(command, {
					models: FIRST_RUN ? [] : models.filter(model => !failedKeys.has(model.provider)),
					providers: FIRST_RUN
						? FIRST_RUN_PROVIDERS
						: providers.map(p => (failedKeys.has(p.id) ? { ...p, modelCount: 0 } : p)),
					discoveryStates: initialFailures.map(provider => ({
						provider,
						status: failedKeys.has(provider) ? "unavailable" : "ok",
						optional: false,
						stale: false,
						models: failedKeys.has(provider) ? [] : [MODELS[0].id],
						fetchedAt: Date.UTC(2026, 10, 28, 9, failedKeys.has(provider) ? 42 : 43),
					})),
					refreshPending: false,
					generation: 1 + initialFailures.length - failedKeys.size,
				});
			case "history_recent":
				return respond(command, []);
			case "preview_share_session":
				return respond(command, {
					snapshotId: "harness",
					preview: JSON.stringify({ entries: [] }),
					serverUrl: "http://127.0.0.1/local-share",
					store: "blob",
					redactionEnabled: true,
				});
			case "get_settings_schema":
				return respond(command, SETTINGS_SCHEMA);
			case "get_settings":
				return respond(command, {
					values: {
						...Object.fromEntries(SETTINGS_SCHEMA.entries.map(entry => [entry.path, entry.value])),
						// A global preference alone does not give this model another context window.
						extendedContext: false,
						"compaction.modelThresholds": {},
					},
				});
			case "get_model_roles":
				return respond(command, MODEL_ROLES);
			case "get_model_setup_facts":
				return respond(command, MODEL_SETUP_FACTS);
			case "get_session_spend":
				return respond(command, SESSION_SPEND);
			case "get_skills":
				return respond(command, { skills: [] });
			case "get_hooks":
				return respond(command, { hooks: [] });
			case "get_context_files":
				return respond(command, { files: [] });
			case "get_mcp_servers":
				return respond(command, MCP_SERVERS);
			case "get_plugins":
				return respond(command, PLUGINS);
			case "get_marketplaces":
				return respond(command, MARKETPLACES);
			case "get_prompt_templates":
				return respond(command, PROMPT_TEMPLATES);
			case "get_active_tools":
				return respond(command, ACTIVE_TOOLS);
			case "get_security_dashboard":
				return respond(command, SECURITY_DASHBOARD);
			case "get_directories":
				return respond(command, DIRECTORIES);
			case "get_ssh_hosts":
				return respond(command, { openSshAvailable: true, hosts: [], warnings: [] });
			case "get_available_commands":
				return respond(command, { commands: [] });
			case "get_subagents":
				return respond(command, { subagents: openSessionSubagents() });
			case "get_jobs":
				return respond(command, { rows: BOARD_BUSY ? boardJobs() : JOBS_TREE ? jobTreeRows() : [] });
			case "get_queue":
				return respond(command, { steering: [], followUp: [] });
			case "agent_control_review":
				return respond(command, BOARD_BUSY ? boardReview() : quietReview());
			case "get_session_tree":
				return respond(command, SESSION_TREE);
			// `get_usage` also feeds the sidebar usage meter, the composer's account limit and the turn-error notice,
			// so its reports stay behind `?board=busy`.
			case "get_usage":
				return respond(
					command,
					usageFixture ? { reports: usageFixture() } : BOARD_BUSY ? boardUsage() : { reports: [] },
				);
			case "get_orphan_worktrees":
				return respond(command, orphanWorktrees());
			case "remove_orphan_worktree":
				return respond(command, { removal: "removed" });
			case "get_saved_worktrees":
				return respond(command, savedWorktrees());
			case "restore_saved_worktree":
				return respond(command, savedWorktreeRestore());
			case "get_git_fingerprint":
				return respond(command, { fingerprint: "harness" });
			case "get_git_changes":
				return respond(command, GIT_CHANGES);
			case "get_git_unlanded":
				// The harness session works on its own branch: "Not in main yet" lists the changed files.
				return respond(command, {
					branch: "omp/agent/sidebar-flake",
					target: "main",
					files: GIT_CHANGES.files,
					truncated: false,
				});
			case "get_git_compare":
				// The harness branch against `origin/main`: its changed files, two commits ahead, one behind, no conflict.
				return respond(command, {
					...GIT_CHANGES,
					base: "0000000000000000000000000000000000000001",
					baseRef: "origin/main",
					source: "default",
					headOid: "0000000000000000000000000000000000000002",
					ahead: 2,
					behind: 1,
					conflicts: [],
				});
			case "get_git_image":
				return respond(command, { before: null });
			case "get_nested_repos":
				return respond(command, { repos: [], truncated: false });
			case "agent_control_family_edits":
				return respond(command, familyEdits());
			case "get_checkout_peers":
				return respond(command, BOARD_BUSY ? boardPeers() : { peers: null });
			case "get_git_diff": {
				const { path } = command;
				return respond(command, { path, diff: GIT_DIFFS[path] ?? "", kind: "text", truncated: false });
			}
			case "git_log":
				return respond(command, harnessLog());
			case "git_branches":
				return respond(command, HARNESS_BRANCHES);
			case "get_git_blame":
				return respond(command, harnessBlame());
			case "get_session_stats":
				return respond(command, SESSION_STATS);
			case "get_advisor_stats":
				return respond(command, ADVISOR_USAGE);
			case "get_context_inspect":
				return respond(command, CONTEXT_INSPECT);
			case "get_context_report":
				// The composer's context ring breakdown: the 38.4k the harness session reports, split as stock splits it.
				return respond(command, {
					contextWindow: 1_000_000,
					model: "claude-sonnet-5-5",
					breakdown: {
						contextWindow: 1_000_000,
						anchored: true,
						usedTokens: 38_400,
						systemPromptTokens: 6_200,
						systemToolsTokens: 14_800,
						systemContextTokens: 1_300,
						instructionFilesTokens: 800,
						skillsTokens: 900,
						messagesTokens: 14_400,
					},
				} satisfies RpcContextReportResult);
			case "get_desktop_slot":
				return respond(command, { holder: null, queue: [] });
			case "pr_comments":
				return respond(command, { entries: [] });
			case "github":
				return respond(
					command,
					githubFixture(command.request.op, command.request as unknown as Record<string, unknown>),
				);
			case "web_peek": {
				const url = typeof command.url === "string" ? command.url.split("#")[0] : "";
				return respond(command, (url && WAVE_C_WEB_PEEKS[url]) || null);
			}
			// glab is installed and signed out: the GitLab source shows its sign-in.
			case "gitlab":
				return respond(
					command,
					command.request.op === "status" ? { hosts: [], signedIn: false, project: null, envToken: null } : {},
				);
			case "pr_repo":
				return respond(command, PR_REPO);
			case "pr_list":
				return respond(command, PR_LIST);
			case "pr_get":
				return respond(command, PR_DETAIL);
			// Dictation: a live take the harness hears and answers with fixed words (e2e/dictation-live.e2e.ts counts
			// the audio it was fed in `calls`).
			case "stt_warm":
				return respond(command, { warmed: false });
			case "stt_stream_start":
				return respond(command, { streamId: "harness-take" });
			case "stt_stream_audio":
				return respond(command, { text: "Dictated", partial: "in the harness", quietMs: 0 });
			case "stt_stream_stop":
				return respond(command, { text: "Dictated in the harness." });
			case "stt_stream_cancel":
				return respond(command, {});
			case "transcribe_cancel":
				return respond(command, { cancelled: false });
			default:
				note(`rpc:${command.type}`);
				return respond(command);
		}
	};

	/** The machine's research pick (`MODEL_SETUP_PICK_*`), as the host's pref would hold it. */
	let researchPick: string | null = null;
	let creditSpend = false;
	let remoteState = REMOTE_STATE;

	const emptyAccountsParam =
		typeof window !== "undefined" && new URLSearchParams(window.location.search).get("accounts") === "empty";
	const nowMs = Date.now();
	let accountsRevision = 1;
	/** `usage:overview` as the core would answer it for this page's fixture (./fixture-usage-overview.ts). */
	const harnessUsageOverview = (sort?: UsageSort) =>
		fixtureUsageOverview({
			variant: USAGE_OVERVIEW_VARIANT ?? (emptyAccountsParam ? "empty" : null),
			reports: usageFixture ? usageFixture() : BOARD_BUSY ? boardUsage().reports : null,
			accounts: fixtureAccounts,
			...(sort ? { sort } : {}),
		});
	const fixtureAccounts: RegisteredAccount[] = emptyAccountsParam
		? []
		: [
				...(ANTIGRAVITY_ACCOUNTS || HOST_ACCOUNTS || USAGE_OVERVIEW_VARIANT === "gemini"
					? [
							{
								id: "acct_agy",
								kind: "provider_cli",
								backend: { kind: "provider_cli", provider: "antigravity" },
								label: "Antigravity CLI",
								enabled: true,
								identity: { email: "agy@example.com" },
								storage: { kind: "managed_cli_home", isolated: true },
								customBaseUrl: null,
								modelsSource: "live",
								cachedModels: AGY_MODELS,
								status: { state: "ready" },
								createdAtMs: nowMs - 7_200_000,
								updatedAtMs: nowMs - 600_000,
								lastVerifiedAtMs: nowMs - 600_000,
							} as RegisteredAccount,
						]
					: []),
				{
					id: "acct_claude_personal",
					kind: "provider_cli",
					backend: { kind: "provider_cli", provider: "claude_code" },
					label: "Claude Code (개인)",
					enabled: true,
					identity: { email: "personal@example.com", planTier: "Max" },
					storage: { kind: "managed_cli_home", isolated: true },
					customBaseUrl: null,
					cachedModels: CLAUDE_ACCOUNTS
						? CLAUDE_CLI_MODELS
						: [
								{
									id: "claude-sonnet-4-6",
									name: "Claude Sonnet 4.6",
									provider: "anthropic",
									reasoning: true,
									contextWindow: 200_000,
								},
								{
									id: "claude-opus-4-6",
									name: "Claude Opus 4.6",
									provider: "anthropic",
									reasoning: true,
									contextWindow: 200_000,
								},
							],
					status: { state: "ready" },
					createdAtMs: nowMs - 86_400_000,
					updatedAtMs: nowMs - 3_600_000,
					lastVerifiedAtMs: nowMs - 3_600_000,
				},
				{
					id: "acct_claude_work",
					kind: "provider_cli",
					backend: { kind: "provider_cli", provider: "claude_code" },
					label: "Claude Code (회사)",
					enabled: true,
					identity: { email: "work@example.com", orgName: "Acme Corp", planTier: "Team" },
					storage: { kind: "managed_cli_home", isolated: true },
					customBaseUrl: null,
					cachedModels: CLAUDE_ACCOUNTS
						? CLAUDE_CLI_MODELS
						: [
								{
									id: "claude-opus-4-6",
									name: "Claude Opus 4.6",
									provider: "anthropic",
									reasoning: true,
									contextWindow: 200_000,
								},
								{
									id: "claude-sonnet-4-6",
									name: "Claude Sonnet 4.6",
									provider: "anthropic",
									reasoning: true,
									contextWindow: 200_000,
								},
							],
					status: { state: "ready" },
					createdAtMs: nowMs - 43_200_000,
					updatedAtMs: nowMs - 1_800_000,
					lastVerifiedAtMs: nowMs - 1_800_000,
				},
				{
					id: "acct_codex_main",
					kind: "provider_cli",
					backend: { kind: "provider_cli", provider: "codex" },
					label: "Codex CLI",
					enabled: true,
					identity: { email: "dev@example.com" },
					storage: { kind: "managed_cli_home", isolated: true },
					customBaseUrl: null,
					cachedModels: [
						{ id: "gpt-5.4", name: "GPT-5.4", provider: "openai", reasoning: true, contextWindow: 200_000 },
						{
							id: "gpt-5.4-mini",
							name: "GPT-5.4 Mini",
							provider: "openai",
							reasoning: true,
							contextWindow: 200_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: nowMs - 21_600_000,
					updatedAtMs: nowMs - 1_200_000,
					lastVerifiedAtMs: nowMs - 1_200_000,
				},
				{
					id: "acct_gemini_api",
					kind: "direct_api",
					backend: { kind: "direct_api", provider: "google" },
					label: "Google Gemini API",
					enabled: true,
					identity: null,
					storage: { kind: "encrypted_secret" },
					customBaseUrl: null,
					cachedModels: [
						{
							id: "gemini-2.5-pro",
							name: "Gemini 2.5 Pro",
							provider: "google",
							reasoning: true,
							contextWindow: 1_000_000,
						},
						{
							id: "gemini-2.5-flash",
							name: "Gemini 2.5 Flash",
							provider: "google",
							reasoning: true,
							contextWindow: 1_000_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: nowMs - 7_200_000,
					updatedAtMs: nowMs - 600_000,
					lastVerifiedAtMs: nowMs - 600_000,
				},
				// The host's own omp (Settings › Accounts' "existing host"), which every harness tab runs on: its
				// providers, custom endpoints, model setup and the first run's provider step show for it.
				{
					id: "acct_omp_host",
					kind: "omp",
					backend: { kind: "omp" },
					label: "OMP",
					enabled: true,
					identity: {},
					storage: { kind: "omp_profile", isolated: false },
					customBaseUrl: null,
					cachedModels: [],
					status: { state: "ready" },
					createdAtMs: nowMs - 172_800_000,
					updatedAtMs: nowMs - 600_000,
					lastVerifiedAtMs: nowMs - 600_000,
				},
			];
	if (USAGE_OVERVIEW_VARIANT === "gemini") {
		const ids = ["acct_agy", "acct_claude_personal", "acct_codex_main", "acct_omp_host"];
		fixtureAccounts.splice(0, Infinity, ...fixtureAccounts.filter(account => ids.includes(account.id)));
		for (const account of fixtureAccounts) {
			account.identity = {};
			if (account.kind !== "omp") continue;
			account.storage = { kind: "omp_profile", isolated: true };
			account.modelsSource = "live";
			account.ompProviders = ["google-ai-ultra"];
			account.cachedModels = ["hydrogen", "neon", "carbon", "flash"].map(name => ({
				id: `gemini-${name}`,
				name,
				provider: "google-ai-ultra",
			}));
		}
	}
	if (SINGLE_ACCOUNT || HOST_ACCOUNTS)
		fixtureAccounts.splice(
			0,
			Infinity,
			...["acct_claude_personal", "acct_agy"].flatMap(id => fixtureAccounts.filter(a => a.id === id)),
		);
	if (OMP_SUB_PROVIDERS) {
		const omp = fixtureAccounts.find(item => item.id === "acct_omp_host");
		if (omp) omp.cachedModels = OMP_SUB_PROVIDER_MODELS;
	}
	if (OMP_UNREGISTERED_APPLE) {
		const omp = fixtureAccounts.find(item => item.id === "acct_omp_host");
		if (omp) {
			omp.storage = { kind: "omp_profile", isolated: true };
			omp.modelsSource = "live";
			omp.ompProviders = ["anthropic", "google-ai-ultra"];
			omp.cachedModels = (
				[
					["anthropic", "claude-opus-5-5", "Claude Opus 5.5", 200_000],
					["google-ai-ultra", "gemini-4-hydrogen", "Gemini 4 Hydrogen", 1_000_000],
					["apple", "on-device", "Apple AFM 3 Core Advanced", 8_192],
				] as const
			).map(([provider, id, name, contextWindow]) => ({ id, name, provider, subProvider: provider, contextWindow }));
		}
	}
	const single = (modelId: string) => ({ accountId: "acct_claude_personal", modelId, subProvider: null });
	let orchestrationRevision = 1;
	let fixtureOrchestration: OrchestrationConfig = emptyAccountsParam
		? emptyOrchestrationConfig()
		: SINGLE_ACCOUNT
			? {
					// The one account left runs every role and the only fallback step.
					defaultCoordinator: single("claude-opus-5-5"),
					worker: single("claude-sonnet-5-5"),
					review: single("claude-opus-5-5"),
					fastHelper: single("claude-haiku-5-5"),
					fallback: {
						enabled: true,
						triggers: ["rate_limit", "quota_exhausted", "overloaded"],
						defaultChain: [single("claude-sonnet-5-5")],
						roleChains: {},
					},
				}
			: {
					defaultCoordinator: ANTIGRAVITY_ACCOUNTS
						? { accountId: "acct_agy", modelId: "gemini-4-neon-high", subProvider: null }
						: {
								accountId: "acct_claude_personal",
								modelId: CLAUDE_ACCOUNTS ? "claude-opus-5-5" : "claude-sonnet-4-6",
								subProvider: null,
							},
					worker: { accountId: "acct_codex_main", modelId: "gpt-5.4", subProvider: null },
					review: { accountId: "acct_claude_work", modelId: "claude-opus-4-6", subProvider: null },
					fastHelper: { accountId: "acct_gemini_api", modelId: "gemini-2.5-flash", subProvider: null },
					fallback: {
						enabled: true,
						triggers: ["rate_limit", "quota_exhausted", "overloaded"],
						defaultChain: [
							{ accountId: "acct_claude_work", modelId: "claude-sonnet-4-6", subProvider: null },
							{ accountId: "acct_codex_main", modelId: "gpt-5.4", subProvider: null },
							{ accountId: "acct_gemini_api", modelId: "gemini-2.5-pro", subProvider: null },
						],
						roleChains: {},
					},
				};
	const homeRepo = createHomeRepoFixture(emit, () => {
		// This fixture has no usage limits. Pick the first available model in the curator's own pool.
		const accounts = enabledAccounts(fixtureAccounts);
		for (const ref of roleModels(fixtureOrchestration, "curator")) {
			const { model } = roleModelEffort(accounts, ref);
			if (model) return { mode: "ai", model: model.name || model.id };
		}
		return { mode: "rules" };
	});
	const invoke = async (channel: string, ...args: unknown[]): Promise<unknown> => {
		calls.push({ channel, args: channel === IPC_COMMANDS.MODELS_PROVIDER_UPSERT ? [] : args });
		// Each case reads the one payload shape its channel carries.
		const payload: unknown = args[0];
		const memory = memoryAnswer(channel, args);
		if (memory) return memory.value;
		const cli = cliTools.answer(channel, args);
		if (cli) return cli.value;
		const home = homeRepo.answer(channel, args);
		if (home) return home.value;
		const path = typeof payload === "object" && payload !== null && "path" in payload ? String(payload.path) : "";
		if (channel === IPC_COMMANDS.FS_FILE_PREVIEW && harness.filePreviews[path]) return harness.filePreviews[path];
		const { modelRange } = (payload ?? {}) as { modelRange?: { offset: number; length: number } };
		const attached = await readHarnessFile(channel, path, modelRange);
		if (attached) return attached;
		switch (channel) {
			case IPC_COMMANDS.GET_TABS:
				return tabsFixture();
			case IPC_COMMANDS.SET_ACTIVE_TAB:
				activeTabId = (payload as TabPayload).tabId;
				return true;
			case TABS_SET_SELECTION: {
				const req = payload as AccountsTabSelectionRequest;
				const account = fixtureAccounts.find(item => item.id === req?.accountId);
				if (!account?.enabled) return { ok: false, error: "Account unavailable" };
				return { ok: true, error: null };
			}
			case ACCOUNTS_LIST:
				return { accounts: fixtureAccounts.map(item => ({ ...item })), revision: accountsRevision };
			case USAGE_OVERVIEW:
			case USAGE_REFRESH:
				return harnessUsageOverview((payload as { sort?: UsageSort } | undefined)?.sort);
			case USAGE_HISTORY: {
				const req = (payload ?? {}) as { key?: string; sinceMs?: number };
				return fixtureUsageHistory(harnessUsageOverview(), req.key, req.sinceMs ?? Date.now() - 7 * 86_400_000);
			}
			case ACCOUNTS_PROBE_HOST:
				return {
					clis: [
						{
							backend: { kind: "provider_cli", provider: "claude_code" },
							installed: true,
							version: "1.0.50",
							hasExistingHostLogin: true,
						},
						{
							backend: { kind: "provider_cli", provider: "codex" },
							installed: true,
							version: "0.24.0",
							hasExistingHostLogin: true,
						},
						{
							backend: { kind: "provider_cli", provider: "antigravity" },
							installed: false,
							version: null,
							hasExistingHostLogin: false,
						},
					],
					ompInstalled: true,
					ompVersion: "19.2.0",
				};
			case ACCOUNTS_ADD_CLI_START: {
				const req = payload as AccountsAddCliStartRequest;
				if (req.mode === "submit_code") return { loginId: req.loginId, status: "pending" };
				if (req.mode === "reauthenticate") {
					const account = fixtureAccounts.find(row => row.id === req.id);
					return { account, status: account ? "completed" : "error" };
				}
				const ts = Date.now();
				const account: RegisteredAccount = {
					id: `acct_cli_${ts}`,
					kind: "provider_cli",
					backend: req.backend,
					label: req.label || ipcBackendDisplayName(req.backend),
					enabled: true,
					identity: null,
					storage: { kind: "managed_cli_home", isolated: req.mode === "fresh_login" },
					customBaseUrl: null,
					cachedModels: [
						{
							id: "claude-sonnet-4-6",
							name: "Claude Sonnet 4.6",
							provider: "anthropic",
							reasoning: true,
							contextWindow: 200_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: ts,
					updatedAtMs: ts,
					lastVerifiedAtMs: ts,
				};
				fixtureAccounts.push(account);
				accountsRevision += 1;
				return { loginId: `login_${ts}`, account, authUrl: null, status: "completed", error: null };
			}
			case ACCOUNTS_ADD_CLI_CANCEL:
				return { ok: true };
			case ACCOUNTS_ADD_API: {
				const req = payload as AccountsAddApiRequest;
				const ts = Date.now();
				const account: RegisteredAccount = {
					id: `acct_api_${ts}`,
					kind: "direct_api",
					backend: req.backend,
					label: req.label || ipcBackendDisplayName(req.backend),
					enabled: true,
					identity: null,
					storage: { kind: "encrypted_secret" },
					customBaseUrl: req.customBaseUrl ?? null,
					cachedModels: [
						{
							id: "gemini-2.5-pro",
							name: "Gemini 2.5 Pro",
							provider: "google",
							reasoning: true,
							contextWindow: 1_000_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: ts,
					updatedAtMs: ts,
					lastVerifiedAtMs: ts,
				};
				fixtureAccounts.push(account);
				accountsRevision += 1;
				return { ok: true, account, error: null };
			}
			case ACCOUNTS_ADD_OMP: {
				const req = payload as AccountsAddOmpRequest;
				const ts = Date.now();
				const account: RegisteredAccount = {
					id: `acct_omp_${ts}`,
					kind: "omp",
					backend: { kind: "omp" },
					label: req.label || "OMP",
					enabled: true,
					identity: null,
					storage: { kind: "omp_profile", isolated: req.mode === "isolated" },
					customBaseUrl: null,
					cachedModels: [
						{
							id: "claude-sonnet-4-6",
							name: "Claude Sonnet 4.6",
							provider: "omp",
							subProvider: "anthropic",
							reasoning: true,
							contextWindow: 200_000,
						},
					],
					status: { state: "ready" },
					createdAtMs: ts,
					updatedAtMs: ts,
					lastVerifiedAtMs: ts,
				};
				fixtureAccounts.push(account);
				accountsRevision += 1;
				return { ok: true, account, error: null };
			}
			case ACCOUNTS_UPDATE: {
				const req = payload as AccountsUpdateRequest;
				const idx = fixtureAccounts.findIndex(item => item.id === req.id);
				if (idx < 0) return { ok: false, error: "Not found" };
				const next: RegisteredAccount = {
					...fixtureAccounts[idx],
					label: req.label ?? fixtureAccounts[idx].label,
					enabled: req.enabled ?? fixtureAccounts[idx].enabled,
					customBaseUrl: req.customBaseUrl !== undefined ? req.customBaseUrl : fixtureAccounts[idx].customBaseUrl,
					updatedAtMs: Date.now(),
				};
				fixtureAccounts[idx] = next;
				accountsRevision += 1;
				return { ok: true, account: next, error: null };
			}
			case ACCOUNTS_VERIFY: {
				const req = payload as AccountsVerifyRequest;
				const idx = fixtureAccounts.findIndex(item => item.id === req.id);
				if (idx < 0) return { ok: false, error: "Not found" };
				const ts = Date.now();
				const next: RegisteredAccount = {
					...fixtureAccounts[idx],
					status: { state: "ready" },
					updatedAtMs: ts,
					lastVerifiedAtMs: ts,
				};
				fixtureAccounts[idx] = next;
				accountsRevision += 1;
				return { ok: true, account: next, error: null };
			}
			case ACCOUNTS_REMOVE: {
				const req = payload as AccountsRemoveRequest;
				const idx = fixtureAccounts.findIndex(item => item.id === req.id);
				if (idx < 0) return { ok: false, error: "Not found" };
				fixtureAccounts.splice(idx, 1);
				accountsRevision += 1;
				const pruned = pruneAccountFromOrchestration(fixtureOrchestration, req.id);
				fixtureOrchestration = pruned.config;
				orchestrationRevision += 1;
				return { ok: true, clearedRoles: pruned.clearedRoles, error: null };
			}
			case ORCHESTRATION_GET:
				return { config: structuredClone(fixtureOrchestration), revision: orchestrationRevision };
			case ORCHESTRATION_UPDATE: {
				const req = payload as OrchestrationUpdateRequest;
				fixtureOrchestration = structuredClone(req.config);
				orchestrationRevision += 1;
				const current = { config: structuredClone(fixtureOrchestration), revision: orchestrationRevision };
				emit(ORCHESTRATION_CHANGED, current);
				return { ...current, ok: true, error: null };
			}
			case IPC_COMMANDS.SET_TAB_VIEW:
				activeTabId = (payload as ViewPayload).focusedTabId;
				return true;
			// A Files panel move (F02) lands as main answers a clean one; the fixture's tree itself stays as it is.
			case IPC_COMMANDS.FS_MUTATE: {
				const { mutation } = payload as { mutation: IpcFsMutation };
				if (mutation.op !== "move") return { ok: false, error: "The layout harness keeps its files as they are" };
				return {
					ok: true,
					moves: mutation.items.map(({ path, parent }) => ({
						path,
						to: `${parent ? `${parent}/` : ""}${path.slice(path.lastIndexOf("/") + 1)}`,
					})),
				};
			}
			case IPC_COMMANDS.FS_UPLOAD_TO_HOST:
				return harnessUpload(payload as { name: string; data: Uint8Array });
			// The harness has no files but the attached ones: a reply's picture reads as main answers a missing one, so it settles on its chip.
			case IPC_COMMANDS.FS_READ_IMAGE:
				return { ok: false, dataUrl: null, mime: null, size: 0, error: "ENOENT" } satisfies IpcFsReadImageResult;
			case IPC_COMMANDS.FS_FILE_PREVIEW:
				return {
					ok: false,
					size: 0,
					mtimeMs: 0,
					error: "ENOENT",
					code: "file_not_found",
				} satisfies IpcFsFilePreviewResult;
			case IPC_COMMANDS.RPC_COMMAND:
				return rpc({ command: (payload as RpcPayload).command });
			case IPC_COMMANDS.RPC_COMMAND_FOR_TAB:
				return rpc(payload as RpcPayload);
			// A paired host's summaries are what its main built: whatever `harness.summaries.host` set, else none known.
			case IPC_COMMANDS.SESSION_SUMMARIES:
				return payload === undefined ? summaries.current() : summaries.hostCurrent(payload as string);
			case IPC_COMMANDS.SESSIONS_LIST: {
				// The feed's read (`listShared`) takes the list with its version (`epoch.n`, n only grows): it moves only with
				// `harness.sessions`, whose newest `modified` grows with every push and touch.
				const sessions = [...harness.sessions, ...sessionsFixture()];
				const revision = Math.max(1, ...harness.sessions.map(row => Date.parse(row.modified)));
				return (payload as IpcSessionsListPayload | undefined)?.versioned
					? { version: `harness.${revision}`, sessions }
					: sessions;
			}
			case IPC_COMMANDS.SESSIONS_TARGETS:
				return targetsFixture((payload as IpcSessionsTargetsPayload).sessions);
			case IPC_COMMANDS.SESSIONS_ARTWORK:
				return artworkFixture((payload as IpcSessionsArtworkPayload).roots);
			case IPC_COMMANDS.PREFS_GET: {
				const request = payload as PrefsGetPayload | undefined;
				return request?.key === undefined ? prefs : prefs[request.key];
			}
			case IPC_COMMANDS.PREFS_SET: {
				const request = payload as IpcPrefsSetPayload;
				if (request.key === TOOLS_AUTO_UPDATE_PREF && typeof request.value === "boolean")
					cliTools.setAutoUpdate(request.value, request.device);
				if (!request.device) prefs[request.key] = request.value;
				return undefined;
			}
			case IPC_COMMANDS.PREFS_UPDATE_SIDEBAR: {
				const current = readSidebarPrefs(prefs[SIDEBAR_PREFS_KEY]);
				prefs[SIDEBAR_PREFS_KEY] = { ...current, ...sidebarPatch(current, payload as SidebarChange) };
				return undefined;
			}
			case IPC_COMMANDS.PREFS_GET_LAUNCH_PROFILE:
				return launchProfiles.get((payload as { cwd: string }).cwd) ?? {};
			case IPC_COMMANDS.ACCOUNT_ROTATION_GET:
			case IPC_COMMANDS.ACCOUNT_ROTATION_SET:
				return { mode: "quota", evenSupported: true };
			case IPC_COMMANDS.DEFAULT_BROWSER_STATUS:
				return {
					egoInstalled: true,
					auto: { kind: "ego" },
					browsers: [{ id: "chrome", name: "Google Chrome" }],
					nativeHostBrowsers: ["chrome", "brave", "chromium"],
				};
			case IPC_COMMANDS.DEFAULT_BROWSER_INSTALL_RELAY:
				return { dir: "/home/dev/.omp/browser-relay/extension-chrome" };
			case IPC_COMMANDS.PREFS_UPDATE_LAUNCH_PROFILE: {
				const { cwd, patch } = payload as { cwd: string; patch: Partial<LaunchProfile> };
				const next = { ...launchProfiles.get(cwd), ...patch };
				launchProfiles.set(cwd, next);
				return next;
			}
			case IPC_COMMANDS.SYSTEM_INFO:
				return {
					appVersion: HARNESS_VERSION,
					platform: "web",
					arch: "arm64",
					deviceLanguage: "en",
					osRelease: "",
					electron: "",
					chrome: "",
					node: "",
				};
			case IPC_COMMANDS.UPDATER_GET_STATUS:
				return { state: "idle" };
			case IPC_COMMANDS.UPDATER_VERSION:
				return HARNESS_VERSION;
			case IPC_COMMANDS.HOST_DESKTOP_GET:
			case IPC_COMMANDS.HOST_DESKTOP_UPDATE:
				return {
					version: HARNESS_VERSION,
					update: { state: "not-available", version: HARNESS_VERSION },
					appearance: { themeName: null, language: null },
				};
			// The status bar's Resources views; the board's per-session read keeps its default answer.
			case IPC_COMMANDS.RESOURCES_READ:
				if (payload === "workspaces") return resourceUsageFixture();
				if (typeof payload === "object" && payload !== null) {
					if ("machine" in payload) {
						const { device, detail } = payload as { device?: string; detail?: boolean };
						return machineResources(
							device ? hostResourceUsageFixture() : resourceUsageFixture(),
							detail === true,
						);
					}
					if ("autoCleanup" in payload) return autoCleanupFixture(autoCleanupRan);
					return "cleanup" in payload ? cleanupFixture() : spaceStateFixture();
				}
				return [];
			case IPC_COMMANDS.RESOURCES_ACT:
				// Run rules now in the harness: the preview was seen, so the run deleted what it listed.
				if (
					typeof payload === "object" &&
					payload !== null &&
					(payload as { kind?: string }).kind === "cleanupRunNow"
				) {
					autoCleanupRan = true;
					return { kind: "autoCleanup", report: autoCleanupFixture(true) };
				}
				if (
					typeof payload === "object" &&
					payload !== null &&
					(payload as { kind?: string }).kind === "cleanupPreviewSeen"
				)
					return { kind: "autoCleanup", report: autoCleanupFixture(autoCleanupRan) };
				return { kind: "failed", message: "The harness changes nothing." };
			case IPC_COMMANDS.DISK_CARE_GET_STATE:
			case IPC_COMMANDS.DISK_CARE_RUN:
				return diskCareState();
			case IPC_COMMANDS.UPDATER_CHECK:
				return { state: "not-available", version: HARNESS_VERSION };
			case IPC_COMMANDS.LOG_SNAPSHOT:
				return {
					lines: [
						"2026-10-19T09:12:03.104Z INFO  sidecar ready (omp 18.12.2)",
						"2026-10-19T09:12:04.551Z WARN  retrying request after 529 overloaded",
						"2026-10-19T09:12:09.020Z ERROR tool bash exited 1: test failed",
					],
					nextSequence: 3,
				};
			case IPC_COMMANDS.RUNTIME_LOG_TAIL:
				return RUNTIME_LOG_TAIL;
			case IPC_COMMANDS.MODELS_SIGNED_IN:
				return !FIRST_RUN;
			case IPC_COMMANDS.GITHUB_AUTH_REFRESH:
				return EMPTY_GITHUB_AUTH_STATE;
			case IPC_COMMANDS.MODELS_PROVIDERS_LIST:
				return {
					providers: pickerFixture
						? keyIds.map(id => ({
								id,
								baseUrl: "https://api.anthropic.com",
								api: "anthropic-messages",
								auth: "apiKey",
								hasApiKey: true,
								builtin: false,
								models: models.filter(model => model.provider === id && !failedKeys.has(id)),
							}))
						: [],
					options: fixtureProviderOptions,
				};
			case IPC_COMMANDS.MODELS_PROVIDER_UPSERT:
				throw new Error("The layout harness does not store provider credentials");
			case IPC_COMMANDS.CREDIT_SPEND_GET:
				return { enabled: creditSpend };
			case IPC_COMMANDS.CREDIT_SPEND_SET:
				creditSpend = args[0] === true;
				return { enabled: creditSpend };
			case IPC_COMMANDS.MODEL_SETUP_PICK_GET:
				return { pick: researchPick };
			case IPC_COMMANDS.MODEL_SETUP_PICK_SET:
				researchPick = typeof args[0] === "string" ? args[0] : null;
				return { pick: researchPick };
			case IPC_COMMANDS.SETUP_GET_STATE:
				return SETUP_STATE;
			case IPC_COMMANDS.REMOTE_GET_STATE:
				return remoteState;
			case IPC_COMMANDS.REMOTE_SET_DEVICE_SECTION_ORDER:
				if (!Array.isArray(payload) || !payload.every((id): id is string => typeof id === "string"))
					throw new Error("Expected device ids");
				remoteState = { ...remoteState, deviceSectionOrder: [...payload] };
				emit(IPC_EVENTS.REMOTE_STATE, remoteState);
				return undefined;
			case ITEMS_V2_QUERY:
			case ITEMS_V2_CHANGE:
			case BOTS_COMMAND: {
				// The synthetic roster never reads bot files or contacts another app.
				const action =
					typeof payload === "object" && payload !== null && "action" in payload ? payload.action : null;
				if (action === "file") return { exists: false, content: "", mtimeMs: 0, topics: [], history: [] };
				if (action === "importSources") return { sources: [] };
				// An item's files: none kept, no worker on another computer (the item page's Files section stays empty).
				if (action === "artifacts") return { artifacts: [], holder: null };
				if (action === "export") return { file: "" };
				if (action === "access") return { undecided: false, skillProjects: [], hostMcp: null, peers: [] };
				if (action === "roomWatch") {
					if (quietScenario === "bot-group" && (payload as { id: string | null }).id) emit(ROOM_LIVE, groupLive());
					return {};
				}
				if (channel === BOTS_COMMAND && harness.bots) return harness.bots(payload as BotsRequest);
				if (action === "roomPost" && quietScenario === "bot-group")
					groupPost(payload as Extract<BotsRequest, { action: "roomPost" }>);
				if (action === "roomModel" && quietScenario === "bot-group")
					groupModel(payload as Extract<BotsRequest, { action: "roomModel" }>);
				if (action === "learning") {
					const { op } = (payload as { request: { op: string } }).request;
					if (op === "skills") return { skills: [] };
					return { count: 0, lines: 0, lineBudget: botSection.memoryCap, archived: 0, recall: null, recent: [] };
				}
				const session = stateFixture("tab-1").sessionFile ?? "";
				const bots = quietBots(session, DOCK_WORKERS);
				const at = "2026-11-27T00:00:00Z";
				const items: BotsState["items"] = DOCK_WORKERS
					? [
							{
								bot: bots[0].id,
								id: "dock-52",
								number: 52,
								session,
								title: "행 높이 측정",
								status: "working",
								links: [{ kind: "session", ref: "child-1" }],
								events: [],
								createdAt: at,
								updatedAt: at,
								version: 1,
							},
						]
					: quietItems(bots[0]?.id ?? "", session);
				const fixture: BotsState =
					quietScenario === "bot-items-remote"
						? {
								bots: [],
								items: [],
								remote: [
									{
										device: "host-1",
										name: "Build server in the office closet",
										online: true,
										bots,
										items,
									},
								],
							}
						: quietScenario === "bot-group"
							? groupState()
							: { bots, items };
				if (channel === BOTS_COMMAND) return fixture;
				const device = ItemsV2DeviceSchema.parse(payload);
				if ((args[1] as ItemsV2Request).action === "questionHistory") {
					const history = harness.questionHistory?.[device ?? ""];
					if (!history) throw new Error("Invalid protocol 2 item query.");
					return { protocol: 2, history, next: null };
				}
				if (channel === ITEMS_V2_CHANGE) {
					const change = ItemChangeRequestSchema.parse(args[1]);
					const result = harness.bots ? await harness.bots({ ...change, device }) : fixture;
					return { refused: result.refused, itemBatchResult: result.itemBatchResult };
				}
				const state = harness.bots ? await harness.bots({ action: "get" }) : fixture;
				const source = device === null ? state : state.remote?.find(h => h.device === device);
				if (!source) throw new Error("Unknown fixture device");
				const request = ItemsV2RequestSchema.parse(args[1]);
				if (request.action === "itemsLive" && !harness.bots) return quietLive();
				if ((request.action === "botHome" || request.action === "botRates") && !harness.bots) {
					const found = source.bots.find(b => b.id === request.bot);
					if (found) {
						const home = quietScenario === "bot-group" ? groupBotHome(found) : quietBotHome(found);
						return request.action === "botRates" ? parseItemsV2Reply(request, home) : home;
					}
				}
				const { legacy: _legacy, ...reply } = projectLegacyItemsV2(request, {
					version: `fixture.${itemVersion}`,
					state: source,
				});
				if (!("kind" in reply) || reply.kind !== "seed") return reply;
				return {
					...reply,
					bots: source.bots,
					...(device === null && {
						rooms: state.rooms,
						remote: state.remote?.map(({ device, name, online }) => ({ device, name, online })),
					}),
				};
			}
			case SCHEDULES_COMMAND:
				return SCHEDULES_STATE;
			case SIDEBAR_PROJECTS_COMMAND:
				return harnessProjects(payload as SidebarProjectsRequest);
			case SCHEDULES_LOG:
				return SCHEDULE_LOG;
			case MOBILE_WEB_GET_STATE:
			case MOBILE_WEB_COMMAND:
				return MOBILE_WEB_STATE;
			case WEB_DEVICES_LIST:
				return WEB_DEVICES;
			case WEB_BLOCKS_LIST:
				return WEB_BLOCKS;
			case "ssh-tools:command":
				return { forwards: [], watches: [], graceMs: 60 * 60_000 };
			case "ssh-tools:agent":
				return { agent: "none", agentKeys: [], keyFiles: [], keygen: false };
			case IPC_COMMANDS.FS_LIST:
				return { ok: true, entries: FILE_TREE, truncated: false };
			case MAIL_ACCOUNTS_COMMAND:
				return MAIL_STATE;
			// No Linear or Jira account yet: their sources show the connect card.
			case TRACKERS_COMMAND:
				return { accounts: [], selected: { linear: null, jira: null } };
			case IPC_COMMANDS.STATS_FETCH: {
				const { path, params } = payload as IpcStatsFetchPayload;
				return statsAnswer(path, params);
			}
			case IPC_COMMANDS.FS_READ: {
				const path = (payload as { path: string }).path;
				const content = FILE_CONTENTS[path];
				if (content === undefined) return { ok: false, content: "", truncated: false, binary: false, size: 0 };
				return { ok: true, content, truncated: false, binary: false, size: content.length };
			}
			case IPC_COMMANDS.FS_STAT:
				return { ok: true, mtimeMs: 1, size: 1 };
			case PREVIEW_COMMAND: {
				const request = payload as PreviewRequest;
				if (request.action === "load") {
					harness.emit(PREVIEW_STATE, {
						...EMPTY_PREVIEW,
						url: request.url,
						title: "Harness page",
						tabs: [{ id: "page-1", title: "Harness page", url: request.url, loading: false }],
						activeTab: "page-1",
					});
				}
				return undefined;
			}
			case PREVIEW_STREAM_POLL:
				return streamPoll(payload as PreviewStreamPollRequest);
			case PREVIEW_STREAM_DIALOG:
				harness.stream.answers.push(payload);
				return undefined;
			case PREVIEW_STREAM_COPY:
				return "selected on the page";
			case "terminal:shells":
				return [];
			case "terminal:request":
				return terminalRequest(args[1] as TerminalOperation);
			// A kernel that answers each cell at once (unit 5's captures): its first frames, then the run's end.
			case "notebook:request":
				return notebookRequest(args[1] as NotebookOperation);
			default:
				if (EMPTY_LISTS.includes(channel)) return [];
				note(channel);
				return undefined;
		}
	};

	/** One JPEG of the harness page, drawn once (a canvas is the one encoder a browser has). */
	let frameJpeg: string | undefined;
	const jpeg = () => {
		if (frameJpeg) return frameJpeg;
		const canvas = document.createElement("canvas");
		canvas.width = 390;
		canvas.height = 600;
		const context = canvas.getContext("2d");
		if (context) {
			context.fillStyle = "#0b3d91";
			context.fillRect(0, 0, 390, 600);
			context.fillStyle = "#ffffff";
			context.font = "28px sans-serif";
			context.fillText("Page on the computer", 24, 80);
		}
		frameJpeg = canvas.toDataURL("image/jpeg", 0.8).split(",")[1] ?? "";
		return frameJpeg;
	};
	let frameSeq = 0;
	const streamPoll = async (request: PreviewStreamPollRequest): Promise<PreviewStreamPoll> => {
		const deadline = Date.now() + 700;
		// The first poll (or one after a reconnect) is answered with a frame; the rest wait for a dialog.
		for (;;) {
			const dialogs = harness.stream.dialogs.splice(0);
			if (request.ack === null || dialogs.length > 0 || Date.now() > deadline) {
				const frame =
					request.ack === null
						? {
								seq: ++frameSeq,
								tab: "page-1",
								width: 390,
								height: 600,
								rect: { x: 0, y: 0, width: 390, height: 600 },
								jpeg: jpeg(),
							}
						: null;
				return { frame, dialogs };
			}
			await new Promise(resolve => setTimeout(resolve, 50));
		}
	};
	// One harness kernel: an execute queues its frames (a cell's first line printed, its last value as the result)
	// for the next poll; HTML in the cell comes back as HTML, as IPython's display would give it.
	const notebookFrames: NotebookFrame[] = [];
	let notebookSeen = 0;
	const notebookRequest = async (operation: NotebookOperation): Promise<NotebookResult> => {
		const python = "/usr/local/bin/python3";
		switch (operation.action) {
			case "start":
				notebookFrames.length = 0;
				notebookSeen = 0;
				return { ok: true, id: "nb-000000000000000000000001", python };
			case "execute": {
				const html = /HTML\('(.*)'\)/s.exec(operation.code)?.[1];
				const run = operation.run;
				notebookFrames.push(
					html
						? {
								type: "display_data",
								run,
								content: { data: { "text/html": html, "text/plain": "<HTML>" }, metadata: {} },
							}
						: {
								type: "execute_result",
								run,
								content: { data: { "text/plain": "76" }, metadata: {}, execution_count: run },
							},
					{ type: "done", run, status: "ok", execution_count: run },
				);
				return { ok: true };
			}
			case "poll": {
				if (notebookFrames.length === notebookSeen) await new Promise(resolve => setTimeout(resolve, 200));
				const frames = notebookFrames.slice(operation.after);
				notebookSeen = notebookFrames.length;
				return { ok: true, state: "ready", python, frames, next: notebookFrames.length, lost: false };
			}
			default:
				return { ok: true };
		}
	};
	let terminalSent = false;
	// The first terminal, and one more for each split or new tab (each its own empty shell after the first's output).
	const terminalIds = ["term-1"];
	const terminalRequest = async (operation: TerminalOperation): Promise<TerminalSnapshot[]> => {
		const snapshot = (id: string, output: string, offset: number): TerminalSnapshot => ({
			id,
			output,
			offset,
			exited: false,
			cols: 60,
			rows: 20,
			lease: harness.terminal.lease,
		});
		const first = (output: string, offset: number) => [
			snapshot("term-1", output, offset),
			...terminalIds.slice(1).map(id => snapshot(id, "", 0)),
		];
		if (operation.action === "claim") harness.terminal.lease = "you";
		if (operation.action === "create" && terminalSent) terminalIds.push(`term-${terminalIds.length + 1}`);
		if (operation.action === "list" && operation.waitMs) {
			if (!terminalSent) {
				terminalSent = true;
				return first(TERMINAL_OUTPUT, TERMINAL_OUTPUT.length);
			}
			await new Promise(resolve => setTimeout(resolve, 400));
			return first("", TERMINAL_OUTPUT.length);
		}
		return first("", operation.action === "list" && operation.offsets?.["term-1"] ? TERMINAL_OUTPUT.length : 0);
	};

	const harness: Harness = {
		emit,
		unhandled,
		calls,
		stream: { dialogs: [], answers: [] },
		terminal: { lease: "you" },
		sessions: [],
		summaries,
		longAppended,
		homeRepoEdit: homeRepo.remoteEdit,
		filePreviews: {},
	};

	const transport: OmpTransport = {
		invoke: invoke as OmpTransport["invoke"],
		send(channel, ...args) {
			calls.push({ channel, args });
		},
		on(channel, listener) {
			const set = listeners.get(channel) ?? new Set<Listener>();
			set.add(listener);
			listeners.set(channel, set);
			return () => set.delete(listener);
		},
	};
	return { transport, harness };
}
