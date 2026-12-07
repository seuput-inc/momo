/**
 * The host role's application services (B side): what a paired device may do
 * on this computer once its connection is authenticated.
 *
 * Tabs: each `(peer.deviceId, rtab)` gets a real SidecarManager from the same
 * factory local tabs use, so the session runs with this machine's omp, files,
 * git and credentials. Every lookup is scoped by the CALLING peer, so one
 * device can never address another device's tabs. The allowlisted sidecar
 * events go back as `tab.event`; host tool calls (gui_open_url, notify,
 * clipboard) are among them and are answered by the client device — nothing
 * here executes them. When a connection drops, its tabs keep running for a
 * grace period; a reconnect re-attaches by rtab and gets the status again.
 * Whether each tab is running a turn is tracked here too (the same rules as
 * the local pool's "running"), so the host can keep this computer awake, and
 * the tabs are this computer's resume coordinator's (turn-resume.ts): their
 * markers, the continuation after a crash or quit, and the wait for this
 * computer's connection are the host's; the device only shows that wait.
 * A relaunched device reopens its tabs under new rtabs: the open takes over
 * the tab its previous connection left on that session instead of a second omp.
 *
 * This computer's own windows see those tabs too: each is a source of the
 * session summaries (`summarySources`, session-summaries.ts), and
 * `viewSession` hands a window a HostedTabView of the tab (hosted-view.ts), so
 * opening the session there views the device's omp instead of starting a
 * second one. The first answer to an ask, from the device or such a window,
 * wins; the device's close, delete or revoke ends the views first, and a tab a
 * window shows outlives the device's grace period.
 *
 * Host-level calls: session listing/search/kind/delete/rename against this
 * machine's session index, the workspace fs reads (same confinement and caps
 * as the local handlers; the file viewer's `host.fs.readBinary` is capped to
 * fit one link frame), the folder picker listing, the default workspace and
 * launch profiles. Session index changes are pushed as `sessions.changed`.
 * The other `host.*` calls are what a device's Settings, Usage and Stats show for a
 * tab here: this machine's models.yml providers, stats server, `omp bench`, model
 * setup research and account-rotation pref (machine-services.ts), one benchmark and
 * one research run per device, aborted when it drops.
 */
import { hash, randomUUID } from "node:crypto";
import { isAbsolute, relative } from "node:path";
import { z } from "zod";
import {
	BOT_HOME_OBSERVATION,
	BOT_HOME_PERSIST,
	BOT_METHOD,
	requireBotHome,
} from "../../../resources/gui-bridge/modes/bots-contracts";
import { PROMPT_ORIGIN_HOST_ID, type PromptOriginEnv } from "../../../resources/gui-bridge/prompt-origin-contracts";
import {
	canonicalLocalPath,
	resolveSessionPathWithinRoot,
} from "../../../resources/gui-bridge/stock-helper/session-path";
import { ipcBackendsEqual, pairedAccountRequest } from "../../shared/account-channels";
import { ACCOUNT_ROTATION_MODES } from "../../shared/account-rotation";
import { parseIpcAgentBackendId } from "../../shared/agent-backend-channels";
import { AGENT_CARD_PREFIX, type AgentReviewResult, reviewUnmerged } from "../../shared/agent-control";
import { BOT_CREATE_REFUSED, type SharedBotsDelta } from "../../shared/bots";
import { codedError, ipcErrorCode, isIpcErrorCode } from "../../shared/ipc-error-codes";
import {
	HOST_UPDATE_ACTIONS,
	type IpcAgentBackendId,
	type IpcCutOff,
	type IpcScheduledRetry,
	type RemoteOpenedTab,
	type ResourceUsage,
	type SessionInfo,
} from "../../shared/ipc-types";
import {
	ItemChangeRequestSchema,
	ItemChangeResultSchema,
	ItemsV2RequestSchema,
	parseItemsV2Reply,
} from "../../shared/items-v2";
import { MAC_PERMISSIONS } from "../../shared/mac-permissions";
import { machineResources } from "../../shared/machine-resources";
import { ModelSetupRequestSchema, ModelSetupResearchPickSchema } from "../../shared/model-setup";
import {
	isDeletableSessionPath,
	isNativeSessionId,
	isSessionRef,
	type NativeSessionDeleteTarget,
	nativeCliResume,
} from "../../shared/native-session";
import type { OmpUpdateState } from "../../shared/omp-update";
import { type WorkerRoute, WorkerRouteSchema } from "../../shared/orchestration";
import { MAX_RPC_COMMAND_TIMEOUT_MS } from "../../shared/rpc-client";
import {
	type AgentSessionEvent,
	BLOCKING_UI_METHODS,
	type ExtensionUIRequest,
	type HostToolCallRequest,
	isSignInRequest,
	MODEL_NOT_STARTED,
	type PromptResultFrame,
	type RpcCommand,
	type RpcResponse,
	type SessionInfoUpdateFrame,
	type SessionPortProcess,
	type SidecarStatusPayload,
	type SubagentFrame,
} from "../../shared/rpc-types";
import type { SchedulesState } from "../../shared/schedules";
import {
	failureOf,
	requestHeadline,
	type SummaryDelta,
	type SummaryRequest,
	unsavedSessionKey,
} from "../../shared/session-summary";
import type { SidebarProjectsState } from "../../shared/sidebar-projects";
import type { TerminalOperation } from "../../shared/terminal-types";
import { isApprovalSelect } from "../../shared/tool-approval";
import { isIssuedWslSessionRef, isWslSessionRef } from "../../shared/wsl-session-ref";
import { branchEvidence, branchFacts, landingFacts, mergeBranch, removeSafeWorktree } from "../agent-control/branches";
import { type AnswerStep, hostedAnswerActor, recordWorkAnswer, TargetAnswer } from "../agent-control/target-answer";
import { AtomicSaver } from "../atomic-file";
import type { BackgroundWorkMember } from "../background-work";
import type { HostBots, PeerBotIntent } from "../bots";
import type { BridgeConnectResult } from "../bridge-health";
import type { CheckoutMember } from "../checkout-peers";
import { controlEnv } from "../control-socket/env";
import { CoreError, core } from "../core/process";
import { deletedSessions } from "../deleted-sessions";
import { deliverOnce } from "../delivery-ledger";
import { discardOpenedWorktree, savedWorktreesForSpawn } from "../disk/saved-worktrees";
import { type ExtensionApplyPlan, extensionApplyDecision, mergeApplyPlans } from "../extension-reload";
import { coreGit } from "../local/git/exec";
import { createWorktree } from "../local/git/worktree";
import { hostOnlyCommandRefusal } from "../local/host-only";
import { removedModeRefusal } from "../local/modes";
import { noteTypedPrompt } from "../local/prompt-origin";
import { answerSessionLinks, SessionLinksParams } from "../local/session-links";
import type { MacPermissions } from "../mac-permissions";
import type { MachineServices } from "../machine-services";
import type { ModelWaitTracker } from "../model-wait-count";
import { parseNativeSessionOwner, resolveNativeDeleteOwner } from "../native-session-delete";
import { noteOmpExit } from "../omp-exits";
import { ompRestartDecision } from "../omp-restart";
import type { PrefsStore } from "../prefs-store";
import type { DesktopPresence } from "../presence";
import { nextRpcRequestId, type PendingStartGuard, promptDidNotInvokeAgent, RpcTimeoutError } from "../rpc-client";
import type { SessionIndex } from "../session-index";
import { SessionListShare } from "../session-list-share";
import {
	deleteSession,
	HANDOFF_PART_BYTES,
	moveSession,
	recordSessionDelete,
	renameSession,
	sessionDeleteInProgress,
} from "../session-mutations";
import type { SessionSummaries, SummaryFacts, SummarySource } from "../session-summaries";
import {
	SessionArtworkParams,
	SessionPullRequestParams,
	SessionTargetsParams,
	sessionArtwork,
	sessionPullRequest,
	sessionTargets,
} from "../session-targets";
import type { SidecarSessionIdentity } from "../sidecar";
import { type SidecarPool, STOP_SESSION_WAIT_MS } from "../sidecar-pool";
import {
	idleRun,
	type RunState,
	type RunTracking,
	runBusy,
	runFromReading,
	runReading,
	runSettling,
	settleRun,
	trackRunEvent,
} from "../sidecar-run-state";
import { type SidecarLike, VIEW_ENDED_EVENT } from "../sidecar-types";
import { type LoopbackCallback, loopbackCallback, replaySignInCallback } from "../sign-in-callback";
import { stockHelperRequest } from "../stock-helper";
import { MAX_FORMER_TAB_IDS } from "../tab-layout";
import { type SessionFolderState, sessionFolderState } from "../tab-spawn";
import { MAX_TERMINAL_READ_LINES } from "../terminal/agent-tool";
import { disposeTerminals, readTerminalOutput, terminalRequest, validPageOperation } from "../terminal/requests";
import { detectShells } from "../terminal/shells";
import {
	MovesInFlight,
	type MoveTracker,
	personsPrompt,
	type ResumeFact,
	type ResumeMarker,
	type TurnResume,
	trackMove,
} from "../turn-resume";
import { dispatchedCommand, recordTurnStop, STOP_COMMANDS } from "../turn-stop-log";
import { UploadError, type UploadStore } from "../web/uploads";
import {
	FS_BINARY_REMOTE_MAX_BYTES,
	listDirectories,
	listWorkspace,
	mutateWorkspace,
	readWorkspaceBinary,
	readWorkspaceFile,
	readWorkspaceImage,
	readWorkspaceRange,
	statWorkspacePath,
} from "../workspace-fs";
import { searchWorkspace } from "../workspace-search";
import { sessionOpenFolders } from "../worktree-orphans";
import { removalHolds } from "../worktree-removals";
import { agentSessionList } from "./agent-session-list";
import {
	AGENT_REVIEW_EVENT,
	AUTOPILOT_NOTICE_EVENT,
	type AutopilotNoticeEvent,
	BenchmarkOptionsSchema,
	BOTS_EVENT,
	BOTS_ROOM_EVENT,
	BotsCommandParams,
	BotsHomeParams,
	CustomProviderInputSchema,
	encodeBinaryRead,
	GIT_METHODS,
	HostCloseTurnSchema,
	HostFsReadRangeParams,
	HostUploadParams,
	HostUploadPartParams,
	ITEMS_CHANGE_METHOD,
	ITEMS_V2_CHANGED,
	ITEMS_V2_METHOD,
	KEPT_TABS_METHOD,
	type KeptTab,
	MAX_OPEN_TITLE_CHARS,
	MEMORY_METHODS,
	MemoryConclusionPullParams,
	type MemoryConclusionPullReply,
	MemoryConclusionPushParams,
	type MemoryConclusionPushReply,
	MemoryPullParams,
	type MemoryPullReply,
	MemoryPushParams,
	type MemoryPushReply,
	MOBILE_WEB_LINK_EVENT,
	MOBILE_WEB_LINK_METHOD,
	MODEL_WAIT_EVENT,
	MODELS_CHANGED_EVENT,
	ModelOverrideInputSchema,
	OMP_UPDATE_EVENT,
	openTitleText,
	PORT_TUNNEL_EVENT,
	PORT_TUNNEL_METHODS,
	PortTunnelCloseParams,
	PortTunnelConnectParams,
	type PortTunnelEvent,
	PortTunnelSendParams,
	PREVIEW_RELAY_EVENT,
	PREVIEW_RELAY_METHODS,
	PROJECTS_EVENT,
	type PreviewRelayEvent,
	PreviewRelayOpenParams,
	PreviewRelaySendParams,
	ProjectsCommandParams,
	REMOTE_OPENED_EVENT,
	REMOTE_OPENED_METHOD,
	SCHEDULES_EVENT,
	SchedulesCommandParams,
	SchedulesCreateParams,
	SchedulesLogParams,
	SESSION_LINKS_EVENT,
	SESSIONS_CHANGED_EVENT,
	SESSIONS_DELETED_EVENT,
	SESSIONS_DELETED_METHOD,
	SessionsDeletedParams,
	SIGN_IN_CALLBACK_METHOD,
	SignInCallbackParams,
	type SignInCallbackReply,
	SUMMARIES_EVENT,
	SUMMARIES_METHOD,
	TAB_EVENT,
	TAB_EVENT_NAMES,
	type TabBridgeArg,
	type TabEventMessage,
	type TabEventName,
	type TabOpenResult,
	type TabScheduledRetryArg,
	type TabSignInArg,
	type TabStatusArg,
	WorktreeCreateReply,
} from "./app-protocol";
import type { HostConnection, HostServices } from "./host-server";
import { HostedTabView, labelForViewer } from "./hosted-view";
import {
	ItemArtifactRead,
	ItemEffect,
	ItemTab,
	type PeerItemAsk,
	type PeerItemStep,
	SharedArtifactRead,
} from "./item-work";
import { KEPT_CALL_PREFIX, type KeptCall, KeptCalls } from "./kept-calls";
import { createLinkEventSender, createReadEncoder, encodedReadKey, type LinkEventSender } from "./link-events";
import { DuplicateReservation, machineModelNotStarted, type PeerQuota, type QuotaReservation } from "./peer-quota";
import type { PeerInfo } from "./peers-store";
import { HostPortDials } from "./port-tunnels";
import { PreviewRelayTunnels } from "./preview-relay-tunnels";
import type { TabHolder } from "./protocol";
import { commandUsesModel, isHostOnlyCommand } from "./quota-commands";
import { readJson } from "./secure-file";
import { FrameTooLargeError } from "./wire";

/** How long a disconnected device's tabs keep running, waiting for it to come back. */
export const HOST_TAB_GRACE_MS = 10 * 60_000;
/**
 * How long a hosted tab's turn waits on a call its device runs (a GUI host tool, a URI read) while that device is away
 * before this computer says so: past the link's own recovery (a dead link is seen within 30 s, a restarting app is
 * dialed every second for 60 s), so a routine drop and reconnect says nothing.
 */
export const HOST_WAIT_NOTICE_MS = 60_000;
/**
 * Control calls of a device's session that tell the device's side (its opener, its screen): while the device is
 * away they are kept for it (kept-calls.ts) and handed over once it is back.
 */
const KEPT_FOR_DEVICE: Record<string, true> = { momo_report: true, momo_notify: true };
/** Control calls that act on the device's own app: refused here while the device is away. */
const DEVICE_APP_TOOLS: Record<string, true> = { momo_app: true, momo_app_list: true };

function hostToolResult(id: string, text: string, isError: boolean): object {
	return {
		type: "host_tool_result",
		id,
		result: { content: [{ type: "text", text }] },
		...(isError ? { isError } : {}),
	};
}

/** A window here's answer to a call it carried out for the absent device, saying so to the session. */
function withAwayNote(frame: object, origin: PromptOriginEnv): object {
	const note = `(${origin.name} is away, so ${origin.hostName} carried this out; a session it opened is a tab on ${origin.hostName}.)`;
	const result = "result" in frame && typeof frame.result === "object" && frame.result !== null ? frame.result : {};
	const content = "content" in result && Array.isArray(result.content) ? (result.content as unknown[]) : [];
	const [first, ...rest] = content;
	const noted =
		typeof first === "object" && first !== null && "type" in first && first.type === "text" && "text" in first
			? [{ ...first, text: `${String(first.text)}\n\n${note}` }, ...rest]
			: [{ type: "text", text: note }, ...content];
	return { ...frame, result: { ...result, content: noted } };
}
/**
 * The key the core dedupes an item change by (`items.rs` `text_of("requestId", 200)`): trimmed of Unicode
 * White_Space (Rust's `str::trim`, not JavaScript's), its first 200 characters, none when nothing is left.
 */
function coreRequestKey(value: unknown): string | undefined {
	if (typeof value !== "string") return undefined;
	const text = value.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
	return text ? Array.from(text).slice(0, 200).join("") : undefined;
}

/** Session-index changes come in bursts while an agent writes; one push per burst. */
const SESSIONS_CHANGED_DEBOUNCE_MS = 300;
let nextUploadOwner = 0;
/** The tabs a session opened on paired devices change in bursts (a spawn, its status, its title): one push per burst. */
export const REMOTE_OPENED_DEBOUNCE_MS = 250;
/** Answers kept per tab to refuse the other side's late one (`already_answered`); the oldest go first. */
const ANSWERED_KEPT = 256;

/**
 * The memory pages and session conclusions this computer shares with the devices that use it: each request is one
 * core call (ai-memory/sync.ts `servePull`/`servePush`, `serveConclusionPull`/`serveConclusionPush`, answered by the
 * core's `memsync/host.rs`).
 */
export interface HostMemory {
	pull(peerId: string, params: MemoryPullParams): Promise<MemoryPullReply>;
	push(peerId: string, params: MemoryPushParams): Promise<MemoryPushReply>;
	conclusionsPull(peerId: string, params: MemoryConclusionPullParams): Promise<MemoryConclusionPullReply>;
	conclusionsPush(peerId: string, params: MemoryConclusionPushParams): Promise<MemoryConclusionPushReply>;
	/** The device may still use this computer: paired, its node not blocked. */
	allows(peerId: string): boolean;
}

/** The link supplies the caller identity. Only the receiving core selects its store. */
export async function servePairedAccounts(deviceId: string, params: unknown, client = core()) {
	const { channel, args } = pairedAccountRequest(params);
	const { result } = await client.call<{ value: unknown }>(
		"ipc.call",
		{
			caller: { key: `paired-account:${deviceId}`, deviceId: deviceId, nativeWindow: false },
			channel,
			dir: "invoke",
			args,
		},
		{ timeoutMs: 120_000 },
	);
	return result.value;
}

/** A title and who set it, as a device's `tab.open` hands them to a new lane. */
export interface SavedSessionTitle {
	text: string;
	source: "user" | "auto";
}

/**
 * A device's tab on another backend that `tab.open` continues on its native session: one this computer closed (its
 * grace ran out, the device closed it; `LocalHostServices.#closedNative`, with its account and model), else the
 * conversation id the device names with its backend's own resume handle (`nativeOpen`), as this computer's own
 * windows reopen one from their layout (tab-spawn.ts `localCliResume`). `cwd` is the folder the session records here.
 */
export interface HostNativeRestore {
	cwd?: string;
	kind: "agent" | "chat";
	backend: IpcAgentBackendId;
	resumeHandle: unknown;
	accountId?: string;
	model?: string;
	subProvider?: string | null;
}

/** At most this many closed tabs' native sessions are kept for a device's reopen, the oldest going first. */
const MAX_CLOSED_NATIVE = 200;

export interface HostServicesDeps {
	updateWorkChanged?: () => void;
	/**
	 * This machine's sidecar factory — the one the local pool uses. `origin`
	 * names the device the tab runs for, so its prompts are journalled as that
	 * device's (A85, resources/gui-bridge/prompt-origin.ts). `restore` continues
	 * a native session of another backend on its backend, account and model.
	 */
	createSidecar: (
		cwd: string,
		kind: "agent" | "chat",
		fresh: boolean,
		origin: PromptOriginEnv,
		tab: string,
		/** A tab of another backend's native session the device reopens (`tab.open` checked it against its owner). */
		restore?: HostNativeRestore,
		/** The device's saved title of a tab of another backend that had no handle yet (`tab.open`). */
		sessionTitle?: SavedSessionTitle,
		/** A new managed worker's backend its owner checked and pinned: the tab starts on it, never on another. */
		backend?: IpcAgentBackendId,
		workerRoute?: WorkerRoute,
	) => SidecarLike;
	allowsItemPeer?: (peer: PeerInfo) => boolean;
	/**
	 * The backend a tab a paired computer opens here starts on (`freshPeerTabBackend`): what its control tools check a
	 * managed worker against before anything is made for it. Undefined while no account is enabled.
	 */
	peerTabBackend?: (route?: WorkerRoute) => IpcAgentBackendId | undefined;
	/** This computer's device name (Settings › Devices), for prompts typed on it. */
	hostName: () => string;
	ownerDevice?: () => string;
	sessionIndex: Pick<
		SessionIndex,
		| "list"
		| "relist"
		| "searchContent"
		| "kindFor"
		| "recordedCwd"
		| "deleteSession"
		| "moveSession"
		| "sessionsDir"
		| "readMessages"
	> &
		Partial<
			Pick<
				SessionIndex,
				| "pace"
				| "heldSessionsChanged"
				| "orphanedBotFolders"
				| "listStored"
				| "searchStored"
				| "ownerCatalog"
				| "nativeResume"
				| "visibleInScope"
				| "editNativeJournal"
			>
		>;
	/** Session files this computer's user hid from agents (Sidebar › Hide from other agents); a device's agent never reads them. */
	agentHidden?: () => ReadonlySet<string>;
	sessionMoved?: (from: string, to: string) => void;
	/** Stored-file rename for a session no live tab holds (`omp` on this machine). */
	renameStoredSession: (sessionPath: string, name: string) => Promise<void>;
	/** The GUI-owned Work workspace, created on demand. */
	defaultWorkspace: () => string | Promise<string>;
	/** This machine's launch profiles: its spawns read them (the core's `launchProfile`/`updateLaunchProfile`). */
	launchProfiles: Pick<PrefsStore, "launchProfile" | "updateLaunchProfile">;
	macPermissions: Pick<MacPermissions, "status" | "request">;
	/** This machine's models.yml, stats server and `omp bench`. */
	machine: MachineServices;
	/** What this computer's work holds now (`ResourceUsageService.workspaces`); null when the core cannot answer. */
	resources?: () => Promise<ResourceUsage | null>;
	/** This computer's bots for its devices (`host.bots.*`): null until the control tools exist. */
	bots?: () => HostBots | null;
	/**
	 * This machine's own tabs (the local pool): a session file one of them
	 * holds is changed through that tab (a delete closes it), and a credential
	 * change reaches them.
	 */
	localTabs: Pick<
		SidecarPool,
		| "sessionOwner"
		| "sessionOwnerIsLive"
		| "sessionRunning"
		| "commandForSession"
		| "closeSessionTab"
		| "noteSessionName"
		| "allSidecars"
		| "viewForDevice"
		| "stopSession"
		| "windowSessionFiles"
		| "noteTouched"
		| "notePrompted"
		| "beginMove"
	> &
		Partial<Pick<SidecarPool, "targetAnswer" | "beginPendingStart" | "sidecarOf" | "ownerLanes">> & {
			/** Counts the tabs a device runs here among those waiting on one provider (model-wait-count.ts). */
			modelWait?: Pick<ModelWaitTracker, "observe" | "forget" | "snapshot">;
		};
	/** Moves a path to this machine's trash (Electron `shell.trashItem`). */
	trashItem: (abs: string) => Promise<void>;
	graceMs?: number;
	/** `HOST_WAIT_NOTICE_MS` (tests shorten it). */
	hostWaitNoticeMs?: number;
	/** A hosted tab's turn has waited `HOST_WAIT_NOTICE_MS` on a call its device runs while that device is away; once a wait. */
	hostWaiting?: (wait: { device: string; title: string | undefined }) => void;
	/**
	 * Where the Autopilot runs devices started here are kept (run worktree root → deviceId), so a run that resumes
	 * after this computer restarts still spends its device's quota. Absent: kept in memory only.
	 */
	runChargesFile?: string;
	/** The one builder of this computer's session summaries, read by a device's `sessions.summaries`. */
	summaries?: Pick<SessionSummaries, "track" | "changed" | "current">;
	/** The tabs this computer's windows hold on a paired device that its sessions opened (`SidecarPool.remoteOpenedTabs`). */
	windowRemoteOpened?: () => RemoteOpenedTab[];
	/**
	 * Who opened each of this computer's sessions, as far as it knows (child file → opener's file: its windows' tabs,
	 * its records of children it closed), so a device's list nests them as this computer's own sidebar does.
	 */
	sessionOpeners?: () => ReadonlyMap<string, string>;
	/** This computer's Mobile web address while it serves phones (`MobileWebState.url`), else null. */
	mobileWebUrl?: () => string | null;
	/** Where a device's attached files land (`host.files.upload`): the phones' upload folder, same limits and lifetime. */
	uploads?: Pick<UploadStore, "store" | "writeOptions">;
	/**
	 * This computer's profile folder, where sessions handed here from a paired device are staged and recorded (the
	 * core's remote/handoff.rs); absent: a hand-over is refused `unsupported`.
	 */
	handoffDir?: string;
	/**
	 * Where the control calls a device's session made while the device was away wait for it (kept-calls.ts); absent:
	 * nothing is kept and such a call waits for the device.
	 */
	keptCallsFile?: string;
	/** Whether the person is at each paired computer (`presence.report`; presence.ts), for this computer's phone pushes. */
	presence?: Pick<DesktopPresence, "report" | "forget">;
}

/** A call of the omp's that a device answers; `delivered` once a connection was handed it. */
interface PendingHostCall {
	name: "hostToolCall" | "hostUriRequest";
	/** A host tool call names its tool and arguments; a URI read does not. */
	request: { id: string; toolName?: string; arguments?: Record<string, unknown> };
	delivered: boolean;
}

/** `run`, `lastRun`, `stopped` and `retry` follow the sidecar's events (`trackRunEvent`), like a local tab's. */
interface HostTab extends RunTracking {
	peerId: string;
	rtab: string;
	/** The accepted open key survives this tab being adopted under a new rtab. */
	itemTab?: string;
	/** The tab's id for this computer's resume coordinator; kept when a relaunched device re-keys the tab. */
	resumeId: string;
	sidecar: SidecarLike;
	catalogStarted?: true;
	turnSerial: number;
	finishedTurn: boolean;
	terminalTurn?: number;
	/** Prompts submitted while idle that have not reached `agent_start` yet; tracks preparing vs dispatched and optional RPC id. */
	awaitingStarts?: Map<symbol, { dispatched: boolean; requestId?: string }>;
	/**
	 * Names the omp process the tab's statuses come from, new with each one the sidecar starts: a device that
	 * re-attaches after a lost link compares it with the last it saw to tell the same omp from a new one.
	 */
	omp: string;
	/** The connection events go to; null while the device is away (grace period). */
	conn: HostConnection | null;
	/** Resumed by the first `tab.start`. */
	resumeSessionPath: string | undefined;
	/** Session file the sidecar last reported (live-owner checks for delete/rename). */
	sessionFile: string | undefined;
	provisionalFile?: string;
	graceTimer: NodeJS.Timeout | undefined;
	botTimer?: NodeJS.Timeout;
	botChecking?: boolean;
	botAgain?: boolean;
	/** The rtabs this tab had before a relaunched device adopted it under a new one, newest first (`tabs.kept`). */
	formerRtabs: string[];
	run: RunState;
	/**
	 * Open asks and approvals the device has not answered, by request id, as the omp raised them:
	 * every `tab.open` re-sends them (`openAsks`), since the device missed whatever changed while away.
	 */
	asks: Map<string, { request: ExtensionUIRequest; summary?: SummaryRequest }>;
	/**
	 * Host tool calls and URI reads the omp waits on, by request id: stock never times one out, so a call that reached
	 * no device (made while it was away, or held by a device process that quit) would hold the turn for good. `tab.open`
	 * re-sends the ones this connection never had, and every one to a relaunched device that adopts the tab.
	 */
	hostCalls: Map<string, PendingHostCall>;
	/** Armed while `hostCalls` wait and the device is away (`#syncHostWait`); `waitsForDevice` once it ran out. */
	hostWaitTimer?: NodeJS.Timeout;
	/** The turn has waited `HOST_WAIT_NOTICE_MS` on a call of `hostCalls` while the device is away: its summary says so. */
	waitsForDevice?: true;
	/**
	 * A call of `hostCalls` has waited `HOST_WAIT_NOTICE_MS` while the device was away (`hostWaitTimer`): the calls no
	 * connection was handed are this computer's to answer (`#takeOver`) until the device is back.
	 */
	away?: true;
	/** A window here was asked to show the tab so it can carry the calls out (`showAway`); once per absence. */
	awayShown?: true;
	/** Calls a window here carries out for the absent device, by request id: their answer says so. */
	awayRan?: Set<string>;
	/** The session a kept call was handed for, even if the tab changes sessions before its device answers. */
	keptHanded?: Map<string, string>;
	/** The turn waits for this computer's internet connection (turn-resume.ts; a view's, its window tab's). */
	awaitingConnection?: boolean;
	/** Times the device moved this tab to another session or branch (`movesTab`): a held wait of the old one ends. */
	touched?: number;
	/** Times the device sent this tab a prompt of its person's own (`personsPrompt`): a continuation started before is called off. */
	prompted?: number;
	/** Times this tab's omp died and its manager started another (`restarting`): `ResumeFact.exits`. */
	exits?: number;
	/**
	 * The retry this computer scheduled for the tab's failed turn (turn-resume.ts): this tab's own wait for a provider's
	 * limit, or for a view the retry of the window's tab it shows.
	 */
	scheduledRetry?: IpcScheduledRetry;
	resuming?: boolean;
	/** For a view: the cut-off row of the window's tab it shows (turn-resume.ts), the device's to show. */
	cutOff?: IpcCutOff;
	/** Provider ids of the `login` commands running on this tab (a device's sign-in, even if its link dropped). */
	signIns?: string[];
	/**
	 * The loopback callback of the browser page the running sign-in raised (its `open_url` with a `launchUrl`): the one
	 * address a device's browser callback is replayed to (`host.signIn.callback`), once; gone with the sign-in.
	 */
	signInCallback?: LoopbackCallback;
	/** `omp update` landed during a turn: the tab restarts on the new omp when it ends. */
	ompRestartPending?: boolean;
	/** An extension update landed during a turn: applied one tick after it ends. */
	extensionPending?: ExtensionApplyPlan;
	/** The prompt origin its omp was spawned with: the device it serves and this computer's name. */
	origin: PromptOriginEnv;
	/** Windows of this computer and other paired devices' tabs here that show the tab (`viewSession`, `#viewTab`). */
	views: Set<HostedTabView>;
	/**
	 * The tab shows another tab's omp instead of running one: a window of this computer's own tab
	 * (`localTabs.viewForDevice`), or another device's tab here (`#viewTab`). Its resume, updates and sidebar row are
	 * that tab's, and its close only leaves.
	 */
	viewing?: "window" | HostTab;
	/**
	 * Asks answered, by request id → who answered first (`device`: the tab's own device, `host`: a window here,
	 * `peer:<id>`: a device viewing it); everyone else's late answer is refused.
	 */
	answered: Map<string, string>;
	/** Asks an agent's answer holds while its attachments go in (`TargetAnswer`), by request id. */
	askClaims: Map<string, number>;
	/** What the connection last got of `events`/`subagentFrame`, when its device asked for slim ones. */
	linkEvents?: { conn: HostConnection; sender: LinkEventSender };
	/**
	 * Answers to a device that reads them as deltas (`encodedReadKey`): one encoder per read, kept across the device's
	 * reconnects while it reads the same way (`slim`, as JSON). Its first read after a drop is then a delta of the copy
	 * it kept, not the whole status again (about 1 MB of settings, Autopilot and transcript reads a reconnect, 25 a day
	 * on a link on 22 Oct 2026); a device that lost the copy asks `fresh`.
	 */
	reads?: { slim: string; encoders: Map<string, (status: unknown, fresh: boolean) => unknown> };
	/** The last `commandsUpdate` list a connection got (JSON): stock repeats an unchanged list, which goes no further. */
	sentCommands?: { conn: HostConnection; json: string };
	/** The session's id, name and automatic title beside a typed name, as its omp last reported them (this computer's sidebar row). */
	sessionId?: string;
	title?: string;
	autoTitle?: string;
}

