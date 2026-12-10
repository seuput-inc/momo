import { randomUUID } from "node:crypto";
/**
 * The Momo control tools' seam to the app (`AgentControlHost` of `service.ts`): the sidecar pool, the RPC
 * dispatcher `ipc.ts` already runs for every renderer command, the tab spawn path, the window's notifications and
 * views. `ipc.ts` constructs it once and routes each control host-tool call to `run`.
 *
 * A call names its caller by tab; the window that tab belongs to is remembered per call (`bindCaller`), because a
 * wait outlives the executor's stack frame and the tab list belongs to that window.
 */

import { access } from "node:fs/promises";
import { basename, isAbsolute, join, posix, relative, resolve, sep } from "node:path";
import { A2UI_MCP_TOOL } from "../../../resources/gui-bridge/modes/a2ui-contracts";
import type { AutopilotAction, AutopilotStatus } from "../../../resources/gui-bridge/modes/autopilot-contracts";
import { isWithinSessionsRoot } from "../../../resources/gui-bridge/stock-helper/session-path";
import { ipcBackendsEqual } from "../../shared/account-channels";
import { parseIpcAgentBackendId } from "../../shared/agent-backend-channels";
import type { ResumeHandle } from "../../shared/agent-backends";
import {
	AGENT_CARD_PREFIX,
	AGENT_CLOSED_CHILDREN_PREF,
	AGENT_CONTROL_APP,
	AGENT_CONTROL_APPROVE_PREF,
	AGENT_CONTROL_FULL_PREF,
	AGENT_CONTROL_MANAGE_PREF,
	AGENT_CONTROL_PREF,
	AGENT_CONTROL_REVIEW,
	AGENT_CONTROL_VIEW,
	AGENT_HIDDEN_PREFS_KEY,
	AGENT_SCHEDULE_PREFIX,
	type AgentCloseAnswer,
	type AgentCloseOutcome,
	type AgentControlToolName,
	type AgentControlViewEvent,
	type AgentReviewEvent,
	type AgentReviewResult,
	agentControlApproveEnabled,
	agentControlEnabled,
	agentControlFullEnabled,
	agentControlManageEnabled,
	agentHiddenPaths,
	type ClosedChild,
	isAgentControlTool,
	MAX_CLOSED_CHILDREN,
	type PrivacyPane,
	parseClosedChildren,
	sidebarViewOf,
} from "../../shared/agent-control";
import type { BotsAnswer, BotsCall, BotsState, SharedBots, SharedBotsDelta } from "../../shared/bots";
import type { SessionStatus } from "../../shared/control-protocol";
import { codedError } from "../../shared/ipc-error-codes";
import type {
	AutoCloseTurn,
	HostView,
	IpcAgentBackendId,
	IpcSpawnTabPayload,
	IpcSpawnTabResult,
	IpcTabInfo,
	IpcTabWorktree,
	SessionContentMatch,
	SessionInfo,
} from "../../shared/ipc-types";
import { IPC_COMMANDS } from "../../shared/ipc-types";
import { isNativeSessionId, type NativeSessionDeleteTarget, nativeCliResume } from "../../shared/native-session";
import type { WorkerRoute } from "../../shared/orchestration";
import { AGENT_BRANCH_PREFIX } from "../../shared/project-origin";
import { MAX_RPC_COMMAND_TIMEOUT_MS } from "../../shared/rpc-client";
import {
	type AgentMessage,
	BLOCKING_UI_METHODS,
	type ExtensionUIResponse,
	type ImageContent,
	isSignInRequest,
	type RpcCommand,
	type RpcResponse,
	type RpcSafeRemoval,
	type RpcSessionState,
	type RpcWorktreeCreateResult,
	type TextContent,
} from "../../shared/rpc-types";
import type { SessionSummary, VersionedSummaries } from "../../shared/session-summary";
import type { FamilyEdits } from "../../shared/turn-edits";
import { agentDir } from "../agent-paths";
import type { HostBotsRoomPost, HostBotsUpdate } from "../bots";
import { CoreError, core } from "../core/process";
import { deletedSessions } from "../deleted-sessions";
import { discardOpenedWorktree } from "../disk/saved-worktrees";
import { createWorktree, WORKTREE_COMMAND_BUDGETS_MS } from "../local/git/worktree";
import { describePreparation, MERGE_HOOKS_BUDGET_MS, SETUP_TIMEOUT_MS } from "../local/git/worktree-seed";
import { parseNativeSessionOwner, type VerifiedNativeSessionOwner } from "../native-session-delete";
import { type AgentSessionRow, agentSessionRows } from "../remote/agent-session-list";
import {
	GIT_METHODS,
	GIT_REQUEST_TIMEOUT_MS,
	ScheduleCreatedSchema,
	SchedulesStateSchema,
	WorktreeCreateReply,
} from "../remote/app-protocol";
import { uploadToHost } from "../remote/host-upload";
import { ItemArtifactPart, type PeerItemAsk } from "../remote/item-work";
import type { RunProcess, ScheduleService, ThreadWake } from "../schedules";
import type { Pace } from "../session-pace";
import { SUPERVISOR_STOPPED_CODE } from "../setup/supervisor";
import type { ControlTabInfo, SidecarPool, TabActivity } from "../sidecar-pool";
import type { SidecarLike } from "../sidecar-types";
import { nextSnowflake } from "../snowflake";
import { stockHelperRequest } from "../stock-helper";
import { dispatchedCommand, recordTurnStop } from "../turn-stop-log";
import { type ClientWindow, isWebWindow } from "../web/client-window";
import type { FileEditReports, FileEditTarget } from "../web/file-edit-reports";
import type { UploadStore } from "../web/uploads";
import { sessionOpenFolders } from "../worktree-orphans";
import {
	type BranchEvidence,
	type BranchFacts,
	branchEvidence,
	branchFacts,
	type LandingFacts,
	landingFacts,
	type MergeOutcome,
	mergeBranch,
	REMOTE_COPY_MS,
	removeSafeWorktree,
	type WorktreeRef,
	type WorktreeRemoval,
} from "./branches";
import type { MailDelivery } from "./mail";
import {
	AgentControl,
	type AgentControlHost,
	type AutopilotSource,
	BackendChanged,
	type ControlAsk,
	type ControlTab,
	type HostTab,
	type Landing,
	type MailAnswer,
	type OpenElsewhere,
	type OpenedChild,
	type ReleasedSession,
	type RuntimeTuning,
	type SchedulesHost,
	type SentAnswer,
	SessionFolderMissing,
	type SpawnRequest,
	type StoredWork,
	type Tombstones,
	type ToolOutcome,
	type Tuning,
} from "./service";

/** A confirmation card waits for the person this long. */
export const CARD_TIMEOUT_MS = 10 * 60_000;
const WORKTREE_PREFIX = AGENT_BRANCH_PREFIX;
/** A receiver's bridge answers which messages its journal holds within this (a socket request, no omp command queue). */
const SENT_MARKS_TIMEOUT_MS = 8_000;
/** After a new session's first prompt was answered, long enough for its turn to reach the relaunch marker. */
const OPENING_SETTLE_MS = 3_000;
/** An open that never sent its first prompt (it failed, or its omp never came up) stops holding a restart after this. */
const OPENING_MAX_MS = 5 * 60_000;
/** A change to a paired host's bot: an item answer reaches the bot's chat there (opened when closed) before it answers. */
const BOTS_COMMAND_TIMEOUT_MS = 60_000;
/** One 4 MiB part of a result artifact over the link. */
const ARTIFACT_READ_TIMEOUT_MS = 60_000;

