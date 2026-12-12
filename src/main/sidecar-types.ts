/**
 * The tab-sidecar contract, on its own so the modules that drive a tab's omp (`sidecar-pool.ts`,
 * `turn-resume.ts`, `ipc.ts`, `remote/`) share it without importing one another.
 */
import type { EventEmitter } from "node:events";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import type { OrchestrationRoleKey } from "../shared/orchestration";
import type { RpcCommand, RpcResponse, SidecarStatus, SidecarStatusPayload } from "../shared/rpc-types";
import type { ApprovalMode } from "../shared/tool-approval";
import type { ExtensionApplyPlan } from "./extension-reload";
import type { RpcClient } from "./rpc-client";
import type { SidecarStartGate } from "./sidecar";

/**
 * Emitted by a hosted view (remote/hosted-view.ts: a window here showing the tab this computer runs for a
 * paired device) when that device's tab ends (closed, deleted, revoked, its grace ran out): the window's tab
 * closes quietly, as a viewer's does when its owner closes, never as an exited omp.
 */
export const VIEW_ENDED_EVENT = "viewEnded";

/** A single local omp spawn. None of its operations may target a replacement in the same tab. */
export interface DesktopSlotProcess {
	readonly client: Pick<RpcClient, "command">;
	readonly absentAtAcquire: boolean;
	readonly exited: Promise<boolean>;
	/** Rechecks still-missing evidence for this spawn (e.g. the body outliving its launcher). */
	gone(): boolean;
	stop(restart: boolean): void;
}

/**
 * What a spawn in a bot's folder adds (the core's `botLaunchFor`): the flags its owner picked (`Bot.launch`) and the
 * environment, which holds the chat to the host MCP servers its owner allows from its omp's start
 * (`MOMO_BOT_HOST_MCP`, gui-bridge `extensions/mcp-bot-scope.ts`). Both empty outside a bot's folder.
 */
export interface BotLaunch {
	approvalMode?: ApprovalMode | null;
	args: string[];
	env: Record<string, string>;
}

/** Host-private launch authorization, never taken from a tab payload or persisted in its layout. */
export interface BotChatSpawn {
	botChatId: string;
	botChatPort: number;
	botChatSessionPath?: string;
}

/** Issued by the pool to this IPC request, never read from a renderer payload. */
export interface PoolTurnTicket {
	pool: number;
	tab: string;
	win: number;
	token: number;
}

/**
 * What the pool, ipc.ts and the host-tool executor need from a tab's sidecar:
 * the local SidecarManager, a CoreRemoteTab whose omp runs on a paired host, or a HostedTabView of the omp
 * this computer runs for a paired device.
 * Events are SidecarManager's (see FRAME_EVENTS in sidecar.ts), re-emitted verbatim by remote ones, which
 * add `openAsks` (ExtensionUIRequest[]): every ask the host's omp holds, sent on each re-attach;
 * `awaitingConnection` (boolean): the host holds the turn for its connection; and `scheduledRetry`
 * (IpcScheduledRetry | undefined, on this computer's clock): the host's retry of a viewed window tab's failed turn.
 */