/** A device's tab here as this computer's Autopilot coordinator sees it (`attachAutopilot`). */
export interface HostedAutopilotTarget {
	/** The tab's resume id: the coordinator's tab id for a run started from it. */
	tabId: string;
	/** The device the tab runs for: a run started from it is charged to it. */
	peer: string;
	sidecar: SidecarLike;
	/** The session file the tab is on, if any. */
	sessionPath?: string;
	/** The tab views a window's tab of this computer (`viewForDevice`): that tab is the coordinator's. */
	viewsWindow: boolean;
}

/** This computer's Autopilot coordinator answering `get_autopilot` / `set_autopilot` for a device's tab. */
export type HostedAutopilot = (
	target: HostedAutopilotTarget,
	command: { type: "get_autopilot" | "set_autopilot" } & Record<string, unknown>,
) => Promise<RpcResponse>;

/**
 * This computer's Momo control tools answering a device's `agent_control_review` / `agent_control_family_edits` for
 * a tab that views a window's session here (`viewForDevice`): the sessions that session's agent opened are this
 * computer's tabs, which only its own control tools know (`attachAgentReview`).
 */
export type HostedAgentReview = (
	target: HostedAutopilotTarget,
	command: { type: "agent_control_review" | "agent_control_family_edits" } & Record<string, unknown>,
) => Promise<RpcResponse>;

const Rtab = z.string().min(1).max(128);
const AbsolutePath = z.string().min(1).refine(isAbsolute, "absolute path required");
const SessionPath = z.string().endsWith(".jsonl");
/**
 * What a device names its tab's session by when it opens or re-attaches it: a stock `.jsonl` file, or the native
 * session id of a tab on another backend (`direct:…`, a Claude Code or Codex id; `isNativeSessionId`), which `#open`
 * takes only for a tab of this computer that holds it, never to start one.
 */
const OpenSessionRef = z
	.string()
	.refine(
		value => (isWslSessionRef(value) ? isIssuedWslSessionRef(value) : isSessionRef(value)),
		"valid owner session reference required",
	);
const DeletableSessionPath = z
	.string()
	.refine(isDeletableSessionPath, "valid session path or native session id required");
const ObservedBotHome = z.object({
	cwd: AbsolutePath,
	sessionId: z.string().min(1),
	sessionPath: SessionPath.refine(isAbsolute),
});
const ObservedBotMail = ObservedBotHome.extend({ journaled: z.boolean(), queued: z.boolean() });
const Scope = z.enum(["local", "global"]);

const RtabParams = z.object({ rtab: Rtab });
const CloseParams = RtabParams.extend({
	expectedTurn: HostCloseTurnSchema.nullable().optional(),
	rejectIfBusy: z.boolean().optional(),
});

function sameLocalSession(file: string | undefined, target: string, canonicalTarget: string): boolean {
	return file !== undefined && (file === target || canonicalLocalPath(file) === canonicalTarget);
}
const ShownParams = z.object({ rtab: Rtab, shown: z.boolean() });
/** The device's own `setShown` viewer of its tab here; this computer's windows and other devices' views count apart. */
const DEVICE_VIEWER = "device";
/** The backend the owner checked a managed worker against and pinned (`SpawnRequest.backend`); absent: none pinned. */
const PinnedBackend = z.unknown().optional();
/**
 * A closed non-OMP tab's conversation id with the backend and resume handle that name it (tab-spawn.ts checks the
 * same on the device): the one session reference besides a stock file a device may open here.
 */
function nativeOpen(params: { sessionPath?: string; backend?: unknown; resumeHandle?: unknown }) {
	const { sessionPath } = params;
	if (!sessionPath || sessionPath.endsWith(".jsonl")) return null;
	const native = nativeCliResume(parseIpcAgentBackendId(params.backend), params.resumeHandle, sessionPath);
	// Its recorded folder is one of this computer's: absolute here, too, or no reopen.
	if (native?.cwd !== undefined && !isAbsolute(native.cwd)) return null;
	return native && { ...native, resumeHandle: params.resumeHandle };
}
const WorkerRequest = z.object({ workerRoute: z.optional(WorkerRouteSchema) });
const OpenParams = z
	.object({
		rtab: Rtab,
		cwd: AbsolutePath.optional(),
		kind: z.enum(["agent", "chat"]).optional(),
		fresh: z.boolean().optional(),
		sessionPath: OpenSessionRef.optional(),
		ownerDeviceId: z.string().optional(),
		sessionRef: OpenSessionRef.optional(),
		backend: PinnedBackend,
		...WorkerRequest.shape,
		resumeHandle: z.unknown().optional(),
		// A tab of another backend's name typed before its first message (the device's saved layout keeps it).
		// A longer one (an older device sent it whole) is cut here; a runaway one is still refused.
		sessionTitle: z
			.string()
			.trim()
			.min(1)
			.max(MAX_OPEN_TITLE_CHARS * 20)
			.transform(openTitleText)
			.optional(),
		sessionTitleSource: z.enum(["user", "auto"]).optional(),
	})
	.refine(
		params =>
			!params.sessionPath ||
			params.sessionPath.endsWith(".jsonl") ||
			(params.backend === undefined && params.resumeHandle === undefined) ||
			nativeOpen(params) !== null,
		"a non-OMP conversation id comes with its own resume handle, or with none",
	)
	.refine(
		params => (params.sessionTitle === undefined) === (params.sessionTitleSource === undefined),
		"a session title comes with who set it",
	);
const RestartParams = z.object({
	rtab: Rtab,
	cwd: AbsolutePath.optional(),
	// The tab's own session only (checked against it): a stock file or the conversation id it resumed.
	sessionPath: z.union([SessionPath, z.string().refine(isNativeSessionId)]).optional(),
});
const AdoptCwdParams = z.object({ rtab: Rtab, cwd: AbsolutePath });
const PresenceReportParams = z.object({ away: z.boolean() });
const CommandParams = z.object({
	rtab: Rtab,
	command: z.object({ type: z.string().min(1) }).passthrough(),
	// Up to the longest window the GUI itself gives a command (a login waits on
	// the browser, a bash or a PR checkout runs long): every command a device sends fits.
	timeoutMs: z.number().int().positive().max(MAX_RPC_COMMAND_TIMEOUT_MS).optional(),
	/** A read the device asks again: its answer goes whole (`encodedReadKey`). */
	fresh: z.boolean().optional(),
});
const SideChannelParams = z.object({ rtab: Rtab, frame: z.object({}).passthrough() });
/**
 * What a device sends through `tab.sideChannel`: its answers to what the tab asked of it (an ask or approval, a host
 * tool or URI call). Anything else would reach the tab's omp or lane as a command of this computer's own
 * (`next_prompt_set`, `next_prompt_shown`, a prompt) past `tab.command`'s checks, so it is refused.
 */
const DEVICE_ANSWER_FRAMES: ReadonlySet<unknown> = new Set([
	"extension_ui_response",
	"host_tool_result",
	"host_uri_result",
]);
/** `versioned`: the global list with its version, what a `sessions.changed` delta applies to (`slimSessionLists`). */
const SessionsListParams = z.object({
	scope: Scope,
	cwd: AbsolutePath.optional(),
	versioned: z.literal(true).optional(),
	page: z.object({ offset: z.number().int().nonnegative(), version: z.string().optional() }).optional(),
	/** An agent's listing (`agent-session-list.ts`): the rows the user hid from agents here come emptied and marked. */
	forAgents: z.literal(true).optional(),
});
const SessionsSearchParams = z.object({
	forAgents: z.literal(true).optional(),
	query: z.string(),
	scope: Scope,
	cwd: AbsolutePath.optional(),
});
const DeletableSessionPathParams = z.object({ sessionPath: DeletableSessionPath });
const DeleteSessionParams = DeletableSessionPathParams.extend({
	backend: z.unknown().optional(),
	resumeHandle: z.unknown().optional(),
});
/** A device asks the kind of what it opens: a stock file, or a conversation id a tab here holds (`#nativeKind`). */
const SessionKindParams = z.object({ sessionPath: OpenSessionRef });
const SessionFolderParams = z.object({ sessionPath: SessionPath, restore: z.boolean().optional() });
const RenameParams = z.object({ sessionPath: OpenSessionRef, name: z.string() });
const MoveParams = z.object({ sessionPath: OpenSessionRef, cwd: AbsolutePath });
/**
 * A read of a stored session by what a device's row names it: another backend's conversation id has no file here
 * (`sessions.messages` refuses it as that, `sessions.pace` and `sessions.folder` answer none).
 */
const SessionRefParams = z.object({ sessionPath: OpenSessionRef });
/** A hand-over's id, the sender's own random one (`handOffSession`). */
const HandoffId = z.string().regex(/^[A-Za-z0-9-]{8,64}$/);
/** The sender's folder may be another system's path, so only this computer's candidates are held to absolute. */
const HandoffFolderParams = z.object({ cwd: z.string().min(1).max(4096), origin: z.string().max(2048).nullable() });
const HandoffPutParams = z.object({
	id: HandoffId,
	rel: z.string().min(1).max(1024),
	offset: z.number().int().min(0),
	dataBase64: z
		.string()
		.max(Math.ceil(HANDOFF_PART_BYTES / 3) * 4)
		.regex(/^[A-Za-z0-9+/]*={0,2}$/),
});
const HandoffCommitParams = z.object({ id: HandoffId, fileName: z.string().min(1).max(255), cwd: AbsolutePath });
const HandoffIdParams = z.object({ id: HandoffId });
/** fs reads root at the tab's cwd; `cwd` covers a tab the host has not opened yet. */
const FsRoot = { rtab: Rtab.optional(), cwd: AbsolutePath.optional() };
const FsListParams = z.object({
	...FsRoot,
	path: z.string().optional(),
	maxDepth: z.number().optional(),
	maxEntries: z.number().optional(),
	filters: z.object({ hideDotfiles: z.boolean(), showIgnored: z.boolean() }).optional(),
});
const FsReadParams = z.object({ ...FsRoot, path: z.string(), maxBytes: z.number().optional() });
const FsReadRangeParams = HostFsReadRangeParams.extend(FsRoot);
const FsReadImageParams = z.object({
	...FsRoot,
	path: z.string(),
	known: z.object({ mtimeMs: z.number(), size: z.number() }).optional(),
});
const FsMutateParams = z.object({ ...FsRoot, mutation: z.unknown() });
const FsSearchParams = z.object({ ...FsRoot, request: z.unknown() });
const ListDirsParams = z.object({ path: z.string().optional(), query: z.string().max(255).optional() });
const MacPermissionRequestParams = z.object({ permission: z.enum(MAC_PERMISSIONS), paneOnly: z.boolean().optional() });
const LaunchProfileGetParams = z.object({ cwd: AbsolutePath });
const LaunchProfileUpdateParams = z.object({ cwd: AbsolutePath, patch: z.record(z.string(), z.unknown()) });
const ModelsUpsertParams = z.object({ input: CustomProviderInputSchema });
const ModelsDeleteParams = z.object({ id: z.string().min(1) });
const ModelsOverrideParams = z.object({
	provider: z.string().min(1).max(200),
	modelId: z.string().min(1).max(400),
	override: ModelOverrideInputSchema.nullable(),
});
const StatsFetchParams = z.object({
	path: z.string().min(1).max(512),
	params: z.record(z.string(), z.string()).optional(),
});
const BenchRunParams = z.object({ ...FsRoot, options: BenchmarkOptionsSchema });
const ModelSetupRunParams = z.object({ request: ModelSetupRequestSchema });
const AccountRotationSetParams = z.object({ mode: z.enum(ACCOUNT_ROTATION_MODES) });
const LocalEnginesSetParams = z.object({ enabled: z.boolean() });
const CreditSpendSetParams = z.object({ enabled: z.boolean() });
const ResourcesGetParams = z.object({ detail: z.boolean().optional() });
const TerminalParams = z.object({ rtab: Rtab, operation: z.object({ action: z.string() }).passthrough() });
const TerminalReadParams = z.object({
	rtab: Rtab,
	read: z.object({
		pick: z
			.string()
			.max(32)
			.refine(value => Number.isInteger(Number(value)) && String(Number(value)) === value),
		lines: z.number().int().min(1).max(MAX_TERMINAL_READ_LINES),
	}),
});
const DesktopUpdateParams = z.object({ action: z.enum(HOST_UPDATE_ACTIONS) });
/** A session's worktree binding (`IpcTabWorktree`), as the device's agent names it for `host.git.*`. */
const GitWorktree = z.object({
	path: AbsolutePath,
	branch: z.string().min(1).max(255),
	baseCwd: AbsolutePath,
});
const GitWorktreeParams = z.object({ worktree: GitWorktree });
/** `withRemote`: answer `{removal, remote?}`; without it, a desktop older than the remote copy's cleanup gets the bare removal. */
const GitRemoveParams = z.object({ worktree: GitWorktree, withRemote: z.boolean().optional() });
/** `diffChars` mirrors what `momo_compare` may ask for; a bigger number would only ship more diff than it reads. */
const GitEvidenceParams = z.object({ worktree: GitWorktree, diffChars: z.number().int().min(0).max(200_000) });
const GitMergeParams = z.object({ worktree: GitWorktree, label: z.string().max(500) });
const GitWorktreeCreateParams = z.object({
	baseCwd: AbsolutePath,
	// createWorktree checks the name's and the prefix's own shape and says why it refuses one.
	name: z.string().min(1).max(64),
	branchPrefix: z.string().max(200).optional(),
	baseRef: z.string().min(1).max(200).nullable(),
	// The device's id for this one create: its retry gets the same worktree (createWorktree).
	requestId: z.string().min(1).max(100).optional(),
});
const ItemWorktree = GitWorktreeCreateParams.extend({ itemTab: ItemTab });
const ItemAccept = z.object({ ...WorkerRequest.shape, effect: ItemEffect, backend: PinnedBackend });
const ItemVerdict = z.object({ request: z.string().uuid(), allowed: z.boolean(), mailKey: z.string().nullable() });
/** `runChargesFile`: Autopilot runs devices started here, by worktree root (the run's session, when known). */
const RunChargesSchema = z.record(
	z.string(),
	z.object({ device: z.string().min(1), session: z.string().optional() }).strict(),
);
type RunCharge = z.infer<typeof RunChargesSchema>[string];

function parse<T extends z.core.$ZodType>(schema: T, method: string, params: unknown): z.infer<T> {
	const parsed = z.core.safeParse(schema, params ?? {});
	if (!parsed.success) throw new Error(`Invalid ${method} parameters: ${parsed.error.issues[0]?.message ?? ""}`);
	return parsed.data;
}

async function directory(cwd: string): Promise<string> {
	try {
		return (await core().call<string>("fs.directory", { path: cwd })).result;
	} catch (error) {
		if (error instanceof CoreError && (error.code === "file_not_found" || error.code === "not_a_directory"))
			throw codedError(error.code, error.message);
		throw error;
	}
}

/** Tokens one assistant reply used (its `message_end` usage), for the device's daily count. */
function assistantTokens(event: AgentSessionEvent): number {
	if (event.type !== "message_end") return 0;
	const { message } = event;
	if (message.role !== "assistant" || !("usage" in message)) return 0;
	const usage: unknown = message.usage;
	if (typeof usage !== "object" || usage === null || !("totalTokens" in usage)) return 0;
	const total = usage.totalTokens;
	return typeof total === "number" && Number.isFinite(total) && total > 0 ? total : 0;
}