/** A WSL share belongs to the destination Windows host; never widen this to arbitrary SMB servers. */
function absoluteSessionFolder(folder: string | undefined, device: string | undefined): string | undefined {
	if (!folder) return undefined;
	if (/^[\\/]{2}/.test(folder)) {
		const unc = folder.replaceAll("/", "\\");
		return device && /^\\\\(?:wsl\.localhost|wsl\$)\\(?!\.{1,2}(?:\\|$))[^\\:*?"<>|]+(?:\\|$)/i.test(unc)
			? unc
			: undefined;
	}
	return /^(?:[a-zA-Z]:[\\/]|\/)/.test(folder) ? folder : undefined;
}

async function localPathIs(path: string, kind: "file" | "directory"): Promise<boolean> {
	try {
		const { result } = await core().call<{ file: boolean; directory: boolean }>("fs.stat", { path });
		return result[kind];
	} catch (error) {
		if (error instanceof CoreError && ["file_not_found", "io", "exists"].includes(error.code)) return false;
		throw error;
	}
}

/** Every tombstone, by file and computer and by saved id (stock names a session file `<time>_<session id>.jsonl`). */
function tombstones(): Tombstones {
	const byPath: Tombstones["byPath"] = [];
	const byId: Tombstones["byId"] = {};
	const localById: NonNullable<Tombstones["localById"]> = {};
	for (const entry of deletedSessions().list()) {
		byPath.push(entry);
		const id = /_([^_/\\]+)\.jsonl$/.exec(entry.path)?.[1];
		if (id && byId[id] === undefined) byId[id] = entry.at;
		if (!entry.device && id && localById[id] === undefined) localById[id] = entry.at;
	}
	return { byPath, byId, localById };
}

/** Local tabs using this directory or a descendant. Paired views may report the same tab more than once. */
function tabsIn(pool: Pick<SidecarPool, "controlTabs">, folder: string) {
	const tabs = new Map<string, ControlTabInfo>();
	for (const group of pool.controlTabs()) {
		for (const row of group.tabs) {
			if (row.device || tabs.has(row.tabId)) continue;
			const sub = relative(folder, row.cwd);
			if (sub !== ".." && !sub.startsWith(`..${sep}`) && !isAbsolute(sub)) tabs.set(row.tabId, row);
		}
	}
	return [...tabs.values()];
}

export async function relocateBot(
	deps: Pick<AgentControlHostDeps, "pool" | "moveSession" | "sessions">,
	from: string,
	to: string,
	sessions: string[],
	preflight = false,
): Promise<Record<string, string>> {
	const moveStored = deps.moveSession;
	const rows = tabsIn(deps.pool, from);
	if (rows.some(row => relative(from, row.cwd) || (row.backend && row.backend.kind !== "omp")))
		throw new Error("A chat in this folder cannot be relocated.");
	if (!preflight && rows.some(row => row.sessionPath && !sessions.includes(row.sessionPath)))
		throw new Error("A chat changed after the folder move was checked.");
	const moved: Record<string, string> = {};
	let stored: SessionInfo[] | null = null;
	for (const sessionPath of new Set([...sessions, ...rows.flatMap(row => row.sessionPath ?? [])])) {
		if (!moveStored) throw new Error("Sessions cannot be moved on this computer.");
		const sessionsRoot = join(agentDir(), "sessions");
		if (!isWithinSessionsRoot(sessionPath, sessionsRoot)) throw new Error("Not a movable omp session.");
		if (preflight) {
			moved[sessionPath] = await stockHelperRequest<string>("sessions.planMove", {
				sessionsRoot,
				sessionPath,
				cwd: to,
			});
			continue;
		}
		const exists = await access(sessionPath).then(
			() => true,
			(error: NodeJS.ErrnoException) => {
				if (error.code === "ENOENT") return false;
				throw error;
			},
		);
		let file: string;
		if (exists) {
			file = await moveStored(sessionPath, to);
		} else {
			// A prior pass may have moved the journal before it updated the registry.
			stored ??= (await deps.sessions?.list()) ?? [];
			const name = basename(sessionPath);
			const found = stored.filter(
				info => info.cwd === to && basename(info.path) === name && name.endsWith(`_${info.id}.jsonl`),
			);
			if (found.length !== 1) throw new Error(`Cannot locate the moved session ${sessionPath} in ${to}.`);
			file = found[0].path;
			await access(file);
		}
		moved[sessionPath] = file;
	}
	if (preflight) {
		if (new Set(Object.values(moved)).size !== Object.keys(moved).length)
			throw new Error("Two sessions share a destination.");
		return moved;
	}
	for (const [source, file] of Object.entries(moved)) {
		const owner = deps.pool.sessionOwner(source);
		if (owner) deps.pool.sidecarOf(owner.tabId)?.restart(to, file);
	}
	// A new chat there nobody wrote to yet holds no session: it starts again in `to`.
	for (const row of rows) if (!row.sessionPath) deps.pool.sidecarOf(row.tabId)?.restart(to);
	return moved;
}

/** What a session does now, by its summary (the one rows read); unknown before its omp is up. */
function summaryWork(summary: SessionSummary): StoredWork | undefined {
	if (summary.ask) return "waiting";
	if (summary.status === "running") return summary.settling ? "background" : "turn";
	return summary.status === "ready" ? "idle" : undefined;
}

export interface AgentControlHostDeps {
	openingChanged?: () => void;
	botDeletionTabs?(): [string, string, string | null][];
	closeUnwrittenBotTab?(id: string): Promise<void>;
	forgetBotProject?(folder: string): Promise<void>;
	pool: Pick<
		SidecarPool,
		| "controlPort"
		| "tabsForWindow"
		| "controlTabs"
		| "observeTabs"
		| "routeSideChannel"
		| "isRequestOpen"
		| "sidecarOf"
		| "sessionFileOf"
		| "startTab"
		| "setTabTask"
		| "setTabOpener"
		| "closeSessionTab"
		| "stopTabTurns"
		| "windowOfTab"
		| "windowsShowingTab"
		| "sessionOwner"
		| "whenTabExited"
		| "whenSessionExited"
		| "routeAsk"
		| "delegatedPrompt"
	>;
	/** This computer's session index (stored sessions the control tools list, search and read). */
	sessions?: {
		list(): Promise<SessionInfo[]>;
		wakeResume?(sessionPath: string): Promise<ResumeHandle | null>;
		/** Every session, or null while the index has read nothing (no usable omp yet). */
		listStored?(hidden: ReadonlySet<string>): Promise<AgentSessionRow[] | null>;
		search(query: string, paths: string[], hidden: ReadonlySet<string>): Promise<SessionContentMatch[]>;
		read(sessionPath: string, hidden: ReadonlySet<string>): Promise<AgentMessage[]>;
		pace?(sessionPath: string): Promise<Pace | undefined>;
		relist?(): void;
	};
	/** The paired hosts this computer runs sessions on (Settings › Devices) and a request to one of them. */
	remote?: {
		hosts(): HostView[];
		request<T>(deviceId: string, method: string, params: unknown, timeoutMs?: number): Promise<T>;
		checkPeerItem?(ask: PeerItemAsk): Promise<boolean>;
	};
	/**
	 * The session summaries of this computer (no device) or of a paired host as this computer holds them: what every
	 * row shows, so a list line and a row cannot disagree. Null for a host offline or too old to send them.
	 */
	summaries?: (device?: string) => VersionedSummaries | null;
	/** The same dispatcher the renderer's RPC commands go through (local handlers, host link, quota). */
	dispatch: (
		win: ClientWindow,
		sidecar: SidecarLike,
		tabId: string,
		command: RpcCommand,
		timeoutMs?: number,
	) => Promise<RpcResponse>;
	spawnTab: (
		win: ClientWindow,
		payload: IpcSpawnTabPayload,
		opener?: string,
		reservedTabId?: string,
	) => Promise<IpcSpawnTabResult | null>;
	/** `set`/`changed` persist a list main owns (closed opened sessions) and tell every window; absent where there is no store. */
	prefs: { get(key: string): unknown; set?(key: string, value: unknown): void; changed?(key: string): void };
	/** A paired host's display name for a deviceId. */
	deviceName: (deviceId: string) => string;
	/** An OS notification; a click opens the tab. */
	notify: (win: ClientWindow, tabId: string, title: string, body: string) => void;
	/** Close a session's tab and delete its saved file (the sidebar's delete). */
	deleteSession: (
		sessionPath: string,
		device: string | undefined,
		guardBotWorker?: boolean,
		nativeTarget?: NativeSessionDeleteTarget,
		onlyIfClosed?: boolean,
	) => Promise<void>;
	stopSessionTurns: (path: string, device?: string, guardBotWorker?: boolean) => Promise<void>;
	/** Move a saved session of this computer to `cwd` (stock `SessionManager.moveTo`); its file after. Absent: none move. */
	moveSession?: (sessionPath: string, cwd: string) => Promise<string>;
	text: AgentControlHost["text"];
	/** How often opened sessions are looked at for closing, in the core's runtime; 0 turns the timer off (default 10 s). */
	sweepMs?: number;
	/** A parent's review list went to its windows: a paired device viewing that session hears it too. */
	reviewSent?: (callerTabId: string, review: AgentReviewResult) => void;
	/** The waits of the core's service and runtime, in ms (a test shortens them; absent: the defaults). */
	tuning?: Tuning;
	runtimeTuning?: RuntimeTuning;
	/** Where accepted reports wait for their receiver's journal (`mail-outbox`); absent: kept in memory only. */
	mailOutboxFile?: string | null;
	/** Bot registry, legacy items import path (beside items.sqlite3), and parent folder for new bots. */
	botsFile?: string | null;
	itemsFile?: string | null;
	botsRoot?: string | null;
	/** The core's bots state changed: main keeps it and tells every window. */
	botsChanged?: (state: BotsState) => void;
	itemsV2Changed?: AgentControlHost["itemsV2Changed"];
	botQuietFolders?: AgentControlHost["botQuietFolders"];
	remoteItemsQuery?: AgentControlHost["remoteItemsQuery"];
	remoteItemsChange?: AgentControlHost["remoteItemsChange"];
	/** This computer's bots changed as its paired devices see them: every connected device is told. */
	botsShared?: (change: SharedBotsDelta) => void;
	/** One of this computer's bots posted in a paired device's group: false when that device is not connected. */
	botsRoomPostTo?: (device: string, post: unknown) => boolean;
	/** One reply through a bot's connector: what main holds for that post (`connectorCredential`, connectors.rs). */
	connectorCredential?: (service: string, account: string) => Promise<unknown>;
	/** A non-OMP tab's GUI tool call (`gui_terminal_read`, `gui_visualize`), checked by the core: run as omp's is (ipc.ts). */
	guiTool?: AgentControlHost["guiTool"];
	/** Where the bytes of the attachments an outbox entry still owes are kept, by content; absent: in memory only. */
	attachmentsDir?: string | null;
	/** This computer's upload folder (`web/uploads.ts`): where a file sent to a session on this computer lands. */
	uploads?: Pick<UploadStore, "attachHere">;
	/**
	 * Who made a child's worktree (`disk/provenance.rs`): `made` once this computer made one for a child, `released`
	 * once a child's tab was released. The automatic cleanup's released-worker rule goes only by these.
	 */
	workerWorktrees?: {
		made(path: string, owner: string): Promise<void>;
		released(owner: string): Promise<void>;
	};
	/** The backend a fresh worker tab would start on (`freshWorkerBackend`); absent: the core cannot check before it opens one. */
	workerBackend?: (route?: WorkerRoute) => IpcAgentBackendId | undefined;
	/** Where sent messages wait for their receiver's journal (`send-outbox`); absent: kept in memory only. */
	sendOutboxFile?: string | null;
	/** Where the control-tool calls that change something are recorded (`call-journal`); absent: in memory only. */
	callJournalFile?: string | null;
	/** Where what became of each session an id named is kept (`session-fates`); absent: in memory only. */
	sessionFatesFile?: string | null;
	/** Where cleanups refused while the person was in the session wait (`pending-cleanups`); absent: in memory only. */
	pendingCleanupsFile?: string | null;
	/** The app is quitting: the tabs its windows release now are not closed sessions, and the next launch restores them. */
	quitting?: () => boolean;
	/** The sessions sharing a tab's checkout or repository on this computer (src/main/checkout-peers.ts). */
	checkoutPeers?: (tabId: string) => readonly string[];
	/** Autopilot's hooks (src/main/autopilot*.ts). */
	isStopping?: (callerTabId: string) => boolean;
	beforeFirstPrompt?: (child: OpenedChild) => Promise<void>;
	/** A run tab Autopilot coordinates (`Autopilot.runRootOf`): it ends with its run, never by the opened-session rules. */
	isAutopilotRun?: (tabId: string) => boolean;
	/** Autopilot's coordinator (`Autopilot.handleCommand`); absent where there is none. */
	autopilot?: {
		command: (
			win: ClientWindow,
			sidecar: SidecarLike,
			tabId: string,
			command: { type: "get_autopilot" } | ({ type: "set_autopilot" } & AutopilotAction),
		) => Promise<RpcResponse>;
	};
	/** What paired web pages last reported about unsaved Files edits in their tabs (kept by the core's web router). */
	fileEdits: Pick<FileEditReports, "edits" | "onReport" | "target">;
	/**
	 * Close a tab of `win` the way the window's own `tab:close` does, in the core (`tabs.agentClose`,
	 * `crates/core/src/ipc/tabs.rs`), and tell that window it is gone. A paired web page's window, or an unsaved
	 * session's tab being deleted: a desktop window otherwise closes its own tab when asked (`AGENT_CONTROL_VIEW`).
	 * `unlessDirty` names the page whose live reports keep the tab: before a paired host's close, and in the core's
	 * step that lets the tab go. `stillUnsaved` is asked again after the exit-policy read.
	 */
	releaseTab: (
		win: ClientWindow,
		tabId: string,
		unlessDirty: FileEditTarget | undefined,
		expectedTurn?: AutoCloseTurn,
		stillUnsaved?: () => boolean,
	) => Promise<boolean>;
	/** Settings › Schedules (`ScheduleService`); absent or null where there is none. */
	schedules?: () => Pick<ScheduleService, "command" | "create"> | null;
	/** The app's own handlers `momo_app` goes through (src/main/ipc.ts): the `IpcRegistry` for the window, `PREFS_SET`, the language. */
	app?: {
		invoke: (win: ClientWindow, channel: string, args: readonly unknown[]) => Promise<unknown>;
		fire: (win: ClientWindow, channel: string, args: readonly unknown[]) => void;
		localize: (en: string, ko: string) => string;
		/** Open a macOS Privacy & Security pane in System Settings; rejects elsewhere. */
		openPrivacyPane: (pane: PrivacyPane) => Promise<void>;
	};
	/**
	 * The window a caller outside Momo (the control socket, src/main/control-socket) acts through: the sessions it
	 * opens are tabs of it. Null while the app has no window.
	 */
	outsideWindow?: () => ClientWindow | null;
	spawnWindow?: () => Promise<ClientWindow | null>;
	/** A confirmation card for a caller outside Momo, which has no session of its own to show one in. */
	confirmOutside?: (win: ClientWindow, caller: OutsideCaller, title: string, message: string) => Promise<boolean>;
}

function askOf(request: ControlAsk["request"]): boolean {
	return BLOCKING_UI_METHODS[request.method] === true && !isSignInRequest(request);
}

/** What a worktree for a new session is made from (`worktree_create`'s fields). */
type WorktreeInput = { name: string; baseCwd: string; baseRef: string | null; branchPrefix: string };

/** The binding `host.git.*` takes: exactly the checkout, its branch and its parent (never the tab's own name). */
function gitRef(worktree: WorktreeRef): WorktreeRef {
	return { path: worktree.path, branch: worktree.branch, baseCwd: worktree.baseCwd };
}

/** `momo/agent/<name>` from a branch the agent chose: the prefix (through the last `/`) and the name. */
export function splitBranch(branch: string | undefined, slug: string): { branchPrefix: string; name: string } {
	if (!branch) return { branchPrefix: WORKTREE_PREFIX, name: slug };
	const at = branch.lastIndexOf("/");
	return at < 0
		? { branchPrefix: "", name: branch }
		: { branchPrefix: branch.slice(0, at + 1), name: branch.slice(at + 1) };
}

/** Every outside caller's id starts with this; no tab id does. */
const OUTSIDE_PREFIX = "outside:";

function isOutside(id: string): boolean {
	return id.startsWith(OUTSIDE_PREFIX);
}

/**
 * A process outside Momo driving it over the control socket (a terminal omp, a script, another agent CLI). It acts
 * as an agent with no tab: the same tools, rules and cards as an agent in a session, never fewer checks.
 */
export interface OutsideCaller {
	/** Bound by the Rust control socket to a live native adapter. */
	localSession?: string;
	/**
	 * `outside:<name>#<connection>`: one per socket connection, so another process that claims the same name never
	 * shares the sessions it opened or the reports addressed to it.
	 */
	id: string;
	/** The name the process gave itself (`MOMO_CALLER`): self-declared, never an identity. */
	name: string;
	/** What cards and messages call it. */
	title: string;
	/** Where a session it opens without a folder starts. */
	cwd: string;
}

/** Only the facts that a control socket watch needs. Never serialize the full host tab. */
export interface ControlTabSnapshot extends Pick<ControlTab, "tabId" | "title" | "status" | "busy" | "hidden"> {
	resuming: boolean;
	hasAsk: boolean;
}

export class AgentControlRuntime {
	readonly #deps: AgentControlHostDeps;
	readonly #windows = new Map<string, ClientWindow>();
	/** Who opened a tab and for what (Autopilot's tag). */
	readonly #parents = new Map<string, { callerTabId: string; tag?: string }>();
	readonly control: AgentControl;
	/** Tabs a person sent a prompt of their own (`noteUserPrompt`): never closed by themselves. */
	readonly #userPrompted = new Set<string>();
	/** Run tabs `momo_autopilot` started: they end with their run, not with the rules for opened sessions. */
	readonly #autopilotRuns = new Set<string>();
	/** Callers outside Momo by id (`runSocketCaller`), kept while the app runs: their sessions' provenance. */
	readonly #outside = new Map<string, OutsideCaller>();
	/** Whoever hears the reports addressed to an outside caller (the control socket's event stream). */
	readonly #outsideMail = new Set<(callerId: string, text: string) => void>();
	/** The card each outside caller shows now, if any: the next one waits for it. */
	readonly #outsideCards = new Map<string, Promise<void>>();
	/** The routines' wake-ups waiting for their turn, by run: how each ended is what the core tells (`wakeDone`). */
	readonly #wakes = new Map<string, (result: { code: number | null; error?: string }) => void>();
	/** Each tab's window's latest answer to an agent close (`AGENT_CLOSE_ANSWER`), read by the core's close. */
	readonly #closeAnswers = new Map<string, { closeId: number; outcome: AgentCloseOutcome }>();
	/**
	 * Sessions an agent is opening with a first message, by tab: since when, and when the message's prompt was answered.
	 * An update restart waits for them (`opening`), because until the new session's omp took the prompt (and its turn
	 * reached the relaunch marker) nothing would send it again after the relaunch.
	 */
	readonly #opening = new Map<string, { since: number; prompted?: number }>();

	constructor(deps: AgentControlHostDeps) {
		this.#deps = deps;
		this.control = new AgentControl(this.#host(), {
			tuning: deps.tuning,
			runtime: deps.runtimeTuning,
			files: {
				fates: deps.sessionFatesFile ?? null,
				cleanups: deps.pendingCleanupsFile ?? null,
				calls: deps.callJournalFile ?? null,
				sendOutbox: deps.sendOutboxFile ?? null,
				mailOutbox: deps.mailOutboxFile ?? null,
				attachments: deps.attachmentsDir ?? null,
				bots: deps.botsFile ?? null,
				items: deps.itemsFile ?? null,
				botsRoot: deps.botsRoot ?? null,
			},
		});
		// Every tab activity goes to the core's runtime, which decides what it means (the sweep of the opened sessions,
		// the review board, a child's question for its opener); main adds what only it knows at that moment.
		deps.pool.controlPort = this.control.controlPort;
		deps.pool.observeTabs(activity => this.#activity(activity));
		// A paired page's changed word about its Files editor (its unsaved edits saved or dropped) lets a child it held
		// back close now, not at the next timer tick.
		deps.fileEdits.onReport(() => void this.control.runtime.sweepOpeners().catch(() => undefined));
	}

	/** The owner's change to the bots or their items (`BOTS_COMMAND`): the state after it. */
	bots<C extends BotsCall>(request: C): Promise<BotsAnswer<C>> {
		return this.control.bots(request);
	}

	botChatLaunch(botId: string, sessionPath: string | null) {
		return this.control.runtime.botChatLaunch(botId, sessionPath);
	}

	/** A quiet note (no turn) into a session file on this computer: now when a tab holds it, else when one opens it. */
	noteSession(sessionPath: string, text: string): Promise<void> {
		return this.control.noteSession(sessionPath, text);
	}

	/** A paired device's `bot:<name>@<this computer>` (`host.bots.home`): refused unless that device may reach it. */
	botHome(
		name: string,
		device: string,
		deviceName: string,
		fromBot?: boolean,
	): Promise<{ path: string; name: string }> {
		return this.control.botHome(name, device, deviceName, fromBot);
	}

	/** This computer's bots and items as its paired devices get them (`host.bots.list`). */
	botsShare(): Promise<SharedBots> {
		return this.control.botsShare();
	}

	/** A paired device's change to one of this computer's bots (`host.bots.command`): this computer's copy after it. */
	botsFrom(request: unknown, device: string, deviceName: string, createKey?: string): Promise<unknown> {
		return this.control.botsFrom(request, device, deviceName, createKey);
	}

	/** What this computer heard of a paired host's bots (its link's copy, a change, the link itself). */
	botsRemote(update: HostBotsUpdate): Promise<{ applied: boolean }> {
		return this.control.botsRemote(update);
	}

	/** A paired host's bot posted in one of this computer's groups (`host.bots.roomPost`). */
	botsRoomPost(post: HostBotsRoomPost): Promise<unknown> {
		return this.control.botsRoomPost(post);
	}

	/** The tab Autopilot (or anyone) opened this one for, if the control tools opened it. */
	parentOf(tabId: string): { callerTabId: string; tag?: string } | undefined {
		return this.#parents.get(tabId);
	}

	/**
	 * An agent is opening a session that has not taken its first message yet, or took it moments ago: an update restart
	 * now would lose the message (B3 of the owner's 20 Nov 2026 list). A tab that went, or an open that never sent its
	 * message within `OPENING_MAX_MS`, holds nothing.
	 */
	opening(now = Date.now()): boolean {
		return this.openingUntil(now) > now;
	}

	/** Latest deadline of an opening session; the updater clock releases the hold even on an idle host. */
	openingUntil(now = Date.now()): number {
		let until = 0;
		for (const [tabId, entry] of this.#opening) {
			const end = entry.prompted === undefined ? entry.since + OPENING_MAX_MS : entry.prompted + OPENING_SETTLE_MS;
			if (!this.#deps.pool.sidecarOf(tabId) || now >= end) this.#opening.delete(tabId);
			else until = Math.max(until, end);
		}
		return until;
	}

	/** One pool activity, to the core's runtime with the opener, the card rule and the released session main knows. */
	#activity(activity: TabActivity): void {
		if (activity.type === "askHeld") {
			this.#routeHeld(activity);
			return;
		}
		const { pool } = this.#deps;
		const parent = this.#openerOf(activity.tabId);
		// A child's question card, and its close, tell its opener (local and paired-device children alike), and so does
		// its tab closing; an Autopilot run's children are answered by its approver, and the run reads them itself.
		const ownChild =
			parent !== undefined &&
			this.#parents.get(activity.tabId)?.tag === undefined &&
			!this.#autopilotRuns.has(parent) &&
			!this.#deps.isAutopilotRun?.(parent);
		const announce = (activity.type === "ask" || activity.type === "askClosed") && ownChild;
		let session: ReleasedSession | undefined;
		if (activity.type === "released") {
			const held = this.#deps.quitting?.() ? undefined : activity.session;
			const openerWin = parent ? this.#win(parent) : undefined;
			const opener =
				parent && openerWin && !openerWin.isDestroyed()
					? pool.tabsForWindow(openerWin).find(tab => tab.tabId === parent)
					: undefined;
			if (held)
				session = {
					...held,
					...(!held.device && this.#hiddenPaths().has(held.path) ? { hidden: true } : {}),
					...(opener?.sessionPath
						? { openedBySession: opener.sessionPath, openedByDevice: opener.device ?? "" }
						: {}),
					...(opener?.sessionPath && ownChild ? { tellOpener: true as const } : {}),
				};
		}
		void this.control.runtime
			.activity({
				type: activity.type,
				tabId: activity.tabId,
				...(activity.type === "ask" || activity.type === "askClosed" ? { requestId: activity.requestId } : {}),
				...(activity.type === "askClosed" && activity.answered ? { answered: activity.answered } : {}),
				...(activity.type === "idle" && activity.outcome ? { outcome: activity.outcome } : {}),
				...(parent ? { parent } : {}),
				...(announce ? { announce: true } : {}),
				...(session ? { session } : {}),
			})
			.catch(() => undefined);
		if (activity.type === "released") {
			// A child's worktree counts as a released worker's from now (the ledger matches only what `made` wrote).
			if (parent !== undefined) void this.#deps.workerWorktrees?.released(activity.tabId).catch(() => undefined);
			this.#windows.delete(activity.tabId);
			this.#parents.delete(activity.tabId);
			this.#userPrompted.delete(activity.tabId);
		}
	}

	/**
	 * A question of a run another session's message started waits off the windows until the core says whose it is
	 * (`agentRuntime.routeAsk`): the bot whose chat sent that message holds it, or the owner gets it as any other ask (the
	 * pool announces it again as an `ask`, so its opener hears of it as before).
	 */
	#routeHeld({ tabId, requestId, origin }: Extract<TabActivity, { type: "askHeld" }>): void {
		const decide = (chat?: string) => {
			try {
				this.#deps.pool.routeAsk(tabId, requestId, chat);
			} catch {
				// The pool went with the core at quit: no window is left to show it.
			}
		};
		void this.control.runtime.routeAsk({ tabId, requestId, origin }).then(
			answer => decide(answer.chat ?? undefined),
			() => decide(),
		);
	}

	/**
	 * A session's own wake-up came due (`momo_schedule` with `target: "self"`, run by `ScheduleService`): the
	 * schedule's prompt reaches that session as a mail that starts a turn, through the outbox like every report (an omp
	 * that misses it gets it again). A session no tab here holds is opened in a background tab of the front window, an
	 * asleep one is started; a session whose file is gone, or with no window to open it in, fails the run with the
	 * reason. Delivered, the run follows the turn it started (or the one it joined): it ends when that turn ends, with
	 * the turn's error if it failed; a tab closed meanwhile, or no turn within the core's wake wait, fails it. `stop()`
	 * stops that turn. The core keeps the mail and follows the turn; this reaches the session and reports the end.
	 *
	 * A bot's Slack thread asked for the first time (`thread` without `wakeSession`, or its chat's file gone) gets a
	 * new chat of the bot in the schedule's folder, which the run wakes and names in `opened` (the core keeps it for
	 * that thread, `schedules.threadChat`).
	 */
	async wakeSession(schedule: ThreadWake, runId: string): Promise<RunProcess> {
		let sessionPath = schedule.wakeSession;
		let opened: string | undefined;
		const kept =
			sessionPath !== undefined &&
			(isNativeSessionId(sessionPath)
				? !schedule.thread ||
					!!this.#deps.pool.sessionOwner(sessionPath) ||
					!!(await this.#deps.sessions?.wakeResume?.(sessionPath))
				: await localPathIs(sessionPath, "file"));
		if (schedule.thread && !kept) {
			opened = await this.#openThreadChat(schedule.cwd);
			sessionPath = opened;
		}
		if (sessionPath === undefined) throw new Error("This schedule wakes no session");
		if (!opened && !kept) throw new Error(`The session to wake is gone (${sessionPath})`);
		const { promise: done, resolve } = Promise.withResolvers<{ code: number | null; error?: string }>();
		this.#wakes.set(runId, resolve);
		try {
			await this.control.runtime.wake({
				runId,
				sessionPath,
				fromTitle: schedule.name.replace(AGENT_SCHEDULE_PREFIX, "").trim() || "Scheduled wake",
				text: schedule.prompt,
				stoppedCode: SUPERVISOR_STOPPED_CODE,
				// The core knows a bot's Look around by this id and holds that run to reading (`turn_scope.rs`).
				scheduleId: schedule.id,
				// What the schedule says it was made for: a Look around that is no longer its bot's wakes nothing.
				routine: schedule.routine,
			});
		} catch (error) {
			// Nothing woke: the run fails, and the mail is not left to turn up in this session later.
			this.#wakes.delete(runId);
			throw error;
		}
		return {
			...(opened ? { opened } : {}),
			done,
			stop: () => {
				void this.control.runtime.wakeStop(runId).then(
					({ holder, started, token }) => {
						// A Look around's run: its own turn alone is stopped, by its scope's token, started or not yet
						// (the bridge aborts it as it is admitted); never a turn that came after it.
						if (holder && token) {
							recordTurnStop({ command: "abort", tab: holder, by: "schedule", surface: "routine-stop" });
							void this.#hostCommand(holder, { type: "agent_turn_scope", action: "stop", token }).catch(
								() => undefined,
							);
						} else if (holder && started) {
							void this.#hostCommand(holder, {
								type: "abort",
								origin: { schedule: "routine-stop" },
							}).catch(() => undefined);
						}
					},
					() => resolve({ code: SUPERVISOR_STOPPED_CODE }),
				);
			},
		};
	}

	/** A new chat in `cwd` (a bot's folder) in a background tab of the front window; its session file. */
	async #openThreadChat(cwd: string): Promise<string> {
		const win = this.#deps.outsideWindow?.();
		if (!win) throw new Error("No window to open the Slack thread's chat in.");
		const result = await this.#deps.spawnTab(win, { cwd, background: true });
		if (!result?.tabId) throw new Error("The Slack thread's chat could not be started.");
		this.#windows.set(result.tabId, win);
		// Its omp's first answer names the session file it writes (a starting tab is waited for, not refused).
		const state = await this.#hostCommand(result.tabId, { type: "get_state" }, 60_000);
		const sessionFile = state.success
			? (state.data as { sessionFile?: string | null } | undefined)?.sessionFile
			: null;
		if (!sessionFile) throw new Error("The Slack thread's chat has no session file.");
		return sessionFile;
	}

	/**
	 * The tab holding `sessionPath` (an asleep one is started), or null after the session was opened in a background
	 * tab of the front window. Rejects when there is no window to open it in, or the open fails.
	 */
	async #reach(sessionPath: string): Promise<string | null> {
		const { pool } = this.#deps;
		const owner = pool.sessionOwner(sessionPath);
		const ownerWin = owner ? this.#win(owner.tabId) : undefined;
		const tab =
			owner &&
			(ownerWin ? pool.tabsForWindow(ownerWin) : pool.controlTabs().flatMap(group => group.tabs)).find(
				entry => entry.tabId === owner.tabId,
			);
		if (tab?.status === "asleep") void pool.startTab(tab.tabId);
		if (tab) return tab.tabId;
		const win = this.#deps.outsideWindow?.();
		if (!win) throw new Error("No window to open the session in.");
		let payload: IpcSpawnTabPayload = { sessionPath, background: true };
		if (isNativeSessionId(sessionPath)) {
			const handle = await this.#deps.sessions?.wakeResume?.(sessionPath);
			if (!handle || !nativeCliResume(handle.backend, handle, sessionPath))
				throw new Error(`The session to wake is gone (${sessionPath})`);
			payload = { sessionPath, backend: handle.backend, resumeHandle: handle, background: true };
		}
		const opened = await this.#deps.spawnTab(win, payload);
		if (!opened?.tabId && !opened?.ownerTabId) throw new Error("Could not open the session to wake.");
		return null;
	}

	/** A person (not an agent) sent `tabId` a prompt: its session never closes by itself again. */
	noteUserPrompt(tabId: string): void {
		if (!this.#openerOf(tabId)) return;
		this.#userPrompted.add(tabId);
		this.control.changed();
	}

	/** The person typed a prompt to `tabId` in a window, on the phone page or on a paired device (main's word, not the text). */
	personTyped(tabId: string): void {
		void this.control.personTyped(tabId).catch(() => undefined);
	}

	/**
	 * The window that holds `tabId` answered the agent close `closeId` (its own `applyAgentView`). Only the window that
	 * owns the tab may answer for it; the core reads the answer with the next snapshot.
	 */
	answerClose(win: ClientWindow, answer: AgentCloseAnswer): void {
		if (this.#deps.pool.windowOfTab(answer.tabId) !== win) return;
		this.#closeAnswers.set(answer.tabId, { closeId: answer.closeId, outcome: answer.outcome });
		this.control.changed();
	}

	/**
	 * Tells `tabId`'s opener what main saw happen to that tab, as an `momo_report` of the tab's own: through the
	 * core's mail outbox, so an opener whose omp is not up yet gets it once it is; `id` makes a repeat one report.
	 * Nothing for a tab nobody opened.
	 */
	reportFor(tabId: string, report: { kind: "blocked"; text: string; id: string }): void {
		if (!this.#openerOf(tabId)) return;
		void this.control.run(tabId, "momo_report", report).catch(() => undefined);
	}

	/**
	 * The tab that opened `tabId`: the one this launch saw open it, else the opener the pool kept across a relaunch
	 * (its tab id, or, as tab ids are new after a relaunch, the tab now holding the opener's session file).
	 */
	#openerOf(tabId: string): string | undefined {
		const known = this.#parents.get(tabId)?.callerTabId;
		if (known) return known;
		const win = this.#win(tabId);
		const pool = this.#deps.pool;
		const info = (win ? pool.tabsForWindow(win) : pool.controlTabs().flatMap(group => group.tabs)).find(
			entry => entry.tabId === tabId,
		);
		return info ? this.#restoredOpener(info) : undefined;
	}

	#restoredOpener(info: IpcTabInfo): string | undefined {
		const { pool } = this.#deps;
		if (info.openedBy && pool.sidecarOf(info.openedBy)) return info.openedBy;
		if (!info.openedBySession) return undefined;
		return pool.sessionOwner(info.openedBySession, info.openedByDevice)?.tabId ?? undefined;
	}

	/**
	 * Opened by the control tools' `momo_session_open` (not Autopilot's child or run, not the person). After a
	 * relaunch only the pool knows the opener: an Autopilot child has none there (it nests under its run), and a run
	 * an agent started is told by the coordinator.
	 */
	#autoClosable(info: IpcTabInfo): boolean {
		if (this.#autopilotRuns.has(info.tabId) || this.#deps.isAutopilotRun?.(info.tabId)) return false;
		const parent = this.#parents.get(info.tabId);
		return parent ? parent.tag === undefined : this.#restoredOpener(info) !== undefined;
	}

	/**
	 * A running child's step and cost move inside its turn, with no busy or idle edge to push them. A work board that
	 * shows the opener's children asks for them (`agent_control_review {live: true}`, only while it is mounted in a
	 * visible window: renderer `WorkBoardOpened.tsx` `useLiveReview`); the core reads only the running children whose
	 * omp sent a step since, and pushes the list when they moved.
	 */
	async liveReview(callerTabId: string): Promise<void> {
		await this.control.runtime.liveReview(callerTabId);
	}

	/** The closed-children list main keeps (`ClosedChild`), newest last; the child's own record is replaced. */
	#recordClosed(child: ClosedChild): void {
		const { prefs } = this.#deps;
		if (!prefs.set) return;
		const rows = parseClosedChildren(prefs.get(AGENT_CLOSED_CHILDREN_PREF)).filter(
			row => row.path !== child.path || row.device !== child.device,
		);
		rows.push(child);
		this.#setClosedChildren(rows.slice(-MAX_CLOSED_CHILDREN));
	}

	/** Writes the list and tells every window and the service. */
	#setClosedChildren(rows: ClosedChild[]): void {
		const { prefs } = this.#deps;
		if (!prefs.set) return;
		prefs.set(AGENT_CLOSED_CHILDREN_PREF, rows);
		prefs.changed?.(AGENT_CLOSED_CHILDREN_PREF);
		this.control.changed();
	}

	/**
	 * Drop the closed record of every deleted session (`deleted-sessions.ts`): a deleted session never comes back, and
	 * its record kept it in its opener's family. Run on every delete and once at startup, for records a delete before
	 * this rule left behind. The core decides (it holds the fates); the rest of the list comes back to `#setClosedChildren`.
	 */
	forgetDeleted(): Promise<void> {
		if (!this.#deps.prefs.set) return Promise.resolve();
		return this.control.runtime.forgetDeleted().catch(() => undefined);
	}

	/** Execute one control host-tool call made by `callerTabId`'s main agent; `call` is the host tool call (service.ts `run`). */
	async run(
		win: ClientWindow | undefined,
		callerTabId: string,
		tool: AgentControlToolName | typeof A2UI_MCP_TOOL,
		args: unknown,
		call?: { id: string; resent?: boolean; sidecar?: SidecarLike },
	): Promise<ToolOutcome> {
		if (win) this.#windows.set(callerTabId, win);
		// Bind the actual host-tool emitter before waiting. Neither tool arguments nor a stale tab handle name it.
		const source = call?.sidecar;
		const localSession =
			(tool === "momo_session_open" || tool === "momo_session_send" || tool === "momo_session_answer") &&
			source?.processAlive &&
			!source.device &&
			!source.shared &&
			this.#deps.pool.sidecarOf(callerTabId) === source
				? this.#deps.pool.sessionFileOf(callerTabId)
				: undefined;
		const outcome = await this.control.run(
			callerTabId,
			tool,
			args,
			call && { id: call.id, resent: call.resent, localSession },
		);
		if (
			tool === "momo_session_open" ||
			tool === "momo_merge" ||
			tool === "momo_item" ||
			tool === "momo_session_stop" ||
			tool === "momo_autopilot"
		)
			void this.control.runtime.afterRun(callerTabId).catch(() => undefined);
		return outcome;
	}

	/** The host took the result of host call `callId`: its record may be forgotten in time (`CallJournal.acknowledge`). */
	acknowledge(callId: string): void {
		void this.control.runtime.acknowledge(callId).catch(() => undefined);
	}

	/**
	 * One control tool call by a process outside Momo (the control socket): the same service, rules and cards as
	 * `run`, with the caller standing in for a tab (`outsideCaller`). It acts through the app's front window.
	 */
	async runSocketCaller(caller: OutsideCaller, tool: string, args: unknown): Promise<ToolOutcome> {
		if (!isAgentControlTool(tool) && tool !== A2UI_MCP_TOOL)
			return { text: `There is no Momo control tool "${tool}".`, isError: true };
		if (caller.localSession) {
			const sidecar = this.#deps.pool.sidecarOf(caller.id);
			const win = this.#win(caller.id);
			if (
				!sidecar ||
				sidecar.shared ||
				sidecar.device ||
				this.#deps.pool.sessionFileOf(caller.id) !== caller.localSession
			)
				return { text: "This session lease has expired.", isError: true };
			return this.run(win, caller.id, tool, args, { id: randomUUID(), sidecar });
		}
		const entered = this.#enterOutside(caller);
		if (entered) return { text: entered, isError: true };
		return this.control.run(caller.id, tool, args);
	}

	/** The open session `name` names for an outside caller, by the tools' own name rules (hidden refused). */
	async resolveSocketCaller(caller: OutsideCaller, name: string): Promise<SessionStatus> {
		const entered = this.#enterOutside(caller);
		if (entered) throw new Error(entered);
		return this.control.openTarget(caller.id, name);
	}

	/**
	 * What the control socket may say of `name` for an outside caller, read only (nothing opened or joined): the tab
	 * that holds it, or why it is refused. No name: only whether the control tools are on.
	 */
	async lookupSocketCaller(caller: OutsideCaller, name?: string): Promise<unknown> {
		if (name === undefined) return this.control.lookupTarget(caller.id);
		const entered = this.#enterOutside(caller);
		if (entered) throw new Error(entered);
		return this.control.lookupTarget(caller.id, name);
	}

	/** Visible tabs at this pool edge, before a later activity can change them. */
	controlTabs(): ControlTabSnapshot[] {
		const tabs: ControlTabSnapshot[] = [];
		for (const tab of this.#hostTabs()) {
			if (tab.hidden) continue;
			tabs.push({
				tabId: tab.tabId,
				title: tab.title,
				status: tab.status,
				busy: tab.busy,
				hidden: tab.hidden,
				resuming: tab.resuming === true,
				hasAsk: tab.asks.length > 0,
			});
		}
		return tabs;
	}

	onOutsideMail(listener: (callerId: string, text: string) => void): () => void {
		this.#outsideMail.add(listener);
		return () => this.#outsideMail.delete(listener);
	}

	/** The caller's connection closed: it no longer acts or hears; the sessions it opened stay open. */
	releaseSocketCaller(caller: OutsideCaller): void {
		if (caller.localSession) return;
		this.#outside.delete(caller.id);
		this.#windows.delete(caller.id);
		this.#outsideCards.delete(caller.id);
		this.control.changed();
	}

	/** Bind an outside caller to the front window; the refusal's text when there is none. */
	#enterOutside(caller: OutsideCaller): string | null {
		if (caller.localSession)
			return this.#deps.pool.sessionFileOf(caller.id) === caller.localSession
				? null
				: "This session lease has expired.";
		const win = this.#deps.outsideWindow?.();
		if (!win || win.isDestroyed())
			return "Momo has no window open. Open one (click its Dock or tray icon) and try again.";
		this.#outside.set(caller.id, caller);
		this.#windows.set(caller.id, win);
		return null;
	}

	/** The work board's opened-session rows: the list of sessions this one opened (read-only; the agent lands them with tools). */
	async review(win: ClientWindow, callerTabId: string): Promise<AgentReviewResult> {
		// A window viewing the tab (a phone) asks too; the owner stays the one its tools answer through.
		if (!this.#deps.pool.windowOfTab(callerTabId)) this.#windows.set(callerTabId, win);
		return this.control.runtime.review(callerTabId);
	}

	/** What the sessions this one opened changed (the work board's "Changed" row; read-only). */
	async familyEdits(win: ClientWindow, callerTabId: string, since?: number): Promise<FamilyEdits> {
		if (!this.#deps.pool.windowOfTab(callerTabId)) this.#windows.set(callerTabId, win);
		return this.control.runtime.familyEdits(callerTabId, since);
	}

	/**
	 * To every window showing the opener: its owner and a phone viewing it. A viewer's tab list never holds the
	 * children (they are tabs of the window that opened them), so these rows are all it knows of them: without
	 * them its work strip said nothing while the children worked.
	 */
	#reviewSent(callerTabId: string, review: AgentReviewResult): void {
		const showing = this.#deps.pool.windowsShowingTab(callerTabId);
		const own = this.#win(callerTabId);
		for (const win of own && !showing.includes(own) ? [own, ...showing] : showing)
			if (!win.isDestroyed())
				win.webContents.send(AGENT_CONTROL_REVIEW, { tabId: callerTabId, ...review } satisfies AgentReviewEvent);
		this.#deps.reviewSent?.(callerTabId, review);
	}

	/** The window a tab's calls go through: the one remembered for it, else the window that owns it (any window). */
	#win(tabId: string): ClientWindow | undefined {
		const remembered = this.#windows.get(tabId);
		if (remembered && !remembered.isDestroyed()) return remembered;
		const owner = this.#deps.pool.windowOfTab(tabId);
		return owner && !owner.isDestroyed() ? owner : undefined;
	}

	#sidecar(tabId: string): SidecarLike {
		const sidecar = this.#deps.pool.sidecarOf(tabId);
		if (!sidecar) throw new Error("That session's process is gone.");
		return sidecar;
	}

	#hiddenPaths(): Set<string> {
		return agentHiddenPaths(this.#deps.prefs.get(AGENT_HIDDEN_PREFS_KEY));
	}

	/**
	 * Every open tab of the app once, in the pool's order, with the window it is in (any window). One read of the pool
	 * (`controlTabs`): the core asks for this on every answer and push, and each read waits on main's thread.
	 */
	#hostTabs(): HostTab[] {
		const hidden = this.#hiddenPaths();
		const seen = new Set<string>();
		const tabs: HostTab[] = [];
		for (const { windowId, tabs: rows, asks: open } of this.#deps.pool.controlTabs()) {
			for (const row of rows) {
				if (seen.has(row.tabId)) continue;
				seen.add(row.tabId);
				const asks = open
					.filter(entry => entry.tabId === row.tabId && !entry.signIn && askOf(entry.request))
					.map(entry => ({ id: entry.request.id, request: entry.request }));
				const opener = this.#parents.get(row.tabId)?.callerTabId ?? this.#restoredOpener(row);
				tabs.push({
					...this.#controlTab(row, asks, hidden),
					window: String(windowId),
					...(opener ? { opener } : {}),
				});
			}
		}
		return tabs;
	}

	/**
	 * Resolves a verified single-backend native delete owner for `sessionPath` from a tab snapshot and/or its live
	 * sidecar, falling back to synthesizing `{ backend, resumeHandle }` only when `sessionPath` is a valid native
	 * session id and the tab/sidecar itself carries a verified non-OMP `backend`.
	 */
	#nativeOwnerOf(
		sessionPath: string | null | undefined,
		info?: { backend?: IpcAgentBackendId; resumeHandle?: unknown } | null,
		sidecar?: { backend?: IpcAgentBackendId; resumeHandle?: unknown } | null,
	): VerifiedNativeSessionOwner | null {
		if (!sessionPath) return null;
		const direct = parseNativeSessionOwner(sessionPath, info) ?? parseNativeSessionOwner(sessionPath, sidecar);
		if (direct) return direct;
		const backend = parseIpcAgentBackendId(info?.backend ?? sidecar?.backend);
		if (!backend || backend.kind === "omp") return null;
		return parseNativeSessionOwner(sessionPath, {
			backend,
			resumeHandle: { backend, nativeId: sessionPath },
		});
	}

	#controlTab(row: ControlTabInfo, asks: ControlAsk[], hidden: Set<string>): ControlTab {
		const { facts, formerIds, hasDraft, owner, ...info } = row;
		const autoClosable = this.#autoClosable(info);
		const sidecar = this.#deps.pool.sidecarOf(info.tabId);
		const nativeOwner = this.#nativeOwnerOf(info.sessionPath, info, sidecar);
		// A paired web page's tab: what its page last said about unsaved Files edits in it (never assumed clean).
		const webEdits =
			owner && isWebWindow(owner.webContents.id)
				? this.#deps.fileEdits.edits(owner.webContents.id, info.tabId)
				: undefined;
		return {
			tabId: info.tabId,
			// Until stock names an opened session, it reads as the work it was opened for (`IpcTabInfo.task`).
			title: info.title || info.task || "",
			cwd: info.cwd,
			...(info.backend && { backend: info.backend }),
			...(nativeOwner && { nativeHandle: nativeOwner.resumeHandle }),
			...(info.botChatId && { botChatId: info.botChatId }),
			...(info.device ? { device: info.device, deviceName: this.#deps.deviceName(info.device) } : {}),
			status: info.status,
			...(sidecar?.statusPayload?.sessionHeld ? { sessionHeld: true } : {}),
			...(sidecar?.shared === true ? { viewing: true as const } : {}),
			...(sidecar?.laneTab && !info.device && !sidecar.shared ? { laneTab: sidecar.laneTab } : {}),
			...(sidecar?.processTag
				? { processTag: sidecar.processTag, ...(sidecar.pid !== undefined ? { ompPid: sidecar.pid } : {}) }
				: {}),
			...(info.message && (info.status === "error" || info.status === "exited") ? { failure: info.message } : {}),
			// A paired tab's link dropped and is being made again: no exit (the remote sidecar's own status).
			...(info.device && sidecar?.statusPayload?.reconnecting === true ? { reconnecting: true as const } : {}),
			...(info.status === "starting" && (info.queued || info.slow)
				? { startWait: info.queued ? ("queued" as const) : ("slow" as const) }
				: {}),
			busy: facts?.busy === true,
			...(info.resuming ? { resuming: true } : {}),
			...(info.cutOff ? { cutOff: info.cutOff } : {}),
			asks,
			hidden: !info.device && typeof info.sessionPath === "string" && hidden.has(info.sessionPath),
			...(info.worktree ? { worktree: info.worktree } : {}),
			...(info.sessionPath ? { sessionPath: info.sessionPath } : {}),
			...(info.openedBySession ? { openedBySession: info.openedBySession } : {}),
			...(info.task ? { task: info.task } : {}),
			...(info.lastRun ? { lastRun: info.lastRun } : {}),
			...(info.closeTurn ? { closeTurn: info.closeTurn } : {}),
			autoClosable,
			...(autoClosable && !this.#parents.has(info.tabId) ? { restored: true } : {}),
			looked: info.active === true || info.visible === true || (info.viewerCount ?? 0) > 0,
			userTouched: this.#userPrompted.has(info.tabId) || hasDraft,
			...(row.sessionMoved ? { sessionMoved: true } : {}),
			...(hasDraft ? { drafting: true } : {}),
			...(facts?.runningSince !== undefined ? { busySince: facts.runningSince } : {}),
			...(formerIds.length > 0 ? { formerIds: [...formerIds] } : {}),
			...(webEdits ? { webEdits } : {}),
			...(this.#closeAnswers.has(info.tabId) ? { closeAnswer: this.#closeAnswers.get(info.tabId) } : {}),
			...this.#hostOpen(info),
			...(info.settling ? { settling: true } : {}),
			...(info.retrySaga
				? {
						retrySaga: {
							attempt: info.retrySaga.attempt,
							maxAttempts: info.retrySaga.maxAttempts,
							errorMessage: info.retrySaga.errorMessage,
						},
					}
				: {}),
			...(info.scheduledRetry ? { scheduledRetry: info.scheduledRetry } : {}),
			...(info.awaitingConnection ? { awaitingConnection: true } : {}),
		};
	}

	/**
	 * A tab here a relaunch restored and nobody showed since (`asleep`) runs no omp, yet its paired host may run the
	 * session in a tab of its own: who holds it there and what that tab does, from the host's summary every row reads.
	 */
	#hostOpen(info: IpcTabInfo): { hostOpen: OpenElsewhere } | undefined {
		if (info.status !== "asleep" || !info.device || !info.sessionPath) return undefined;
		const summary = this.#deps.summaries?.(info.device)?.sessions.find(row => row.sessionPath === info.sessionPath);
		const work = summary ? summaryWork(summary) : undefined;
		if (!summary || !work) return undefined;
		return { hostOpen: { ...(summary.openFor ? { holder: summary.openFor } : {}), work } };
	}

	/** A paired host's folder as typed, or this computer's resolved against the caller's. */
	async #folder(caller: { cwd: string; device?: string }, folder: string | undefined): Promise<string> {
		if (!folder) return caller.cwd;
		if (caller.device) {
			const absolute = absoluteSessionFolder(folder, caller.device);
			if (absolute !== undefined) return absolute;
			if (/^(?:[\\/]|[a-zA-Z]:)/.test(folder)) throw new Error(`Not an absolute session folder: "${folder}".`);
			return posix.join(caller.cwd, folder);
		}
		const target = isAbsolute(folder) ? folder : resolve(caller.cwd, folder);
		if (!(await localPathIs(target, "directory"))) throw new Error(`"${target}" is not a folder on this computer.`);
		return target;
	}

	async #spawn(
		callerTabId: string,
		request: SpawnRequest,
	): Promise<{ tabId: string; worktree?: IpcTabWorktree; prepared?: string }> {
		let win = this.#win(callerTabId);
		if (!win) {
			const lane = this.#deps.pool.sidecarOf(callerTabId);
			if (lane?.processAlive && !lane.device && !lane.shared)
				win = this.#deps.outsideWindow?.() ?? (await this.#deps.spawnWindow?.()) ?? undefined;
			if (!win || win.isDestroyed()) throw new Error("This session's window is gone.");
		}
		// A caller outside Momo runs on this computer and has no tab: its folder is where it was started.
		const outside = this.#outside.get(callerTabId);
		const caller = outside ? { cwd: outside.cwd, device: undefined } : this.#sidecar(callerTabId);
		// `device` absent: the caller's own machine; null: this computer; an id: that paired host.
		const device = request.device === undefined ? caller.device : (request.device ?? undefined);
		const elsewhere = device !== caller.device;
		const workerRoute = await this.#workerRoute(callerTabId, device, request.workerRoute);
		// Another machine's folder is never resolved against the caller's: an absolute path, or that machine's default workspace.
		const cwd = request.sessionPath
			? undefined
			: elsewhere
				? absoluteSessionFolder(request.folder, device)
				: await this.#folder(caller, request.folder);
		if (elsewhere && request.folder && cwd === undefined)
			throw new Error(`On another device the folder must be absolute (got "${request.folder}").`);
		if (elsewhere && request.worktree && cwd === undefined)
			throw new Error(
				"A worktree on another device needs that device's repository: pass its absolute folder (the checkout to branch from).",
			);
		// The backend the core's pre-flight checked: nothing (an item reserved, a branch or worktree made, a tab) is made
		// when this computer, or the paired host, would start the child on another one now.
		// The tab itself is opened on it (`spawnTab`'s `backend`; a paired host refuses an accept or open for another).
		if (request.backend) {
			const now = device ? await this.#hostBackend(device, workerRoute) : this.#deps.workerBackend?.(workerRoute);
			if (!ipcBackendsEqual(now, request.backend)) throw new BackendChanged();
		}
		let reservedTabId: string | undefined;
		if (request.itemOpen) {
			if (outside || caller.device) throw new Error("Only a local board chat can assign this item.");
			reservedTabId = device ? `item-${request.itemOpen.effectKey}` : nextSnowflake();
			if (device) {
				const accepted = await this.#remote().request(device, "host.item.accept", {
					effect: request.itemOpen,
					...(workerRoute ? { workerRoute } : {}),
					...(request.backend ? { backend: request.backend } : {}),
				});
				if (typeof accepted === "object" && accepted !== null && "backendChanged" in accepted)
					throw new BackendChanged();
				if (accepted !== true) throw new Error("The worker host did not acknowledge the item reservation.");
			}
			if (!(await this.control.acceptItemOpen(callerTabId, request.itemOpen, reservedTabId)))
				throw new Error("This managed open was already accepted. No second worker was started.");
		}
		let worktree: IpcTabWorktree | undefined;
		let prepared: string | null = null;
		if (request.worktree && cwd !== undefined) {
			const slug = `agent-${request.itemOpen?.effectKey.slice(0, 8) ?? Math.random().toString(36).slice(2, 8)}`;
			const { branchPrefix, name } = splitBranch(request.worktree.branch, slug);
			const input = { name, baseCwd: cwd, baseRef: request.worktree.base ?? null, branchPrefix } as const;
			// The worktree is made on the computer the new session runs on: the caller's own through its tab,
			// another one without a tab of the caller there.
			const made =
				elsewhere || outside
					? await this.#worktreeOn(device, input, request.itemOpen && device ? reservedTabId : undefined).catch(
							(error: unknown) => {
								throw new Error(
									`Creating the worktree failed: ${error instanceof Error ? error.message : String(error)}`,
								);
							},
						)
					: await this.#worktreeThroughCaller(win, this.#sidecar(callerTabId), callerTabId, input);
			worktree = { name, branch: made.branch, baseCwd: made.baseCwd, path: made.path };
			prepared = describePreparation(made);
		}
		const target = worktree?.path ?? cwd;
		const result = await this.#deps.spawnTab(
			win,
			{
				...(target !== undefined ? { cwd: target } : {}),
				...(request.sessionPath ? { sessionPath: request.sessionPath } : {}),
				...(request.restoreSaved ? { restoreSaved: true as const } : {}),
				...(worktree ? { worktree } : {}),
				...(device ? { device } : {}),
				...(request.task ? { task: request.task } : {}),
				...(workerRoute ? { workerRoute, role: workerRoute.role ?? "worker" } : {}),
				...(request.backend ? { backend: request.backend } : {}),
				// An agent opens it, so it stays off the person's top tab strip until shown (`show`, a click), even a
				// join's view of a session held elsewhere, which nests under nobody (#162).
				background: true,
			},
			request.join || request.tag || outside ? undefined : callerTabId,
			reservedTabId,
		);
		if (!result?.tabId) {
			// A paired managed tab's missing reply does not prove its host never opened the worktree.
			if (worktree && !(request.itemOpen && device)) {
				const made = worktree;
				await this.#git<WorktreeRemoval>(device, GIT_METHODS.discardWorktree, { worktree: gitRef(made) }, () =>
					discardOpenedWorktree(made, { openFolders: sessionOpenFolders }),
				).catch(() => null);
			}
			if (result?.refusal === "folder-missing")
				throw new SessionFolderMissing(result.folder ?? "", result.saved ?? null);
			throw new Error("The new session could not be started.");
		}
		this.#windows.set(result.tabId, win);
		// A worktree made on this computer for this child is the child's: written down by the worktree itself.
		if (worktree && !device && !request.join)
			await this.#deps.workerWorktrees?.made(worktree.path, result.tabId).catch(() => undefined);
		if (request.task) {
			this.#opening.set(result.tabId, { since: Date.now() });
			this.#deps.openingChanged?.();
		}
		// A view of a tab that holds the session elsewhere stays whoever's it was: no parent, no opener.
		if (request.join) return { tabId: result.tabId };
		this.#parents.set(result.tabId, { callerTabId, ...(request.tag ? { tag: request.tag } : {}) });
		return { tabId: result.tabId, ...(worktree ? { worktree } : {}), ...(prepared ? { prepared } : {}) };
	}

	async #worktreeThroughCaller(
		win: ClientWindow,
		caller: SidecarLike,
		callerTabId: string,
		input: WorktreeInput,
	): Promise<RpcWorktreeCreateResult> {
		const response = await this.#deps.dispatch(
			win,
			caller,
			callerTabId,
			{ type: "worktree_create", ...input },
			WORKTREE_COMMAND_BUDGETS_MS.worktree_create,
		);
		if (!response.success) throw new Error(`Creating the worktree failed: ${response.error ?? "unknown error"}`);
		return response.data as RpcWorktreeCreateResult;
	}

	/** A worktree on `device` (a paired host, or this computer when undefined) for a caller running elsewhere. */
	async #worktreeOn(
		device: string | undefined,
		input: WorktreeInput,
		itemTab?: string,
	): Promise<RpcWorktreeCreateResult> {
		if (!device) return createWorktree(input.baseCwd, input);
		const reply = await this.#remote().request<unknown>(
			device,
			itemTab ? "host.item.worktree" : GIT_METHODS.worktreeCreate,
			itemTab ? { ...input, itemTab } : input,
			WORKTREE_COMMAND_BUDGETS_MS.worktree_create,
		);
		const parsed = WorktreeCreateReply.safeParse(reply);
		if (!parsed.success) throw new Error("The device answered the worktree request with something unreadable.");
		return parsed.data as RpcWorktreeCreateResult;
	}

	#remote(): NonNullable<AgentControlHostDeps["remote"]> {
		const remote = this.#deps.remote;
		if (!remote) throw new Error("Paired devices are not available here.");
		return remote;
	}

	/** Git on the computer a session's worktree is on: this one's own, or the paired host's (`host.git.*`). */
	async #git<T>(
		device: string | undefined,
		method: string,
		params: object,
		local: () => Promise<T>,
		extraMs = 0,
	): Promise<T> {
		return device ? this.#remote().request<T>(device, method, params, GIT_REQUEST_TIMEOUT_MS + extraMs) : local();
	}

	/**
	 * `Autopilot.handleCommand` for one tab, as the Autopilot screen sends it; a failure throws its readable message.
	 * A paired host's tab goes through its own link: that host's coordinator answers (`LocalHostServices`), so a run
	 * of a host folder is the host's (worktree, guard, shipping, restart) and its start counts against this device's
	 * daily requests there.
	 */
	async #autopilotCommand(
		win: ClientWindow,
		tabId: string,
		command: { type: "get_autopilot" } | ({ type: "set_autopilot" } & AutopilotAction),
	): Promise<AutopilotStatus & { tabId?: string; sessionPath?: string }> {
		const autopilot = this.#deps.autopilot;
		if (!autopilot) throw new Error("Autopilot is not available here.");
		const sidecar = this.#sidecar(tabId);
		const response = sidecar.device
			? await this.#deps.dispatch(
					win,
					sidecar,
					tabId,
					command as RpcCommand,
					// A start makes the worktree and waits for the run's omp on the host.
					command.type === "set_autopilot" ? MAX_RPC_COMMAND_TIMEOUT_MS : undefined,
				)
			: await autopilot.command(win, sidecar, tabId, command);
		if (!response.success) throw new Error(response.error ?? "Autopilot refused.");
		return response.data as AutopilotStatus;
	}

	#autopilotSource(): AutopilotSource | undefined {
		const deps = this.#deps;
		const autopilot = deps.autopilot;
		if (!autopilot) return undefined;
		const winFor = (tabId: string): ClientWindow => {
			const win = this.#win(tabId) ?? [...this.#windows.values()][0];
			if (!win) throw new Error("That session's window is gone.");
			return win;
		};
		return {
			plan: async sourceTabId => {
				// The folder's repository's default branch, read by the coordinator of the computer it is on.
				const idle = await this.#autopilotCommand(winFor(sourceTabId), sourceTabId, { type: "get_autopilot" });
				return { defaultBranch: idle.branches?.defaultBranch ?? null };
			},
			start: async (callerTabId, sourceTabId, options) => {
				const win = winFor(callerTabId);
				const device = this.#sidecar(sourceTabId).device;
				const started = await this.#autopilotCommand(win, sourceTabId, {
					type: "set_autopilot",
					action: "start",
					...options,
				});
				let tabId = started.tabId;
				if (!tabId) throw new Error("Autopilot named no session for the run.");
				// The run is a tab of the host; here it is that session, opened as a view of the host's tab (one omp).
				if (device) {
					const host = deps.deviceName(device);
					if (!started.sessionPath)
						throw new Error(
							`The run started on ${host}, but its session file is unknown, so it cannot be shown here.`,
						);
					const shown = await deps.spawnTab(win, { device, sessionPath: started.sessionPath, background: true });
					if (!shown?.tabId)
						throw new Error(`The run started on ${host}, but its session could not be opened here.`);
					tabId = shown.tabId;
				}
				// The run is the caller's child like a session it opened: family nesting, the review queue, stop without a card.
				this.#windows.set(tabId, win);
				this.#parents.set(tabId, { callerTabId });
				this.#autopilotRuns.add(tabId);
				if (!isOutside(callerTabId)) deps.pool.setTabOpener(tabId, callerTabId);
				return { ...started, tabId };
			},
			status: tabId => this.#autopilotCommand(winFor(tabId), tabId, { type: "get_autopilot" }),
			stop: (tabId, now) =>
				this.#autopilotCommand(winFor(tabId), tabId, { type: "set_autopilot", action: now ? "abort" : "stop" }),
		};
	}

	/** The control tools at all (Settings › Tools & extensions): the control socket's terminals keep to it too. */
	controlEnabled(): boolean {
		return this.#controlEnabled();
	}

	/** The control tools at all (Settings › Tools & extensions). */
	#controlEnabled(): boolean {
		return agentControlEnabled(this.#deps.prefs.get(AGENT_CONTROL_PREF));
	}

	/** Agents may approve a tool for the owner: full control, or the approve switch. */
	#approveEnabled(): boolean {
		const { prefs } = this.#deps;
		return (
			agentControlFullEnabled(prefs.get(AGENT_CONTROL_FULL_PREF)) ||
			agentControlApproveEnabled(prefs.get(AGENT_CONTROL_APPROVE_PREF))
		);
	}

	async cleanupBotSession(session: string, device: string | undefined, release: boolean): Promise<void> {
		const deps = this.#deps;
		const closed = parseClosedChildren(deps.prefs.get(AGENT_CLOSED_CHILDREN_PREF));
		const saved = closed.find(
			row => row.device === device && (row.path === session || row.tabIds?.includes(session)),
		);
		const allDeviceTabs = () =>
			deps.pool
				.controlTabs()
				.flatMap(group => group.tabs)
				.filter(row => row.device === device);
		const liveBySession = allDeviceTabs().filter(row => row.sessionPath === session);
		const path =
			session.endsWith(".jsonl") || session.startsWith("momo-journal:") || liveBySession.length > 0
				? session
				: release
					? saved?.path
					: undefined;
		const matches = () =>
			allDeviceTabs().filter(row =>
				path ? row.sessionPath === path : row.tabId === session || (release && row.formerIds.includes(session)),
			);
		const rows = matches();
		if (!release && path && deletedSessions().has(path, device)) return;
		if (release) {
			for (const id of new Set(rows.map(row => row.tabId))) {
				deps.pool.setTabOpener(id, null);
				this.#parents.delete(id);
			}
			const files = new Set(rows.map(row => row.sessionPath));
			const kept = closed.filter(row => row !== saved && !(row.device === device && files.has(row.path)));
			if (kept.length !== closed.length) {
				if (!deps.prefs.set) throw new Error("Cannot save the released session's sidebar family.");
				this.#setClosedChildren(kept);
			} else if (rows.length) this.control.changed();
			return;
		}
		if (!path && !rows.length) return;
		if (device && !deps.remote?.hosts().some(host => host.deviceId === device && host.state === "online"))
			throw codedError("remote_offline", `Paired computer ${deps.deviceName(device)} (${device}) is offline.`);
		if (path) {
			const nativeTarget =
				rows
					.map(row => this.#nativeOwnerOf(path, row, deps.pool.sidecarOf(row.tabId)))
					.find((owner): owner is VerifiedNativeSessionOwner => owner !== null) ?? undefined;
			await deps.stopSessionTurns(path, device, !!device);
			if (nativeTarget) await deps.deleteSession(path, device, !!device, nativeTarget);
			else await deps.deleteSession(path, device, !!device);
			return;
		}
		if (device || rows.some(row => row.sessionPath))
			throw new Error(`Cannot verify worker ${session} without its saved session path.`);
		await deps.pool.stopTabTurns(session);
		const win = deps.pool.windowOfTab(session);
		if (!win) {
			if (!matches().length) return;
			throw new Error(`Session ${session} no longer has an identifiable tab.`);
		}
		// Its first file can arrive during the worktree-policy read. Only its recorded path may delete that file.
		const removed = await deps.releaseTab(
			win,
			session,
			deps.fileEdits.target(win.webContents.id) ?? undefined,
			undefined,
			() => matches().some(row => !row.sessionPath && !row.facts?.busy && !row.compacting),
		);
		if (!removed && matches().length)
			throw new Error(`Could not close unsaved session ${session}; refresh its saved identity.`);
		await deps.pool.whenTabExited(session);
	}

	#host(): AgentControlHost {
		const deps = this.#deps;
		return {
			enabled: () => this.#controlEnabled(),
			fullEnabled: () => agentControlFullEnabled(deps.prefs.get(AGENT_CONTROL_FULL_PREF)),
			approveEnabled: () => this.#approveEnabled(),
			summaries: device => deps.summaries?.(device)?.sessions ?? [],
			manageEnabled: () =>
				agentControlFullEnabled(deps.prefs.get(AGENT_CONTROL_FULL_PREF)) ||
				agentControlManageEnabled(deps.prefs.get(AGENT_CONTROL_MANAGE_PREF)),
			checkoutPeers: tabId => deps.checkoutPeers?.(tabId) ?? [],
			parentTag: tabId => this.#parents.get(tabId)?.tag,
			// What the receiver's bridge answers: the core keeps the report until the receiver's journal holds it
			// (`mail-outbox`) and sends it again to whatever omp holds the receiver's session next.
			mail: async (tabId, content, details, delivery) => {
				// A report to a caller outside Momo goes to its event stream (the control socket), not into a session.
				if (isOutside(tabId)) {
					const text =
						typeof content === "string"
							? content
							: content.flatMap(block => (block.type === "text" ? [block.text] : [])).join("\n");
					for (const listener of this.#outsideMail) listener(tabId, text);
					return undefined;
				}
				return this.#sendMail(tabId, content, details, delivery);
			},
			land: (tabId, name, bytes) => this.#land(tabId, name, bytes),
			sentMarks: async (tabId, marks) => {
				const response = await this.#hostCommand(
					tabId,
					{ type: "agent_control_sent", marks },
					SENT_MARKS_TIMEOUT_MS,
				);
				const data = response.success ? (response.data as Partial<SentAnswer> | undefined) : undefined;
				return typeof data?.instance === "string" && Array.isArray(data.journaled)
					? { instance: data.instance, journaled: data.journaled.filter(mark => typeof mark === "string") }
					: null;
			},
			reviewChanged: parentTabId => void this.control.runtime.pushReview(parentTabId).catch(() => undefined),
			tabs: () => this.#hostTabs(),
			outsideCallers: () =>
				Object.fromEntries(
					[...this.#outside].map(([id, caller]) => [
						id,
						{
							tabId: caller.id,
							title: caller.title,
							cwd: caller.cwd,
							status: "ready",
							busy: false,
							asks: [],
							hidden: false,
						} satisfies ControlTab,
					]),
				),
			outsideWindow: () => {
				const win = deps.outsideWindow?.();
				return win && !win.isDestroyed() ? String(win.webContents.id) : undefined;
			},
			devices: () =>
				(deps.remote?.hosts() ?? []).map(host => ({ id: host.deviceId, name: host.name, state: host.state })),
			stored: async (device, query) => {
				const hidden = this.#hiddenPaths();
				let rows: AgentSessionRow[];
				let matches: SessionContentMatch[] | null = null;
				if (device) {
					const remote = deps.remote;
					if (!remote) throw new Error("Paired devices are not available here.");
					// The agents' list (`agent-session-list.ts`): the host marks what its user hid from agents.
					const answer = await remote.request<unknown>(device, "sessions.list", {
						scope: "global",
						forAgents: true,
					});
					rows = agentSessionRows(answer, deps.deviceName(device)).map(row => ({ ...row, device }));
					if (query)
						matches = await remote.request<SessionContentMatch[]>(device, "sessions.search", {
							query,
							forAgents: true,
							scope: "global",
						});
				} else {
					const sessions = deps.sessions;
					if (!sessions) throw new Error("Stored sessions are not available here.");
					// An index that has read nothing cannot vouch for a session open here: an error, so the listing is partial.
					const known = sessions.listStored ? await sessions.listStored(hidden) : await sessions.list();
					if (known === null)
						throw new Error("This computer has not read its saved sessions yet; try again in a moment.");
					rows = known;
					if (query)
						matches = await sessions.search(
							query,
							rows.filter(row => !row.agentHidden && !hidden.has(row.path)).map(row => row.path),
							hidden,
						);
				}
				const snippets = new Map((matches ?? []).map(match => [match.path, match.snippet]));
				const needle = query?.toLowerCase();
				// Where a row no tab here holds is open, who holds it and what that tab does, from the summaries of the
				// computer it runs on: on the paired host, its own list (`heldOnHost`) and its summaries (unknown from an
				// older host or offline); here, a tab this computer runs for a paired device.
				const summaries = deps.summaries?.(device) ?? null;
				const summaryOf = new Map(summaries?.sessions.map(session => [session.sessionPath, session]));
				const elsewhere = (row: SessionInfo): OpenElsewhere | undefined => {
					const summary = summaryOf.get(row.path);
					if (device) {
						if (!row.heldOnHost && !summary) return undefined;
						const work = summary ? summaryWork(summary) : summaries ? "idle" : undefined;
						return { ...(summary?.openFor ? { holder: summary.openFor } : {}), ...(work ? { work } : {}) };
					}
					if (!summary?.openFor) return undefined;
					const work = summaryWork(summary);
					return { holder: summary.openFor, ...(work ? { work } : {}) };
				};
				return rows.flatMap(row => {
					const named =
						needle !== undefined && `${row.title ?? ""} ${row.firstMessage}`.toLowerCase().includes(needle);
					// A row its host hid from agents never matches a search: a hit would tell what it holds.
					const isHidden = row.agentHidden === true || (!device && hidden.has(row.path));
					if (matches && (isHidden || (!snippets.has(row.path) && !named))) return [];
					const tab = deps.pool.sessionOwner(row.path, device)?.tabId;
					const open = tab ? undefined : elsewhere(row);
					const snippet = snippets.get(row.path);
					return [
						{
							id: row.id,
							path: row.path,
							title: row.title ?? "",
							firstMessage: row.firstMessage,
							cwd: row.cwd,
							...(row.botChatId ? { botChatId: row.botChatId } : {}),
							modified: row.modified,
							messages: row.messageCount,
							status: row.status,
							hidden: isHidden,
							...(device ? { device, deviceName: deps.deviceName(device) } : {}),
							...(tab ? { tabId: tab } : open ? { elsewhere: open } : {}),
							...(snippet ? { snippet } : {}),
						},
					];
				});
			},
			storedMessages: session => {
				if (session.device) {
					const remote = deps.remote;
					if (!remote) return Promise.reject(new Error("Paired devices are not available here."));
					return remote.request<AgentMessage[]>(session.device, "sessions.messages", {
						sessionPath: session.path,
					});
				}
				const sessions = deps.sessions;
				if (!sessions) return Promise.reject(new Error("Stored sessions are not available here."));
				return sessions.read(session.path, this.#hiddenPaths());
			},
			sessionPace: async session => {
				try {
					if (session.device) {
						const remote = deps.remote;
						if (!remote) return undefined;
						const pace = await remote.request<Pace | null>(session.device, "sessions.pace", {
							sessionPath: session.path,
						});
						return pace ?? undefined;
					}
					return await deps.sessions?.pace?.(session.path);
				} catch {
					return undefined;
				}
			},
			command: (tabId, command, timeoutMs) => {
				const win = this.#win(tabId) ?? [...this.#windows.values()][0];
				const sidecar = deps.pool.sidecarOf(tabId);
				if (!win || !sidecar)
					return Promise.resolve({
						type: "response",
						success: false,
						error: "That session is gone.",
					} as RpcResponse);
				const delegated = command.type === "prompt" || command.type === "set_goal" ? command.message : undefined;
				if (delegated) deps.pool.delegatedPrompt(tabId, delegated);
				const sent = deps.dispatch(win, sidecar, tabId, command, timeoutMs);
				if (delegated) {
					const revoke = () => deps.pool.delegatedPrompt(tabId, delegated, true);
					void sent.then(response => {
						if (
							!response.success ||
							(command.type === "set_goal" &&
								response.data &&
								typeof response.data === "object" &&
								"promptSkipped" in response.data &&
								response.data.promptSkipped === true)
						)
							revoke();
					}, revoke);
				}
				const opening = this.#opening.get(tabId);
				if (opening && (command.type === "prompt" || command.type === "set_goal"))
					void sent.then(
						() => {
							opening.prompted = Date.now();
							this.#deps.openingChanged?.();
						},
						() => {
							this.#opening.delete(tabId);
							this.#deps.openingChanged?.();
						},
					);
				return sent;
			},
			endWorkerProcesses: async (tab, lane, tag, session) => {
				const source = deps.pool.sidecarOf(tab);
				if (
					!source ||
					source.shared ||
					source.device ||
					source.laneTab !== lane ||
					(session && deps.pool.sessionFileOf(tab) !== session)
				)
					return false;
				return (await source.endWorkerProcesses?.(tag)) === true;
			},
			itemHostReady: async device => (await this.#remote().request(device, "host.item.fence", {})) === 1,
			itemHostBackend: async (device, caller, route) =>
				this.#hostBackend(device, caller ? await this.#workerRoute(caller, device, route) : undefined),
			checkPeerItem: async ask => (await deps.remote?.checkPeerItem?.(ask)) === true,
			// The owner's core fetches a paired worker's result part by part; the host's core checks its receipt,
			// worktree and path, this one the dispatch, size and SHA-256.
			recallPairedArtifact: async ({ device, tab, path, offset, length }) =>
				ItemArtifactPart.parse(
					await this.#remote().request(
						device,
						"host.item.artifact",
						{ itemTab: tab, path, offset, length },
						ARTIFACT_READ_TIMEOUT_MS,
					),
				),
			spawn: (callerTabId, request) => this.#spawn(callerTabId, request),
			spawnBackend: async (caller, route) =>
				this.#deps.workerBackend?.(await this.#workerRoute(caller, undefined, route)) ?? null,
			autopilot: this.#autopilotSource(),
			start: tabId => void deps.pool.startTab(tabId),
			setTask: (tabId, task) => deps.pool.setTabTask(tabId, task),
			release: async (_callerTabId, tabId, expectedTurn) => {
				const win = deps.pool.windowOfTab(tabId);
				if (!win || !isWebWindow(win.webContents.id)) return false;
				// The page's word may change while the release awaits: the core's rule (`rules/tab_close.rs`) released a
				// page's tab only while its page held no unsaved Files edits, and the core asks its store again in the
				// step that removes the tab. No target: no web server runs, so no page has reported.
				return deps.releaseTab(win, tabId, deps.fileEdits.target(win.webContents.id) ?? undefined, expectedTurn);
			},
			view: (callerTabId, event: AgentControlViewEvent) => {
				// The window that holds the session (another window's tab closes or shows there), else the caller's.
				const win = deps.pool.windowOfTab(event.tabId) ?? this.#win(callerTabId);
				if (win && !win.isDestroyed()) win.webContents.send(AGENT_CONTROL_VIEW, event);
			},
			exited: async (tabId, session) => {
				await deps.pool.whenTabExited(tabId);
				// The core bounds this operation. A reopen timeout is not proof the old worker exited.
				if (session) await deps.pool.whenSessionExited(session, undefined, 0);
			},
			notify: (callerTabId, title, body) => {
				const win = this.#win(callerTabId);
				if (win && !win.isDestroyed()) deps.notify(win, callerTabId, title, body);
			},
			confirm: (callerTabId, title, message) => this.#confirm(callerTabId, title, message),
			answer: async (tabId, requestId, response: ExtensionUIResponse) => {
				if (!deps.pool.isRequestOpen(tabId, requestId)) throw new Error("That question is not open any more.");
				if (!(await deps.pool.routeSideChannel(requestId, response, tabId)))
					throw new Error("That question is not open any more.");
			},
			escalateAsk: async (tabId, requestId, chatTabId) =>
				deps.pool.routeAsk(tabId, requestId, chatTabId ?? undefined, chatTabId !== null),
			markAnswered: async (tabId, byTitle) => {
				await this.#hostCommand(tabId, {
					type: "agent_control_note",
					text: deps.text("answeredBy", { by: byTitle }),
				});
			},
			deleteSession: async (_callerTabId, tabId) => {
				const win = this.#win(tabId);
				const info =
					(win ? deps.pool.tabsForWindow(win).find(tab => tab.tabId === tabId) : undefined) ??
					deps.pool
						.controlTabs()
						.flatMap(group => group.tabs)
						.find(tab => tab.tabId === tabId);
				if (!info?.sessionPath) throw new Error("That session has no saved file yet; closing it is enough.");
				const sidecar = deps.pool.sidecarOf(tabId);
				await deps.deleteSession(
					info.sessionPath,
					info.device,
					false,
					this.#nativeOwnerOf(info.sessionPath, info, sidecar) ?? undefined,
				);
			},
			deleteStored: (session, onlyIfClosed) =>
				deps.deleteSession(
					session.path,
					session.device,
					false,
					session.nativeHandle && { backend: session.nativeHandle.backend, resumeHandle: session.nativeHandle },
					onlyIfClosed,
				),
			botDeletionTabs: deps.botDeletionTabs,
			closeUnwrittenBotTab: deps.closeUnwrittenBotTab,
			forgetBotProject: deps.forgetBotProject,
			closeNativeBotTab: async (id, backend) => {
				const rows = deps.pool
					.controlTabs()
					.flatMap(group => group.tabs)
					.filter(tab => !tab.device && tab.sessionPath === id);
				if (
					rows.some(
						row =>
							!row.backend ||
							row.backend.kind !== backend?.kind ||
							("provider" in row.backend &&
								(!backend || !("provider" in backend) || row.backend.provider !== backend.provider)),
					)
				)
					throw new Error("The chat backend changed. Refresh its deletion preview.");
				await deps.stopSessionTurns(id);
				if (!(await deps.pool.closeSessionTab(id))) throw new Error("The native chat is still running.");
				// The core records this backend's tombstone once it deleted the journal (`bot_delete.rs`).
			},
			cleanupBotSession: (session, device, release) => this.cleanupBotSession(session, device, release),
			releaseFolder: async folder => {
				const rows = tabsIn(deps.pool, folder);
				for (const row of rows) {
					if (
						relative(folder, row.cwd) ||
						row.facts?.busy ||
						row.compacting ||
						row.resuming ||
						row.status === "running" ||
						row.status === "starting" ||
						row.status === "restarting"
					)
						throw new Error(`Chat ${row.tabId} still uses ${row.cwd}.`);
				}
				const sidecars = rows.flatMap(row => deps.pool.sidecarOf(row.tabId) ?? []);
				for (const sidecar of sidecars)
					if (sidecar.processAlive) {
						const p = sidecar.sleep?.();
						if (p && typeof p.catch === "function") void p.catch(() => undefined);
					}
				await Promise.all(sidecars.map(sidecar => sidecar.whenExited?.()));
				if (
					tabsIn(deps.pool, folder).some(
						row => relative(folder, row.cwd) || deps.pool.sidecarOf(row.tabId)?.processAlive,
					)
				)
					throw new Error(`A chat started in ${folder} while it was being released.`);
			},
			restoreBotSession: async (session, cwd) => {
				if (!deps.moveSession) throw new Error("Sessions cannot be moved on this computer.");
				return deps.moveSession(session, cwd);
			},
			restartBotTabs: (from, to, folder, paths) => {
				for (const root of [from, to]) {
					for (const row of tabsIn(deps.pool, root)) {
						if (relative(root, row.cwd)) continue;
						const path = row.sessionPath;
						deps.pool.sidecarOf(row.tabId)?.restart(folder, path ? (paths[path] ?? path) : undefined);
					}
				}
			},
			relocateBot: (from, to, sessions, preflight) => relocateBot(deps, from, to, sessions, preflight),
			branchFacts: (worktree, device) =>
				this.#git<BranchFacts>(device, GIT_METHODS.facts, { worktree: gitRef(worktree) }, () =>
					branchFacts(worktree),
				),
			branchEvidence: (worktree, diffChars, device) =>
				this.#git<BranchEvidence>(device, GIT_METHODS.evidence, { worktree: gitRef(worktree), diffChars }, () =>
					branchEvidence(worktree, diffChars),
				),
			mergeBranch: (worktree, label, device) =>
				this.#git<MergeOutcome>(
					device,
					GIT_METHODS.merge,
					{ worktree: gitRef(worktree), label },
					() => mergeBranch(worktree, label),
					MERGE_HOOKS_BUDGET_MS + REMOTE_COPY_MS,
				),
			landing: (worktree, device) =>
				this.#git<LandingFacts>(device, GIT_METHODS.landing, { worktree: gitRef(worktree) }, () =>
					landingFacts(worktree),
				),
			removeSafeWorktree: async (worktree, device) => {
				// `withRemote` asks a paired host for the whole answer; one older than the remote copy's cleanup ignores it
				// and answers the bare removal.
				const answer = await this.#git<RpcSafeRemoval | WorktreeRemoval>(
					device,
					GIT_METHODS.removeWorktree,
					{ worktree: gitRef(worktree), withRemote: true },
					() => removeSafeWorktree(worktree),
					// The repository's archive hook may run before the removal.
					SETUP_TIMEOUT_MS + REMOTE_COPY_MS,
				);
				return typeof answer === "string" ? { removal: answer } : answer;
			},
			discardWorktree: (worktree, device) =>
				this.#git<WorktreeRemoval>(device, GIT_METHODS.discardWorktree, { worktree: gitRef(worktree) }, () =>
					discardOpenedWorktree(worktree, { openFolders: sessionOpenFolders }),
				),
			recordClosed: child => this.#recordClosed(child),
			closedChildren: () => parseClosedChildren(deps.prefs.get(AGENT_CLOSED_CHILDREN_PREF)),
			botsChanged: state => deps.botsChanged?.(state),
			itemsV2Changed: deps.itemsV2Changed,
			botQuietFolders: deps.botQuietFolders,
			remoteItemsQuery: deps.remoteItemsQuery,
			remoteItemsChange: deps.remoteItemsChange,
			botsShared: change => deps.botsShared?.(change),
			botsRoomPostTo: (device, post) => deps.botsRoomPostTo?.(device, post) ?? false,
			botsCommand: (device, request) => {
				const remote = deps.remote;
				if (!remote) throw new Error("No paired computers here.");
				// An answer to an item question reaches the bot's chat on the host before the host answers.
				return remote.request<unknown>(device, "host.bots.command", { request }, BOTS_COMMAND_TIMEOUT_MS);
			},
			connectorCredential: (service, account) => {
				if (!deps.connectorCredential) throw new Error("A bot's connectors are not available here.");
				return deps.connectorCredential(service, account);
			},
			guiTool: (tabId, tool, args) => {
				if (!deps.guiTool) throw new Error("The GUI tools are not available here.");
				return deps.guiTool(tabId, tool, args);
			},
			setOpener: (tabId, openerTabId) => {
				// As a session the bot's chat opened, or one the call journal names after its opener was lost: its reports
				// and auto-close go to that tab, across a relaunch too.
				this.#parents.set(tabId, { callerTabId: openerTabId });
				deps.pool.setTabOpener(tabId, openerTabId);
			},
			botHome: async (device, name, fromBot) => {
				const remote = deps.remote;
				if (!remote) throw new Error("No paired computers here.");
				const answer = await remote.request<{ path?: unknown }>(
					device,
					"host.bots.home",
					fromBot === true ? { name, fromBot } : { name },
				);
				if (typeof answer?.path !== "string")
					throw new Error("The paired computer did not name the bot's home chat.");
				return { path: answer.path };
			},
			tombstones: () => tombstones(),
			hasSchedules: device => (device ? deps.remote !== undefined : deps.schedules?.() != null),
			schedules: device => {
				// The machine that runs the schedules: this computer's service, or a paired host's own over the link
				// (`host.schedules.*`), which checks the draft the same way.
				if (device) {
					const remote = deps.remote;
					if (!remote) return null;
					return {
						command: async request =>
							SchedulesStateSchema.parse(
								await remote.request<unknown>(device, "host.schedules.command", { request }),
							),
						create: async draft =>
							ScheduleCreatedSchema.parse(
								await remote.request<unknown>(device, "host.schedules.create", { draft }),
							),
					} satisfies SchedulesHost;
				}
				const service = deps.schedules?.();
				if (!service) return null;
				return {
					command: request => service.command(request),
					create: draft => service.create(draft),
				} satisfies SchedulesHost;
			},
			observe: listener => deps.pool.observeTabs(() => listener()),
			isStopping: callerTabId => deps.isStopping?.(callerTabId) === true,
			beforeFirstPrompt: deps.beforeFirstPrompt,
			text: deps.text,
			appPorts: deps.app ? this.#appPorts(deps.app) : undefined,
			runtime: {
				...(deps.sweepMs === undefined ? {} : { sweepMs: deps.sweepMs }),
				reach: sessionPath => this.#reach(sessionPath),
				reviewSent: (callerTabId, review) => this.#reviewSent(callerTabId, review),
				nextPromptChildren: (callerTabId, children) =>
					void this.#hostCommand(callerTabId, { type: "set_next_prompt_children", children }),
				closedChildren: rows => this.#setClosedChildren(rows),
				sessionFatesChanged: () => deps.sessions?.relist?.(),
				wakeDone: (runId, result) => {
					this.#wakes.get(runId)?.(result);
					this.#wakes.delete(runId);
				},
			},
		};
	}

	async #confirm(callerTabId: string, title: string, message: string): Promise<boolean> {
		// An outside caller has no session to raise the card in: the same card shows over its window (no answer = no),
		// one at a time per caller, so a process cannot stack dialogs on the person.
		if (isOutside(callerTabId)) {
			const previous = this.#outsideCards.get(callerTabId) ?? Promise.resolve();
			const card = previous.then(() => {
				const win = this.#win(callerTabId);
				const caller = this.#outside.get(callerTabId);
				const confirm = this.#deps.confirmOutside;
				return win && !win.isDestroyed() && caller && confirm
					? confirm(win, caller, `${AGENT_CARD_PREFIX}${title}`, message).catch(() => false)
					: false;
			});
			const settled = card.then(() => undefined);
			this.#outsideCards.set(callerTabId, settled);
			void settled.then(() => {
				if (this.#outsideCards.get(callerTabId) === settled) this.#outsideCards.delete(callerTabId);
			});
			return card;
		}
		const response = await this.#hostCommand(callerTabId, {
			type: "agent_control_confirm",
			title: `${AGENT_CARD_PREFIX}${title}`,
			message,
		});
		return response.success && (response.data as { approved?: boolean } | undefined)?.approved === true;
	}

	#appPorts(app: NonNullable<AgentControlHostDeps["app"]>): NonNullable<AgentControlHost["appPorts"]> {
		const deps = this.#deps;
		const window = (tabId: string): ClientWindow => {
			const win = this.#win(tabId);
			if (!win || win.isDestroyed()) throw new Error("This session's window is gone.");
			return win;
		};
		return {
			getPref: key => deps.prefs.get(key),
			setPref: async (tabId, key, value) => {
				await app.invoke(window(tabId), IPC_COMMANDS.PREFS_SET, [{ key, value }]);
			},
			rpc: (tabId, command) => this.#hostCommand(tabId, command),
			invoke: (tabId, channel, args) => app.invoke(window(tabId), channel, args),
			fire: (tabId, channel, args) => app.fire(window(tabId), channel, args),
			send: (tabId, event) => {
				const win = this.#win(tabId);
				if (win && !win.isDestroyed()) win.webContents.send(AGENT_CONTROL_APP, event);
			},
			manageEnabled: () => agentControlManageEnabled(deps.prefs.get(AGENT_CONTROL_MANAGE_PREF)),
			fullEnabled: () => agentControlFullEnabled(deps.prefs.get(AGENT_CONTROL_FULL_PREF)),
			note: async (tabId, text) => {
				await this.#hostCommand(tabId, { type: "agent_control_note", text });
			},
			localize: app.localize,
			sidebarView: () => sidebarViewOf(deps.prefs.get(AGENT_HIDDEN_PREFS_KEY)),
			openPrivacyPane: pane => app.openPrivacyPane(pane),
		};
	}

	/** One report to a tab's omp; the bridge's answer (`{duplicate, journaled}` for an id it already holds or queued). */
	/** Put a file on the computer `tabId`'s session runs on: this one's upload folder, or a paired host's through the link. */
	async #land(tabId: string, name: string, bytes: Uint8Array): Promise<Landing> {
		const deps = this.#deps;
		const sidecar = isOutside(tabId) ? undefined : deps.pool.sidecarOf(tabId);
		const device = sidecar?.device;
		if (!device) {
			if (!deps.uploads)
				return { ok: false, error: "This computer does not take attached files", code: "unsupported" };
			return deps.uploads.attachHere(name, bytes);
		}
		const remote = deps.remote;
		if (!remote) return { ok: false, error: "No link to that computer", code: "unsupported" };
		const stored = await uploadToHost(
			(method, params, timeoutMs) =>
				remote.request(device, method, { ...params, rtab: tabId, cwd: sidecar?.cwd }, timeoutMs),
			name,
			bytes,
		);
		return stored.ok && stored.path
			? { ok: true, path: stored.path }
			: { ok: false, error: stored.error ?? "The upload failed", ...(stored.code ? { code: stored.code } : {}) };
	}

	async #sendMail(
		tabId: string,
		content: string | (TextContent | ImageContent)[],
		details: Record<string, unknown>,
		delivery: MailDelivery,
	): Promise<MailAnswer | undefined> {
		const response = await this.#hostCommand(tabId, {
			type: "agent_control_mail",
			content,
			details,
			triggerTurn: delivery.triggerTurn,
			...(delivery.deliverAs ? { deliverAs: delivery.deliverAs } : {}),
		});
		if (!response.success) throw new Error(response.error ?? "The report could not be delivered.");
		return typeof response.data === "object" && response.data !== null ? (response.data as MailAnswer) : undefined;
	}

	/** The running session can have changed model or effort since its tab was created. */
	async #workerRoute(
		caller: string,
		device: string | undefined,
		route?: WorkerRoute,
	): Promise<WorkerRoute | undefined> {
		if (!route) return undefined;
		const tab = this.#deps.pool.sidecarOf(caller);
		if (!tab || isOutside(caller)) return route;
		const answer =
			tab.rpcClient && !tab.device
				? await tab.rpcClient.command({ type: "get_state", brief: true }).catch(() => null)
				: await this.#hostCommand(caller, { type: "get_state", brief: true });
		const state = (answer?.success ? answer.data : undefined) as Partial<RpcSessionState> | undefined;
		const modelId = state?.model?.id || tab.model;
		if (!modelId) return route;
		const backend = state?.backend ?? tab.backend ?? { kind: "omp" };
		const subProvider = backend.kind === "omp" ? (state?.model?.provider ?? tab.subProvider) : undefined;
		const accountId = tab.device === device ? (state?.accountId ?? tab.accountId) : undefined;
		const effort = state?.thinkingConfigured ?? state?.configuredThinkingLevel ?? state?.thinkingLevel;
		return {
			...route,
			parent: {
				backend,
				modelId,
				...(subProvider && { subProvider }),
				...(accountId && { accountId }),
				...(effort && { effort }),
			},
		};
	}

	/** The backend a managed worker opened on paired host `device` would start on (`host.item.backend`); null: unknown. */
	async #hostBackend(device: string, workerRoute?: WorkerRoute): Promise<IpcAgentBackendId | null> {
		const answer = await this.#remote()
			.request(device, "host.item.backend", workerRoute ? { workerRoute } : {})
			.catch(() => null);
		return parseIpcAgentBackendId(answer) ?? null;
	}

	async #hostCommand(tabId: string, command: RpcCommand, timeoutMs = CARD_TIMEOUT_MS): Promise<RpcResponse> {
		if (isOutside(tabId))
			return {
				type: "response",
				success: false,
				error: "This goes through the calling session's omp, and a caller outside Momo has none. Ask an agent in an Momo session, or the person, to do it.",
			} as RpcResponse;
		const win = this.#win(tabId);
		const sidecar = this.#deps.pool.sidecarOf(tabId);
		if (
			!win &&
			!sidecar?.device &&
			!sidecar?.shared &&
			sidecar?.rpcClient &&
			(command.type === "get_state" ||
				command.type === "get_transcript_page" ||
				command.type === "get_last_assistant_text" ||
				((command.type === "agent_control_mail" ||
					command.type === "agent_control_item_mail" ||
					command.type === "agent_control_sent" ||
					command.type === "abort") &&
					sidecar.backend &&
					sidecar.backend.kind !== "omp"))
		) {
			return sidecar.rpcClient.command(
				dispatchedCommand(command, { tab: tabId, session: this.#deps.pool.sessionFileOf(tabId) }),
				timeoutMs,
			);
		}
		if (!win || !sidecar) return { type: "response", success: false, error: "That session is gone." } as RpcResponse;
		return this.#deps.dispatch(win, sidecar, tabId, command, timeoutMs).catch(
			error =>
				({
					type: "response",
					success: false,
					error: error instanceof Error ? error.message : String(error),
				}) as RpcResponse,
		);
	}
}