export interface SidecarLike extends Pick<EventEmitter, "on" | "off" | "once" | "emit" | "removeAllListeners"> {
	/** Saved ownership for display and deletion. Never passed to bot launch or MCP authorization. */
	restoredBotId?: string;
	/** The tab's lane in the core (a `SidecarManager`'s): the core sends its pages what the lane carries. None: main feeds the core. */
	laneId?: string;
	/** A device's tab whose omp runs on a paired host, the core's own (`core-remote-tab.ts`): the core feeds its pool. */
	readonly coreFed?: boolean;
	readonly status: SidecarStatus;
	readonly statusPayload: SidecarStatusPayload;
	readonly cwd: string;
	readonly kind: "agent" | "chat";
	readonly backend?: IpcAgentBackendId;
	/** Persisted backend-native resume handle (`ResumeHandle`) for non-OMP sessions. */
	readonly resumeHandle?: unknown;
	/** Registered account id currently bound to this tab, when selected via accounts. */
	readonly accountId?: string;
	/** Model id/spec currently bound to this tab, when selected via accounts/orchestration. */
	readonly model?: string;
	/** Optional sub-provider bound to this tab (e.g. OMP/OpenRouter upstream provider). */
	readonly subProvider?: string | null;
	/** Orchestration role this tab executes under. */
	readonly orchestrationRole?: OrchestrationRoleKey;
	/** True while the tab is deferred waiting for the user to register a first account (0 accounts). */
	readonly needsAccount?: boolean;
	readonly wslTabTag?: string;
	readonly rpcClient: Pick<RpcClient, "command"> | null;
	submitPoolTurn?(
		client: Pick<RpcClient, "command">,
		command: RpcCommand,
		timeoutMs: number,
		turn: PoolTurnTicket,
		generation: number,
	): Promise<RpcResponse>;
	readonly processAlive: boolean;
	/** Local sidecars: the running omp's pid (its process tree is measured for idle release). */
	readonly pid?: number;
	/**
	 * Local sidecars: the core lane it runs now (a new one on each reopen). A provider CLI backend registers the children
	 * it starts under this id, so the resource read finds them by it.
	 */
	readonly laneTab?: string;
	/** Local sidecars: the tab's process tag (`SessionProcesses`), once its first omp started. */
	readonly processTag?: string;
	endWorkerProcesses?(tag: string): Promise<boolean>;
	currentBotChatId?(): Promise<string | null>;
	/** Paired host deviceId the omp runs on; absent for a local sidecar. */
	readonly device?: string;
	/** True while a remote sidecar's link to its host is down (commands fail with `remote_offline`). */
	readonly offline?: boolean;
	/**
	 * Another party works in the same omp (a hosted view, or a paired host's tab that views a window of that host):
	 * the tab lists as shared, so the host decides steer/follow-up and closing it only leaves.
	 */
	readonly shared?: boolean;
	/** True while a paired host's tab emits a status it derived from its link (down, reconnecting) rather
	 * than one the host's omp reported: that omp, and the asks it holds, may still be alive. */
	readonly statusFromLink?: boolean;
	start(): void;
	restart(cwd?: string, resumeSessionPath?: string): void;
	/** Local sidecars only: switch execution backend and reopen the core lane on the new backend. */
	switchBackend?(backend: IpcAgentBackendId): void;
	/**
	 * Local sidecars only: apply a full `(accountId, backend, model, isolated env)` selection.
	 * Reopens/starts the lane when deferred, switching backends, or changing accounts; updates
	 * selection metadata in place when already live on the same account and backend.
	 * Returns `true` when the lane was reopened/started (`set_model` does not need to run separately).
	 */
	applyAccountSelection?(selection: {
		accountId: string;
		backend: IpcAgentBackendId;
		model?: string | null;
		subProvider?: string | null;
		env?: Record<string, string>;
		/** Set false to stage metadata without triggering a reopen. */
		reopen?: boolean;
		/** Preserve the current session path when switching accounts on the same compatible backend (e.g. failover). */
		preserveSession?: boolean;
		/** Prior conversation history handed off on a reopening account/backend switch. */
		initialHistory?: Array<{ role: string; content: string }>;
	}): boolean;
	/** Local sidecars only: snapshot compact conversation history before a reopening switch. */
	snapshotHistoryForSwitch?(
		timeoutMs?: number,
	): Promise<{ ok: true; history: Array<{ role: string; content: string }> } | { ok: false; error: string }>;
	/** Local sidecars only: stage prior history for the next reopening switch (`setTabBackend`). */
	setPendingInitialHistory?(history: Array<{ role: string; content: string }>): void;
	/** Local sidecars only: await replacement lane readiness or startup failure after a reopening switch. */
	waitForSwitchSettlement?(timeoutMs?: number): Promise<{ ok: boolean; error?: string }>;
	/** Local sidecars only: the session file a restored tab reopens, known before it starts (R16 B2). */
	rememberSessionFile?(path: string): void;
	/** Local sidecars only: detach & stop a tab whose bound account was disabled or removed. */
	invalidateAccount?(accountId: string): boolean;
	/** Local sidecars only: adopt a newly detected non-OMP default backend if this fresh tab was waiting on OMP. */
	adoptDefaultBackend?(backend: IpcAgentBackendId): boolean;
	/** Local sidecars only: stop the omp of an idle tab and read asleep; the next start resumes its session (`idle-release.ts`). */
	sleep?(): void | Promise<void>;
	/** Local sidecars only: pick up an extension update or another session's MCP change in the live session. */
	reloadExtensions?(plan: Pick<ExtensionApplyPlan, "reconnect" | "mcp"> & { reload: boolean }): Promise<void>;
	adoptCwd(cwd: string): boolean;
	/** A local omp takes the frame at once. A paired host's tab returns a promise that rejects `remote_offline` (or
	 * the host's refusal) when the host did not take a user's answer (see `core-remote-tab.ts`). */
	sendSideChannel(frame: object): Promise<void> | void;
	syncImageGeneration(): void;
	/** Push this machine's reply-language setting to the live session (the omp's own machine decides). */
	syncReplyLanguage(): void;
	/** Push this machine's resolved default browser to the live session (the omp's own machine decides). */
	syncDefaultBrowser(): void;
	/** Push this machine's profile setting to the live session (the omp's own machine decides). */
	syncUserProfile(): void;
	/** Push this machine's prompt-suggestion switches to the live session (the omp's own machine decides). */
	syncNextPrompt(): void;
	/**
	 * `viewer` (a pool's windows, a paired device, a view) shows the tab or stopped showing it. The omp hears whether any
	 * viewer does (bridge `next_prompt_shown`): a tab nobody sees makes no prompt suggestion until one shows it.
	 */
	setShown?(viewer: string, shown: boolean): void;
	/** Push this machine's automatic-title switches to the live session (the omp's own machine decides). */
	syncAutoTitle(): void;
	/** Push this machine's judge-assist switch to the live session (the omp's own machine decides). */
	syncJudgeAssist(): void;
	/** Local sidecars only: a direct request to the omp's own bridge (no RPC dispatch). Absent for a remote or hosted tab. */
	bridgeRequest?(method: string, params?: unknown, timeoutMs?: number): Promise<unknown>;
	/** Re-register the GUI-executed host tools (the Momo control tools follow their Settings switch). */
	syncHostTools(): void;
	/** Push this machine's account-rotation setting to the live omp (the omp's own machine decides). */
	syncAccountRotation(): void;
	/** Local sidecars only: push this machine's credit-use switch to the live omp. */
	syncCreditSpend?(): void;
	dispose(): void;
	/** Local sidecars: hold the first spawn at `starting` until `gate` settles (worktree.onStart). */
	setStartGate?(gate: SidecarStartGate): void;
	/** Local sidecars: resolves once the omp process has exited. Call before dispose(). */
	whenExited?(): Promise<void>;
	desktopSlotProcess?(owner: number, acquire: boolean): DesktopSlotProcess | null;
	/**
	 * Remote sidecars and hosted views: the user's Cancel on the waiting row or on a scheduled retry. The host (or, for a
	 * device's view of a window's tab, this computer's resume rules) holds that wait; a remote sidecar rejects
	 * `remote_offline` while the host is unreachable.
	 */
	cancelHostWait?(): Promise<void>;
	/**
	 * Remote sidecars and hosted views of a window's tab: the person's Continue or Dismiss on the cut-off row of the
	 * window's tab they show, which that computer's resume rules hold (`remote_offline` while the host is unreachable).
	 */
	continueHostCut?(): Promise<void>;
	dismissHostCut?(): Promise<void>;
}