export class LocalHostServices implements HostServices {
	readonly #deps: HostServicesDeps;
	readonly #graceMs: number;
	readonly #tabs = new Map<string, HostTab>();
	readonly #botClaims = new Set<string>();
	/** Moves a device's command has on its way, by `resumeId` (turn-resume.ts `trackMove`). */
	readonly #moves = new MovesInFlight();
	readonly #uploadOwner = ++nextUploadOwner;
	#claimSerial = 0;
	/** An answer with attachments for a tab that runs here is one claimed step (`TargetAnswer`), as `localTabs.targetAnswer` is for a window's. */
	readonly #answers = new TargetAnswer({
		askOpen: (tabId, id) => this.#byResume(tabId)?.asks.has(id) === true,
		claim: (tabId, id) => {
			const tab = this.#byResume(tabId);
			if (!tab?.asks.has(id) || tab.askClaims.has(id)) return null;
			const claim = ++this.#claimSerial;
			tab.askClaims.set(id, claim);
			return claim;
		},
		release: (id, claim) => {
			for (const tab of this.#tabs.values()) if (tab.askClaims.get(id) === claim) tab.askClaims.delete(id);
		},
		route: async (tabId, id, response, claim) => {
			const tab = this.#byResume(tabId);
			try {
				if (!tab?.asks.has(id)) return false;
				this.#answer(tab, response, "host", undefined, claim);
				return true;
			} finally {
				tab?.askClaims.delete(id);
			}
		},
	});
	/** Live connections that have talked to us; `sessions.changed` goes to each. */
	readonly #conns = new Set<HostConnection>();
	readonly #itemsReaders = new Set<HostConnection>();
	readonly #legacyBotReaders = new Set<HostConnection>();
	readonly #legacyListeners = new Set<(active: boolean) => void | Promise<void>>();
	#legacyAudience?: boolean;
	#legacySync = Promise.resolve();
	#itemsRevision = 0;
	/** Each connected device's latest connection, for events meant for one device. */
	readonly #connOf = new Map<string, HostConnection>();
	readonly #itemChecks = new Map<
		string,
		{ conn: HostConnection; mailKey: string | null; answer: (allowed: boolean) => void }
	>();
	/** Each tab's browser relay (`browser_relay_start`'s answer), tunnelled to the device's Preview page (`host.previewRelay.*`). */
	readonly #relays = new PreviewRelayTunnels();
	/** Each device connection to a tab's dev server (`host.portTunnel.*`), dialed only to the tab's own ports. */
	readonly #ports = new HostPortDials();
	#sessionsTimer: NodeJS.Timeout | undefined;
	/**
	 * Session file → the exit of the omp a device tab closed here ran it in: the device closes its tab
	 * before it deletes the session, and the delete waits for that omp to let go of the file.
	 */
	readonly #exiting = new Map<string, Promise<void>>();
	/**
	 * Tabs whose `tab.open` is still awaiting (folder, session kind), and those of them the device closed meanwhile:
	 * that close found no tab, so the open must not make one, or it would hold its session with nobody to close it.
	 */
	readonly #opening = new Map<string, Set<{ sessionPath?: string }>>();
	readonly #closedWhileOpening = new Set<string>();
	/**
	 * Views whose window tab closed while their device was away (it never heard `viewEnded`): its return under that
	 * rtab is told the view ended once, never given an omp of its own on a session its owner closed.
	 */
	readonly #endedViews = new Set<string>();
	/**
	 * The native sessions of the device tabs on another backend this computer closed, by device and native id, newest
	 * last: the device's `tab.open` of that id continues it here (`#open`), and only that device's (another device or a
	 * forged id finds nothing). A tab of this computer that a deletion closes is refused by its tombstone first.
	 */
	readonly #closedNative = new Map<string, HostNativeRestore>();
	readonly #runningListeners = new Set<() => void>();
	readonly #remoteOpenedListeners = new Set<() => void>();
	readonly #windowHeldListeners = new Set<() => void>();
	/** `windowHeldSessions` as last announced to the windows. */
	#windowHeldSnapshot = "[]";
	/**
	 * What the review list last said of each child of this computer it names: opener session file → that list's
	 * failed or unmerged children (`sessions.list` tells a device, whose tabs hold neither opener nor child).
	 */
	readonly #childProblems = new Map<string, Map<string, "failed" | "unmerged">>();
	/** `remoteOpened` as last sent to the devices and the windows, batched with the live list. */
	#remoteOpenedSnapshot = "[]";
	/**
	 * The last shared read's opener and holder snapshot. A tab taking a session can change both before a journal write.
	 * Undefined until a device read the list.
	 */
	#listingSnapshot: string | undefined;
	/**
	 * The global list as the devices get it (each row with who opened it, whether a tab here holds it, its children's
	 * verdict), numbered: a change goes to every device as what changed (`slimSessionLists`), or as a bare
	 * `sessions.changed` to a device that reads the whole list again.
	 */
	readonly #refs = new WeakMap<SidecarLike, { ownerRef: string; stamp: number; file?: string }>();
	onOwnerListChange: SessionListShare["onChange"] = null;
	readonly #deviceList = new SessionListShare(async () => {
		const { sessionIndex, ownerDevice } = this.#deps;
		if (!ownerDevice || !sessionIndex.ownerCatalog) return this.#decorated(await sessionIndex.list("global"));
		const catalog = await sessionIndex.ownerCatalog(
			ownerDevice(),
			this.#lanes().map(({ lane }) => lane),
		);
		return { ...catalog, sessions: this.#decorated(catalog.sessions) };
	});

	ownerSessions() {
		return this.#deviceList.current();
	}

	// Serialize owner lookups and claims across desktop, phone and paired RPC, including aliases
	// of the same journal. This protects the gap while resolving its local resume proof.
	#catalogClaim: Promise<void> = Promise.resolve();
	claimCatalog<T>(claim: () => Promise<T>): Promise<T> {
		const result = this.#catalogClaim.then(claim);
		this.#catalogClaim = result.then(
			() => {},
			() => {},
		);
		return result;
	}

	#identity(sidecar: SidecarLike, file?: string) {
		let identity = this.#refs.get(sidecar);
		if (!identity || (identity.file && identity.file !== file && !identity.file.startsWith("momo-pending-"))) {
			identity = { ownerRef: `momo-live:${randomUUID()}`, stamp: Date.now() };
			this.#refs.set(sidecar, identity);
		}
		identity.file = file;
		return { ownerRef: identity.ownerRef, stamp: identity.stamp };
	}

	#lanes() {
		const local = (this.#deps.localTabs.ownerLanes?.() ?? []).flatMap(fact => {
			const sidecar = this.#deps.localTabs.sidecarOf?.(fact.tabId);
			return sidecar
				? [
						{
							local: fact.tabId,
							hosted: undefined as HostTab | undefined,
							lane: { ...fact, ...this.#identity(sidecar, fact.sessionPath) },
						},
					]
				: [];
		});
		const hosted = [...this.#tabs.values()]
			.filter(tab => !tab.viewing && !tab.itemTab && tab.catalogStarted)
			.map(tab => ({
				local: undefined,
				hosted: tab,
				lane: {
					...this.#identity(tab.sidecar, tab.sessionFile),
					tabId: tab.resumeId,
					sessionPath: tab.sessionFile,
					cwd: tab.sidecar.cwd,
					kind: tab.sidecar.kind,
					backend: tab.sidecar.backend,
					title: tab.title ?? undefined,
					status: tab.run.running ? "running" : tab.sidecar.status,
				},
			}));
		return [...local, ...hosted];
	}

	async catalogLane(ref: string) {
		this.#deviceList.stale();
		const catalog = await this.ownerSessions();
		const row = catalog.sessions.find(row => row.sessionRef === ref || row.path === ref);
		if (!row) throw codedError("session_not_open", "This session has ended.");
		const owner = this.#lanes().find(item => item.lane.ownerRef === row.liveRef);
		if (!owner && row.path.startsWith("momo-live:")) throw codedError("session_not_open", "This session has ended.");
		return { owner, path: row.path, cwd: row.cwd, kind: row.kind ?? ("agent" as const) };
	}
	#remoteOpenedTimer: NodeJS.Timeout | undefined;
	#quota: PeerQuota | null = null;
	#memory: HostMemory | null = null;
	#resume: Pick<TurnResume, "sync" | "cancelWait" | "relaunchContinuation"> | null = null;
	#autopilot: HostedAutopilot | null = null;
	#agentReview: HostedAgentReview | null = null;
	/** Autopilot runs a device started here (worktree root → deviceId), read once from `runChargesFile`. */
	#runCharges: Map<string, RunCharge> | null = null;
	/** Saves `#runCharges`: a charge changes on a turn's event, so a full disk must never throw into it. */
	#chargesSaver: AtomicSaver | null = null;
	/** The run (worktree root) a window tab holding a session belongs to: the run itself or one of its children. */
	#runRootOfSession: ((sessionPath: string) => string | undefined) | null = null;
	/** The calls a device's session made while the device was away, kept for it (`keptCallsFile`). */
	readonly #kept: KeptCalls | null;
	/** The views `viewSession` made for this computer's windows: the ones that carry out an absent device's calls. */
	readonly #windowViews = new WeakSet<HostedTabView>();
	/**
	 * Shows a session a device's tab here runs in a window of this computer, in the background (ipc.ts, through the
	 * spawn path's `viewSession`), so that window carries out the calls the absent device was never handed.
	 */
	showAway: ((sessionPath: string) => void) | null = null;

	constructor(deps: HostServicesDeps) {
		this.#deps = deps;
		this.#graceMs = deps.graceMs ?? HOST_TAB_GRACE_MS;
		this.#kept = deps.keptCallsFile ? new KeptCalls(deps.keptCallsFile) : null;
		this.#deviceList.onChange = delta => {
			this.onOwnerListChange?.(delta);
			const slim = delta && Buffer.byteLength(JSON.stringify(delta)) <= 1024 * 1024 ? delta : null;
			for (const conn of this.#conns)
				emitSafely(conn, SESSIONS_CHANGED_EVENT, slim && conn.slim?.sessionLists === true ? slim : null);
		};
	}

	/** Paired devices with a host tab running a turn here (connected or in their grace period). */
	runningPeers(): string[] {
		const peers = new Set<string>();
		for (const tab of this.#tabs.values()) if (runBusy(tab.run)) peers.add(tab.peerId);
		return [...peers];
	}

	/** Called whenever a host tab starts or stops running a turn; returns the unsubscribe. */
	onRunningChange(listener: () => void): () => void {
		this.#runningListeners.add(listener);
		return () => {
			this.#runningListeners.delete(listener);
		};
	}

	/** Per-device daily model limits (RemoteDevices owns the peer store they live in). */
	attachQuota(quota: PeerQuota): void {
		this.#quota = quota;
	}

	/** Memory shared with the devices that use this computer (set in index.ts once memory exists). */
	attachMemory(memory: HostMemory): void {
		this.#memory = memory;
	}

	/**
	 * This computer's resume coordinator (turn-resume.ts), which takes the tabs here as its own:
	 * it keeps their markers, continues them after a crash or quit, and holds a network failure
	 * until this computer's connection is back. Its hosted-tab ids are {@link resumeId}s.
	 */
	attachResume(resume: Pick<TurnResume, "sync" | "cancelWait" | "relaunchContinuation">): void {
		this.#resume = resume;
	}

	/**
	 * This computer's Autopilot coordinator (built after this service, with the IPC handlers): a device's
	 * `get_autopilot` / `set_autopilot` are its, never the omp's, so a run of a folder here is this computer's run
	 * (worktree, guard, shipping, restart) whichever device asked; a start counts as one of the device's requests.
	 */
	attachAutopilot(autopilot: HostedAutopilot): void {
		this.#autopilot = autopilot;
	}

	/** This computer's control tools for a device viewing a window's session (see {@link HostedAgentReview}). */
	attachAgentReview(review: HostedAgentReview): void {
		this.#agentReview = review;
	}

	/**
	 * The review list of the session `sessionPath` changed on this computer: every device tab viewing it hears it (a
	 * device's own tab is its own opener, so its list is the device's).
	 */
	agentReviewChanged(sessionPath: string, review: AgentReviewResult): void {
		const problems = new Map<string, "failed" | "unmerged">();
		for (const item of review.items) {
			// A child on another device is that device's row, not one of this computer's.
			if (!item.sessionPath || item.device) continue;
			const problem = item.failed ? "failed" : reviewUnmerged(item) ? "unmerged" : undefined;
			if (problem) problems.set(item.sessionPath, problem);
		}
		const before = JSON.stringify([...(this.#childProblems.get(sessionPath) ?? [])]);
		if (problems.size > 0) this.#childProblems.set(sessionPath, problems);
		else this.#childProblems.delete(sessionPath);
		// A device reads the list again only when told: a child's landing check ends after its file last changed.
		if (JSON.stringify([...problems]) !== before) this.sessionsChanged();
		for (const tab of this.#tabs.values())
			if (tab.viewing === "window" && tab.sessionFile === sessionPath) this.#emit(tab, AGENT_REVIEW_EVENT, review);
	}

	/** A device tab's sidecar by its resume id (the coordinator reads a start's source tab through it). */
	sidecarOf(id: string): SidecarLike | null {
		return this.#byResumeId(id)?.sidecar ?? null;
	}

	/** R8 P1-10: Returns true if any hosted tab matching `tabId` (by `rtab` or `resumeId`) currently has an active turn. */
	isTabBusy(tabId: string): boolean {
		for (const tab of this.#tabs.values()) {
			if ((tab.rtab === tabId || tab.resumeId === tabId) && runBusy(tab.run)) return true;
		}
		return false;
	}

	/** R8 P1-11: All locally-owned sidecars hosted for paired devices (excluding views of window tabs). */
	allOwnedSidecars(): SidecarLike[] {
		const out: SidecarLike[] = [];
		for (const tab of this.#tabs.values()) {
			if (!tab.viewing) out.push(tab.sidecar);
		}
		return out;
	}

	#charges(): Map<string, RunCharge> {
		if (this.#runCharges) return this.#runCharges;
		const file = this.#deps.runChargesFile;
		const stored = RunChargesSchema.safeParse(file ? readJson(file) : undefined);
		this.#runCharges = new Map(stored.success ? Object.entries(stored.data) : []);
		return this.#runCharges;
	}

	#saveCharges(): void {
		const file = this.#deps.runChargesFile;
		if (!file) return;
		this.#chargesSaver ??= new AtomicSaver(file, { mode: 0o600 }, error =>
			console.warn(`[remote-host] run charges not saved: ${error}`),
		);
		this.#chargesSaver.save(`${JSON.stringify(Object.fromEntries(this.#charges()), null, "\t")}\n`);
	}

	/**
	 * A device started an Autopilot run here (hosted-autopilot.ts). The run is a tab of this computer's window, not
	 * the device's tab, so its turns would spend this computer's models outside the device's quota: until it ends,
	 * every reply of the run and its children counts against the device (`runEvents`), whether or not the device
	 * still shows it. A device tab viewing the run's session (`session`) counts nothing of it, so no reply counts twice.
	 */
	chargeRun(root: string, deviceId: string, session?: string): void {
		this.#charges().set(root, { device: deviceId, ...(session ? { session } : {}) });
		this.#saveCharges();
	}

	/** Events of a tab of the Autopilot run at `root` (the run or one of its children): its replies' tokens. */
	runEvents(root: string, events: readonly AgentSessionEvent[]): void {
		const charge = this.#charges().get(root);
		if (!charge) return;
		let tokens = 0;
		for (const event of events) tokens += assistantTokens(event);
		if (tokens > 0) this.#quota?.record(charge.device, { tokens });
	}

	/**
	 * An Autopilot notice of a run here (a stop, its end, a release): the device that started it (its charge, whether
	 * or not it still shows the run) and every device with a tab on the run's session hear it once each.
	 */
	autopilotNotice(
		run: { root?: string; sessionPath?: string },
		notice: Omit<AutopilotNoticeEvent, "sessionPath">,
	): void {
		const charge = run.root ? this.#charges().get(run.root) : undefined;
		const sessionPath = run.sessionPath ?? charge?.session;
		const devices = new Set<string>(charge ? [charge.device] : []);
		if (sessionPath)
			for (const tab of this.#tabs.values())
				if ((tab.sessionFile ?? tab.resumeSessionPath) === sessionPath) devices.add(tab.peerId);
		const event: AutopilotNoticeEvent = { ...notice, ...(sessionPath ? { sessionPath } : {}) };
		for (const deviceId of devices) {
			const conn = this.#connOf.get(deviceId);
			if (conn) emitSafely(conn, AUTOPILOT_NOTICE_EVENT, event);
		}
	}

	/** The run at `root` ended: nothing of it counts any more. */
	endRun(root: string): void {
		if (this.#charges().delete(root)) this.#saveCharges();
	}

	/**
	 * Which run a window tab holding a session belongs to (the coordinator's `runRootOf` for that session's owner, set
	 * with the IPC handlers like `attachAutopilot`): a device viewing a charged run's child is deduped too.
	 */
	attachRunLookup(lookup: (sessionPath: string) => string | undefined): void {
		this.#runRootOfSession = lookup;
	}

	/** A session of a charged run (the run or a child): its replies count through `runEvents`, never through a view. */
	#chargedSession(sessionPath: string | undefined): boolean {
		if (!sessionPath) return false;
		const charges = this.#charges();
		const root = this.#runRootOfSession?.(sessionPath);
		if (root !== undefined && charges.has(root)) return true;
		for (const charge of charges.values()) if (charge.session === sessionPath) return true;
		return false;
	}

	/** A tab this computer runs for a paired device compacts its context: an automatic update restart waits for it. */
	compacting(): boolean {
		return [...this.#tabs.values()].some(tab => !tab.viewing && tab.run.compacting === true);
	}

	/** The resume rules' inputs for the tabs this computer runs for paired devices. */
	resumeFacts(): ResumeFact[] {
		return [...this.#tabs.values()].flatMap(tab => {
			if (tab.viewing || tab.itemTab) return [];
			const fact: ResumeFact = {
				tabId: tab.resumeId,
				winId: 0,
				peer: tab.peerId,
				cwd: tab.sidecar.cwd,
				kind: tab.sidecar.kind,
				running: tab.run.running,
				stopped: tab.stopped === true,
				awaitingUi: tab.asks.size > 0,
				awaitingConnection: tab.awaitingConnection === true,
			};
			if (tab.sessionFile) fact.sessionFile = tab.sessionFile;
			if (tab.touched) fact.touched = tab.touched;
			if (tab.prompted) fact.prompted = tab.prompted;
			if (tab.exits) fact.exits = tab.exits;
			if (runSettling(tab.run)) fact.settling = true;
			if (tab.lastRun) fact.lastRun = tab.lastRun;
			if (tab.retryBlocked) fact.retryBlocked = true;
			if (tab.retry) fact.retry = tab.retry;
			return [fact];
		});
	}

	/** Hold or release the tab's turn for this computer's connection; the device shows the wait. */
	setAwaitingConnection(id: string, awaiting: boolean): void {
		const tab = this.#byResumeId(id);
		if (!tab || (tab.awaitingConnection === true) === awaiting) return;
		tab.awaitingConnection = awaiting;
		this.#emit(tab, "awaitingConnection", awaiting);
		for (const view of tab.views) view.emit("awaitingConnection", awaiting);
		this.workChanged();
	}

	setResuming(id: string, resuming: boolean): void {
		const tab = this.#byResumeId(id);
		if (tab) tab.resuming = resuming;
	}

	/** Show (or with `undefined` clear) the hosted tab's wait for a provider's limit; its device counts it down and may cancel it. */
	setScheduledRetry(id: string, retry: IpcScheduledRetry | undefined): void {
		const tab = this.#byResumeId(id);
		if (!tab || tab.scheduledRetry === retry) return;
		if (retry) tab.scheduledRetry = retry;
		else delete tab.scheduledRetry;
		this.#emit(tab, "scheduledRetry", scheduledRetryArg(retry));
		for (const view of tab.views) view.emit("scheduledRetry", retry);
	}

	/** The omps here that run for paired devices, for idle release: pid and title. */
	memoryTabs(): Array<{ tabId: string; pid?: number; label: string }> {
		return [...this.#tabs.values()].flatMap(tab =>
			tab.viewing
				? []
				: [
						{
							tabId: tab.resumeId,
							...(tab.sidecar.pid !== undefined ? { pid: tab.sidecar.pid } : {}),
							label: `${tab.title || tab.resumeId} (for ${tab.origin.name})`,
						},
					],
		);
	}

	/** Spawn a hosted tab's omp if it has not run yet (a revived tab); its sidecar, or null when it is gone. */
	startTab(id: string): SidecarLike | null {
		const tab = this.#byResumeId(id);
		if (!tab || tab.itemTab) return null;
		this.#start(tab);
		return tab.sidecar;
	}

	noteStopped(id: string): void {
		const tab = this.#byResumeId(id);
		if (!tab) return;
		tab.stopped = true;
		this.#resume?.sync();
	}

	/** Resolves once no move of the hosted tab is on its way: its `touched` is final for the resume rules (`ResumePool.movesSettled`). */
	movesSettled(id: string): Promise<void> {
		return this.#moves.settled(id);
	}

	/** The tab this computer runs for `peerId` on `sessionPath`, if any. */
	tabForSession(sessionPath: string, peerId: string): string | null {
		for (const tab of this.#tabs.values())
			if (tab.peerId === peerId && tab.sessionFile === sessionPath) return tab.resumeId;
		return null;
	}

	/** The sessions the tabs here run for paired devices, for the one summary builder (session-summaries.ts). */
	summarySources(): SummarySource[] {
		return [...this.#tabs.values()].flatMap(tab => {
			// A tab that shows another tab's omp (a window's here, another device's tab here): that tab is the source.
			if (tab.viewing) return [];
			const facts = (): SummaryFacts | null => {
				const { sidecar } = tab;
				const status = tab.run.running && sidecar.status === "ready" ? "running" : sidecar.status;
				const requests = Array.from(tab.asks.values()).flatMap(held => held.summary ?? []);
				const ask = requests.some(request => request.kind === "approval") ? "approval" : requests[0]?.kind;
				const failure = sidecar.statusPayload ? failureOf(sidecar.statusPayload) : undefined;
				return {
					// A tab whose omp has named no file yet: under the device's own tab id, which its view looks it up by.
					sessionPath: tab.sessionFile ?? unsavedSessionKey(tab.rtab),
					tabId: tab.resumeId,
					cwd: sidecar.cwd,
					kind: sidecar.kind,
					status,
					...(status === "running" && runSettling(tab.run) ? { settling: true as const } : {}),
					...(tab.run.compacting === true ? { compacting: true as const } : {}),
					...(status === "running" && tab.run.since !== undefined ? { since: tab.run.since } : {}),
					...(ask ? { ask, requests } : {}),
					...(tab.awaitingConnection ? { awaitingConnection: true as const } : {}),
					...(tab.waitsForDevice ? { waitsForDevice: tab.origin.name } : {}),
					...(status === "error" && sidecar.statusPayload?.sessionHeld ? { sessionHeld: true as const } : {}),
					...(status === "starting" && sidecar.statusPayload?.queued ? { queued: true as const } : {}),
					...(failure ? { failure } : {}),
					...(tab.sessionId === undefined ? {} : { sessionId: tab.sessionId }),
					...(tab.title ? { title: tab.title } : {}),
					...(tab.autoTitle ? { autoTitle: tab.autoTitle } : {}),
					openFor: tab.origin.name,
				};
			};
			return [{ sidecar: tab.sidecar, facts }];
		});
	}

	/** This computer's summaries changed: every connected device hears what changed (`host.summaries`). */
	summariesChanged(delta: SummaryDelta): void {
		if (this.#deps.ownerDevice) this.sessionsChanged();
		for (const conn of this.#conns) emitSafely(conn, SUMMARIES_EVENT, delta);
	}

	/** The omps here that run for paired devices, as members of a shared checkout (`checkout-peers.ts`). */
	checkoutMembers(): CheckoutMember[] {
		return [...this.#tabs].flatMap(([key, tab]) => {
			const { sidecar } = tab;
			const request = sidecar.bridgeRequest?.bind(sidecar);
			if (tab.viewing || !request || sidecar.status !== "ready") return [];
			return [
				{
					key: `hosted:${key}`,
					// Its control tools answer on the device, which knows nothing of this computer's checkouts.
					id: null,
					title: tab.title ?? "",
					cwd: sidecar.cwd,
					...(tab.sessionFile ? { sessionPath: tab.sessionFile } : {}),
					device: tab.origin.name,
					canMessage: false,
					owner: sidecar,
					request,
				},
			];
		});
	}

	/** The omps here that run a turn (or background work) for paired devices, with their bridge requests: the update restart's probe (`background-work.ts`). */
	runningBridges(): BackgroundWorkMember[] {
		return [...this.#tabs].flatMap(([key, tab]) => {
			const { sidecar } = tab;
			const request = sidecar.bridgeRequest?.bind(sidecar);
			if (tab.viewing || !tab.run.running || !request || sidecar.status !== "ready") return [];
			return [{ key: `hosted:${key}`, request }];
		});
	}

	/** Called whenever `remoteOpened` changed, once a burst settles; returns the unsubscribe. */
	onRemoteOpenedChange(listener: () => void): () => void {
		this.#remoteOpenedListeners.add(listener);
		return () => {
			this.#remoteOpenedListeners.delete(listener);
		};
	}

	/**
	 * The tabs this computer's windows hold on a paired device that a session of this computer opened: every view of its
	 * sessions (its other windows, its phone pages, a device's section of it) nests each under its opener.
	 */
	remoteOpened(): RemoteOpenedTab[] {
		return this.#deps.windowRemoteOpened?.() ?? [];
	}

	/** This computer's Mobile web address changed: every connected device hears it (`host.mobileWeb.changed`). */
	mobileWebLinkChanged(url: string | null): void {
		for (const conn of this.#conns) emitSafely(conn, MOBILE_WEB_LINK_EVENT, { url });
	}

	/**
	 * Something a session's work hangs on changed (a turn, background work, an ask, a tab taking or leaving a session,
	 * here or in a window): the summaries are built again, and the tabs this computer's sessions opened on paired
	 * devices go to every device and window once a burst settles (`REMOTE_OPENED_DEBOUNCE_MS`), only when they differ.
	 */
	workChanged(): void {
		this.#deps.updateWorkChanged?.();
		this.#deps.summaries?.changed();
		if (this.#remoteOpenedTimer) return;
		this.#remoteOpenedTimer = setTimeout(() => {
			this.#remoteOpenedTimer = undefined;
			const tabs = this.remoteOpened();
			const opened = JSON.stringify(tabs);
			if (opened === this.#remoteOpenedSnapshot) return;
			this.#remoteOpenedSnapshot = opened;
			for (const conn of this.#conns) emitSafely(conn, REMOTE_OPENED_EVENT, { tabs });
			for (const listener of this.#remoteOpenedListeners) listener();
		}, REMOTE_OPENED_DEBOUNCE_MS);
		this.#remoteOpenedTimer.unref?.();
	}

	/** A dedicated bot reopen must not start a writer in front of a device's still-opening tab. */
	holdsOrOpensSession(sessionPath: string): boolean {
		if (this.#runner(sessionPath)) return true;
		for (const opens of this.#opening.values())
			for (const open of opens) if (open.sessionPath === sessionPath) return true;
		return false;
	}

	/**
	 * A window of this computer opens `sessionPath`, which a paired device's tab here runs: the tab as that
	 * window's sidecar (hosted-view.ts), so one omp serves both. Null when no tab here holds the session.
	 */
	viewSession(sessionPath: string): HostedTabView | null {
		const tab = sessionPath.startsWith("momo-live:")
			? this.#lanes().find(item => item.lane.ownerRef === sessionPath)?.hosted
			: this.#runner(sessionPath);
		if (!tab) return null;
		const view: HostedTabView = new HostedTabView({
			sidecar: tab.sidecar,
			promptOrigin: { deviceId: PROMPT_ORIGIN_HOST_ID, name: tab.origin.hostName },
			labelTranscript: data => labelForViewer(data, tab.origin.name, tab.origin.hostName),
			start: () => this.#start(tab),
			answer: frame => this.#answer(tab, frame, "host", view),
			stopped: () => this.noteStopped(tab.resumeId),
			prompting: () => expectHostStart(tab),
			cancelWait: () => this.#resume?.cancelWait(tab.resumeId),
			// A device's tab here has no cut-off row: the resume offers only a window's own tab (interrupted-work.md).
			cutOff: () => {},
			snapshot: () => ({
				asks: Array.from(tab.asks.values(), held => held.request),
				...(tab.sessionId === undefined ? {} : { sessionId: tab.sessionId }),
				...(tab.title ? { title: tab.title } : {}),
				...(tab.autoTitle ? { autoTitle: tab.autoTitle } : {}),
				...(tab.awaitingConnection ? { awaitingConnection: true } : {}),
				run: runReading(tab.run),
			}),
			// The device owns this tab and sets its omp's level itself; a window's view leaving sends nothing, so the
			// device's stream never drops under it.
			subagentLevel: level => level,
			leave: left => {
				tab.views.delete(left);
			},
		});
		tab.views.add(view);
		this.#windowViews.add(view);
		// The window's pool listens once this returns: a device away past the notice has calls for it.
		if (tab.away) queueMicrotask(() => this.#syncHostWait(tab));
		return view;
	}

	/**
	 * Deliver a side-channel frame from the device, a window here or a device viewing the tab (`side`). The first
	 * answer to an ask wins: the other parties' cards close as answered elsewhere (`answered:<id>`, the pool's synthetic
	 * cancel), and their later answer is refused (`already_answered`) instead of reaching the omp.
	 */
	#byResume(resumeId: string): HostTab | undefined {
		for (const tab of this.#tabs.values()) if (tab.resumeId === resumeId) return tab;
		return undefined;
	}

	#answer(
		tab: HostTab,
		frame: { type?: unknown; id?: unknown },
		side: string,
		from?: HostedTabView,
		claim?: number,
	): void | Promise<void> {
		if ((frame.type === "host_tool_result" || frame.type === "host_uri_result") && typeof frame.id === "string") {
			// The device took over a call this computer kept for it: the omp had its answer long ago.
			if (frame.id.startsWith(KEPT_CALL_PREFIX)) {
				const session = tab.keptHanded?.get(frame.id) ?? tab.sessionFile;
				if (side === "device" && session) return this.#kept?.settle(tab.peerId, session, frame.id);
				return;
			}
			tab.hostCalls.delete(frame.id);
			if (tab.awayRan?.delete(frame.id)) {
				tab.sidecar.sendSideChannel(withAwayNote(frame, tab.origin));
				return;
			}
		}
		const id = frame.type === "extension_ui_response" && typeof frame.id === "string" ? frame.id : undefined;
		// An agent's answer holds the question while its attachments go in: no other answer lands (`being_answered`).
		const held = id === undefined ? undefined : tab.askClaims.get(id);
		if (held !== undefined && held !== claim)
			throw codedError("being_answered", "An agent is answering this question right now");
		const first = id === undefined ? undefined : tab.answered.get(id);
		if (first !== undefined && first !== side)
			throw codedError("already_answered", "Another device already answered this request");
		const question = id === undefined ? undefined : tab.asks.get(id);
		const delivered = tab.sidecar.sendSideChannel(frame);
		// An answer to an ask or approval: the turn no longer waits on a person.
		if (id === undefined || !tab.asks.delete(id)) return;
		if (question?.summary && !tab.viewing && question.summary.kind !== "approval") {
			const { request } = question;
			const title =
				request.method === "ask"
					? request.questions?.[0]?.question
					: "title" in request
						? request.title
						: undefined;
			const decision =
				(request.method === "ask" && "answers" in frame && Array.isArray(frame.answers)) ||
				(request.method === "form" &&
					"data" in frame &&
					frame.data !== null &&
					typeof frame.data === "object" &&
					!Array.isArray(frame.data)) ||
				((request.method === "input" || request.method === "select" || request.method === "editor") &&
					"value" in frame &&
					typeof frame.value === "string");
			if (
				decision &&
				!(typeof title === "string" && title.startsWith(AGENT_CARD_PREFIX)) &&
				!("cancelled" in frame && frame.cancelled === true) &&
				!("timedOut" in frame && frame.timedOut === true)
			) {
				const record = () =>
					recordWorkAnswer(tab.sidecar, tab.resumeId, id, hostedAnswerActor.get(frame) ?? "unknown");
				if (delivered) void delivered.then(record, () => {});
				else record();
			}
		}
		tab.answered.set(id, side);
		const oldest = tab.answered.keys().next().value;
		if (tab.answered.size > ANSWERED_KEPT && oldest !== undefined) tab.answered.delete(oldest);
		const cancel: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: `answered:${id}`,
			method: "cancel",
			targetId: id,
		};
		if (side !== "device") this.#emit(tab, "extensionUi", cancel);
		for (const view of tab.views) if (view !== from) view.emit("extensionUi", cancel);
		this.#resume?.sync();
		this.workChanged();
	}

	/**
	 * After a crash or quit: the tab a marker names, again, not yet started and waiting for its
	 * device like a dropped connection's (grace period). The device's `tab.open` re-attaches it.
	 * A session a window's tab here (restored by the same relaunch) or another device's tab already holds is viewed,
	 * as the device's own open would. Answers the tab whose omp continues the turn: the revived tab, or for a view the
	 * tab it views, because a view has no resume facts and a continuation keyed to it would be dropped as a closed tab's.
	 * Null when the marker's id is not a tab of `peer`'s.
	 */
	reviveTab(peer: PeerInfo, marker: Pick<ResumeMarker, "tab" | "cwd" | "kind" | "sessionPath">): string | null {
		const prefix = resumeId(peer.deviceId, "");
		const rtab = marker.tab.startsWith(prefix) ? marker.tab.slice(prefix.length) : "";
		if (!Rtab.safeParse(rtab).success) return null;
		// A managed process only resumes after its owner reconnects and presents its saved receipt.
		if (ItemTab.safeParse(rtab).success) return null;
		const existing = this.#tabs.get(this.#key(peer.deviceId, rtab));
		if (existing) return this.#continuesIn(existing);
		const holder = marker.sessionPath ? this.#holderView(peer, marker.sessionPath) : null;
		const tab = holder
			? this.#createTab(peer, rtab, holder.sidecar.cwd, holder.sidecar.kind, false, marker.sessionPath, null, holder)
			: this.#createTab(peer, rtab, marker.cwd, marker.kind, false, marker.sessionPath, null);
		this.#startGrace(tab);
		return this.#continuesIn(tab);
	}

	/** The tab whose omp runs `tab`'s turns, by the id the resume knows it by: a view's holder, else `tab` itself. */
	#continuesIn(tab: HostTab): string | null {
		if (typeof tab.viewing === "object") return tab.viewing.resumeId;
		if (tab.viewing !== "window") return tab.resumeId;
		return tab.sessionFile ? (this.#deps.localTabs.sessionOwner(tab.sessionFile)?.tabId ?? null) : null;
	}

	async call(
		peer: PeerInfo,
		method: string,
		params: unknown,
		conn: HostConnection,
		signal?: AbortSignal,
		requestId?: string,
	): Promise<unknown> {
		if (!this.#conns.has(conn)) {
			this.#conns.add(conn);
			const counts = this.#deps.localTabs.modelWait?.snapshot.local;
			if (counts && Object.keys(counts).length > 0) emitSafely(conn, MODEL_WAIT_EVENT, { counts });
			this.#connOf.set(peer.deviceId, conn);
		}
		this.#connOf.set(peer.deviceId, conn);
		switch (method) {
			case "host.item.fence":
				await this.#itemReceipt(peer, conn, "capability", { op: "ready" });
				return 1;
			// The backend a managed worker opened here would run on, for the owner's pre-flight check: null when this
			// computer cannot say (no account enabled), which refuses the worker there.
			case "host.item.backend":
				await this.#itemReceipt(peer, conn, "capability", { op: "ready" });
				return this.#deps.peerTabBackend?.(parse(WorkerRequest, method, params).workerRoute) ?? null;
			case "host.item.accept": {
				const { effect, backend, workerRoute } = parse(ItemAccept, method, params);
				// A worker checked on another backend than one opened here now starts on: nothing is accepted for it.
				if (backend !== undefined) {
					await this.#itemReceipt(peer, conn, "capability", { op: "ready" });
					if (this.#backendMoved(backend, workerRoute)) return { backendChanged: true };
				}
				return this.#itemReceipt(peer, conn, `item-${effect.effectKey}`, { op: "accept", effect });
			}
			case "host.item.worktree": {
				const { itemTab, ...input } = parse(ItemWorktree, method, params);
				const fingerprint = hash(
					"sha256",
					JSON.stringify([input.baseCwd, input.name, input.baseRef, input.branchPrefix]),
				);
				const receipt = await this.#itemReceipt(peer, conn, itemTab, { op: "worktree", fingerprint });
				if (receipt !== true) return WorktreeCreateReply.parse(receipt);
				this.#requireItemPeer(peer, conn);
				const made = await createWorktree(input.baseCwd, {
					...input,
					request: { caller: peer.deviceId, id: itemTab },
				});
				const { path, branch, baseCwd } = made;
				await this.#itemReceipt(peer, conn, itemTab, {
					op: "treeCreated",
					fingerprint,
					tree: { path, branch, baseCwd },
				});
				return made;
			}
			// The item owner fetches part of a file of its managed worker: this core checks the receipt (this peer, a
			// live generation), its worktree and the path; the owner checks the dispatch, size and SHA-256.
			case "host.item.artifact": {
				const { itemTab, path, offset, length } = parse(ItemArtifactRead, method, params);
				this.#requireItemPeer(peer, conn);
				const bots = this.#bots();
				if (!bots.pairedArtifactExport) throw codedError("unsupported", "This computer shares no artifacts.");
				const part = await coreCoded(() =>
					bots.pairedArtifactExport?.(peer.deviceId, itemTab, path, offset, length),
				);
				this.#requireItemPeer(peer, conn);
				return part;
			}
			// A device reads an artifact this computer shared with it, by the link's authenticated id: refused once revoked.
			case "host.artifacts.read": {
				const { id } = parse(SharedArtifactRead, method, params);
				const bots = this.#bots();
				if (!bots.pairedArtifactRead) throw codedError("unsupported", "This computer shares no artifacts.");
				return coreCoded(() => bots.pairedArtifactRead?.(peer.deviceId, id));
			}
			case "host.item.verdict": {
				this.#requireItemPeer(peer, conn);
				const { request, allowed, mailKey } = parse(ItemVerdict, method, params);
				const waiting = this.#itemChecks.get(request);
				if (waiting?.conn === conn) waiting.answer(allowed && waiting.mailKey === mailKey);
				return null;
			}
			case "host.item.open":
			case "host.item.start":
			case "host.item.restart": {
				const { rtab } = parse(RtabParams, method, params);
				this.#requireItemPeer(peer, conn);
				ItemTab.parse(rtab);
				if (method === "host.item.open") return this.#open(peer, parse(OpenParams, method, params), conn);
				const tab = this.#tab(peer, rtab);
				if (tab.conn !== conn || tab.itemTab !== rtab || tab.viewing)
					throw codedError("remote_blocked", "This connection does not own the managed tab.");
				if (method === "host.item.restart") {
					const { sessionPath, cwd } = parse(RestartParams, method, params);
					if (!tab.sessionFile || sessionPath !== tab.sessionFile || (cwd && cwd !== tab.sidecar.cwd))
						throw codedError("remote_blocked", "A managed restart requires the bound saved session.");
					await this.#itemReceipt(peer, conn, rtab, { op: "open", session: sessionPath });
					if (this.#tab(peer, rtab) !== tab || tab.conn !== conn || tab.sessionFile !== sessionPath)
						throw codedError("unknown_tab", "The managed worker changed.");
					tab.sidecar.restart(undefined, sessionPath);
				} else {
					await this.#itemReceipt(peer, conn, rtab, { op: "read" });
					if (tab.conn !== conn || this.#tab(peer, rtab) !== tab)
						throw codedError("unknown_tab", "The managed worker changed.");
					this.#start(tab);
				}
				return null;
			}
			case "tab.open": {
				const open = parse(OpenParams, method, params);
				if (ItemTab.safeParse(open.rtab).success) throw codedError("unsupported", "Use the managed open protocol.");
				return open.sessionRef ||
					open.sessionPath?.startsWith("momo-journal:") ||
					open.sessionPath?.startsWith("momo-live:")
					? this.claimCatalog(() => this.#open(peer, open, conn))
					: this.#open(peer, open, conn);
			}
			case "tab.start": {
				const tab = this.#tab(peer, parse(RtabParams, method, params).rtab);
				if (tab.itemTab) throw codedError("unsupported", "Use the managed start protocol.");
				this.#start(tab);
				return null;
			}
			case "tab.restart": {
				const { rtab, cwd, sessionPath } = parse(RestartParams, method, params);
				const tab = this.#tab(peer, rtab);
				if (tab.itemTab) throw codedError("unsupported", "Use the managed restart protocol.");
				const target = cwd ? await directory(cwd) : undefined;
				tab.resumeSessionPath = undefined;
				tab.sidecar.restart(target, sessionPath);
				return null;
			}
			case "tab.adoptCwd": {
				const { rtab, cwd } = parse(AdoptCwdParams, method, params);
				return this.#tab(peer, rtab).sidecar.adoptCwd(cwd);
			}
			case "tab.close": {
				const close = parse(CloseParams, method, params);
				const key = this.#key(peer.deviceId, close.rtab);
				if ("expectedTurn" in close) {
					const tab = this.#tabs.get(key);
					if (this.#opening.has(key)) return false;
					if (!tab) return true;
					const expected = close.expectedTurn;
					const terminal =
						tab.terminalTurn !== undefined &&
						!tab.sidecar.processAlive &&
						(tab.sidecar.status === "error" || tab.sidecar.status === "exited");
					if (
						!expected ||
						expected.omp !== tab.omp ||
						expected.turn !== tab.turnSerial ||
						(!terminal && !tab.finishedTurn) ||
						tab.awaitingStarts?.size ||
						tab.viewing ||
						tab.views.size > 0 ||
						(tab.sidecar.status !== "ready" && tab.sidecar.status !== "asleep" && !terminal) ||
						tab.cutOff ||
						runBusy(tab.run) ||
						tab.run.saga ||
						tab.retry ||
						tab.asks.size ||
						tab.awaitingConnection ||
						tab.scheduledRetry ||
						tab.resuming ||
						this.#resume?.relaunchContinuation(tab.resumeId) === "after_restore"
					)
						return false;
					this.#closeTab(key);
					return true;
				}
				if (close.rejectIfBusy === true) return this.#closeTabIfIdle(key);
				if (this.#opening.has(key) && (!this.#tabs.has(key) || ItemTab.safeParse(close.rtab).success))
					this.#closedWhileOpening.add(key);
				this.#closeTab(key);
				return null;
			}
			case "tab.closeIfIdle": {
				const { rtab } = parse(RtabParams, method, params);
				return this.#closeTabIfIdle(this.#key(peer.deviceId, rtab));
			}
			case "host.item.command":
			case "tab.command": {
				const parsed = parse(CommandParams, method, params);
				// The panels and editors a plugin brings run on this computer: only its own windows and a paired page
				// holding `extensions-admin` approve them (`local/plugin-ui.ts`), never another computer.
				if (parsed.command.type === "plugin_ui_consent")
					throw codedError(
						"remote_blocked",
						"Plugin panels and editors are approved on the computer that runs them.",
					);
				// The prompt-suggestion switch and viewers of a tab on another backend are this computer's own
				// (`nextPromptSuggestions`, `tab.shown`): a device never sets them (`HOST_ONLY_COMMANDS`).
				if (isHostOnlyCommand(parsed.command.type))
					throw codedError("remote_blocked", `${parsed.command.type} is set by the computer that runs the tab.`);
				const tab = this.#tab(peer, parsed.rtab);
				const input = this.#agentPageRead(tab, parsed);
				// An agent's page read checked here says so, naming the session it checked: the asking computer hands on
				// no page a host did not vouch for (an older host ignores `forAgentsSession` and never says it).
				const verified = input === parsed ? undefined : parsed.command.forAgentsSession;
				if (
					method === "host.item.command" ||
					tab.itemTab ||
					input.command.itemFirst !== undefined ||
					input.command.itemTab !== undefined
				) {
					this.#requireItemPeer(peer, conn);
					if (tab.conn !== conn)
						throw codedError("remote_blocked", "The managed worker belongs to another connection.");
				}
				// A ✨ a device stopped waiting for (its link dropped) is called off here, so no title lands after it was told
				// it failed; a turn's command keeps running through a lost link.
				const callerGone = input.command.type === "regenerate_session_title" ? signal : undefined;
				const answer = await this.#command(peer, input, requestId, undefined, callerGone);
				return typeof verified === "string" && answer.success ? { ...answer, forAgentsVerified: verified } : answer;
			}
			case "tab.sideChannel": {
				const { rtab, frame } = parse(SideChannelParams, method, params);
				const tab = this.#tab(peer, rtab);
				if (!DEVICE_ANSWER_FRAMES.has(frame.type))
					throw codedError(
						"remote_blocked",
						"Only answers to the tab's own requests go through the side channel.",
					);
				await this.#answer(tab, frame, "device");
				return null;
			}
			case KEPT_TABS_METHOD:
				return { tabs: this.#keptTabs(peer) };
			case SUMMARIES_METHOD:
				return this.#deps.summaries?.current() ?? null;
			case REMOTE_OPENED_METHOD:
				return { tabs: this.remoteOpened() };
			case SESSIONS_DELETED_METHOD: {
				// Which of the paths this device's tabs hold were deleted here (`deleted-sessions.ts`): a device that was
				// off the link at the delete learns it as its link comes up.
				const { paths } = parse(SessionsDeletedParams, method, params);
				const deleted = deletedSessions().which(paths);
				return { paths: paths.filter((_, at) => deleted[at]) };
			}
			case MOBILE_WEB_LINK_METHOD:
				return { url: this.#deps.mobileWebUrl?.() ?? null };
			case "tab.cancelWait": {
				const tab = this.#tab(peer, parse(RtabParams, method, params).rtab);
				// A view: the wait and the retry are the tab it shows's (a window's, whose id only the pool knows).
				if (tab.viewing) await tab.sidecar.cancelHostWait?.();
				else this.#resume?.cancelWait(tab.resumeId);
				return null;
			}
			case "tab.continueCut":
			case "tab.dismissCut": {
				// Only a view has a cut-off row: the window's tab it shows, this computer's resume rules (`viewForDevice`).
				const tab = this.#tab(peer, parse(RtabParams, method, params).rtab);
				if (method === "tab.continueCut") await tab.sidecar.continueHostCut?.();
				else await tab.sidecar.dismissHostCut?.();
				return null;
			}
			case "tab.syncImageGeneration":
				this.#tab(peer, parse(RtabParams, method, params).rtab).sidecar.syncImageGeneration();
				return null;
			case "tab.shown": {
				// A view passes it on as itself (hosted-view.ts), so it counts beside the windows here that show the tab.
				const { rtab, shown } = parse(ShownParams, method, params);
				this.#tab(peer, rtab).sidecar.setShown?.(DEVICE_VIEWER, shown);
				return null;
			}
			case "sessions.list": {
				const { scope, cwd, versioned, forAgents, page } = parse(SessionsListParams, method, params);
				if (forAgents) {
					// Never the shared list's snapshot: an agent's read must not stand for what the devices last heard. While the
					// index has read nothing it says so (`ready: false`) instead of an empty list that would vouch for nothing.
					// An index that cannot say whether it has read anything vouches for nothing either.
					const hidden = this.#deps.agentHidden?.() ?? new Set<string>();
					const rows = await this.#deps.sessionIndex.listStored?.(hidden, scope, cwd);
					return agentSessionList(rows ? this.#decorated(rows, false) : null, hidden);
				}
				// One folder's rows: decorated, but the shared list's snapshot stays what that list last said, or a change
				// read here first would never reach the devices holding the shared list.
				if (scope === "local") {
					if (this.#deps.ownerDevice && this.#deps.sessionIndex.visibleInScope)
						return this.#deps.sessionIndex.visibleInScope((await this.ownerSessions()).sessions, scope, cwd);
					return this.#decorated(await this.#deps.sessionIndex.list(scope, cwd), false);
				}
				// Each read decorates the index's copy again (a tab here taking a session moves no journal) and keeps the
				// version while nothing changed.
				if (!this.#deps.ownerDevice) this.#deviceList.stale();
				const list = await this.#deviceList.current();
				if (versioned && page) {
					const offset = page.version === list.version ? page.offset : 0;
					const sessions: SessionInfo[] = [];
					let bytes = 0;
					for (let i = offset; i < list.sessions.length; i++) {
						const size = Buffer.byteLength(JSON.stringify(list.sessions[i]));
						if (size > 1024 * 1024) throw codedError("remote_blocked", "Session metadata exceeds the page size.");
						if (sessions.length && size + bytes > 1024 * 1024) break;
						sessions.push(list.sessions[i]!);
						bytes += size;
					}
					const next = offset + sessions.length;
					return { ...list, sessions, offset, ...(next < list.sessions.length && { next }) };
				}
				return versioned ? list : list.sessions;
			}
			case "sessions.search": {
				const { query, scope, cwd, forAgents } = parse(SessionsSearchParams, method, params);
				if (forAgents) {
					const hidden = this.#deps.agentHidden?.() ?? new Set<string>();
					const index = this.#deps.sessionIndex;
					const rows = await index.listStored?.(hidden, scope, cwd);
					if (!rows || !index.searchStored) return [];
					return index.searchStored(
						query,
						rows.map(row => row.path),
						hidden,
						signal,
					);
				}
				const candidates = await this.#deps.sessionIndex.list(scope, cwd);
				// A read the device may give up on: its search in the core stops with it (`signal`).
				return this.#deps.sessionIndex.searchContent(
					query,
					candidates.map(info => info.path),
					signal,
				);
			}
			case "sessions.messages": {
				// The stock worker sends picture references so a stored transcript fits the link's frame cap.
				const request = parse(SessionRefParams, method, params);
				const sessionPath = request.sessionPath.startsWith("momo-live:")
					? (await this.catalogLane(request.sessionPath)).path
					: request.sessionPath;
				if (isNativeSessionId(sessionPath) && !sessionPath.startsWith("momo-journal:"))
					throw codedError("native_session_unsupported", "Another agent's session has no stored transcript here");
				if (this.#deps.agentHidden?.().has(sessionPath))
					throw codedError("session_hidden", "The user hid that session from agents.");
				return sessionPath.startsWith("momo-journal:")
					? this.#deps.sessionIndex.readMessages(sessionPath, true, [...(this.#deps.agentHidden?.() ?? [])])
					: this.#deps.sessionIndex.readMessages(sessionPath, true);
			}
			case "sessions.pace": {
				const { sessionPath } = parse(SessionRefParams, method, params);
				if (isNativeSessionId(sessionPath)) return null;
				if (this.#deps.agentHidden?.().has(sessionPath))
					throw codedError("session_hidden", "The user hid that session from agents.");
				return (await this.#deps.sessionIndex.pace?.(sessionPath)) ?? null;
			}
			case "sessions.kindFor": {
				const { sessionPath } = parse(SessionKindParams, method, params);
				return isNativeSessionId(sessionPath)
					? this.#nativeKind(peer, sessionPath)
					: this.#deps.sessionIndex.kindFor(sessionPath);
			}
			// Where a device's open of a stored session lands, read here (tab-spawn.ts `sessionFolderState`); `restore`
			// puts back the worktree this computer's disk care saved, as the Restore the device's toast offers.
			case "sessions.folder": {
				// Another backend's conversation records no folder here: its tab's own does (a v0.7.4 device still asks).
				if (isNativeSessionId(parse(SessionRefParams, method, params).sessionPath))
					return { folder: null, missing: false, saved: null } satisfies SessionFolderState;
				const { sessionPath, restore } = parse(SessionFolderParams, method, params);
				return sessionFolderState(
					{
						recordedCwd: path => this.#deps.sessionIndex.recordedCwd(path),
						savedWorktrees: savedWorktreesForSpawn,
					},
					sessionPath,
					restore === true,
				);
			}
			case "sessions.stopBotWorker":
			case "sessions.deleteBotWorker": {
				const { sessionPath } = parse(DeletableSessionPathParams, method, params);
				if (deletedSessions().has(sessionPath)) return null;
				const cwd = await this.#deps.sessionIndex.recordedCwd(sessionPath);
				if (!cwd && (await this.#missingBotWorker(sessionPath))) return null;
				if (!cwd || !isAbsolute(cwd)) throw new Error(`Cannot verify the worker folder for ${sessionPath}.`);
				const { state } = await this.#bots().share();
				if (
					state.bots.some(
						bot =>
							!isAbsolute(bot.folder) ||
							!relative(bot.folder, cwd) ||
							(bot.home && !relative(bot.home, sessionPath)) ||
							bot.sessions.some(chat => !relative(chat, sessionPath)),
					)
				)
					throw new Error(
						`Session ${sessionPath} belongs to a bot on this computer or its folder cannot be verified.`,
					);
				if (method === "sessions.deleteBotWorker") return this.#deleteSession(peer, sessionPath);
				await this.stopSessionTurns(sessionPath, peer.deviceId);
				return null;
			}
			case "sessions.deleteIfClosed":
			case "sessions.delete": {
				const onlyIfClosed = method === "sessions.deleteIfClosed";
				const { sessionPath, backend, resumeHandle } = parse(DeleteSessionParams, method, params);
				const nativeTarget =
					backend !== undefined || resumeHandle !== undefined
						? ({ backend, resumeHandle } as NativeSessionDeleteTarget)
						: undefined;
				if (sessionPath.startsWith("momo-journal:")) {
					await this.deleteCatalog(sessionPath, (id, target) =>
						this.#deleteSession(peer, id, target, onlyIfClosed),
					);
					return null;
				}
				return this.#deleteSession(peer, sessionPath, nativeTarget, onlyIfClosed);
			}
			case "sessions.stop":
				await this.stopSessionTurns(parse(DeletableSessionPathParams, method, params).sessionPath, peer.deviceId);
				return null;
			case "sessions.rename": {
				const { sessionPath, name } = parse(RenameParams, method, params);
				return this.renameSession(sessionPath, name);
			}
			case "sessions.move": {
				const { sessionPath, cwd } = parse(MoveParams, method, params);
				if (this.#liveOwner(sessionPath)) throw codedError("session_open_in_tab", "Session is open on the host");
				const moved = await moveSession(this.#deps.localTabs, sessionPath, undefined, () =>
					this.#deps.sessionIndex.moveSession(sessionPath, cwd),
				);
				this.#deps.sessionMoved?.(sessionPath, moved);
				return moved;
			}
			// A session the device hands to this computer (session-mutations.ts `handOffSession`, the core's
			// remote/handoff.rs): this computer's folder of its project, its parts, the commit, and the device asking who
			// owns it (an abort that is kept unless the commit landed).
			case "sessions.handoff.folder": {
				const { cwd, origin } = parse(HandoffFolderParams, method, params);
				const listed = await this.#deps.machine.sidebarProjects({ action: "get" }).catch(() => null);
				const candidates = (listed?.projects ?? [])
					.filter(project => !project.missing)
					.map(project => project.path);
				return coreGit<{ folder: string | null }>(
					"remote.handoff.folder",
					{ cwd, origin, candidates },
					Math.min(candidates.length + 1, 8),
				);
			}
			case "sessions.handoff.put": {
				const { dataBase64, ...part } = parse(HandoffPutParams, method, params);
				return this.#handoff("remote.handoff.put", peer, part, Buffer.from(dataBase64, "base64"));
			}
			case "sessions.handoff.commit": {
				const { id, fileName, cwd } = parse(HandoffCommitParams, method, params);
				const where = await stockHelperRequest<{ sessionDir: string; blobsDir: string }>("sessions.handoff_paths", {
					cwd,
				});
				const landed = await this.#handoff<{ sessionPath: string }>("remote.handoff.commit", peer, {
					id,
					fileName,
					cwd,
					sessionDir: where.sessionDir,
					blobsDir: where.blobsDir,
				});
				this.#deps.sessionIndex.relist();
				return landed;
			}
			case "sessions.handoff.abort":
				return this.#handoff("remote.handoff.abort", peer, parse(HandoffIdParams, method, params));
			case "sessions.targets":
				return sessionTargets(parse(SessionTargetsParams, method, params));
			case "sessions.artwork":
				return sessionArtwork(parse(SessionArtworkParams, method, params));
			case "sessions.pullRequest":
				return sessionPullRequest(parse(SessionPullRequestParams, method, params));
			case "sessions.links":
				return answerSessionLinks(parse(SessionLinksParams, method, params).command, undefined);
			// C114: the tab's terminals run here, in the tab's folder, with this machine's shells.
			case "terminal.shells":
				return detectShells();
			case "terminal.request": {
				const { rtab, operation } = parse(TerminalParams, method, params);
				const tab = this.#tab(peer, rtab);
				// A device names neither the program a PTY here runs nor this computer's saved SSH hosts.
				const asked = operation as TerminalOperation;
				if (!validPageOperation(asked) || (asked.action === "create" && asked.ssh))
					throw new Error("Invalid terminal operation");
				// A paired device's terminal here is told where this computer's control socket is, as a local one is.
				return terminalRequest({ deviceId: peer.deviceId, rtab }, tab.sidecar.cwd, asked, controlEnv());
			}
			case "terminal.read": {
				const { rtab, read } = parse(TerminalReadParams, method, params);
				const tab = this.#tab(peer, rtab);
				return readTerminalOutput({ deviceId: peer.deviceId, rtab }, tab.sidecar.cwd, read);
			}
			// The device's Preview page is driven by this tab's agent through the relay on this computer's loopback: the
			// device never names an address, only the tab (see PreviewRelayTunnels).
			case PREVIEW_RELAY_METHODS.open: {
				const { rtab } = parse(PreviewRelayOpenParams, method, params);
				this.#tab(peer, rtab);
				await this.#relays.open(this.#key(peer.deviceId, rtab), rtab, conn, event => pushRelayEvent(conn, event));
				return null;
			}
			case PREVIEW_RELAY_METHODS.send: {
				const { rtab, data } = parse(PreviewRelaySendParams, method, params);
				this.#tab(peer, rtab);
				this.#relays.send(this.#key(peer.deviceId, rtab), data);
				return null;
			}
			case PREVIEW_RELAY_METHODS.close: {
				const { rtab } = parse(PreviewRelayOpenParams, method, params);
				this.#relays.close(this.#key(peer.deviceId, rtab));
				return null;
			}
			// A device's Preview shows this tab's dev server: only a port the tab's own processes listen on, checked for
			// each connection (see HostPortDials).
			case PORT_TUNNEL_METHODS.connect: {
				const { rtab, port, conn: socket } = parse(PortTunnelConnectParams, method, params);
				const tab = this.#tab(peer, rtab);
				await this.#ports.connect(
					this.#key(peer.deviceId, rtab),
					socket,
					port,
					conn,
					event => pushPortEvent(conn, event),
					() => tabListensOn(tab, port),
				);
				return null;
			}
			case PORT_TUNNEL_METHODS.send: {
				const { rtab, conn: socket, data } = parse(PortTunnelSendParams, method, params);
				this.#tab(peer, rtab);
				this.#ports.send(this.#key(peer.deviceId, rtab), socket, data);
				return null;
			}
			case PORT_TUNNEL_METHODS.close: {
				const { rtab, conn: socket } = parse(PortTunnelCloseParams, method, params);
				this.#ports.close(this.#key(peer.deviceId, rtab), socket);
				return null;
			}
			// The device's browser came back to the device's own loopback with this tab's sign-in callback (the core's `remotebytes/signin.rs`).
			case SIGN_IN_CALLBACK_METHOD: {
				const { rtab, path, query } = parse(SignInCallbackParams, method, params);
				return await this.#signInCallback(this.#tab(peer, rtab), path, query);
			}
			case "fs.list": {
				const { rtab, cwd, ...payload } = parse(FsListParams, method, params);
				return listWorkspace(this.#fsRoot(peer, rtab, cwd), payload);
			}
			case "fs.read": {
				const { rtab, cwd, ...payload } = parse(FsReadParams, method, params);
				return readWorkspaceFile(this.#fsRoot(peer, rtab, cwd), payload);
			}
			case "fs.stat": {
				const { rtab, cwd, path } = parse(FsReadImageParams, method, params);
				return statWorkspacePath(this.#fsRoot(peer, rtab, cwd), path);
			}
			case "fs.mutate": {
				const { rtab, cwd, mutation } = parse(FsMutateParams, method, params);
				return mutateWorkspace(this.#fsRoot(peer, rtab, cwd), mutation, this.#deps.trashItem);
			}
			case "fs.search": {
				const { rtab, cwd, request } = parse(FsSearchParams, method, params);
				return searchWorkspace(this.#fsRoot(peer, rtab, cwd), request, stockHelperRequest);
			}
			case "fs.readImage": {
				const { rtab, cwd, ...payload } = parse(FsReadImageParams, method, params);
				return readWorkspaceImage(this.#fsRoot(peer, rtab, cwd), payload);
			}
			case "host.files.upload": {
				const { name, dataBase64 } = parse(HostUploadParams, method, params);
				return this.#storeUpload(peer, name, Buffer.from(dataBase64, "base64"));
			}
			case "host.files.uploadPart": {
				const { dataBase64, ...part } = parse(HostUploadPartParams, method, params);
				try {
					const { result } = await core().call<{ path: string } | { received: number }>(
						"remote.uploadPart",
						{
							...(part.last && this.#deps.uploads?.writeOptions()),
							owner: this.#uploadOwner,
							deviceId: peer.deviceId,
							...part,
						},
						{ bin: Buffer.from(dataBase64, "base64") },
					);
					return "path" in result ? { path: result.path } : result;
				} catch (error) {
					if (error instanceof CoreError && isIpcErrorCode(error.code))
						throw codedError(error.code, error.message);
					throw error;
				}
			}
			case "host.fs.readBinary": {
				const { rtab, cwd, ...payload } = parse(FsReadParams, method, params);
				const result = await readWorkspaceBinary(
					this.#fsRoot(peer, rtab, cwd),
					payload,
					FS_BINARY_REMOTE_MAX_BYTES,
				);
				return encodeBinaryRead(result);
			}
			case "host.fs.readRange": {
				const { rtab, cwd, ...payload } = parse(FsReadRangeParams, method, params);
				return encodeBinaryRead(await readWorkspaceRange(this.#fsRoot(peer, rtab, cwd), payload));
			}
			case "fs.listDirs": {
				const listing = parse(ListDirsParams, method, params);
				return listDirectories(listing.path, listing.query);
			}
			case "workspace.default":
				return this.#deps.defaultWorkspace();
			case "macPermissions.status":
				return this.#deps.macPermissions.status();
			case "macPermissions.request": {
				const { permission, paneOnly } = parse(MacPermissionRequestParams, method, params);
				return this.#deps.macPermissions.request(permission, paneOnly);
			}
			case "launchProfile.get":
				return this.#deps.launchProfiles.launchProfile(parse(LaunchProfileGetParams, method, params).cwd);
			case "launchProfile.update": {
				const { cwd, patch } = parse(LaunchProfileUpdateParams, method, params);
				return this.#deps.launchProfiles.updateLaunchProfile(cwd, patch);
			}
			case "host.models.list":
				return this.#deps.machine.listProviders();
			case "host.models.upsert":
				await this.#deps.machine.upsertProvider(parse(ModelsUpsertParams, method, params).input);
				return null;
			case "host.models.delete":
				await this.#deps.machine.deleteProvider(parse(ModelsDeleteParams, method, params).id);
				return null;
			case "host.models.override": {
				const { provider, modelId, override } = parse(ModelsOverrideParams, method, params);
				await this.#deps.machine.setModelOverride(provider, modelId, override);
				return null;
			}
			case "host.stats.fetch": {
				const { path, params: query } = parse(StatsFetchParams, method, params);
				return this.#deps.machine.fetchStats(path, query);
			}
			case "host.bench.run": {
				const { rtab, cwd, options } = parse(BenchRunParams, method, params);
				const root = this.#fsRoot(peer, rtab, cwd) ?? (await this.#deps.defaultWorkspace());
				// Every model runs `runs` times: that many requests on this computer's credentials.
				return this.#metered(
					peer.deviceId,
					requestId ?? randomUUID(),
					Math.max(1, options.models.length * options.runs),
					() => this.#deps.machine.runBenchmark(benchCaller(peer.deviceId), options, root),
					machineModelNotStarted,
				);
			}
			case "host.bench.abort":
				return this.#deps.machine.abortBenchmark(benchCaller(peer.deviceId));
			case "host.modelSetup.run": {
				const { request } = parse(ModelSetupRunParams, method, params);
				return this.#metered(
					peer.deviceId,
					requestId ?? randomUUID(),
					1,
					() => this.#deps.machine.runModelSetup(benchCaller(peer.deviceId), request),
					machineModelNotStarted,
				);
			}
			case "host.modelSetup.status":
				return this.#deps.machine.modelSetupStatus(benchCaller(peer.deviceId));
			case "host.modelSetup.abort":
				return this.#deps.machine.abortModelSetup(benchCaller(peer.deviceId));
			case "host.modelSetup.pick.get":
				return this.#deps.machine.modelSetupResearchPick();
			case "host.modelSetup.pick.set":
				return this.#deps.machine.setModelSetupResearchPick(
					parse(ModelSetupResearchPickSchema, method, params).pick,
				);
			case "host.accounts":
				return servePairedAccounts(peer.deviceId, params);
			case "host.accountRotation.get":
				return this.#deps.machine.accountRotation();
			case "host.accountRotation.set":
				return this.#deps.machine.setAccountRotation(parse(AccountRotationSetParams, method, params).mode);
			case "host.creditSpend.get":
				return this.#deps.machine.creditSpend();
			case "host.creditSpend.set":
				return this.#deps.machine.setCreditSpend(parse(CreditSpendSetParams, method, params).enabled);
			case "host.localEngines.get":
				return this.#deps.machine.localEngineDetect();
			case "host.localEngines.set":
				return this.#deps.machine.setLocalEngineDetect(parse(LocalEnginesSetParams, method, params).enabled);
			case "host.desktop.get":
				return this.#deps.machine.desktop();
			case "host.desktop.update":
				return this.#deps.machine.desktopUpdate(parse(DesktopUpdateParams, method, params).action);
			case "host.ompUpdate.get":
				return this.#deps.machine.ompUpdate();
			case "host.ompUpdate.now":
				return this.#deps.machine.startOmpUpdate();
			// Settings › Schedules and `momo_schedule` of a device: this computer's own service checks the draft
			// (folder, interval, time) and runs the schedule here, while this Momo is open. A schedule the device
			// saves is the device's: each of its runs, timed or run now, counts against its daily model limit here.
			case "host.schedules.command": {
				const { request, requestId: forwarded } = parse(SchedulesCommandParams, method, params);
				return request.action === "runNow" || request.action === "sampleCall"
					? this.#deps.machine.schedules(request, peer.deviceId, undefined, forwarded ?? requestId ?? randomUUID())
					: this.#deps.machine.schedules(request, peer.deviceId);
			}
			case "host.schedules.log":
				return this.#deps.machine.scheduleLog(parse(SchedulesLogParams, method, params).runId);
			case "host.schedules.create":
				return this.#deps.machine.createSchedule(parse(SchedulesCreateParams, method, params).draft, peer.deviceId);
			// A device's agent asks one of this computer's bots by name (`bot:<name>@<this computer>`).
			case "host.bots.home": {
				const { name, fromBot } = parse(BotsHomeParams, method, params);
				return this.#bots().home(name, peer.deviceId, peer.name, fromBot);
			}
			// A device lists this computer's bots (orca-bots-remote): the copy it keeps, at its version.
			case "host.bots.list":
				this.#legacyBotReaders.add(conn);
				await this.#syncLegacyAudience();
				return this.#bots().share();
			case "host.bots.unlist":
				this.#legacyBotReaders.delete(conn);
				await this.#syncLegacyAudience();
				return null;
			case ITEMS_V2_METHOD: {
				const request = parse(ItemsV2RequestSchema, method, params);
				const bots = this.#bots();
				if (!bots.itemsV2) throw new Error("Item reads are unavailable");
				const revision = this.#itemsRevision;
				const reply = parseItemsV2Reply(request, await bots.itemsV2(request));
				if (request.action === "itemsFeed" && this.#conns.has(conn)) {
					this.#itemsReaders.add(conn);
					if (revision !== this.#itemsRevision) emitSafely(conn, ITEMS_V2_CHANGED, { protocol: 2 });
				}
				return reply;
			}
			// A device's change to one of this computer's bots: made here, once (a resent answer carries its request id).
			// An answer to an item question, and a device group's question to a bot here, start a turn of the bot here:
			// one of the device's model requests.
			case ITEMS_CHANGE_METHOD:
			case "host.bots.command": {
				const compact = method === ITEMS_CHANGE_METHOD ? parse(ItemChangeRequestSchema, method, params) : undefined;
				const request: z.infer<typeof BotsCommandParams>["request"] =
					compact ?? parse(BotsCommandParams, method, params).request;
				const bots = this.#bots();
				const createKey = request.action === "create" ? randomUUID() : undefined;
				let receipt: Promise<boolean> | undefined;
				const kept = createKey
					? () => (receipt ??= bots.created(peer.deviceId, createKey).catch(() => true))
					: undefined;
				const change = async () => {
					if (compact) {
						if (!bots.itemsChange) throw new Error("Item changes are unavailable");
						return ItemChangeResultSchema.parse(await bots.itemsChange(compact));
					}
					try {
						return await bots.from(request, peer.deviceId, peer.name, createKey);
					} catch (error) {
						if (kept && (await kept()) === false)
							throw new Error(BOT_CREATE_REFUSED + (error instanceof Error ? error.message : String(error)), {
								cause: error,
							});
						throw error;
					}
				};
				// Rust str::trim uses Unicode White_Space, not JavaScript's trim set.
				const turn =
					request.action === "roomAsk" ||
					(request.action === "item" && request.answer !== undefined) ||
					(request.action === "create" &&
						typeof request.kickoff === "string" &&
						/\P{White_Space}/u.test(request.kickoff));
				if (!turn) return change();
				// An item answer is keyed as the core keys it, so a request id the core ignores (blank) is no key here.
				const itemKey = request.action === "item" ? coreRequestKey(request.requestId) : undefined;
				const logicalId = request.action === "roomAsk" ? request.mailId : itemKey;
				return this.#metered(
					peer.deviceId,
					typeof logicalId === "string" && logicalId
						? `bot:${hash("sha256", JSON.stringify([request.action, request.id, logicalId]))}`
						: (requestId ?? randomUUID()),
					1,
					change,
					answer => typeof answer === "object" && answer !== null && "refused" in answer,
					kept,
					// A resent item answer (its reply was lost) is already counted: the core applies a request id once
					// (`items.rs` `has_request`), so it goes through again for the copy after it, uncharged.
					itemKey !== undefined,
				);
			}
			case "host.projects.command":
				return this.#deps.machine.sidebarProjects(parse(ProjectsCommandParams, method, params).request);
			case "host.bridgeHealth.get":
				return this.#deps.machine.bridgeHealth();
			// The Resources popover of a device: this computer's row, and with `detail` its whole reading. Read only.
			case "host.resources.get": {
				const usage = await this.#deps.resources?.();
				return usage ? machineResources(usage, parse(ResourcesGetParams, method, params).detail === true) : null;
			}
			// Agent control of a session this computer runs for the device: the git it would run on its own checkout.
			case GIT_METHODS.facts:
				return branchFacts(parse(GitWorktreeParams, method, params).worktree);
			case GIT_METHODS.evidence: {
				const { worktree, diffChars } = parse(GitEvidenceParams, method, params);
				return branchEvidence(worktree, diffChars);
			}
			case GIT_METHODS.landing:
				return landingFacts(parse(GitWorktreeParams, method, params).worktree);
			case GIT_METHODS.removeWorktree: {
				const { worktree, withRemote } = parse(GitRemoveParams, method, params);
				const removed = await removeSafeWorktree(worktree);
				// The bare removal for a desktop that did not ask, as before the remote copy's cleanup.
				return withRemote ? removed : (removed?.removal ?? null);
			}
			case GIT_METHODS.discardWorktree:
				return discardOpenedWorktree(parse(GitWorktreeParams, method, params).worktree, {
					openFolders: sessionOpenFolders,
				});
			case GIT_METHODS.merge: {
				const { worktree, label } = parse(GitMergeParams, method, params);
				return mergeBranch(worktree, label);
			}
			case GIT_METHODS.worktreeCreate: {
				const { requestId, ...input } = parse(GitWorktreeCreateParams, method, params);
				return createWorktree(input.baseCwd, {
					...input,
					...(requestId ? { request: { caller: peer.deviceId, id: requestId } } : {}),
				});
			}
			// Memory: durable pages and session conclusions, through this computer's own server; a device no longer
			// allowed gets nothing.
			case MEMORY_METHODS.pull:
				return this.#memoryFor(peer).pull(peer.deviceId, parse(MemoryPullParams, method, params));
			case MEMORY_METHODS.push:
				return this.#memoryFor(peer).push(peer.deviceId, parse(MemoryPushParams, method, params));
			case MEMORY_METHODS.conclusionsPull:
				return this.#memoryFor(peer).conclusionsPull(
					peer.deviceId,
					parse(MemoryConclusionPullParams, method, params),
				);
			case MEMORY_METHODS.conclusionsPush:
				return this.#memoryFor(peer).conclusionsPush(
					peer.deviceId,
					parse(MemoryConclusionPushParams, method, params),
				);
			// The device says whether its person is at it: a person there keeps this computer's phones quiet.
			case "presence.report":
				this.#deps.presence?.report(peer.deviceId, parse(PresenceReportParams, method, params).away);
				return null;
			default:
				throw codedError("unsupported", `Unknown method ${method}`);
		}
	}

	disconnected(peer: PeerInfo, conn: HostConnection): void {
		this.#conns.delete(conn);
		for (const check of this.#itemChecks.values()) if (check.conn === conn) check.answer(false);
		this.#itemsReaders.delete(conn);
		this.#legacyBotReaders.delete(conn);
		void this.#syncLegacyAudience();
		if (this.#connOf.get(peer.deviceId) === conn) this.#connOf.delete(peer.deviceId);
		if (this.#connOf.get(peer.deviceId) === undefined) this.#deps.presence?.forget(peer.deviceId);
		// Nobody is left to read the result.
		void this.#deps.machine.abortBenchmark(benchCaller(peer.deviceId));
		void this.#deps.machine.abortModelSetup(benchCaller(peer.deviceId));
		// The agent's tunnel ended with the link: its relay stops too, as the device's own Take over would.
		for (const key of this.#relays.dropConnection(conn)) this.#stopRelay(key);
		this.#ports.dropConnection(conn);
		for (const tab of this.#tabs.values())
			if (tab.peerId === peer.deviceId && tab.conn === conn) this.#startGrace(tab);
	}

	/**
	 * This machine's session list, or what it says of a row, changed: once the burst settles the devices' list is read
	 * once and every connected device gets what changed (debounced; a device that asks meanwhile reads it then).
	 */
	sessionsChanged(): void {
		if (this.#sessionsTimer) return;
		this.#sessionsTimer = setTimeout(() => {
			this.#sessionsTimer = undefined;
			this.#deviceList.changed();
		}, SESSIONS_CHANGED_DEBOUNCE_MS);
		this.#sessionsTimer.unref?.();
	}

	/**
	 * A tab of this computer took or let go of a session, or who opened one became known (a window's tab layout
	 * changed, a device's tab here, a closed-child record): the devices read the list again when that changed what
	 * their last read said, since no journal moved.
	 */
	listingChanged(): void {
		const windows = this.windowHeldSessions();
		this.#windowHeldChanged(windows);
		const held = this.#heldSessions(windows);
		this.#deps.sessionIndex.heldSessionsChanged?.(held);
		if (this.#deps.ownerDevice) this.sessionsChanged();
		if (this.#listingSnapshot === undefined) return;
		const snapshot = listingSignature(this.#deps.sessionOpeners?.() ?? new Map(), held);
		if (snapshot === this.#listingSnapshot) return;
		this.#listingSnapshot = snapshot;
		this.sessionsChanged();
	}

	/** The session files this computer's windows' tabs hold, idle ones too (a phone page's included). */
	windowHeldSessions(): Set<string> {
		return this.#deps.localTabs.windowSessionFiles();
	}

	/** Called whenever `windowHeldSessions` changed; returns the unsubscribe. */
	onWindowHeldSessionsChange(listener: () => void): () => void {
		this.#windowHeldListeners.add(listener);
		return () => {
			this.#windowHeldListeners.delete(listener);
		};
	}

	#windowHeldChanged(windows: ReadonlySet<string>): void {
		if (this.#windowHeldListeners.size === 0) return;
		const snapshot = JSON.stringify([...windows].sort());
		if (snapshot === this.#windowHeldSnapshot) return;
		this.#windowHeldSnapshot = snapshot;
		for (const listener of this.#windowHeldListeners) listener();
	}

	#heldSessions(held: Set<string>): Set<string> {
		for (const tab of this.#tabs.values()) if (tab.sessionFile) held.add(tab.sessionFile);
		return held;
	}

	/**
	 * This machine's rows as a device gets them, including who holds each file at the time of the read.
	 * `shared`: the rows are the shared list's, so the listing they show becomes what devices last heard.
	 */
	#decorated(rows: readonly SessionInfo[], shared = true): SessionInfo[] {
		const openers = this.#deps.sessionOpeners?.() ?? new Map<string, string>();
		const held = this.#heldSessions(this.windowHeldSessions());
		if (shared) this.#listingSnapshot = listingSignature(openers, held);
		const problems = new Map([...this.#childProblems.values()].flatMap(children => [...children]));
		// Every row says, even `null` for none: an older host's rows say nothing, and a device lists those as before.
		return rows.map(row => {
			const childProblem = problems.get(row.path) ?? (row.viewPath ? problems.get(row.viewPath) : undefined);
			const heldInPool = held.has(row.path) || (row.viewPath !== undefined && held.has(row.viewPath));
			const heldOnHost = row.heldOnHost === true || heldInPool;
			const liveOpener = openers.get(row.path) ?? (row.viewPath ? openers.get(row.viewPath) : undefined);
			const openedBySession = liveOpener ?? (heldInPool && !row.liveRef ? undefined : row.openedBySession) ?? null;
			const info: SessionInfo = {
				...row,
				openedBySession,
				...(childProblem ? { childProblem } : {}),
				...(heldOnHost ? { heldOnHost: true } : {}),
			};
			if (heldOnHost) delete info.personClosedChild;
			return info;
		});
	}

	/** This machine's own OmpUpdater changed state: every connected device shows it like the computer's own row. */
	ompUpdateChanged(state: OmpUpdateState): void {
		for (const conn of this.#conns) emitSafely(conn, OMP_UPDATE_EVENT, state);
	}

	/** The sessions waiting on each provider here changed: every connected device's tabs on this host say how many wait together. */
	modelWaitChanged(counts: Record<string, number>): void {
		for (const conn of this.#conns) emitSafely(conn, MODEL_WAIT_EVENT, { counts });
	}

	/** This machine's scheduled runs changed: every connected device showing them follows. */
	schedulesChanged(state: SchedulesState): void {
		for (const conn of this.#conns) emitSafely(conn, SCHEDULES_EVENT, state);
	}

	/** This computer's models.yml changed by itself (a local engine came or went): every connected device reads that host's list again. */
	modelsChanged(): void {
		for (const conn of this.#conns) emitSafely(conn, MODELS_CHANGED_EVENT, {});
	}

	/** This machine's sidebar project list changed: every connected device's section for it follows. */
	sidebarProjectsChanged(state: SidebarProjectsState): void {
		for (const conn of this.#conns) emitSafely(conn, PROJECTS_EVENT, state);
	}

	onLegacyBotsAudience(listener: (active: boolean) => void | Promise<void>): () => void {
		this.#legacyListeners.add(listener);
		void this.#syncLegacyAudience(true);
		return () => this.#legacyListeners.delete(listener);
	}

	#syncLegacyAudience(force = false): Promise<void> {
		const active = this.#legacyBotReaders.size > 0;
		if (!force && this.#legacyAudience === active) return this.#legacySync;
		this.#legacyAudience = active;
		const next = this.#legacySync
			.catch(() => {})
			.then(async () => {
				await Promise.all(Array.from(this.#legacyListeners, listener => listener(active)));
			});
		this.#legacySync = next;
		void next.catch(() => {
			if (this.#legacySync === next) this.#legacyAudience = undefined;
		});
		return next;
	}

	/** Send histories only to devices that explicitly requested the v1 list. */
	botsChanged(change: SharedBotsDelta): void {
		for (const conn of this.#legacyBotReaders) emitSafely(conn, BOTS_EVENT, change);
	}

	itemsV2Changed(botHomes = false): void {
		this.#itemsRevision++;
		for (const conn of this.#itemsReaders) emitSafely(conn, ITEMS_V2_CHANGED, { protocol: 2 });
		if (botHomes) this.observeBotHomes();
	}

	observeBotHomes(device?: string): void {
		for (const tab of this.#tabs.values()) if (!device || tab.peerId === device) this.#observeBot(tab);
	}

	#observeBot(tab: HostTab): void {
		const { conn, sidecar, omp } = tab;
		const bots = this.#deps.bots?.();
		if (!conn || tab.viewing || !sidecar.processAlive || !sidecar.bridgeRequest || !bots) return;
		if (tab.botChecking) {
			tab.botAgain = true;
			return;
		}
		clearTimeout(tab.botTimer);
		tab.botChecking = true;
		const active = () =>
			sidecar.processAlive && tab.conn === conn && tab.omp === omp && this.#connOf.get(tab.peerId) === conn;
		const request = sidecar.bridgeRequest.bind(sidecar);
		const inspect = (method: string, params?: unknown) => request(method, params, 15_000);
		const pass = async (): Promise<number | undefined> => {
			// Neither tab.open/adoptCwd nor the cached session path proves which journal this omp is writing.
			const observed = ObservedBotHome.safeParse(
				await inspect(BOT_HOME_OBSERVATION).catch(error => {
					if (error instanceof Error && error.message.includes("Unknown bridge method:")) return null;
					throw error;
				}),
			);
			if (!observed.success || !active()) return;
			const identity = observed.data;
			const home = { ...identity, device: conn.peer.deviceId };
			// Serialize materialization with the core's first-wins claim. A competing chat never gets bot context.
			const claim = `${home.device}\0${home.cwd}`;
			if (this.#botClaims.has(claim)) return 250;
			this.#botClaims.add(claim);
			let intent: PeerBotIntent | null;
			try {
				if (!(await bots.candidate(home)) || !active()) return;
				await inspect(BOT_HOME_PERSIST, identity);
				if (!active()) return;
				intent = await bots.observe(home);
			} finally {
				this.#botClaims.delete(claim);
			}
			if (!intent || !active()) return;
			await inspect(BOT_METHOD, { ...intent.context, expectedHome: identity });
			const pending = intent.mail;
			if (!pending || !active()) return;
			const mail = { ...home, id: pending.id };
			const seen = ObservedBotMail.parse(await inspect(BOT_HOME_OBSERVATION, { id: pending.id }));
			if (!active()) return;
			requireBotHome(identity, seen);
			if (seen.journaled) {
				await bots.receipt({ ...mail, journaled: true });
				return;
			}
			if (seen.queued || !this.#quota?.view(home.device)) return 5_000;
			try {
				// Peer ownership and quota are checked by the same command path as a live device's mail.
				const sent = await this.#command(
					conn.peer,
					{
						rtab: tab.rtab,
						command: {
							type: "agent_control_mail",
							content: pending.content,
							details: {
								id: pending.id,
								from: "momo",
								fromTitle: "Momo",
								kind: "question",
								text: pending.text,
								peerBotHome: { ...identity, botId: intent.context.bot.id },
							},
							triggerTurn: true,
						},
					},
					undefined,
					identity,
				);
				// A successful send may only have queued the message; ask the live journal before acknowledging it.
				return sent.success ? 250 : 30_000;
			} catch (error) {
				if (ipcErrorCode(error) !== "remote_limit_reached") throw error;
				await bots.limited(mail);
				const now = new Date();
				return new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime() - now.getTime();
			}
		};
		void pass()
			.catch(() => 30_000)
			.then(delay => {
				tab.botChecking = false;
				if (tab.botAgain) {
					tab.botAgain = false;
					this.#observeBot(tab);
				} else if (delay !== undefined && active()) {
					tab.botTimer = setTimeout(() => this.#observeBot(tab), delay);
					tab.botTimer.unref?.();
				}
			});
	}

	/** One of this computer's bots posted in device `device`'s group: told to that device's link; false when it has none. */
	botsRoomPost(device: string, post: unknown): boolean {
		let sent = false;
		for (const conn of this.#conns) {
			if (conn.peer.deviceId !== device) continue;
			emitSafely(conn, BOTS_ROOM_EVENT, post);
			sent = true;
		}
		return sent;
	}

	#requireItemPeer(peer: PeerInfo, conn: HostConnection | null): void {
		if (
			!conn ||
			conn.peer.deviceId !== peer.deviceId ||
			this.#connOf.get(peer.deviceId) !== conn ||
			!this.#deps.allowsItemPeer?.(peer) ||
			!this.#deps.bots?.()?.peerItemReceipt
		)
			throw codedError("remote_blocked", "This connection cannot run managed items.");
	}

	async #itemReceipt(peer: PeerInfo, conn: HostConnection | null, tab: string, step: PeerItemStep): Promise<unknown> {
		this.#requireItemPeer(peer, conn);
		const result = await this.#bots().peerItemReceipt(peer.deviceId, tab, step);
		this.#requireItemPeer(peer, conn);
		if (step.op === "read") ItemEffect.parse(result);
		else if (step.op === "worktree" && result !== true) WorktreeCreateReply.parse(result);
		else if (result !== true && !(step.op === "first" && result === false))
			throw codedError("unsupported", "No durable receipt for the managed worker.");
		return result;
	}

	async checkPeerItem({ peer, tab, pid, check }: PeerItemAsk): Promise<boolean> {
		const runner = this.#runner(check.session);
		const conn = runner?.conn;
		if (
			!runner ||
			!conn ||
			runner.peerId !== peer ||
			runner.sidecar.pid !== pid ||
			(runner.itemTab && runner.itemTab !== tab)
		)
			return false;
		const active = () =>
			conn === this.#connOf.get(peer) &&
			runner.conn === conn &&
			this.#runner(check.session) === runner &&
			runner.sidecar.pid === pid &&
			runner.sidecar.processAlive &&
			!deletedSessions().has(check.session) &&
			!sessionDeleteInProgress(check.session) &&
			this.#deps.agentHidden?.().has(check.session) === false &&
			this.#deps.allowsItemPeer?.(conn.peer) === true;
		if (!active()) return false;
		const request = randomUUID();
		const started = performance.now();
		const { promise, resolve } = Promise.withResolvers<boolean>();
		const timer = setTimeout(() => resolve(false), 1250);
		this.#itemChecks.set(request, { conn, mailKey: check.mail?.key ?? null, answer: resolve });
		try {
			conn.emit("host.item.check", { request, tab, check });
			if (!(await promise) || performance.now() - started >= 1250 || !active()) return false;
			// A saved session may have reopened under a different local tab id after either app restarted.
			runner.itemTab = tab;
			return true;
		} finally {
			clearTimeout(timer);
			this.#itemChecks.delete(request);
		}
	}

	#bots(): HostBots {
		const bots = this.#deps.bots?.();
		if (!bots) throw new Error("This computer's bots are not ready yet");
		return bots;
	}

	/** A session's links here changed: every connected device's rows of this computer read them again. */
	sessionLinksChanged(): void {
		for (const conn of this.#conns) emitSafely(conn, SESSION_LINKS_EVENT, {});
	}

	/** This machine's reply-language setting changed: the tabs it runs for paired devices follow it. */
	syncReplyLanguage(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncReplyLanguage();
	}

	/** This machine's default browser changed: the tabs it runs for paired devices follow it. */
	syncDefaultBrowser(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncDefaultBrowser();
	}

	/** This machine's profile setting changed: the tabs it runs for paired devices follow it. */
	syncUserProfile(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncUserProfile();
	}

	/** This machine's prompt-suggestion switches changed: the tabs it runs for paired devices follow them. */
	syncNextPrompt(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncNextPrompt();
	}

	/** This machine's automatic-title switches changed: the tabs it runs for paired devices follow them. */
	syncAutoTitle(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncAutoTitle();
	}

	/** This machine's judge-assist switch changed: the tabs it runs for paired devices follow it. */
	syncJudgeAssist(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncJudgeAssist();
	}

	/** This machine's account-rotation setting changed: the tabs it runs for paired devices follow it. */
	syncAccountRotation(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncAccountRotation();
	}

	/** This machine's credit-use switch changed: the tabs it runs for paired devices follow it. */
	syncCreditSpend(): void {
		for (const tab of this.#tabs.values()) tab.sidecar.syncCreditSpend?.();
	}

	/** Memory for a device that may still use this computer; a revoked or blocked one is refused. */
	#memoryFor(peer: PeerInfo): HostMemory {
		const memory = this.#memory;
		if (!memory) throw codedError("unsupported", "Memory is not shared from this computer");
		if (!memory.allows(peer.deviceId)) throw codedError("remote_blocked", "This device may not use this computer");
		return memory;
	}

	/** A revoked device's tabs, benchmark and research stop now, grace or not. */
	dropPeer(deviceId: string): void {
		void this.#deps.machine.abortBenchmark(benchCaller(deviceId));
		void this.#deps.machine.abortModelSetup(benchCaller(deviceId));
		for (const [key, tab] of this.#tabs) if (tab.peerId === deviceId) this.#closeTab(key);
		for (const key of this.#endedViews) if (key.startsWith(this.#key(deviceId, ""))) this.#endedViews.delete(key);
		for (const key of this.#closedNative.keys())
			if (key.startsWith(this.#key(deviceId, ""))) this.#closedNative.delete(key);
	}

	disposeAll(): void {
		this.#endedViews.clear();
		for (const key of [...this.#tabs.keys()]) this.#closeTab(key);
		clearTimeout(this.#sessionsTimer);
		this.#sessionsTimer = undefined;
		clearTimeout(this.#remoteOpenedTimer);
		this.#remoteOpenedTimer = undefined;
		this.#relays.dispose();
		this.#ports.dispose();
		this.#conns.clear();
		this.#itemsReaders.clear();
		this.#legacyBotReaders.clear();
		void this.#syncLegacyAudience();
	}

	/** The tab's browser relay ends here (its device is gone): forget it and tell the tab's omp to give its browser back. */
	#stopRelay(key: string): void {
		if (!this.#relays.has(key)) return;
		this.#relays.forget(key);
		this.#tabs
			.get(key)
			?.sidecar.rpcClient?.command({ type: "browser_relay_stop" })
			.catch(() => {});
	}

	#key(peerId: string, rtab: string): string {
		return `${peerId}\u0000${rtab}`;
	}

	#tab(peer: PeerInfo, rtab: string): HostTab {
		const tab = this.#tabs.get(this.#key(peer.deviceId, rtab));
		if (!tab) throw codedError("unknown_tab", "Unknown tab");
		return tab;
	}

	#byResumeId(id: string): HostTab | undefined {
		for (const tab of this.#tabs.values()) if (tab.resumeId === id) return tab;
		return undefined;
	}

	/** Spawn the tab's omp unless it already runs: on the session it was opened or revived with, else a new one. */
	#start(tab: HostTab): void {
		if (tab.sidecar.status !== "asleep") return;
		const resume = tab.resumeSessionPath;
		tab.resumeSessionPath = undefined;
		if (resume) tab.sidecar.restart(undefined, resume);
		else tab.sidecar.start();
	}

	/**
	 * The device is away: a grace period that runs out on an idle tab closes it. One that runs out during a
	 * turn (a revived one, continued after this computer's crash or quit, included), a hold for this
	 * computer's connection or a provider's limit, or while a window here shows the tab starts another, so none
	 * loses its work, its resume marker or the person working in it at this computer to the timer.
	 */
	#startGrace(tab: HostTab): void {
		tab.conn = null;
		clearTimeout(tab.botTimer);
		this.#syncHostWait(tab);
		clearTimeout(tab.graceTimer);
		tab.graceTimer = setTimeout(() => {
			// A view's wait is the tab's it shows, which holds it there: the view has nothing to keep.
			const waiting = (tab.awaitingConnection === true || tab.scheduledRetry !== undefined) && !tab.viewing;
			if (runBusy(tab.run) || waiting || tab.views.size > 0) this.#startGrace(tab);
			else this.#closeTab(this.#key(tab.peerId, tab.rtab));
		}, this.#graceMs);
		tab.graceTimer.unref?.();
	}

	/**
	 * The turn waits on a call while the device is away: `HOST_WAIT_NOTICE_MS` later the device counts as away and
	 * this computer answers the calls it can (`#takeOver`); for one it leaves to the device the summary reads
	 * `waitsForDevice` and the person here is told once. The device's return or the calls' end clears it.
	 */
	#syncHostWait(tab: HostTab): void {
		if (tab.conn === null && tab.away) this.#takeOver(tab);
		if (tab.conn === null && tab.hostCalls.size > 0) {
			if (tab.hostWaitTimer || tab.waitsForDevice) return;
			tab.hostWaitTimer = setTimeout(() => {
				tab.hostWaitTimer = undefined;
				tab.away = true;
				this.#takeOver(tab);
				if (![...tab.hostCalls.values()].some(call => this.#leftToDevice(tab, call))) return;
				tab.waitsForDevice = true;
				this.workChanged();
				this.#deps.hostWaiting?.({ device: tab.origin.name, title: tab.title ?? tab.autoTitle });
			}, this.#deps.hostWaitNoticeMs ?? HOST_WAIT_NOTICE_MS);
			tab.hostWaitTimer.unref?.();
			return;
		}
		clearTimeout(tab.hostWaitTimer);
		tab.hostWaitTimer = undefined;
		if (!tab.waitsForDevice) return;
		tab.waitsForDevice = undefined;
		this.workChanged();
	}

	/**
	 * Whether a call waits for the device even while it is away. A call a connection was handed may be running there
	 * (a sleeping computer's link stays up here until it is seen dead), so only the device answers it: run here too it
	 * would run twice (formal/away-calls). A report or notice for the device waits for it unless it can be kept, and
	 * any other call until a window here shows the session to carry it out.
	 */
	#leftToDevice(tab: HostTab, call: PendingHostCall): boolean {
		if (call.delivered) return true;
		const tool = call.request.toolName;
		if (tool !== undefined && KEPT_FOR_DEVICE[tool]) return this.#kept === null;
		if (this.showAway === null) return true;
		return tool !== undefined && DEVICE_APP_TOOLS[tool] ? false : tab.awayShown !== true;
	}

	/**
	 * The device is away past the notice: each call of the omp's no connection was handed is answered here, once (it
	 * leaves `hostCalls` first, so the device's re-attach never gets it). A report or notice for the device is kept
	 * for it (`#keepForDevice`); an action on the device's own app is refused; anything else a window here carries out
	 * as its own tab's, through a view of the session (`showAway` opens one in the background when none is open).
	 */
	#takeOver(tab: HostTab): void {
		for (const [id, call] of [...tab.hostCalls]) {
			if (call.delivered) continue;
			const { request } = call;
			const tool = request.toolName;
			if (tool !== undefined && KEPT_FOR_DEVICE[tool]) {
				if (!this.#kept) continue;
				tab.hostCalls.delete(id);
				void this.#keepForDevice(tab, { ...request, toolName: tool });
				continue;
			}
			if (this.showAway === null) continue;
			if (tool !== undefined && DEVICE_APP_TOOLS[tool]) {
				tab.hostCalls.delete(id);
				const device = tab.origin.name;
				tab.sidecar.sendSideChannel(
					hostToolResult(
						id,
						`Not done: ${tool} acts on ${device}'s Momo, and ${device} is away. Call it again once ${device} is back; keep working meanwhile.`,
						true,
					),
				);
				continue;
			}
			const view = [...tab.views].find(
				candidate => this.#windowViews.has(candidate) && candidate.listenerCount(call.name) > 0,
			);
			if (view) {
				// Taken before it is handed: a window's tool may answer within this call (`#answer` then notes it).
				tab.hostCalls.delete(id);
				const ran = tab.awayRan ?? new Set<string>();
				tab.awayRan = ran;
				ran.add(id);
				if (view.carryOut(call.name, request)) continue;
				ran.delete(id);
				tab.hostCalls.set(id, call);
			}
			if (!tab.awayShown && tab.sessionFile) {
				tab.awayShown = true;
				this.showAway(tab.sessionFile);
			}
		}
	}

	/** Keeps a report or notice for the absent device, then tells the session; one that cannot be saved says so. */
	async #keepForDevice(
		tab: HostTab,
		request: { id: string; toolName: string; arguments?: Record<string, unknown> },
	): Promise<void> {
		const device = tab.origin.name;
		const sessionPath = tab.sessionFile;
		try {
			if (!sessionPath || !this.#kept) throw new Error("the session has no file here yet");
			await this.#kept.keep({
				device: tab.peerId,
				sessionPath,
				id: `${KEPT_CALL_PREFIX}${request.id}`,
				toolName: request.toolName,
				arguments: request.arguments ?? {},
			});
		} catch (error) {
			const reason = error instanceof Error ? error.message : String(error);
			tab.sidecar.sendSideChannel(
				hostToolResult(
					request.id,
					`Not kept: ${device} is away and ${tab.origin.hostName} could not keep this for it (${reason}). Call it again later.`,
					true,
				),
			);
			return;
		}
		const what = request.toolName === "momo_notify" ? "notification shows there" : "report reaches your opener there";
		tab.sidecar.sendSideChannel(
			hostToolResult(
				request.id,
				`Kept for ${device}: ${device} is away, so this ${what} once it is back. Momo hands it over by itself, once; do not send it again. Keep working.`,
				false,
			),
		);
		await this.#handKept(tab);
	}

	/**
	 * The calls kept for the device while it was away go to its tab's connection, once per connection, until it
	 * answers each (`#answer` settles it): it carries them out as the session's own, after the session's file is
	 * known and its omp runs.
	 */
	async #handKept(tab: HostTab): Promise<void> {
		const { sessionFile: sessionPath, conn } = tab;
		if (!this.#kept || !conn || !sessionPath || tab.sidecar.status !== "ready") return;
		tab.keptHanded ??= new Map<string, string>();
		const handed = tab.keptHanded;
		let calls: KeptCall[];
		try {
			calls = await this.#kept.for(tab.peerId, sessionPath);
		} catch {
			console.warn("[remote-host] could not read kept calls; the next attachment will retry");
			return;
		}
		for (const call of calls) {
			if (tab.conn !== conn || tab.sessionFile !== sessionPath || tab.sidecar.status !== "ready") return;
			if (handed.has(call.id)) continue;
			handed.set(call.id, sessionPath);
			this.#emit(tab, "hostToolCall", {
				type: "host_tool_call",
				id: call.id,
				toolCallId: call.id,
				toolName: call.toolName,
				arguments: call.arguments,
			} satisfies HostToolCallRequest);
		}
	}

	#checkOpenSession(sessionPath: string | undefined): void {
		if (!sessionPath) return;
		if (deletedSessions().has(sessionPath)) throw codedError("session_deleted", "Session was deleted");
		if (sessionDeleteInProgress(sessionPath)) throw codedError("session_running", "Session is being deleted");
	}

	/** Whether a tab opened here now would start on another backend than `pinned` (one that cannot be read included). */
	#backendMoved(pinned: unknown, route?: WorkerRoute): boolean {
		const wanted = parseIpcAgentBackendId(pinned);
		return !wanted || !ipcBackendsEqual(this.#deps.peerTabBackend?.(route), wanted);
	}

	/**
	 * The backend a new tab whose owner pinned the one it checked starts on: that one, whatever this computer's default
	 * moved to since its accept (the owner made its reservation and worktree for it), so nothing is refused or left
	 * behind mid-open. Undefined for none pinned or a tab that exists; one that cannot be read is refused.
	 */
	#pinnedBackend(key: string, pinned: unknown): IpcAgentBackendId | undefined {
		if (pinned === undefined || this.#tabs.has(key)) return undefined;
		const wanted = parseIpcAgentBackendId(pinned);
		if (wanted) return wanted;
		throw codedError("remote_blocked", "This computer could not read the selected worker runtime.");
	}

	async #open(
		peer: PeerInfo,
		params: z.infer<typeof OpenParams>,
		conn: HostConnection,
		attempt = 0,
	): Promise<TabOpenResult> {
		if (params.sessionRef !== undefined) {
			if (
				!params.ownerDeviceId ||
				params.ownerDeviceId !== this.#deps.ownerDevice?.() ||
				(params.sessionPath !== undefined && params.sessionRef !== params.sessionPath)
			)
				throw codedError("remote_blocked", "The session belongs to another computer.");
			params = { ...params, sessionPath: params.sessionRef };
		}
		this.#checkOpenSession(params.sessionPath);
		const key = this.#key(peer.deviceId, params.rtab);
		const managed = ItemTab.safeParse(params.rtab).success;
		const pinned = this.#pinnedBackend(key, params.backend);
		if (managed) {
			if (
				params.sessionRef ||
				(params.sessionPath && isWslSessionRef(params.sessionPath)) ||
				params.sessionPath?.startsWith("momo-live:") ||
				params.sessionPath?.startsWith("momo-journal:")
			)
				throw codedError("remote_blocked", "Managed workers use their bound session.");
			const opens = this.#opening.get(key) ?? new Set<{ sessionPath?: string }>();
			opens.add(params);
			this.#opening.set(key, opens);
			try {
				const row = await this.#itemReceipt(peer, conn, params.rtab, { op: "read" });
				const bound = z.object({ session: z.string().nullable() }).parse(row).session;
				if (params.sessionPath && params.sessionPath !== bound)
					throw codedError("remote_blocked", "This is not the accepted worker session.");
				if (this.#closedWhileOpening.has(key)) throw codedError("unknown_tab", "The device closed this tab.");
			} finally {
				opens.delete(params);
				if (opens.size === 0) {
					this.#opening.delete(key);
					this.#closedWhileOpening.delete(key);
				}
			}
		}
		const existing = this.#tabs.get(key) ?? this.#adopt(peer, params, conn);
		if (existing?.itemTab) this.#requireItemPeer(peer, conn);
		if (managed && existing && existing.itemTab !== params.rtab)
			throw codedError("remote_blocked", "Another worker holds that session.");
		if (!existing && this.#endedViews.delete(key))
			throw codedError("view_ended", "The tab this one showed was closed on the host");
		if (existing) {
			clearTimeout(existing.graceTimer);
			existing.graceTimer = undefined;
			if (existing.conn !== conn) existing.keptHanded = undefined;
			existing.conn = conn;
			this.#observeBot(existing);
			// Back: what the omp asks from now on is the device's again, and its kept calls go to this connection.
			existing.away = undefined;
			existing.awayShown = undefined;
			// Re-attach: the device missed every event while it was away, so it
			// gets the live status first. A never-started tab is not attached:
			// the device still has to `tab.start` it.
			const attached = existing.sidecar.status !== "asleep";
			// The turn first: the device kept its reading through the lost link and checks it against this.
			if (attached) this.#emit(existing, "run", this.#runArg(existing));
			if (attached) this.#emit(existing, "status", this.#statusArg(existing, existing.sidecar.statusPayload));
			// Which sign-ins still run decides whether a re-sent code paste is the login panel's or a leftover,
			// so it goes first.
			this.#emit(existing, "signIn", { active: [...(existing.signIns ?? [])] } satisfies TabSignInArg);
			// The asks the device still shows may be gone (the omp restarted or withdrew them meanwhile),
			// and the omp may have raised others: the whole open list replaces the device's.
			this.#emit(
				existing,
				"openAsks",
				Array.from(existing.asks.values(), held => held.request),
			);
			// The device's waiting row and retry countdown may date from before it lost this computer.
			this.#emit(existing, "awaitingConnection", existing.awaitingConnection === true);
			this.#emit(existing, "scheduledRetry", scheduledRetryArg(existing.scheduledRetry));
			// Only a view has a cut-off row: the window's tab it shows (a device's own tab is never offered).
			if (existing.viewing) this.#emit(existing, "cutOff", existing.cutOff ?? null);
			// A non-OMP tab's handle may have changed while the device was away (a rename, its first id, ⌘N).
			if (existing.sidecar.backend && existing.sidecar.backend.kind !== "omp")
				this.#emit(existing, "resumeHandle", existing.sidecar.resumeHandle ?? null);
			// The calls the omp still waits on, every one: a relaunched device (it adopts the tab under a new rtab) lost
			// those its last process held, and the same device back from a lost link may never have had one handed to the
			// connection that died (a sleeping computer's link stays up here until it is seen dead).
			for (const call of existing.hostCalls.values()) {
				// One an earlier connection was handed may have run on that device already: it says so (`resent`), and the
				// device answers from its record of the call, or leaves it to the run still under way, instead of running
				// it blindly (agent-control/call-journal.ts, ipc.ts `hostToolExecutor`).
				const request =
					call.delivered && call.name === "hostToolCall" ? { ...call.request, resent: true } : call.request;
				call.delivered = true;
				this.#emit(existing, call.name, request);
			}
			void this.#handKept(existing);
			this.#syncHostWait(existing);
			return { cwd: existing.sidecar.cwd, kind: existing.sidecar.kind, attached };
		}
		const selection =
			params.sessionPath &&
			(params.sessionRef !== undefined ||
				params.sessionPath.startsWith("momo-live:") ||
				params.sessionPath.startsWith("momo-journal:") ||
				isWslSessionRef(params.sessionPath))
				? await this.catalogLane(params.sessionPath)
				: undefined;
		const catalogLane = selection?.owner;
		if (selection && !catalogLane)
			params = {
				...params,
				sessionPath: selection.path,
				sessionRef: undefined,
				cwd: selection.cwd,
				kind: selection.kind,
			};
		const holder = catalogLane?.hosted
			? { sidecar: this.#viewTab(catalogLane.hosted, peer), of: catalogLane.hosted }
			: catalogLane?.local
				? {
						sidecar: this.#deps.localTabs.viewForDevice(
							params.sessionPath!,
							peer,
							this.#deps.hostName(),
							catalogLane.local,
						)!,
						of: "window" as const,
					}
				: params.sessionPath
					? this.#holderView(peer, params.sessionPath)
					: null;
		if (catalogLane && !holder?.sidecar) throw codedError("session_not_open", "This session has ended.");
		if (holder && params.sessionPath) {
			const view = holder.sidecar;
			if (managed) {
				view.dispose();
				throw codedError("remote_blocked", "A managed worker cannot adopt a view.");
			}
			try {
				this.#checkOpenSession(params.sessionPath);
			} catch (error) {
				view.dispose();
				throw error;
			}
			const tab = this.#createTab(peer, params.rtab, view.cwd, view.kind, false, params.sessionPath, conn, holder);
			this.#emit(tab, "run", this.#runArg(tab));
			// A tab this computer revived after a restart is still asleep: the device opening it wants it live.
			if (view.status === "asleep") view.start();
			this.#emit(tab, "status", this.#statusArg(tab, view.statusPayload));
			this.#emit(tab, "signIn", { active: [] } satisfies TabSignInArg);
			// The wait and scheduled retry of the tab it shows, if any, follow from the view's snapshot (next microtask).
			this.#emit(tab, "awaitingConnection", false);
			this.#emit(tab, "scheduledRetry", null);
			this.#emit(tab, "cutOff", null);
			return { cwd: view.cwd, kind: view.kind, attached: true, viewing: true };
		}
		// A native session id names a tab of another backend: one this computer holds was re-attached or adopted above,
		// one it closed for this device continues on the backend, account and model it ran on, and one the device names
		// with its backend's own resume handle continues on that backend. Any other has no file to read its folder or
		// kind from, and a fresh session in its place would lose the conversation the device shows.
		const journal =
			!managed && params.sessionPath?.startsWith("momo-journal:")
				? await this.#deps.sessionIndex.nativeResume?.(params.sessionPath)
				: undefined;
		if (journal)
			params = {
				...params,
				sessionRef: undefined,
				sessionPath: journal.resumeHandle.nativeId,
				backend: journal.backend,
				resumeHandle: journal.resumeHandle,
			};
		const restore = journal
			? {
					...journal,
					cwd: journal.resumeHandle.cwd,
					accountId: journal.resumeHandle.metadata.accountId,
					kind: params.kind ?? "agent",
				}
			: params.sessionPath && !params.sessionPath.endsWith(".jsonl") && !isWslSessionRef(params.sessionPath)
				? this.#nativeRestore(peer, params.sessionPath, params, managed)
				: undefined;
		if (!restore?.cwd && !params.cwd) throw codedError("no_workspace", "No workspace");
		const opens = this.#opening.get(key) ?? new Set<{ sessionPath?: string }>();
		opens.add(params);
		this.#opening.set(key, opens);
		let cwd: string;
		let kind: "agent" | "chat";
		try {
			kind =
				restore?.kind ??
				params.kind ??
				(params.sessionPath ? await this.#deps.sessionIndex.kindFor(params.sessionPath) : "agent");
			this.#checkOpenSession(params.sessionPath);
			// A stored agent session runs in the folder its file (or its handle) records here, never in the folder the
			// device guessed (tab-spawn.ts does the same for this computer's own windows); a folder that is gone is refused.
			const recorded = restore
				? (restore.cwd ?? null)
				: params.sessionPath && kind === "agent"
					? await this.#deps.sessionIndex.recordedCwd(params.sessionPath)
					: null;
			this.#checkOpenSession(params.sessionPath);
			cwd = recorded
				? await directory(recorded).catch(async (error: unknown) => {
						const code = ipcErrorCode(error);
						if (code !== "file_not_found" && code !== "not_a_directory") throw error;
						const saved = await savedWorktreesForSpawn.find(recorded).catch(() => null);
						this.#checkOpenSession(params.sessionPath);
						throw codedError(
							"session_folder_missing",
							saved
								? `The folder this session belongs in no longer exists: ${recorded}. ${this.#deps.hostName()}'s disk care saved it (saved worktree ${saved.id}); restore it there from Work tree › Saved worktrees, then open the session again.`
								: `The folder this session belongs in no longer exists: ${recorded}`,
						);
					})
				: await directory(params.cwd ?? "");
			this.#checkOpenSession(params.sessionPath);
			if ((await this.#deps.sessionIndex.orphanedBotFolders?.([cwd]))?.length)
				throw codedError("session_deleted", "The bot was deleted");
			if (managed) {
				await this.#itemReceipt(peer, conn, params.rtab, { op: "open", session: params.sessionPath });
				this.#requireItemPeer(peer, conn);
			}
		} finally {
			opens.delete(params);
			if (opens.size === 0) this.#opening.delete(key);
		}
		this.#checkOpenSession(params.sessionPath);
		if (this.#closedWhileOpening.delete(key)) throw codedError("unknown_tab", "The device closed this tab");
		// A concurrent open for the same rtab, or for the same session under another rtab, may have
		// finished while this one awaited: take that tab (or its refusal) instead of a second omp.
		const raced = this.#tabs.get(key);
		if (
			raced ||
			(!journal &&
				params.sessionPath &&
				(this.#holder(params.sessionPath) || this.#deps.localTabs.sessionOwner(params.sessionPath)))
		) {
			if (attempt >= 3) {
				const existing = raced ?? (params.sessionPath ? this.#holder(params.sessionPath) : undefined);
				if (existing) throw heldBy(existing);
				throw codedError("session_open_in_tab", "Session is already open on the host");
			}
			return this.#open(peer, params, conn, attempt + 1);
		}
		// A worktree being removed (worktree-orphans.ts) is not opened until git is done with it.
		if (removalHolds(cwd)) throw codedError("worktree_removing", "That worktree is being removed");
		if (restore && params.sessionPath) this.#closedNative.delete(this.#key(peer.deviceId, params.sessionPath));
		const tab = this.#createTab(
			peer,
			params.rtab,
			cwd,
			kind,
			params.fresh === true && !restore,
			params.sessionPath,
			conn,
			undefined,
			restore,
			params.sessionTitle && params.sessionTitleSource
				? { text: params.sessionTitle, source: params.sessionTitleSource }
				: undefined,
			restore ? undefined : pinned,
			params.fresh && !params.sessionPath ? params.workerRoute : undefined,
		);
		// The device's sign-in state may come from a tab of this rtab that is gone (closed after its grace, or
		// this computer restarted mid-login): a new omp runs none.
		this.#emit(tab, "signIn", { active: [] } satisfies TabSignInArg);
		this.#emit(tab, "awaitingConnection", false);
		this.#emit(tab, "scheduledRetry", null);
		return { cwd: tab.sidecar.cwd, kind, attached: false };
	}

	/**
	 * The native session `peer`'s tab on another backend held when this computer closed it, checked again as the owner
	 * of the id (its backend's own resume handle names it), else the id with the backend and handle the device sent
	 * (`nativeOpen`); `session_not_open` for any other id, or a managed worker's (its receipts name its session).
	 */
	#nativeRestore(
		peer: PeerInfo,
		nativeId: string,
		params: z.infer<typeof OpenParams>,
		managed: boolean,
	): HostNativeRestore {
		const notOpen = () =>
			codedError("session_not_open", `That session is no longer open on ${this.#deps.hostName()}.`);
		if (managed) throw notOpen();
		const saved = this.#closedNative.get(this.#key(peer.deviceId, nativeId));
		if (saved && parseNativeSessionOwner(nativeId, saved)) return saved;
		// Not closed here for this device (this computer restarted since, or the device closed it on its own): the
		// conversation id with the handle that names it, its recorded folder an absolute one of this computer's.
		const native = nativeOpen(params);
		if (!native) throw notOpen();
		const kind = params.kind ?? "agent";
		return {
			kind,
			backend: native.backend,
			resumeHandle: native.resumeHandle,
			...(kind === "agent" && native.cwd !== undefined ? { cwd: native.cwd } : {}),
		};
	}

	/**
	 * The kind of a conversation id `tab.open` would give `peer` (`#holderView`, `#nativeRestore`): the tab here that
	 * holds it (a device's, else a window's), else the one this device closed here, else an agent's, as a stock file
	 * no chat record names. It has no file for the session index to read.
	 */
	#nativeKind(peer: PeerInfo, nativeId: string): "agent" | "chat" {
		const held = this.#holder(nativeId)?.sidecar.kind;
		if (held) return held;
		const owner = this.#deps.localTabs.sessionOwner(nativeId);
		const window = owner ? this.#deps.localTabs.sidecarOf?.(owner.tabId)?.kind : undefined;
		return window ?? this.#closedNative.get(this.#key(peer.deviceId, nativeId))?.kind ?? "agent";
	}

	/** A device's tab on another backend closes: its native session stays for that device's reopen (`#closedNative`). */
	#keepClosedNative(tab: HostTab): void {
		const { sidecar, sessionFile } = tab;
		if (tab.viewing || tab.itemTab || !sessionFile || !sidecar.backend) return;
		const owner = { backend: sidecar.backend, resumeHandle: sidecar.resumeHandle };
		if (!parseNativeSessionOwner(sessionFile, owner)) return;
		const key = this.#key(tab.peerId, sessionFile);
		this.#closedNative.delete(key);
		this.#closedNative.set(key, {
			cwd: sidecar.cwd,
			kind: sidecar.kind,
			...owner,
			...(sidecar.accountId ? { accountId: sidecar.accountId } : {}),
			...(sidecar.model ? { model: sidecar.model } : {}),
			...(sidecar.subProvider !== undefined ? { subProvider: sidecar.subProvider } : {}),
		});
		for (const oldest of this.#closedNative.keys()) {
			if (this.#closedNative.size <= MAX_CLOSED_NATIVE) break;
			this.#closedNative.delete(oldest);
		}
	}

	/**
	 * One session file, one host tab, one omp. A relaunched device reopens its tabs under new rtabs,
	 * each with the session it showed: the tab an earlier connection of that device left on the
	 * session (running out its grace period, or revived after this computer restarted) is taken
	 * over under the new rtab. A tab this same connection still shows under another rtab is refused
	 * `session_open_in_tab`; another device's tab is viewed instead (`#open`).
	 */
	#adopt(peer: PeerInfo, params: z.infer<typeof OpenParams>, conn: HostConnection): HostTab | undefined {
		if (!params.sessionPath) return undefined;
		const canonical = canonicalLocalPath(params.sessionPath);
		const tab = [...this.#tabs.values()].find(
			entry => sameLocalSession(entry.sessionFile, params.sessionPath!, canonical) && entry.peerId === peer.deviceId,
		);
		if (!tab) return undefined;
		if (tab.itemTab) this.#requireItemPeer(peer, conn);
		if (ItemTab.safeParse(params.rtab).success && tab.itemTab !== params.rtab) throw heldBy(tab);
		if (tab.conn === conn) throw heldBy(tab);
		this.#stopRelay(this.#key(tab.peerId, tab.rtab));
		this.#tabs.delete(this.#key(tab.peerId, tab.rtab));
		// Terminals are owned by rtab; the device lost the old one with its previous launch.
		disposeTerminals({ deviceId: tab.peerId, rtab: tab.rtab });
		tab.formerRtabs = [tab.rtab, ...tab.formerRtabs].slice(0, MAX_FORMER_TAB_IDS);
		tab.rtab = params.rtab;
		this.#tabs.set(this.#key(peer.deviceId, params.rtab), tab);
		return tab;
	}

	/**
	 * The tabs `peer`'s last connection left that still have work (`tabs.kept`): in their grace period, on a session
	 * file (a fresh tab with none cannot be opened again by its path), running a turn, settling, waiting on an ask,
	 * held for this computer's connection, or about to be continued by this computer's relaunch (its restore answered
	 * but stock starts the turn later, or its omp is still coming up). An idle one is left to its grace.
	 */
	#keptTabs(peer: PeerInfo): KeptTab[] {
		const kept: KeptTab[] = [];
		for (const tab of this.#tabs.values()) {
			if (tab.peerId !== peer.deviceId || tab.conn !== null || tab.viewing || !tab.sessionFile) continue;
			// Read as running: the turn goes on here, and every device version knows that state.
			const continuing = this.#resume?.relaunchContinuation(tab.resumeId) === "after_restore";
			const state = keptState(tab) ?? (continuing ? "running" : null);
			if (!state) continue;
			kept.push({
				rtab: tab.rtab,
				formerRtabs: [...tab.formerRtabs],
				sessionPath: tab.sessionFile,
				cwd: tab.sidecar.cwd,
				kind: tab.sidecar.kind,
				state,
				...(tab.title ? { title: tab.title } : {}),
			});
		}
		return kept;
	}

	/** An absent picker row alone cannot distinguish a deleted worker from a tab with an unwritten file. */
	async #missingBotWorker(sessionPath: string): Promise<boolean> {
		const file = resolveSessionPathWithinRoot(sessionPath, this.#deps.sessionIndex.sessionsDir);
		if (!file) return false;
		try {
			await core().call("fs.stat", { path: file.sessionPath });
			return false;
		} catch (error) {
			if (!(error instanceof CoreError && error.code === "file_not_found")) throw error;
			const tabs = this.#deps.localTabs;
			return !tabs.sessionOwner(sessionPath) && !tabs.sessionOwner(file.sessionPath) && !this.#holder(sessionPath);
		}
	}

	/** The host tab on `sessionPath` (or about to be, once started), its own omp or a view of another's. */
	#holder(sessionPath: string): HostTab | undefined {
		const canonical = canonicalLocalPath(sessionPath);
		for (const tab of this.#tabs.values())
			if (tab.provisionalFile === sessionPath || sameLocalSession(tab.sessionFile, sessionPath, canonical))
				return tab;
		return undefined;
	}

	/** The host tab whose own omp is on `sessionPath` (or will be, once started): never a view. */
	#runner(sessionPath: string): HostTab | undefined {
		const canonical = canonicalLocalPath(sessionPath);
		for (const tab of this.#tabs.values())
			if (
				(tab.provisionalFile === sessionPath || sameLocalSession(tab.sessionFile, sessionPath, canonical)) &&
				!tab.viewing
			)
				return tab;
		return undefined;
	}

	/**
	 * The omp that already runs `sessionPath` here, as `peer`'s tab's sidecar: a window's tab (`viewForDevice`), else
	 * another device's tab here. Null when none does. A session has one omp: a second on the file would wait for the
	 * first one's lease for good (stock moves a session another omp owns), so every way a device's tab comes to a
	 * session here (its open, a relaunch reviving its turn) asks this first.
	 */
	#holderView(peer: PeerInfo, sessionPath: string): { sidecar: SidecarLike; of: HostTab | "window" } | null {
		const device = { deviceId: peer.deviceId, name: peer.name };
		const host = this.#deps.hostName();
		const canonical = canonicalLocalPath(sessionPath);
		const holder = this.#holder(sessionPath);
		const holderWindowPath =
			holder?.viewing === "window" &&
			holder.sessionFile &&
			holder.sessionFile !== sessionPath &&
			holder.sessionFile !== canonical
				? holder.sessionFile
				: null;
		const window =
			this.#deps.localTabs.viewForDevice(sessionPath, device, host) ??
			(canonical !== sessionPath ? this.#deps.localTabs.viewForDevice(canonical, device, host) : null) ??
			(holderWindowPath ? this.#deps.localTabs.viewForDevice(holderWindowPath, device, host) : null);
		if (window) return { sidecar: window, of: "window" };
		const runner = this.#runner(sessionPath);
		return runner ? { sidecar: this.#viewTab(runner, peer), of: runner } : null;
	}

	/**
	 * Another device opens the session `tab` runs here: that tab's omp as the device's tab's sidecar, as a window here
	 * views it (`viewSession`). Its prompts are journaled as the device's and a transcript page is labelled for it; the
	 * first answer to an ask, of either device or a window, wins; the holder's close ends the view (#closeTab).
	 */
	#viewTab(tab: HostTab, peer: PeerInfo): HostedTabView {
		const side = `peer:${peer.deviceId}`;
		const view: HostedTabView = new HostedTabView({
			sidecar: tab.sidecar,
			promptOrigin: { deviceId: peer.deviceId, name: peer.name },
			labelTranscript: data => labelForViewer(data, tab.origin.name, peer.name),
			start: () => this.#start(tab),
			answer: frame => this.#answer(tab, frame, side, view),
			stopped: () => this.noteStopped(tab.resumeId),
			cancelWait: () => this.#resume?.cancelWait(tab.resumeId),
			cutOff: () => {},
			snapshot: () => ({
				asks: Array.from(tab.asks.values(), held => held.request),
				...(tab.sessionId === undefined ? {} : { sessionId: tab.sessionId }),
				...(tab.title ? { title: tab.title } : {}),
				...(tab.autoTitle ? { autoTitle: tab.autoTitle } : {}),
				...(tab.awaitingConnection ? { awaitingConnection: true } : {}),
				run: runReading(tab.run),
			}),
			// The holder sets its omp's level; a viewer leaving sends nothing, so the holder's stream never drops.
			subagentLevel: level => level,
			leave: left => {
				tab.views.delete(left);
			},
		});
		tab.views.add(view);
		return view;
	}

	/**
	 * A tab's omp moved onto a file another host tab already holds (a switch, a restart onto that
	 * session): two omps would append diverging turns to one conversation. The one running a turn
	 * stays, else the one that just moved; the other's omp is stopped and its device sees it exited.
	 * A device's view of a tab here and that tab share one omp: never a duplicate of each other.
	 */
	#dedupe(tab: HostTab): void {
		const file = tab.sessionFile;
		if (file === undefined) return;
		const ompOf = (entry: HostTab) => (typeof entry.viewing === "object" ? entry.viewing : entry);
		for (const [key, other] of this.#tabs) {
			if (
				other === tab ||
				other.sessionFile !== file ||
				!ipcBackendsEqual(other.sidecar.backend ?? { kind: "omp" }, tab.sidecar.backend ?? { kind: "omp" }) ||
				ompOf(other) === ompOf(tab)
			)
				continue;
			const loser = runBusy(other.run) && !runBusy(tab.run) ? tab : other;
			this.#emit(loser, "status", this.#goneStatus(loser, "This session is open in another tab on the host"));
			this.#closeTab(loser === tab ? this.#key(tab.peerId, tab.rtab) : key);
			if (loser === tab) return;
		}
	}

	#createTab(
		peer: PeerInfo,
		rtab: string,
		cwd: string,
		kind: "agent" | "chat",
		fresh: boolean,
		sessionPath: string | undefined,
		conn: HostConnection | null,
		/** Another tab's omp the device views instead of one of its own: a window's tab here, or another device's tab. */
		view?: { sidecar: SidecarLike; of: "window" | HostTab },
		/** A tab of another backend's native session `sessionPath` names (`#nativeRestore`). */
		restore?: HostNativeRestore,
		/** The device's saved title for a tab of another backend that had no handle yet. */
		sessionTitle?: SavedSessionTitle,
		pinned?: IpcAgentBackendId,
		workerRoute?: WorkerRoute,
	): HostTab {
		const origin: PromptOriginEnv = { deviceId: peer.deviceId, name: peer.name, hostName: this.#deps.hostName() };
		const sidecar =
			view?.sidecar ??
			this.#deps.createSidecar(cwd, kind, fresh, origin, rtab, restore, sessionTitle, pinned, workerRoute);
		const tab: HostTab = {
			peerId: peer.deviceId,
			rtab,
			...(ItemTab.safeParse(rtab).success ? { itemTab: rtab } : {}),
			resumeId: resumeId(peer.deviceId, rtab),
			sidecar,
			omp: randomUUID(),
			turnSerial: 0,
			finishedTurn: true,
			conn,
			resumeSessionPath: sessionPath,
			...(sessionPath && !view ? { catalogStarted: true as const } : {}),
			sessionFile: sessionPath,
			formerRtabs: [],
			graceTimer: undefined,
			// The tab it views may be mid-turn as the device joins it: its events so far reached nobody here.
			run: view?.sidecar instanceof HostedTabView ? runFromReading(view.sidecar.runReading()) : idleRun(),
			asks: new Map(),
			hostCalls: new Map(),
			origin,
			views: new Set(),
			answered: new Map(),
			askClaims: new Map(),
		};
		this.#tabs.set(this.#key(peer.deviceId, rtab), tab);
		// The resume rules first: a failure they turn into a connection wait reaches the device
		// already waiting, so it never shows there as a failure first.
		this.#trackRun(tab);
		this.#wire(tab);
		this.#trackForWindows(tab);
		// A view of a window's tab is that tab's: its pool entry is the summary's source.
		if (!view) this.#deps.summaries?.track(sidecar);
		// A tab opened on a stored session holds it now, though no journal moved.
		this.listingChanged();
		// An older device never says whether it shows the tab: count it as shown (its own `tab.shown` follows the open).
		sidecar.setShown?.(DEVICE_VIEWER, true);
		if (view) {
			tab.viewing = view.of;
			// The window's omp may hold asks already: the device's tab gets them as its open set.
			sidecar.on("openAsks", (asks: ExtensionUIRequest[]) => {
				for (const ask of asks) tab.asks.set(ask.id, { request: ask });
				this.#emit(tab, "openAsks", asks);
			});
			// The connection wait and scheduled retry of the tab it views (a window's: the pool's
			// `setAwaitingConnection`/`setScheduledRetry`; a device's: `setAwaitingConnection` here).
			sidecar.on("awaitingConnection", (awaiting: boolean) => {
				tab.awaitingConnection = awaiting;
				this.#emit(tab, "awaitingConnection", awaiting);
			});
			sidecar.on("scheduledRetry", (retry: IpcScheduledRetry | undefined) => {
				tab.scheduledRetry = retry;
				this.#emit(tab, "scheduledRetry", scheduledRetryArg(retry));
			});
			sidecar.on("cutOff", (cutOff: IpcCutOff | undefined) => {
				tab.cutOff = cutOff;
				this.#emit(tab, "cutOff", cutOff ?? null);
			});
			// The tab it views closed: the device heard `viewEnded` (#wire), and its tab here goes.
			sidecar.on(VIEW_ENDED_EVENT, () => {
				const key = this.#key(tab.peerId, tab.rtab);
				if (tab.conn === null) this.#endedViews.add(key);
				this.#closeTab(key);
			});
		}
		return tab;
	}

	/**
	 * What the session summaries read of the tab (`summarySources`): its session's id and name, and a
	 * change notice after the tab's own listeners above have updated its state.
	 */
	#trackForWindows(tab: HostTab): void {
		const { sidecar } = tab;
		sidecar.on("session", (identity: SidecarSessionIdentity) => {
			if (identity.sessionId) tab.sessionId = identity.sessionId;
			if (identity.sessionName !== undefined) tab.title = identity.sessionName;
		});
		sidecar.on("sessionInfoUpdate", (frame: SessionInfoUpdateFrame) => {
			if (typeof frame.sessionId === "string") tab.sessionId = frame.sessionId;
			if (frame.title !== undefined) tab.title = frame.title ?? undefined;
			if (frame.autoTitle !== undefined) tab.autoTitle = frame.autoTitle ?? undefined;
		});
		for (const name of [
			"status",
			"session",
			"sessionInfoUpdate",
			"events",
			"extensionUi",
			"promptResult",
			"sessionSettled",
		])
			sidecar.on(name, () => this.workChanged());
	}

	#wire(tab: HostTab): void {
		const { sidecar } = tab;
		for (const name of TAB_EVENT_NAMES) {
			switch (name) {
				case "status":
					sidecar.on(name, (payload: SidecarStatusPayload) => {
						// A slow or queued start's `starting` re-send is no new omp: the tab keeps its id.
						const resend = payload.status === "starting" && (payload.slow || payload.queued);
						if ((payload.status === "starting" && !resend) || payload.status === "restarting") {
							tab.omp = randomUUID();
							tab.turnSerial = 0;
							tab.finishedTurn = true;
							clearDispatchedStarts(tab);
						}
						if (
							(payload.status === "error" || payload.status === "exited") &&
							!sidecar.processAlive &&
							!payload.sessionHeld &&
							!payload.sessionEnded &&
							!tab.viewing
						) {
							tab.terminalTurn ??= ++tab.turnSerial;
						} else {
							tab.terminalTurn = undefined;
						}
						this.#emit(tab, name, this.#statusArg(tab, payload));
						if (payload.status === "ready") {
							void this.#handKept(tab);
							this.#observeBot(tab);
						}
					});
					break;
				case "session":
					sidecar.on(name, (identity: SidecarSessionIdentity) => {
						const changed = tab.sessionFile !== identity.sessionFile;
						if (changed)
							tab.provisionalFile =
								tab.sessionFile?.startsWith("momo-pending-") &&
								identity.sessionFile &&
								isNativeSessionId(identity.sessionFile) &&
								!identity.sessionFile.startsWith("momo-pending-")
									? tab.sessionFile
									: undefined;
						tab.sessionFile = identity.sessionFile;
						// A run's file, and a held wait's: the wait's continuation must not go into another session.
						if (changed && (tab.run.running || tab.awaitingConnection)) this.#resume?.sync();
						this.#emit(tab, name, identity);
						if (changed) this.#dedupe(tab);
						if (changed) this.listingChanged();
						if (changed) {
							void this.#handKept(tab);
							this.#observeBot(tab);
						}
					});
					break;
				case "bridge":
					sidecar.on(name, (result: BridgeConnectResult) => {
						void serializeBridge(result).then(arg => this.#emit(tab, name, arg));
						if (result.connected) this.#observeBot(tab);
					});
					break;
				case "awaitingConnection":
				case "scheduledRetry":
				case "cutOff":
				case "openAsks":
					// Not the sidecar's: this computer's resume coordinator sets the wait and the tab's scheduled retry
					// (`setScheduledRetry`; a view forwards its window tab's, #createTab), and `tab.open` sends the asks.
					break;
				case "events":
					// Forwarded by #trackRun with each outcome's own turn.
					break;
				default:
					sidecar.on(name, (arg: unknown) => this.#emit(tab, name, arg));
			}
		}
		// A response the omp is about to give can follow frames held back for a batch: they leave first, as in the pool.
		sidecar.on("beforeResponse", () => tab.linkEvents?.sender.flush());
	}

	/**
	 * Keep `tab.run` and the resume facts current from the sidecar's own events: a busy flip
	 * notifies the listeners, and every change the resume rules read reaches the coordinator.
	 */
	#trackRun(tab: HostTab): void {
		const { sidecar } = tab;
		/** `apply` says whether it changed a resume fact beyond busy (a run's end, a retry, an ask). */
		const change = (apply: () => boolean): void => {
			const was = runBusy(tab.run);
			const news = apply();
			const busy = runBusy(tab.run);
			if (busy !== was) {
				this.#runningChanged();
				this.#scheduleOmpRestart(tab);
				this.#scheduleExtensionApply(tab);
			}
			if (busy !== was || news) this.#resume?.sync();
		};
		// "Running" only means something on a live connection: a restart or crash ends the run,
		// and the asks it had open: the next process never heard of them. Windows ending the session
		// cut the turn off for the next launch to continue (its marker), so those stay as they were.
		sidecar.on("status", (payload: SidecarStatusPayload) => {
			if (payload.status !== "ready" && !payload.sessionEnded)
				change(() => {
					// The omp died and comes back by itself: the resume rules continue what it was doing.
					const died = payload.status === "restarting";
					if (died) tab.exits = (tab.exits ?? 0) + 1;
					tab.run = idleRun();
					const asked = tab.asks.size > 0;
					tab.asks.clear();
					return asked || died;
				});
		});
		sidecar.on("promptResult", (frame: PromptResultFrame) => {
			if (frame.agentInvoked === false) clearOneDispatchedStart(tab, frame.id);
			const settled = frame.sessionSettled;
			if (typeof settled === "boolean")
				change(() => {
					settleRun(tab.run, settled);
					return false;
				});
		});
		sidecar.on("sessionSettled", () =>
			change(() => {
				settleRun(tab.run, true);
				return false;
			}),
		);
		sidecar.on("events", (events: AgentSessionEvent[]) => {
			let stamped = events;
			change(() => {
				// A fast turn can start and end inside one batch: busy never changes, yet its outcome is news.
				let news = false;
				for (const [index, event] of events.entries()) {
					if (event.type === "agent_start") {
						if (!tab.catalogStarted) {
							tab.catalogStarted = true;
							this.sessionsChanged();
						}
						tab.finishedTurn = false;
						// Several prompts already dispatched while idle may coalesce into this one start;
						// sibling prompts still in async preparation stay protected.
						clearDispatchedStarts(tab);
					}
					const wasBlocked = tab.retryBlocked;
					const ended = trackRunEvent(tab, event);
					if (ended || event.type === "auto_retry_start" || wasBlocked !== tab.retryBlocked) news = true;
					if (!ended) continue;
					tab.finishedTurn =
						!tab.awaitingStarts?.size && !(event.type === "agent_end" && event.isTerminal === false);
					if (!tab.finishedTurn || tab.viewing) continue;
					const stampedEvent = { ...event, hostTurn: { omp: tab.omp, turn: ++tab.turnSerial } };
					if (stamped === events) stamped = events.slice();
					stamped[index] = stampedEvent;
				}
				return news;
			});
			this.#emit(tab, "events", stamped);
			// A tab a window shows is counted by the pool; a device's own tab waits on this computer's account too.
			if (!tab.viewing) this.#deps.localTabs.modelWait?.observe(`hosted:${tab.resumeId}`, "", events);
			// Another device's tab here is charged to that device as it runs (its own tab sees the same replies), and a
			// device's view of an Autopilot run it started here counts nothing: the run itself is charged (`runEvents`).
			if (typeof tab.viewing === "object" || (tab.viewing && this.#chargedSession(tab.sessionFile))) return;
			let tokens = 0;
			for (const event of events) tokens += assistantTokens(event);
			if (tokens > 0) this.#quota?.record(tab.peerId, { tokens });
		});
		sidecar.on("extensionUi", (request: ExtensionUIRequest) => {
			const asks = BLOCKING_UI_METHODS[request.method] === true;
			if (asks) {
				// A sign-in's input stays on its tab: never publish its wording or id.
				const summary: SummaryRequest | undefined =
					!tab.viewing && !(tab.signIns?.length && isSignInRequest(request))
						? {
								id: request.id,
								kind: isApprovalSelect(request) ? "approval" : "input",
								label: requestHeadline(request),
								askedAt: tab.asks.get(request.id)?.summary?.askedAt ?? Date.now(),
							}
						: undefined;
				tab.asks.set(request.id, { request, summary });
			}
			// omp withdrew the request (timeout, abort): no answer will follow.
			if (asks || (request.method === "cancel" && tab.asks.delete(request.targetId))) this.#resume?.sync();
			// The browser page of a sign-in a device runs here: its callback is what that device's browser may bring back.
			if (request.method === "open_url" && request.launchUrl !== undefined && (tab.signIns?.length ?? 0) > 0)
				tab.signInCallback = loopbackCallback(request.url) ?? undefined;
		});
		// The calls a device answers: the omp withdraws one only through a cancel frame, and a process that ends takes its own.
		const pending = (name: PendingHostCall["name"]) => (request: { id: string }) => {
			tab.hostCalls.set(request.id, { name, request, delivered: tab.conn !== null });
			this.#syncHostWait(tab);
		};
		sidecar.on("hostToolCall", pending("hostToolCall"));
		sidecar.on("hostUriRequest", pending("hostUriRequest"));
		sidecar.on("frame", (frame: { type?: unknown; targetId?: unknown }) => {
			if (
				(frame.type === "host_tool_cancel" || frame.type === "host_uri_cancel") &&
				typeof frame.targetId === "string" &&
				tab.hostCalls.delete(frame.targetId)
			)
				this.#syncHostWait(tab);
		});
		sidecar.on("status", (payload: SidecarStatusPayload) => {
			if (payload.status === "ready" || tab.hostCalls.size === 0) return;
			tab.hostCalls.clear();
			this.#syncHostWait(tab);
		});
	}

	#runningChanged(): void {
		for (const listener of this.#runningListeners) listener();
	}

	/**
	 * omp on this computer was updated: tabs it hosts for paired devices move to it like the
	 * computer's own (omp-restart.ts). The device's composer draft lives on the device.
	 */
	restartOnNewOmp(): void {
		for (const tab of this.#tabs.values()) {
			const decision = ompRestartDecision({
				status: tab.sidecar.status,
				busy: runBusy(tab.run),
				resuming: this.#resume?.relaunchContinuation(tab.resumeId) === "after_restore",
			});
			if (decision === "skip" || tab.viewing) continue;
			if (decision === "wait") tab.ompRestartPending = true;
			else tab.sidecar.restart(undefined, tab.sessionFile);
		}
	}

	/** The hosted tab's relaunch continuation ended: a restart for the new omp that waited on it runs now. */
	ompRestartIfWaiting(resumeId: string): void {
		const tab = this.#byResume(resumeId);
		if (tab && this.#resume?.relaunchContinuation(resumeId) !== "after_restore") this.#scheduleOmpRestart(tab);
	}

	/** A hosted turn ended on a tab that waits for the new omp (a tick later: see SidecarPool). */
	#scheduleOmpRestart(tab: HostTab): void {
		if (!tab.ompRestartPending || runBusy(tab.run)) return;
		setImmediate(() => {
			if (!tab.ompRestartPending || runBusy(tab.run) || tab.sidecar.status !== "ready") return;
			if (![...this.#tabs.values()].includes(tab)) return;
			tab.ompRestartPending = false;
			tab.sidecar.restart(undefined, tab.sessionFile);
		});
	}

	/** Working directories of the tabs hosted for paired devices, distinct, in order. */
	workspaceDirs(): string[] {
		return [...new Set([...this.#tabs.values()].map(tab => tab.sidecar.cwd))];
	}

	/** An extension update landed on this computer: hosted tabs apply it like the computer's own (extension-reload.ts). */
	applyExtensionUpdate(plan: ExtensionApplyPlan): number {
		let waiting = 0;
		for (const tab of this.#tabs.values()) {
			const decision = extensionApplyDecision({ status: tab.sidecar.status, busy: runBusy(tab.run) });
			if (decision === "skip" || tab.viewing) continue;
			if (decision === "wait") {
				tab.extensionPending = tab.extensionPending ? mergeApplyPlans(tab.extensionPending, plan) : plan;
				waiting++;
				continue;
			}
			this.#applyExtensionPlan(tab, plan);
		}
		return waiting;
	}

	#applyExtensionPlan(tab: HostTab, plan: ExtensionApplyPlan): void {
		if (plan.restart) {
			tab.extensionPending = undefined;
			tab.sidecar.restart(undefined, tab.sessionFile);
			return;
		}
		void tab.sidecar.reloadExtensions?.(plan)?.catch(() => {});
	}

	#scheduleExtensionApply(tab: HostTab): void {
		if (!tab.extensionPending || runBusy(tab.run)) return;
		setImmediate(() => {
			const plan = tab.extensionPending;
			if (!plan || runBusy(tab.run) || tab.sidecar.status !== "ready") return;
			if (![...this.#tabs.values()].includes(tab)) return;
			tab.extensionPending = undefined;
			if (tab.ompRestartPending) return;
			this.#applyExtensionPlan(tab, plan);
		});
	}

	#runArg(tab: HostTab) {
		return {
			...runReading(tab.run),
			...(tab.finishedTurn && !tab.awaitingStarts?.size && !tab.viewing
				? {
						hostTurn: { omp: tab.omp, turn: tab.turnSerial },
						...(tab.turnSerial > 0 && tab.lastRun ? { lastRun: tab.lastRun } : {}),
					}
				: {}),
		};
	}

	#statusArg(tab: HostTab, payload: SidecarStatusPayload): TabStatusArg {
		const { sidecar } = tab;
		const { status, cwd: _cwd, ...detail } = payload;
		return {
			// An older device knows no `waiting`: a tab held for an account here goes as `error` with `needsAccount`, which
			// a newer device reads back as waiting for an account (the core's `remote/devices/tab.rs`).
			status: status === "waiting" ? "error" : status,
			statusPayload: detail,
			processAlive: sidecar.processAlive,
			cwd: sidecar.cwd,
			kind: sidecar.kind,
			omp: tab.omp,
			...((tab.terminalTurn !== undefined || (tab.turnSerial === 0 && tab.finishedTurn)) &&
			!tab.awaitingStarts?.size &&
			!tab.viewing
				? { hostTurn: { omp: tab.omp, turn: tab.turnSerial } }
				: {}),
		};
	}

	#emit(tab: HostTab, name: TabEventName, arg: unknown): void {
		const { conn } = tab;
		if (!conn) return;
		if (name === "commandsUpdate" && !this.#newCommands(tab, conn, arg)) return;
		if (!conn.slim?.events) {
			this.#send(tab, conn, name, arg);
			return;
		}
		const { sender } = this.#sender(tab, conn);
		if (name === "events") sender.events(arg as AgentSessionEvent[]);
		else if (name === "subagentFrame") sender.subagentFrame(arg as SubagentFrame);
		else {
			// The subagent frames held back for a batch came first and leave first.
			sender.flush();
			this.#send(tab, conn, name, arg);
		}
	}

	/**
	 * Whether a `commandsUpdate` says something the connection has not heard: stock sends the whole list at start and
	 * again on every change of command metadata, often the same list (about 100 KB), and the device replaces its list
	 * with each, so a repeat changes nothing there.
	 */
	#newCommands(tab: HostTab, conn: HostConnection, commands: unknown): boolean {
		const json = JSON.stringify(commands);
		if (tab.sentCommands?.conn === conn && tab.sentCommands.json === json) return false;
		tab.sentCommands = { conn, json };
		return true;
	}

	/** One tab event on `conn`; false when some of it did not go out. A tab whose device has another connection by now sends nothing. */
	#send(tab: HostTab, conn: HostConnection, name: TabEventName, arg: unknown): boolean {
		return tab.conn !== conn || sendTabEvent(conn, tab.rtab, name, arg);
	}

	/** How `events` and `subagentFrame` reach a device that asked for slim ones (`link-events.ts`); one sender per tab and connection. */
	#sender(tab: HostTab, conn: HostConnection): NonNullable<HostTab["linkEvents"]> {
		if (tab.linkEvents?.conn === conn) return tab.linkEvents;
		tab.linkEvents?.sender.dispose();
		const sender = createLinkEventSender({
			slim: conn.slim ?? {},
			send: (name, arg) => this.#send(tab, conn, name, arg),
		});
		tab.linkEvents = { conn, sender };
		return tab.linkEvents;
	}

	async #command(
		peer: PeerInfo,
		params: z.infer<typeof CommandParams>,
		requestId?: string,
		kickoffHome?: z.infer<typeof ObservedBotHome>,
		signal?: AbortSignal,
	): Promise<RpcResponse> {
		// A message the device held while its link was down may come again (its answer was lost): omp gets it once
		// (delivery-ledger.ts).
		const { deliveryId, ...rest } = params.command;
		if (params.command.type === "prompt" && typeof deliveryId === "string" && deliveryId) {
			const key = `delivery:${hash("sha256", JSON.stringify([peer.deviceId, deliveryId]))}`;
			return deliverOnce(key, () => this.#command(peer, { ...params, command: rest }, key));
		}
		// A chat's turn scope is its own host's alone: a paired device never starts or releases one (local/host-only.ts).
		const hostOnly = hostOnlyCommandRefusal(params.command);
		if (hostOnly) throw codedError("remote_not_allowed", hostOnly);
		// A command of a removed mode is refused before it is counted or reaches omp (local/modes.ts).
		const refusal = removedModeRefusal(params.command);
		if (refusal)
			return {
				type: "response",
				command: params.command.type,
				success: false,
				error: refusal,
				code: "mode_removed",
			};
		const tab = this.#tab(peer, params.rtab);
		const client = tab.sidecar.rpcClient;
		if (!client) throw codedError("sidecar_not_connected", "Sidecar not connected");
		// An answer with attachments is one claimed step where the answered session runs: this computer's, for a tab
		// that runs here or a window's tab a device views.
		if (params.command.type === "agent_control_answer") {
			const window =
				tab.viewing === "window" && tab.sessionFile ? this.#deps.localTabs.sessionOwner(tab.sessionFile) : null;
			const send = (command: RpcCommand) => this.#run(tab, client, command, params.timeoutMs);
			const step = params.command as unknown as AnswerStep;
			const windowAnswers = this.#deps.localTabs.targetAnswer;
			if (window && !windowAnswers)
				throw codedError("unsupported", "This computer cannot answer a window's session with attachments");
			await (window && windowAnswers
				? windowAnswers.run(window.tabId, step, send)
				: this.#answers.run(tab.resumeId, step, send));
			return { type: "response", command: "agent_control_answer", success: true, data: null } as RpcResponse;
		}
		// The client device forwards its renderer's RpcCommand verbatim; omp and
		// the local handlers validate the command itself. A Stop is logged with the device and the control it named,
		// and reaches omp without that origin.
		let command = dispatchedCommand(params.command as unknown as RpcCommand, {
			tab: tab.resumeId,
			session: tab.sessionFile ?? tab.resumeSessionPath,
			peer: peer.deviceId,
		});
		const metered = commandUsesModel(command);
		let replayMail = false;
		if (
			this.#quota &&
			metered &&
			command.type === "agent_control_mail" &&
			typeof command.details?.id === "string" &&
			command.details.id
		) {
			// The bridge checks the recipient again at send time and deduplicates queued and journaled mail.
			const recipient =
				kickoffHome ??
				(tab.sessionId && tab.sessionFile
					? { sessionId: tab.sessionId, sessionPath: tab.sessionFile }
					: ObservedBotHome.parse(await tab.sidecar.bridgeRequest?.(BOT_HOME_OBSERVATION, {}, 15_000)));
			const { sessionId, sessionPath } = recipient;
			requestId = `mail:${hash("sha256", JSON.stringify([sessionPath, sessionId, command.details.id]))}`;
			command = { ...command, details: { ...command.details, quotaRecipient: { sessionId, sessionPath } } };
			replayMail = true;
		}
		// The user's Stop: nothing continues this turn after a crash (ipc.ts does the same for a local tab).
		if (STOP_COMMANDS[command.type]) this.noteStopped(tab.resumeId);
		// A view's moves and prompts are the tab's it shows: a window's (the pool counts them, ipc.ts as for a window's
		// own; found by the file it shows before the command can change it), or another device's tab here.
		const viewed =
			tab.viewing === "window" && tab.sessionFile ? this.#deps.localTabs.sessionOwner(tab.sessionFile) : null;
		const runs = tab.viewing === "window" ? undefined : (tab.viewing ?? tab);
		// The person's own prompt makes the run it starts theirs: no continuation goes on into it (turn-resume.ts).
		if (personsPrompt(command)) {
			if (viewed) this.#deps.localTabs.notePrompted(viewed.tabId);
			else if (runs) {
				runs.prompted = (runs.prompted ?? 0) + 1;
				this.#resume?.sync();
			}
		}
		// A provider sign-in runs here whether or not the device keeps its link: the device is told what is
		// in flight (`signIn`), so its re-sent code paste is the login panel's while it runs.
		const login = command.type === "login" ? command.providerId : null;
		if (login !== null && (tab.signIns?.length ?? 0) > 0)
			throw codedError("login_in_progress", "A provider sign-in is already in progress in this tab");
		if (login !== null) this.#noteSignIn(tab, login);
		let signInError: string | null = null;
		// A move is marked in flight until its answer was counted (a timeout too: omp may have moved), so a retry or
		// connection wait of the old session never runs between its send and its answer (turn-resume.ts).
		const tracker: MoveTracker | undefined = viewed
			? {
					begin: () => this.#deps.localTabs.beginMove(viewed.tabId),
					moved: () => this.#deps.localTabs.noteTouched(viewed.tabId),
				}
			: runs
				? {
						begin: () => this.#moves.begin(runs.resumeId),
						moved: () => {
							runs.touched = (runs.touched ?? 0) + 1;
							this.#resume?.sync();
						},
					}
				: undefined;
		const managed =
			params.command.itemFirst ?? params.command.itemTab ?? (commandUsesModel(command) ? runs?.itemTab : undefined);
		let first: { tab: string; fingerprint: string } | undefined;
		let checkedSession: string | undefined;
		let checkedConn: HostConnection | null = null;
		let beforeSend: (() => void) | undefined;
		if (managed !== undefined) {
			const itemTab = ItemTab.parse(managed);
			const session = tab.sessionFile;
			const conn = tab.conn;
			const pid = tab.sidecar.pid;
			if (tab.viewing || !session || pid === undefined || tab.itemTab !== itemTab)
				throw codedError("unknown_tab", "No live managed worker at this address.");
			const started = performance.now();
			const effect = ItemEffect.parse(await this.#itemReceipt(peer, conn, itemTab, { op: "read" }));
			if (!(await this.checkPeerItem({ peer: peer.deviceId, tab: itemTab, pid, check: { ...effect, session } })))
				throw codedError("remote_blocked", "The item owner did not grant this session a lease.");
			if (params.command.itemFirst !== undefined) {
				if (command.type !== "prompt" && command.type !== "set_goal")
					throw codedError("unsupported", "Not an item start");
				const fingerprint = hash(
					"sha256",
					JSON.stringify([command.type, params.command.message, params.command.objective]),
				);
				const receipt = await this.#itemReceipt(peer, conn, itemTab, { op: "first", session, fingerprint });
				if (receipt === false) return { type: "response", command: command.type, success: true } as RpcResponse;
				if (receipt !== true) throw codedError("unsupported", "No first prompt receipt");
				first = { tab: itemTab, fingerprint };
			} else if (params.command.itemTab !== undefined) {
				if (command.type !== "agent_control_worker" || !command.managed)
					throw codedError("unsupported", "Not a managed worker marker");
				await this.#itemReceipt(peer, conn, itemTab, { op: "bind", session });
			}
			checkedSession = session;
			checkedConn = conn;
			beforeSend = () => {
				this.#requireItemPeer(peer, conn);
				if (
					performance.now() - started >= 1500 ||
					this.#runner(session) !== tab ||
					tab.conn !== conn ||
					tab.sidecar.pid !== pid ||
					!tab.sidecar.processAlive ||
					this.#deps.agentHidden?.().has(session)
				)
					throw codedError("remote_blocked", "The managed worker lease expired.");
			};
			beforeSend();
		}
		const isPromptSubmission = command.type === "prompt" || command.type === "follow_up" || command.type === "steer";
		const hostStart = isPromptSubmission ? expectHostStart(runs ?? tab) : undefined;
		const localStart =
			isPromptSubmission && viewed ? this.#deps.localTabs.beginPendingStart?.(viewed.tabId) : undefined;
		let keepPending = false;
		const onDispatch =
			hostStart || localStart
				? (wireRequestId: string) => {
						hostStart?.dispatch(wireRequestId);
						localStart?.dispatch(wireRequestId);
						keepPending = true;
					}
				: undefined;
		try {
			const response = await trackMove(command.type, tracker, () =>
				metered
					? this.#metered(
							peer.deviceId,
							requestId ?? randomUUID(),
							1,
							() => this.#run(tab, client, command, params.timeoutMs, beforeSend, onDispatch, signal),
							result => !replayMail && !result.success && result[MODEL_NOT_STARTED] === true,
							undefined,
							replayMail,
						)
					: this.#run(tab, client, command, params.timeoutMs, beforeSend, onDispatch, signal),
			);
			if (first && response.success && checkedSession === tab.sessionFile)
				await this.#itemReceipt(peer, checkedConn, first.tab, { op: "confirm", fingerprint: first.fingerprint });
			if (promptDidNotInvokeAgent(response)) keepPending = false;
			if (!response.success) signInError = response.error ?? "";
			if (command.type === "browser_relay_stop") this.#relays.forget(this.#key(tab.peerId, tab.rtab));
			if (response.success && command.type === "browser_relay_start")
				this.#relays.remember(this.#key(tab.peerId, tab.rtab), response.data);
			if (response.success) {
				const read = encodedReadKey(command as { type: string });
				if (read) return this.#encodedRead(tab, read, response, params.fresh);
			}
			// A login or logout rewrote this machine's credential store: every tab
			// running here re-reads it — this machine's own and every device's.
			if (response.success && (command.type === "login" || command.type === "logout")) {
				for (const other of this.#tabs.values()) other.sidecar.syncImageGeneration();
				for (const local of this.#deps.localTabs.allSidecars()) if (!local.device) local.syncImageGeneration();
			}
			return response;
		} catch (error) {
			if (!keepPending || !(error instanceof RpcTimeoutError)) keepPending = false;
			signInError = error instanceof Error ? error.message : String(error);
			throw error;
		} finally {
			if (!keepPending) {
				hostStart?.cancel();
				localStart?.cancel();
			}
			if (login !== null) this.#noteSignIn(tab, login, signInError);
		}
	}

	/** An answer as the asking connection reads it: a delta against its last one of that read when it asked for that. */
	#encodedRead(
		tab: HostTab,
		read: NonNullable<ReturnType<typeof encodedReadKey>>,
		response: RpcResponse,
		fresh: boolean | undefined,
	): RpcResponse {
		const { conn } = tab;
		if (!conn?.slim?.[read.needs] || !response.success) return response;
		// A tail read of an unchanged transcript (`ifVersion`) names no page: the chain stays on the last page sent, so
		// the next page that changed is still a delta of it.
		const data = response.data;
		if (typeof data === "object" && data !== null && "unchanged" in data && data.unchanged === true) return response;
		const slim = JSON.stringify(conn.slim);
		if (tab.reads?.slim !== slim) tab.reads = { slim, encoders: new Map() };
		let encode = tab.reads.encoders.get(read.key);
		if (!encode) {
			encode = createReadEncoder(conn.slim.shiftedReads, read.needs === "rosterReads" || read.needs === "jobsReads");
			tab.reads.encoders.set(read.key, encode);
		}
		return { ...response, data: encode(response.data, fresh === true) };
	}

	/** The tab's omp answers a command, except Autopilot's, which this computer's coordinator answers. */
	async #run(
		tab: HostTab,
		client: NonNullable<SidecarLike["rpcClient"]>,
		command: RpcCommand,
		timeoutMs: number | undefined,
		beforeSend?: () => void,
		onDispatch?: (wireRequestId: string) => void,
		signal?: AbortSignal,
	): Promise<RpcResponse> {
		// Another device's tab here answers for its view: its run, its omp.
		const runs = typeof tab.viewing === "object" ? tab.viewing : tab;
		const target: HostedAutopilotTarget = {
			tabId: runs.resumeId,
			peer: tab.peerId,
			sidecar: runs.sidecar,
			...(tab.sessionFile ? { sessionPath: tab.sessionFile } : {}),
			viewsWindow: tab.viewing === "window",
		};
		if (this.#autopilot && (command.type === "get_autopilot" || command.type === "set_autopilot"))
			return this.#autopilot(target, command);
		// The sessions a window's session opened are this computer's: its control tools answer for a device viewing it.
		if (
			this.#agentReview &&
			tab.viewing === "window" &&
			(command.type === "agent_control_review" || command.type === "agent_control_family_edits")
		)
			return this.#agentReview(target, command);
		// A device's prompt is typed there (an agent's is wrapped, and `noteTypedPrompt` leaves it out): memory recall runs
		// for it here, even in an Autopilot run's tab, and one that joins the running turn is answered first. Only for a
		// prompt that goes in (one past the device's daily limit never reaches this).
		await noteTypedPrompt(client, command, () => runs.run.running);
		beforeSend?.();
		if (onDispatch) {
			const wireRequestId = nextRpcRequestId();
			onDispatch(wireRequestId);
			return client.command({ ...command, id: wireRequestId }, timeoutMs, signal);
		}
		return client.command(command, timeoutMs, signal);
	}

	/** A `login` started (`ended` undefined) or answered on the tab: the device learns what still runs. */
	#noteSignIn(tab: HostTab, providerId: string, ended?: string | null): void {
		const signIns = tab.signIns ?? [];
		if (ended === undefined) signIns.push(providerId);
		else {
			const at = signIns.indexOf(providerId);
			if (at >= 0) signIns.splice(at, 1);
		}
		tab.signIns = signIns;
		if (signIns.length === 0) tab.signInCallback = undefined;
		this.#emit(tab, "signIn", {
			active: signIns,
			...(ended === undefined ? {} : { ended: { providerId, error: ended } }),
		} satisfies TabSignInArg);
	}

	/**
	 * Replays a device's browser callback to the callback server of the tab's running sign-in, on the path and with
	 * the `state` of the page that sign-in raised, never to an address the device names; one use.
	 */
	async #signInCallback(tab: HostTab, path: string, query: string): Promise<z.infer<typeof SignInCallbackReply>> {
		const callback = tab.signInCallback;
		const state = new URLSearchParams(query).get("state");
		if (
			!callback ||
			(tab.signIns?.length ?? 0) === 0 ||
			callback.state === null ||
			path !== callback.url.pathname ||
			state !== callback.state
		)
			throw codedError("sign_in_unavailable", "No browser sign-in in this tab waits for that callback");
		tab.signInCallback = undefined;
		try {
			return await replaySignInCallback(callback, query);
		} catch {
			throw codedError("sign_in_unavailable", "The sign-in's callback server did not answer");
		}
	}

	/** A dispatched failure may be a lost answer. Refund only when the host knows the work did not start. */
	async #metered<T>(
		deviceId: string,
		reservationId: string,
		requests: number,
		work: () => Promise<T>,
		notStarted: (result: T) => boolean,
		kept?: () => Promise<boolean>,
		replayCharged = false,
	): Promise<T> {
		let reservation: QuotaReservation | undefined;
		try {
			reservation = this.#quota?.reserve(deviceId, requests, reservationId);
		} catch (error) {
			// `replayCharged`: the work is idempotent under `reservationId`, so a resend of a counted one runs again free.
			if (replayCharged && error instanceof DuplicateReservation && error.charged) return work();
			throw error;
		}
		if (reservation && !reservation.ok) {
			throw codedError(
				"remote_limit_reached",
				reservation.refusal === "requests" && requests > 1
					? `This needs ${requests} of this device's daily requests on this computer's models, more than are left today.`
					: `This device's ${reservation.refusal === "requests" ? "request" : "token"} limit for today on this computer's models is used up.`,
			);
		}
		let result: T;
		try {
			result = await work();
		} catch (error) {
			if (reservation && kept && !(await kept())) reservation.refund();
			throw error;
		}
		if (reservation && notStarted(result) && (!kept || !(await kept()))) reservation.refund();
		return result;
	}

	/** The host tab holding `sessionPath` with a process that has it in memory. */
	#liveOwner(sessionPath: string): HostTab | undefined {
		const canonical = canonicalLocalPath(sessionPath);
		for (const tab of this.#tabs.values()) {
			if (sameLocalSession(tab.sessionFile, sessionPath, canonical) && tab.sidecar.processAlive) return tab;
		}
		return undefined;
	}

	/**
	 * "Stop and delete" (session-mutations.ts): stop every turn on `sessionPath` here, a window's tab of this computer
	 * (`SidecarPool.stopSession`) and the tabs it runs for paired devices, and resolve once each of those runs has
	 * ended (the tab's run events, never a timer). `by` is the paired device that asked, if any.
	 */
	async stopSessionTurns(sessionPath: string, by?: string): Promise<void> {
		const canonical = canonicalLocalPath(sessionPath);
		const busy = () =>
			[...this.#tabs.values()].filter(
				tab => sameLocalSession(tab.sessionFile, sessionPath, canonical) && !tab.viewing && runBusy(tab.run),
			);
		const window = this.#deps.localTabs.stopSession(sessionPath);
		const held = busy();
		for (const tab of held) {
			this.noteStopped(tab.resumeId);
			recordTurnStop({
				command: "abort_and_restore_queue",
				tab: tab.resumeId,
				by: "session-delete",
				...(by ? { device: by } : {}),
			});
			void tab.sidecar.rpcClient?.command({ type: "abort_and_restore_queue" }).catch(() => undefined);
		}
		const devices = (async () => {
			if (busy().length === 0) return;
			const { promise, resolve, reject } = Promise.withResolvers<void>();
			const timer = setTimeout(() => {
				off();
				reject(codedError("session_running", "The session's turn did not end after Stop"));
			}, STOP_SESSION_WAIT_MS);
			const off = this.onRunningChange(() => {
				if (busy().length > 0) return;
				clearTimeout(timer);
				off();
				resolve();
			});
			return promise;
		})();
		await Promise.all([window, devices]);
	}

	botDeletionTabs(): [string, string, string | null][] {
		return Array.from(this.#tabs.values(), tab => [tab.resumeId, tab.sidecar.cwd, tab.sessionFile ?? null]);
	}

	/** Live hosted tabs currently holding `sessionPath`, with their backend/resumeHandle ownership metadata. */
	nativeSessionHolders(sessionPath: string): NativeSessionDeleteTarget[] {
		const canonical = canonicalLocalPath(sessionPath);
		const holders: NativeSessionDeleteTarget[] = [];
		for (const tab of this.#tabs.values()) {
			if (sameLocalSession(tab.sessionFile, sessionPath, canonical)) {
				holders.push({ backend: tab.sidecar.backend, resumeHandle: tab.sidecar.resumeHandle });
			}
		}
		return holders;
	}

	async closeUnwrittenBotTab(id: string): Promise<void> {
		const tab = this.#byResume(id);
		if (!tab) return;
		if (tab.sessionFile || tab.awaitingStarts?.size)
			throw new Error("The hosted chat changed. Refresh its deletion preview.");
		if (runBusy(tab.run)) await tab.sidecar.rpcClient?.command({ type: "abort_and_restore_queue" });
		if (this.#byResume(id) !== tab) return;
		if (tab.sessionFile || runBusy(tab.run) || tab.awaitingStarts?.size)
			throw new Error("The hosted chat changed. Refresh its deletion preview.");
		const exited = tab.sidecar.whenExited?.();
		if (tab.conn)
			emitSafely(tab.conn, TAB_EVENT, {
				rtab: tab.rtab,
				name: "sessionDeleted",
				arg: null,
			} satisfies TabEventMessage);
		this.#closeTab(this.#key(tab.peerId, tab.rtab));
		await exited;
	}

	/**
	 * This computer's own delete of `sessionPath` (ipc.ts, session-mutations.ts): the paired devices' tabs on it here
	 * close as another window's tab does for a delete. Refused (`session_running`), with nothing closed, while one of
	 * them runs a turn or compacts; otherwise their tabs end (`exited`) and this resolves, once their omps have
	 * exited, to the notice that the file is gone: the caller runs it only after the stored delete succeeded, so a
	 * device never records a delete of a file still there. Then each device drops the tab and its saved layout entry
	 * and records the delete. Every connected device also hears it as `host.sessionsDeleted`, whether or not it holds a
	 * tab on the file here (an asleep tab it restored, one the host never started): it closes every tab it holds of the
	 * session. A device off the link learns it as its link comes up (`sessions.deleted`) or at its next `tab.open`
	 * (`session_deleted`).
	 */
	async closeSessionTabs(sessionPath: string, backend?: IpcAgentBackendId): Promise<() => void> {
		const canonical = canonicalLocalPath(sessionPath);
		const held = [...this.#tabs.values()].filter(tab => sameLocalSession(tab.sessionFile, sessionPath, canonical));
		if (held.some(tab => runBusy(tab.run) || Boolean(tab.awaitingStarts?.size)))
			throw codedError("session_running", "A paired device is running this session");
		// `#closeTab` forgets each tab's link: keep where to tell it.
		const told = held.flatMap(tab => (tab.conn ? [{ conn: tab.conn, rtab: tab.rtab, file: tab.sessionFile }] : []));
		const exitingKeys = new Set<string>([sessionPath]);
		const deletedPaths = new Set<string>([sessionPath]);
		for (const tab of held) {
			if (tab.sessionFile) {
				exitingKeys.add(tab.sessionFile);
				deletedPaths.add(tab.sessionFile);
			}
			this.#emit(tab, "status", this.#goneStatus(tab, "This session was closed on the host"));
			this.#closeTab(this.#key(tab.peerId, tab.rtab));
		}
		for (const key of this.#exiting.keys()) {
			if (sameLocalSession(key, sessionPath, canonical)) exitingKeys.add(key);
		}
		await Promise.all([...exitingKeys].map(key => this.#exiting.get(key)));
		const noticePaths = [...deletedPaths];
		return () => {
			for (const { conn, rtab, file } of told)
				emitSafely(conn, TAB_EVENT, {
					rtab,
					name: "sessionDeleted",
					arg: file ?? sessionPath,
				} satisfies TabEventMessage);
			for (const conn of this.#conns)
				emitSafely(conn, SESSIONS_DELETED_EVENT, { paths: noticePaths, ...(backend ? { backend } : {}) });
		};
	}

	/**
	 * A device's delete takes this computer's own path (session-mutations.ts `deleteSession` with the device tabs): every
	 * idle tab on the file closes, the asking device's leftovers from an earlier connection, another device's tab (told
	 * `sessionDeleted` once the file is gone) and a window's tab here, as closing a tab does; it is refused only while
	 * one of them runs a turn or compacts. Before (21 Oct 2026), a window here or another device holding the session,
	 * idle, refused the delete for good ("Session is open on the host") with nothing the device could close.
	 */
	async #deleteSession(
		peer: PeerInfo,
		sessionPath: string,
		nativeTarget?: NativeSessionDeleteTarget,
		onlyIfClosed = false,
	): Promise<null> {
		if (onlyIfClosed && (this.#deps.localTabs.sessionOwner(sessionPath) || this.holdsOrOpensSession(sessionPath)))
			throw codedError("session_open_in_tab", "The worker session was reopened.");
		let verifiedOwner: NativeSessionDeleteTarget | undefined;
		if (isNativeSessionId(sessionPath)) {
			const holders = this.nativeSessionHolders(sessionPath);
			const localOwner = this.#deps.localTabs.sessionOwner(sessionPath, undefined);
			const localSidecar = localOwner ? this.#deps.localTabs.sidecarOf?.(localOwner.tabId) : null;
			if (localSidecar) {
				holders.push({ backend: localSidecar.backend, resumeHandle: localSidecar.resumeHandle });
			}
			verifiedOwner = resolveNativeDeleteOwner(sessionPath, nativeTarget, holders);
		}
		await recordSessionDelete({ sessionPath, by: peer.deviceId }, () =>
			deleteSession(
				this.#deps.localTabs,
				sessionPath,
				undefined,
				() =>
					verifiedOwner
						? this.#deps.sessionIndex.deleteSession(sessionPath, verifiedOwner)
						: this.#deps.sessionIndex.deleteSession(sessionPath),
				this,
				verifiedOwner?.backend,
			),
		);
		return null;
	}

	#goneStatus(tab: HostTab, message: string): TabStatusArg {
		return {
			status: "exited",
			statusPayload: { message },
			processAlive: false,
			cwd: tab.sidecar.cwd,
			kind: tab.sidecar.kind,
		};
	}

	/**
	 * Rename a session of this computer, asked by a device or by this computer's own windows: a device tab holding it
	 * here is its first live owner, then this computer's tabs, else the file.
	 */
	async deleteCatalog(
		ref: string,
		remove: (id: string, target: NativeSessionDeleteTarget) => Promise<unknown>,
	): Promise<void> {
		await this.claimCatalog(async () => {
			const { owner, path } = await this.catalogLane(ref);
			if (owner) {
				const sidecar =
					owner.hosted?.sidecar ?? (owner.local ? this.#deps.localTabs.sidecarOf?.(owner.local) : undefined);
				const id = owner.lane.sessionPath;
				if (!id || !sidecar?.backend || !sidecar.resumeHandle)
					throw codedError("session_running", "Close the active session before deleting its journal.");
				await remove(id, { backend: sidecar.backend, resumeHandle: sidecar.resumeHandle });
			} else {
				if (!path.startsWith("momo-journal:") || !this.#deps.sessionIndex.editNativeJournal)
					throw codedError("session_not_open", "The journal is unavailable.");
				await this.#deps.sessionIndex.editNativeJournal(path, { op: "delete" });
			}
			this.sessionsChanged();
		});
	}

	async renameSession(sessionPath: string, name: string): Promise<null> {
		if (sessionPath.startsWith("momo-journal:") || sessionPath.startsWith("momo-live:")) {
			await this.claimCatalog(async () => {
				const { owner, path } = await this.catalogLane(sessionPath);
				if (owner) {
					const sidecar =
						owner.hosted?.sidecar ?? (owner.local ? this.#deps.localTabs.sidecarOf?.(owner.local) : undefined);
					await renameSession(this.#deps.localTabs, owner.lane.sessionPath ?? sessionPath, name, {
						otherOwner: () => sidecar?.rpcClient ?? null,
						renameStored: async () => {
							throw codedError("session_not_open", "The owner has closed.");
						},
					});
				} else if (path.startsWith("momo-journal:") && this.#deps.sessionIndex.editNativeJournal) {
					await this.#deps.sessionIndex.editNativeJournal(path, { op: "rename", title: name });
				} else await this.#deps.renameStoredSession(path, name);
				this.sessionsChanged();
			});
			return null;
		}
		await renameSession(this.#deps.localTabs, sessionPath, name, {
			renameStored: name => this.#deps.renameStoredSession(sessionPath, name),
			otherOwner: () => {
				const owner = this.#liveOwner(sessionPath);
				if (!owner) return undefined;
				return owner.sidecar.status === "ready" ? owner.sidecar.rpcClient : null;
			},
		});
		// The title is in the journal now: the device's next read (its renamer's own) reads it, not the copy before.
		this.#deps.sessionIndex.relist();
		return null;
	}

	async #storeUpload(peer: PeerInfo, name: string, bytes: Buffer): Promise<{ path: string }> {
		if (!this.#deps.uploads) throw codedError("unsupported", "This computer does not take attached files");
		try {
			return { path: (await this.#deps.uploads.store(peer.deviceId, name, bytes)).path };
		} catch (error) {
			if (error instanceof UploadError)
				throw codedError(error.status === 413 ? "file_too_large" : "upload_refused", error.message);
			throw error;
		}
	}

	/** One step of a session the device `peer` hands here, by the core under this computer's profile. */
	async #handoff<T>(method: string, peer: PeerInfo, params: object, bin?: Buffer): Promise<T> {
		const userData = this.#deps.handoffDir;
		if (!userData) throw codedError("unsupported", "This computer does not take sessions from other computers");
		try {
			return (await core().call<T>(method, { ...params, userData, from: peer.deviceId }, bin ? { bin } : {})).result;
		} catch (error) {
			if (error instanceof CoreError && isIpcErrorCode(error.code)) throw codedError(error.code, error.message);
			throw error;
		}
	}

	#fsRoot(peer: PeerInfo, rtab: string | undefined, cwd: string | undefined): string | null {
		const tab = rtab ? this.#tabs.get(this.#key(peer.deviceId, rtab)) : undefined;
		return tab?.sidecar.cwd ?? cwd ?? null;
	}

	/**
	 * An agent's page read of a tab here (`forAgentsSession`: the session file the asking computer last saw this
	 * user let agents see). It is checked as the page is read: the tab must still hold that session, and this user
	 * must not have hidden it from agents since; a tab that switched sessions, a hidden one, or a computer that
	 * cannot say (no hidden list) refuses it, so nothing the asker did not vouch for crosses. The field never
	 * reaches omp.
	 */
	#agentPageRead<T extends z.infer<typeof CommandParams>>(tab: { sessionFile: string | undefined }, input: T): T {
		if (!("forAgentsSession" in input.command)) return input;
		const { forAgentsSession: expected, ...command } = input.command;
		if (command.type !== "get_transcript_page" || typeof expected !== "string" || expected.length === 0)
			throw codedError("remote_blocked", "An agent's read names the session it may read.");
		if (tab.sessionFile !== expected)
			throw codedError(
				"remote_blocked",
				"This tab no longer holds the session the agent was let read; nothing was read.",
			);
		const hidden = this.#deps.agentHidden?.();
		if (!hidden || hidden.has(expected))
			throw codedError("remote_blocked", "The user hid this session from other agents; nothing was read.");
		return { ...input, command };
	}

	#closeTabIfIdle(key: string): boolean {
		const tab = this.#tabs.get(key);
		if (this.#opening.has(key)) return false;
		if (!tab) return true;
		if (
			tab.awaitingStarts?.size ||
			(typeof tab.viewing === "object" && tab.viewing.awaitingStarts?.size) ||
			runBusy(tab.run) ||
			tab.run.saga ||
			tab.retry ||
			tab.asks.size ||
			tab.scheduledRetry ||
			tab.resuming ||
			tab.awaitingConnection ||
			this.#resume?.relaunchContinuation(tab.resumeId) === "after_restore" ||
			(tab.viewing && tab.sessionFile && this.#deps.localTabs.sessionRunning(tab.sessionFile, undefined))
		)
			return false;
		this.#closeTab(key);
		return true;
	}

	#closeTab(key: string): void {
		const tab = this.#tabs.get(key);
		if (!tab) return;
		this.#tabs.delete(key);
		this.#deps.localTabs.modelWait?.forget(`hosted:${tab.resumeId}`);
		clearTimeout(tab.graceTimer);
		clearTimeout(tab.botTimer);
		clearTimeout(tab.hostWaitTimer);
		tab.conn = null;
		this.#keepClosedNative(tab);
		// The windows here that show it close their tab first, quietly, while its omp still runs.
		for (const view of [...tab.views]) view.end();
		tab.sidecar.removeAllListeners();
		// Taken before dispose(), which forgets the child it kills.
		const exited = tab.sidecar.whenExited?.() ?? Promise.resolve();
		if (!tab.viewing) noteOmpExit(tab.sidecar.cwd, exited);
		tab.sidecar.dispose();
		const { sessionFile } = tab;
		if (sessionFile !== undefined) {
			// Every omp closing on this file (duplicates included) must exit before a delete removes it.
			const pending = this.#exiting.get(sessionFile);
			const all = pending ? Promise.all([pending, exited]).then(() => undefined) : exited;
			this.#exiting.set(sessionFile, all);
			void all.finally(() => {
				if (this.#exiting.get(sessionFile) === all) this.#exiting.delete(sessionFile);
			});
		}
		this.#relays.forget(key);
		this.#ports.dropTab(key);
		disposeTerminals({ deviceId: tab.peerId, rtab: tab.rtab });
		if (runBusy(tab.run)) this.#runningChanged();
		this.#resume?.sync();
		this.workChanged();
		this.listingChanged();
	}
}

/** A hosted tab's id for this computer's resume coordinator, beside the local tabs' ids (its first rtab). */
function resumeId(deviceId: string, rtab: string): string {
	return `peer:${deviceId}:${rtab}`;
}

/** Clear all dispatched pending starts on `agent_start` or restart, preserving sibling prompts still in async preparation. */
function clearDispatchedStarts(tab: HostTab): void {
	const starts = tab.awaitingStarts;
	if (!starts) return;
	for (const [ticket, entry] of starts) {
		if (entry.dispatched) starts.delete(ticket);
	}
	if (starts.size === 0) tab.awaitingStarts = undefined;
}

/** Clear ONLY a dispatched pending start whose bound `requestId` exactly equals `requestId`. */
function clearOneDispatchedStart(tab: HostTab, requestId?: string): void {
	if (!requestId) return;
	const starts = tab.awaitingStarts;
	if (!starts) return;
	for (const [ticket, entry] of starts) {
		if (entry.dispatched && entry.requestId === requestId) {
			starts.delete(ticket);
			break;
		}
	}
	if (starts.size === 0) tab.awaitingStarts = undefined;
}

/** Two-phase pending-start guard: preparing tokens survive sibling omp events; a rejected/no-agent send releases only itself. */
function expectHostStart(tab: HostTab): PendingStartGuard {
	tab.awaitingStarts ??= new Map();
	const starts = tab.awaitingStarts;
	const ticket = Symbol();
	starts.set(ticket, { dispatched: false });
	let dispatched = false;
	let done = false;
	return {
		dispatch(requestId) {
			if (done || dispatched) return;
			dispatched = true;
			// Steers join the foreground turn; queued messages need not produce a separate agent_start either.
			if (tab.run.turn) {
				starts.delete(ticket);
				if (tab.awaitingStarts === starts && starts.size === 0) tab.awaitingStarts = undefined;
				done = true;
				return;
			}
			const existing = starts.get(ticket);
			if (existing) {
				existing.dispatched = true;
				if (requestId) existing.requestId = requestId;
			}
		},
		cancel(error) {
			if (done) return;
			if (dispatched && error instanceof RpcTimeoutError) return;
			done = true;
			starts.delete(ticket);
			if (tab.awaitingStarts === starts && starts.size === 0) tab.awaitingStarts = undefined;
		},
	};
}

/**
 * `session_open_in_tab` for a `tab.open` of the session `tab` holds, naming that tab (`TabHolder`): the device shows it,
 * or says where the session is open, instead of an error tab. The message names it too, for the device's log.
 */
function heldBy(tab: HostTab): Error {
	const holder: TabHolder = { device: tab.peerId, rtab: tab.rtab, name: tab.origin.name };
	const error = codedError(
		"session_open_in_tab",
		`Session is already open in another tab on the host (${holder.name}, tab ${holder.rtab})`,
	);
	return Object.assign(error, { holder });
}

/** Who opened what and which sessions a tab here holds, as one comparable string (`listingChanged`). */
function listingSignature(openers: ReadonlyMap<string, string>, held: ReadonlySet<string>): string {
	return JSON.stringify([[...openers].toSorted(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)), [...held].toSorted()]);
}

/** A scheduled retry as the device gets it: what is left of the wait, since the two computers share no clock. */
function scheduledRetryArg(retry: IpcScheduledRetry | undefined): TabScheduledRetryArg {
	if (!retry) return null;
	return {
		remainingMs: Math.max(0, retry.at - Date.now()),
		attempt: retry.attempt,
		...(retry.limit ? { limit: true as const } : {}),
	};
}

/** Why a tab left in its grace period is worth bringing back to its device (`tabs.kept`); null when it is idle. */
function keptState(tab: HostTab): KeptTab["state"] | null {
	if (tab.asks.size > 0) return "asking";
	if (runSettling(tab.run)) return "settling";
	if (runBusy(tab.run)) return "running";
	// Held for this computer's connection, or for a provider's limit: its turn goes on by itself.
	return tab.awaitingConnection || tab.scheduledRetry ? "waiting" : null;
}

/** The benchmark and research slot of a paired device on this machine (windows here use `window:<id>`). */
function benchCaller(deviceId: string): string {
	return `peer:${deviceId}`;
}

/**
 * Push one event. The emit runs inside the sidecar's own listener chain, so
 * an event over the frame cap must not throw into it: drop it and say so.
 */
function emitSafely(conn: HostConnection, event: string, data: unknown): void {
	try {
		conn.emit(event, data);
	} catch (error) {
		console.warn(`[remote-host] dropped ${event}: ${error instanceof Error ? error.message : String(error)}`);
	}
}

/** Push one agent-browsing tunnel event; false when it did not go out (the link's frame cap), so the tunnel can end. */
function pushRelayEvent(conn: HostConnection, event: PreviewRelayEvent): boolean {
	try {
		conn.emit(PREVIEW_RELAY_EVENT, event);
		return true;
	} catch (error) {
		console.warn(
			`[remote-host] dropped ${PREVIEW_RELAY_EVENT}: ${error instanceof Error ? error.message : String(error)}`,
		);
		return false;
	}
}

/** Push one dev-server tunnel event; false when it did not go out (the link's frame cap), so the connection can end. */
function pushPortEvent(conn: HostConnection, event: PortTunnelEvent): boolean {
	try {
		conn.emit(PORT_TUNNEL_EVENT, event);
		return true;
	} catch {
		return false;
	}
}

/** Whether one of the tab's own processes listens on `port` (its omp's own relay left out, as `get_session_ports`). */
async function tabListensOn(tab: HostTab, port: number): Promise<boolean> {
	const response = await tab.sidecar.rpcClient?.command({ type: "get_session_ports" }).catch(() => null);
	const processes = response?.success && Array.isArray(response.data) ? (response.data as SessionPortProcess[]) : [];
	return processes.some(process => process.ports.includes(port));
}

/**
 * Push a tab event; false when some of it did not go out. An `events` batch (or, for a device that asked for
 * `slimProgress`, a flush of subagent frames) over the frame cap goes as several frames, in order: an older device gets
 * every `message_update` whole, so a burst of a long reply (an omp catching up, a fast provider) passed 16 MiB in one
 * 32 ms batch, and dropping it lost the turn's `agent_end` with it (the device's tab never left "running"). The
 * halves leave in order, so a decoder that rebuilds from deltas sees the items in the order they were encoded.
 */
function sendTabEvent(conn: HostConnection, rtab: string, name: TabEventName, arg: unknown): boolean {
	try {
		conn.emit(TAB_EVENT, { rtab, name, arg } satisfies TabEventMessage);
		return true;
	} catch (error) {
		const splittable = name === "events" || name === "subagentFrame";
		if (error instanceof FrameTooLargeError && splittable && Array.isArray(arg) && arg.length > 1) {
			const half = Math.ceil(arg.length / 2);
			const first = sendTabEvent(conn, rtab, name, arg.slice(0, half));
			const second = sendTabEvent(conn, rtab, name, arg.slice(half));
			return first && second;
		}
		console.warn(`[remote-host] dropped ${TAB_EVENT}: ${error instanceof Error ? error.message : String(error)}`);
		return false;
	}
}

/** The bridge result without the live client: the capabilities probe runs here. */
async function serializeBridge(result: BridgeConnectResult): Promise<TabBridgeArg> {
	if (!result.connected) return result;
	try {
		const capabilities = await result.bridge.request<{ unavailable?: unknown }>("capabilities");
		return { connected: true, ompVersion: result.ompVersion, unavailable: capabilities?.unavailable };
	} catch {
		return { connected: true, ompVersion: result.ompVersion };
	}
}

/** A core refusal a device words in its own language (`artifact_*`, …): its code goes over the link. */
async function coreCoded<T>(run: () => Promise<T> | undefined): Promise<T | undefined> {
	try {
		return await run();
	} catch (error) {
		if (error instanceof CoreError && isIpcErrorCode(error.code)) throw codedError(error.code, error.message);
		throw error;
	}
}
