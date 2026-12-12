/**
 * Pool of per-tab sidecar processes, with no limit on their number.
 *
 * Each TAB owns one sidecar (a local SidecarManager, or a CoreRemoteTab for a tab on a paired host); a window holds N
 * tabs. The pool wires each sidecar's events to its owning window, and releases the sidecar (listeners first, then
 * dispose) when its tab closes or its window closes.
 *
 * Event routing: the full event channels (events batch, status, subagent, live, commands, config, prompt result,
 * command output, session info, extension error, host tool/uri) forward from at most four VISIBLE tabs. One of them is
 * focused for untargeted commands. Every tab (visible or background) additionally pushes the light TAB_STATUS channel,
 * so background tabs report status flips, run outcomes, and session title/id changes, and forwards its extension UI
 * requests (a background ask still needs an answer). A hidden tab also forwards the frames its sidebar row reads from
 * its own runtime: subagent lifecycle, so the row is current without a visit.
 *
 * Multi-viewer: besides its owner, a tab can be shown by viewer windows (a paired web device's; `attachViewer`). Each
 * window keeps its own view (active, visible, split), the tab's sidecar listeners exist once and fan out to every
 * window that shows it, and everything the light channel carries goes to the owner and every viewer. The first window
 * to answer an ask or approval wins: the others' cards close through a synthetic `cancel`, and a late answer from one
 * of them is refused (`already_answered`).
 *
 * F-OWN (double-attach guard): which tab/window is attached to a session file, kept by device plus path (a paired
 * host's `~/.omp` layout mirrors this one, so the same path on two machines names two different files).
 *
 * F-UI-ORIGIN (response routing): extension_ui requests raised by a tab are recorded by request id → owning tab, so a
 * renderer response routes back to the sidecar that RAISED the request even after the user switched to another tab.
 *
 * WHERE THE RULES ARE. Every rule above, and the state they keep, live in the core's hub (`native/momo/crates/core/
 * src/pool/`, kind `pool`): it is the one writer, and this class is its client with the methods callers always had.
 * What stays here is what only this process can hold or do:
 * - the handles: each tab's sidecar, the windows (the core names them by `webContents.id`), the paired devices' hosted
 *   views, the full-channel forwarders with their message-update slimmers and the subagent frame batcher, the
 *   promises of released omps (`#exiting`), the moves in flight, the activity observers, the model-wait tracker;
 * - the collaborators, which the core asks (`ask`): the sidecar factory and its lifecycle calls, the hooks
 *   (`onRunningChange`, `onSessionFilesChanged`, `onWindowTabsChanged`, `worktreeStartGate`, `onAcquire`,
 *   `onTabReleased`), the deleted-session list and the removal holds, the event loop's tick before a restart;
 * - the sidecar's listeners: each event is fed to the core at the moment the sidecar emits it, in the order it came.
 * `hub.ts` explains how a call, an item and a question travel; `pool/mod.rs` lists this protocol.
 */

import {
	localizePromptOrigins,
	type PromptOrigin,
	type PromptOriginLabel,
} from "../../resources/gui-bridge/prompt-origin-contracts";
import { canonicalLocalPath } from "../../resources/gui-bridge/stock-helper/session-path";
import {
	AGENT_CONTROL_REVIEW,
	type AgentReviewEvent,
	type AgentReviewResult,
	reviewFromDevice,
} from "../shared/agent-control";
import { codedError } from "../shared/ipc-error-codes";
import {
	type HostCloseTurn,
	IPC_EVENTS,
	type IpcAgentBackendId,
	type IpcCutOff,
	type IpcOpenExtensionRequest,
	type IpcScheduledRetry,
	type IpcSessionOwner,
	type IpcTabInfo,
	type IpcTabRunOutcome,
	type IpcTabWorktree,
	type RemoteOpenedTab,
	type RuntimeErrorSource,
	type SessionKind,
} from "../shared/ipc-types";
import { type OrchestrationRoleKey, type WorkerRoute, WorkerRouteSchema } from "../shared/orchestration";
import {
	type AgentSessionEvent,
	BLOCKING_UI_METHODS,
	type ExtensionUIRequest,
	type HostToolCallRequest,
	type HostUriRequest,
	isSignInRequest,
	type PromptResultFrame,
	type RpcCommand,
	type RpcResponse,
	type SessionInfoUpdateFrame,
	type SidecarStatusPayload,
	type SubagentFrame,
	type SubagentSubscriptionLevel,
	type WorktreeWaitFrame,
} from "../shared/rpc-types";
import { failureOf, requestHeadline, type SummaryRequest, unsavedSessionKey } from "../shared/session-summary";
import { isApprovalSelect } from "../shared/tool-approval";
import { answeringBot, hostedAnswerActor, recordWorkAnswer, TargetAnswer } from "./agent-control/target-answer";
import type { BackgroundWorkMember } from "./background-work";
import { canonicalCwd } from "./canonical-cwd";
import { type Hub, type HubItem, hub } from "./core/hub";
import { CoreError, core, isCoreShutdown, isHubGivenUp } from "./core/process";
import { deletedSessionsOpen } from "./deleted-sessions";
import type { ExtensionApplyPlan } from "./extension-reload";
import { noteOmpExit } from "./omp-exits";
import type { WindowTabFact } from "./quit-guard";
import { AGENT_REVIEW_EVENT } from "./remote/app-protocol";
import { HostedTabView } from "./remote/hosted-view";
import type { TabHolder } from "./remote/protocol";
import { type PendingStartGuard, RpcTimeoutError } from "./rpc-client";
import { writeRuntimeLog } from "./runtime-log";
import type { RuntimeLogContext } from "./runtime-log-core";
import type { SessionSummaries, SummaryFacts, SummarySource } from "./session-summaries";
import type { DesktopWindowRequest } from "./shell-host/electron/browser-window";
import {
	type BotCallSource,
	frameTypesOf,
	pooledByCore,
	SidecarManager,
	type SidecarSessionIdentity,
	type SidecarStartGate,
} from "./sidecar";
import type { RestoredTabAccountSpec } from "./sidecar-factory";
import type { RunReading } from "./sidecar-run-state";
import { type BotChatSpawn, type SidecarLike, VIEW_ENDED_EVENT } from "./sidecar-types";
import { nextSnowflake } from "./snowflake";
import { bumpCommittedSelectionVersion, runTabSelectionSerialized } from "./tab-account-selection";
import { MAX_FORMER_TAB_IDS, type PersistedTabLayout, TAB_LAYOUT_VERSION } from "./tab-layout";
import { MovesInFlight, type ResumeFact } from "./turn-resume";
import { recordTurnStop, type TurnStopBy } from "./turn-stop-log";
import { type ClientWindow, isWebWindow } from "./web/client-window";
import type { FileEdits, FileEditTarget } from "./web/file-edit-reports";
import type { TabSpawnFacts, WorktreeLifecycle } from "./worktree-lifecycle";
import { removalHolds } from "./worktree-removals";

/** `device` = paired host deviceId (absent = this machine); `tabId` names the tab on that host. */
export type SidecarFactory = (
	cwd: string,
	kind: "agent" | "chat",
	fresh: boolean,
	device: string | undefined,
	tabId: string,
	/** The tab is the phone page's (a paired web window owns it), not a desktop window's. */
	web: boolean,
	botChat?: BotChatSpawn,
	/** Host session key of the opener; null when an opener exists but its local session cannot be identified. */
	parent?: string | null,
	restoredWslTag?: string | null,
	backend?: IpcAgentBackendId,
	resumeHandle?: unknown,
	restoredAccount?: RestoredTabAccountSpec,
) => SidecarLike;

/** Only the pool supplies this resolved binding. The page never sees its isolated environment. */
function mirrorSelection(item: HubItem) {
	if (typeof item.accountId !== "string" || !item.accountId || !item.backend) return undefined;
	return {
		accountId: item.accountId,
		backend: item.backend as IpcAgentBackendId,
		model: typeof item.modelId === "string" && item.modelId ? item.modelId : null,
		subProvider: typeof item.subProvider === "string" ? item.subProvider : null,
		...(item.isolatedEnv && typeof item.isolatedEnv === "object"
			? { env: item.isolatedEnv as Record<string, string> }
			: {}),
	};
}

function forwardToWindow(win: ClientWindow, channel: string, data: unknown): void {
	if (!win.isDestroyed()) win.webContents.send(channel, data);
}

/** The renderer's composer-draft reports (`noteDraft`): each window says whether its own draft is empty. */
export const DRAFT_COMMANDS = ["set_idle_compaction_draft", "set_next_prompt_draft"] as const;
export type DraftCommand = (typeof DRAFT_COMMANDS)[number];

/** The pool's own `setShown` viewer: the windows (desktop and paired phones' pages) whose full channel the tab has. */
const POOL_VIEWER = "windows";

/**
 * What a tab did, for observers that are not windows (Web Push, web/web-push-notifier.ts): its turn started
 * or settled (`idle` carries how the last run ended, after the resume rules ran), a blocking ask or approval
 * was raised or went away (answered by any window, withdrawn by omp, or its tab ended), the tab was released.
 * A provider sign-in's own requests are never asks.
 */
export type TabActivity =
	| { type: "busy"; tabId: string }
	| { type: "idle"; tabId: string; outcome: IpcTabRunOutcome | undefined }
	| { type: "ask"; tabId: string; requestId: string; text: string }
	/**
	 * A question of a run another session's message started, held off the windows while agent control decides whose it
	 * is (`routeAsk`): `origin` is the sender's saved id and the dispatch or request id its message carried. The owner's
	 * ask, if it becomes one, is announced again as an `ask`.
	 */
	| { type: "askHeld"; tabId: string; requestId: string; origin: { session: string; mark: string | null } }
	/**
	 * A question or approval closed. `answered` is set when a window, a page or an agent answered it here: the card's
	 * title and the choice in its words (an option, yes/no, the answers, or "dismissed").
	 */
	| { type: "askClosed"; tabId: string; requestId: string; answered?: { title: string; choice: string } }
	/**
	 * The tab left the pool (closed by the person, an agent, its window or main). `session`: the saved session it held,
	 * so an id handed out for the tab keeps naming it (agent-control/session-fates.ts).
	 */
	| {
			type: "released";
			tabId: string;
			session?: { path: string; device?: string; title: string; cwd: string; formerIds: readonly string[] };
	  }
	/**
	 * A running turn moved on: a tool call started or ended, or a reply was written (its step and cost changed). Once
	 * per event batch; what the work board re-reads a running child for (agent-control/host.ts `liveReview`).
	 */
	| { type: "step"; tabId: string };

/** A tab's facts an observer reads when its debounce ends. */
export interface TabFacts {
	title: string;
	busy: boolean;
	/** When the busy run's turn started (this computer's clock), when known. */
	runningSince?: number;
	awaitingConnection: boolean;
	/** Stock's auto-retry is waiting for its next attempt: the failure is not final. */
	retrying: boolean;
	/** TurnResume armed a retry of the failed turn (`scheduledRetry` pref): the failure is not final either. */
	scheduledRetry?: boolean;
	/** The tab whose agent opened this one, while it is open here. */
	openedBy?: string;
	/** The tab compacts its context now. */
	compacting?: boolean;
}

/** One tab of {@link SidecarPool.controlTabs}: its `tabsForWindow` row and the per-tab reads the control tools' snapshot makes. */
export interface ControlTabInfo extends IpcTabInfo {
	facts: TabFacts | null;
	formerIds: readonly string[];
	hasDraft: boolean;
	sessionMoved?: boolean;
	/** The window that owns the tab (`windowOfTab`): the row's own window for a tab a viewer's window lists. */
	owner: ClientWindow | null;
}

/** One window of {@link SidecarPool.controlTabs}: its tabs and the asks they wait on (`openRequests`). */
export interface ControlWindowTabs {
	windowId: number;
	tabs: ControlTabInfo[];
	asks: IpcOpenExtensionRequest[];
}

/** How long "Stop and delete" waits for a stopped turn to end before it gives up (`stopSession`). */
export const STOP_SESSION_WAIT_MS = 60_000;

/**
 * Sidecar events a visible tab forwards to its windows unchanged, as `{ tabId, payload }`, by the `IPC_EVENTS` key they
 * go on. The core sends them (`pool/page.rs`): a lane's from the frames it reads, a tab without a lane's as main feeds
 * them.
 */
const FORWARDED_TAB_EVENTS: ReadonlyArray<readonly [event: string, key: keyof typeof IPC_EVENTS]> = [
	["liveFrame", "LIVE_FRAME"],
	["btwFrame", "BTW_FRAME"],
	["modelCatalogUpdate", "MODEL_CATALOG_UPDATE"],
	["commandsUpdate", "COMMANDS_UPDATE"],
	["configUpdate", "CONFIG_UPDATE"],
	["promptResult", "PROMPT_RESULT"],
	["commandOutput", "COMMAND_OUTPUT"],
	["sessionInfoUpdate", "SESSION_INFO_UPDATE"],
	["extensionError", "EXTENSION_ERROR"],
];

/** `FORWARDED_TAB_EVENTS` by event name, for a device's tab in the core, which forwards them itself (`tabs.rs`). */
export const FORWARDED_TAB_EVENT_KEYS: Readonly<Record<string, string>> = Object.fromEntries(FORWARDED_TAB_EVENTS);

/**
 * The events of a tab outside the pool that `pool/model_wait.rs` reads (a request sent or answered, the first output,
 * a run's start or end), and of each only its type, phase and provider: the rest of a batch need not cross to the core.
 */
const MODEL_WAIT_EVENTS: ReadonlySet<string> = new Set(["model_request", "agent_start", "message_update", "agent_end"]);

function modelWaitFrame(event: AgentSessionEvent): Record<string, unknown> {
	if (event.type !== "model_request") return { type: event.type };
	return { type: event.type, phase: event.phase, ...(event.provider ? { provider: event.provider } : {}) };
}

/** The frame tables the core's pool classifies a lane's frames by (`FrameTables`, handed at open). */
const FRAME_TABLES = {
	subagent: frameTypesOf("subagentFrame"),
	forward: Object.fromEntries(
		FORWARDED_TAB_EVENTS.flatMap(([event, key]) => frameTypesOf(event).map(type => [type, key] as const)),
	),
};

/** What main holds of a tab: the handles. Everything the pool knows about the tab is in the core. */
interface TabHandle {
	sidecar: SidecarLike;
	/** The owner window (immutable: it spawned the tab). */
	win: ClientWindow;
	/** Paired host deviceId the tab runs on (immutable, set at acquire). */
	device: string | undefined;
	/** Acquisition provenance only, never used as a live bot identity. */
	botChat?: BotChatSpawn;
	hosted: boolean;
	/** The core released the tab: it is not in the pool any more, its sidecar is still being let go of. */
	gone: boolean;
	/**
	 * The session file the core holds for the tab (F-OWN), kept only to seed a new core after a loss. Written from the
	 * core's `sessionFile` item alone, never read for a rule.
	 */
	sessionFile: string | null;
	/** Who opened the tab (its tab id and that tab's session file), kept like `sessionFile`: the core's `opener` item. */
	openedBy: string | null;
	openedBySession: string | null;
	openedByDevice: string | null;
	/** An agent or a rule opened the tab, not the person (the core's `agentOpened`), kept like `openedBy`. */
	agentOpened: boolean;
	/** The windows the core wired the tab's full channel to (its `shown` items), kept only to seed a new core. */
	shownIn: Set<number>;
	/** Paired devices that view this tab through their own tab on this host, by the id the core knows them by. */
	views: Map<number, HostedTabView>;
}

interface PendingAcquire {
	cancelled?: boolean;
	handle?: TabHandle;
	botChat?: BotChatSpawn;
	localFile?: string;
	phase: "pending" | "bound" | "saved" | { bindError: unknown };
}

/** The facts the core asks of a sidecar (`facts`): what only the live object can say. */
interface SidecarFacts {
	statusPayload?: SidecarStatusPayload;
	stockSpawn?: number;
	controlPort?: number;
	botChatId?: string;
	wslTabTag?: string;
	cwd?: string;
	status: string;
	processAlive: boolean;
	shared: boolean;
	pid?: number;
	/** The lane the sidecar runs now (`SidecarManager.laneTab`). */
	laneTab?: string;
	sleep: boolean;
	rpc: boolean;
	bridge: boolean;
}

/** A tab's summary facts as the core answers them: no session file yet is null (the caller names the unsaved key). */
type CoreSummaryFacts = Omit<SummaryFacts, "sessionPath"> & { sessionPath: string | null };

/** The facts main works out of a request with the helpers it shares with the page. */
function kindsOf(request: ExtensionUIRequest) {
	return {
		blocking: BLOCKING_UI_METHODS[request.method] === true,
		signIn: isSignInRequest(request),
		approval: isApprovalSelect(request),
		label: requestHeadline(request),
	};
}

/** What a failed call of the core is to its caller: the error the TypeScript threw. */
function poolError(error: unknown): unknown {
	if (!(error instanceof CoreError)) return error;
	// A collaborator's own failure comes back as the message it threw.
	if (error.code === "main_error") return new Error(error.message);
	if (error.code === "already_answered" || error.code === "being_answered")
		return codedError(error.code, error.message);
	return error;
}

/** What a new window is asked to open (`pool.spawnWindow`); none of it: the saved session, else Work. */
export interface SpawnRequest {
	cwd?: string;
	sessionPath?: string;
	kind?: SessionKind;
	/** The paired device the window's tab runs on, at `cwd`. */
	device?: string;
	page?: "board";
	/** The saved window restored nothing: plan the window as if there were none. */
	skipLayout?: boolean;
	layout?: PersistedTabLayout;
}

/** Main's facts the plan reads: the preference file, the bots registry, and the startup folder's inputs. */
export interface SpawnInputs {
	prefs: string;
	bots: { root: string; file: string };
	argv: string[];
	processCwd: string;
	home: string;
	momoHome: string;
}

export class SidecarPool {
	readonly #hub: Hub = hub();
	#id = 0;
	readonly #factory: SidecarFactory;
	/** Tab id → what main holds of it. */
	readonly #handles = new Map<string, TabHandle>();
	/** The original handle and last completed hook of a direct acquire still awaiting its reply. */
	readonly #acquiring = new Map<string, PendingAcquire>();
	/** Window id (`webContents.id`) → the window: the core names windows by id; a send finds the object here. */
	readonly #windows = new Map<number, ClientWindow>();
	/** Last acknowledged folders, used only to seed a replacement core (including windows still awaiting a tab). */
	readonly #windowCwdSeeds = new Map<number, string>();
	readonly #windowIds = new WeakMap<ClientWindow, number>();
	readonly #listeningForClose = new WeakSet<ClientWindow>();
	/** Moves whose command is on its way, per tab (`beginMove`). */
	readonly #moves = new MovesInFlight();
	/** Session file (F-OWN key) → the exit of the omp a released tab ran it in: a delete waits for it. */
	readonly #exiting = new Map<string, Promise<void>>();
	/** Tab id → the exit of its omp once the tab is released: what a folder the tab worked in waits for. */
	readonly #exitingTabs = new Map<string, Promise<void>>();
	/** The methods that were `async` wait here for the core's `settle` item (by token). */
	readonly #settling = new Map<number, { resolve: (value: unknown) => void; reject: (error: unknown) => void }>();
	#token = 0;
	/** The summary facts read last (`#summaryFacts`), while nothing has changed since. */
	#summaryRead: object | null = null;
	/** The paired devices' views by the id the core knows them by. */
	readonly #viewIds = new WeakMap<HostedTabView, number>();
	#nextView = 0;
	/** The one retry object per `auto_retry_start` the resume rules compare by identity: tab → the object handed out. */
	readonly #retries = new Map<string, { id: number; retry: { errorMessage: string } }>();
	/** The one outcome object per finished run the resume rules judge by identity: tab → the object handed out. */
	readonly #outcomes = new Map<string, IpcTabRunOutcome & { id: number }>();
	readonly #activityObservers = new Set<(activity: TabActivity) => void>();
	/**
	 * GUI host tools run against Electron in ipc.ts, which the pool cannot import without a cycle. Set once at startup;
	 * it answers every hostToolCall (shown or hidden tab), unknown tools with an explicit error.
	 */
	hostToolExecutor:
		| ((
				sidecar: SidecarLike,
				request: HostToolCallRequest,
				tab: { tabId: string; win: ClientWindow },
				botSource?: BotCallSource,
		  ) => void)
		| null = null;
	/** A paired host took a host tool result this computer sent (the device tab's `hostReplyDelivered`), by call id. */
	hostReplyDelivered: ((id: string) => void) | null = null;
	/** This computer's own device id: a host's review list names a child that runs here by it. */
	selfDeviceId: (() => string) | null = null;
	/** The service whose mailbox can confirm that a delegated session finished its dispatch. */
	controlPort?: number;
	/** Main-process persistence hook. The primary window installs this at startup. */
	onWindowTabsChanged: ((win: ClientWindow, layout: PersistedTabLayout | null) => void) | null = null;
	/** Raw visibility of the window or paired page. The pool decides which tabs have been seen. */
	windowVisibility?: (win: ClientWindow) => { focused: boolean; minimized: boolean } | { visible: boolean };
	/** Dismiss host and phone notifications after the pool records a visible view. */
	onPageSeen?: (tab: string) => void;
	/** The pool recorded a page Stop. Cancel the live failover and notify its Autopilot run before sending it. */
	onPageAbort?: (tab: string) => void;
	/** Observers of a turn prepared by the core. Neither sends the message. */
	onPageTurn?: (tab: string, command: RpcCommand, typed: boolean, session?: string) => void;
	onTurnSwitched?: (sidecar: SidecarLike, label: string) => void;
	quotaStopped?: (reset?: number | null) => string;
	pageGui?: (
		win: ClientWindow,
		tab: string | null,
		sidecar: SidecarLike | null,
		command: RpcCommand,
		timeout: number,
		forTab: boolean,
	) => Promise<RpcResponse>;
	/** Some tab may have started or finished running a turn (keep-awake while working). */
	onRunningChange: (() => void) | null = null;
	/** Whether the tab's relaunch continuation is still owed (`TurnResume.relaunchContinuation`): an omp update waits. */
	continuationOwed: ((tabId: string) => boolean) | null = null;
	/**
	 * A tab took or let go of a session file, on any path (acquire, the `session` identity, a session-id change, a
	 * release): paired devices list which sessions a tab here holds (index.ts hands it to
	 * `LocalHostServices.listingChanged`). Only an actual change calls it, never a repeated report.
	 */
	onSessionFilesChanged: (() => void) | null = null;
	/**
	 * A paired device's Cancel on the connection wait or scheduled retry of a window's tab it views (`viewForDevice`):
	 * this computer's resume rules hold both (index.ts hands it to `TurnResume.cancelWait`).
	 */
	onCancelWait: ((tabId: string) => void) | null = null;
	/** A paired device's Continue or Dismiss on the cut-off row of a window's tab it views: this computer's resume rules. */
	onCutOff: ((tabId: string, choice: "continue" | "dismiss") => void) | null = null;
	worktreeLifecycle: Pick<WorktreeLifecycle, "owns" | "applyExitSettings"> | null = null;
	/** `worktree.onStart` (worktree-lifecycle.ts): the gate for a new tab, or null when the tab is not a candidate. */
	worktreeStartGate: ((tabId: string, winId: number, facts: TabSpawnFacts) => SidecarStartGate | null) | null = null;
	/** A tab was released (closed, or its window closed); `exited` settles once its omp is gone. */
	onTabReleased: ((tabId: string, exited: Promise<void>) => void) | null = null;
	/** A tab's sidecar was created (Autopilot attaches its approval and readiness listeners). */
	onAcquire: ((tabId: string, sidecar: SidecarLike) => void) | null = null;
	/** The one builder of what every view's row shows of this computer's sessions (session-summaries.ts); set at startup. */
	summaries: Pick<SessionSummaries, "track" | "changed"> | null = null;

	/**
	 * This computer's own sessions waiting on each provider changed (the core's `pool/model_wait.rs`): the devices that
	 * use it as their host say "n sessions wait together" from it.
	 */
	onModelWaitLocal: ((counts: Record<string, number>) => void) | null = null;
	/**
	 * An MCP change one session made (the core's `pool.mcpChanged`, pool/mcp_live.rs) reached the pool's tabs; the
	 * tabs this computer hosts for paired devices take the same plan.
	 */
	onHostExtensionPlan: ((plan: ExtensionApplyPlan) => void) | null = null;
	/**
	 * A batch of a tab's events reached the windows `wins` that show it (from the core): a paired device that drives
	 * the tab is charged its reply tokens (`ws-router.ts`).
	 */
	onPagedEvents: ((wins: number[], tabId: string, events: AgentSessionEvent[]) => void) | null = null;

	readonly #stopLog?: { file: string; context: RuntimeLogContext };
	constructor(factory: SidecarFactory, stopLog?: { file: string; context: RuntimeLogContext }) {
		this.#stopLog = stopLog;
		this.#factory = factory;
	}

	// ---- the core ------------------------------------------------------------------------------------------------

	/**
	 * A call of the pool's instance in the core. The first opens it; a core that was lost (it ended, or stopped
	 * answering) is opened again here, and the pool is seeded with the tabs main still holds (`#reseed`).
	 */
	#call<T>(method: string, params: object = {}): T {
		// Whatever this call changes, the facts read for the summaries before it no longer stand.
		this.#summaryRead = null;
		const instance = () => {
			this.#ensureOpen();
			return this.#id;
		};
		try {
			return this.#hub.callOnce<T>(instance, method, {
				...params,
				// Main's clock goes with every call: the rules read none, so a fake clock in a test is theirs too.
				now: Date.now(),
				wt: this.onWindowTabsChanged !== null,
			});
		} catch (error) {
			throw poolError(error);
		}
	}

	#ensureOpen(): void {
		if (!this.#id) this.#openInstance();
	}

	/** Runtime handles for a pool-initiated acquire. */
	viewHosted?: (path: string) => SidecarLike | null;
	lookupWindow?: (id: number) => ClientWindow | undefined;

	/** Seed a replacement core once. A hub call that already reopened it wins. */
	watchCoreRestarts(): () => void {
		return core().on("ready", (_data, _bin, generation) => {
			if (generation !== core().generation || (this.#id && generation === this.#hub.generation)) return;
			try {
				// callOnce detects a stale hub and opens a replacement with its windows and tabs.
				void this.size;
			} catch (error) {
				if (!isCoreShutdown(error) && !isHubGivenUp(error)) console.warn("Could not restore the tab pool", error);
			}
		});
	}

	/** The pool's instance in the core (opened if it was not): a device's tab there feeds it (`tabs.rs`). */
	coreInstance(): number {
		this.#ensureOpen();
		return this.#id;
	}

	#openInstance(): void {
		deletedSessionsOpen();
		this.#id = this.#hub.nextId();
		try {
			this.#hub.open(
				this.#id,
				"pool",
				{
					stopLog: this.#stopLog,
					windowCwds: Object.fromEntries(this.#windowCwdSeeds),
					layoutVersion: TAB_LAYOUT_VERSION,
					maxFormerTabIds: MAX_FORMER_TAB_IDS,
					stopSessionWaitMs: STOP_SESSION_WAIT_MS,
					channels: IPC_EVENTS,
					frames: FRAME_TABLES,
				},
				{
					item: item => this.#item(item),
					ask: (q, item) => this.#ask(q, item),
					lost: () => this.#lost(),
				},
			);
		} catch (error) {
			this.#id = 0;
			throw error;
		}
		if (this.#handles.size > 0) this.#reseed();
	}

	/**
	 * The core ended or stopped answering: its pool is gone with everything it knew. The next call opens a new one
	 * (`#reseed`); what the calls in between find is an empty pool, as a new core is.
	 */
	#lost(): void {
		this.#id = 0;
		this.#outcomes.clear();
		this.#retries.clear();
		// Promises waiting for the core's word can never get it: they end as a failed call does.
		for (const [token, waiting] of this.#settling) {
			this.#settling.delete(token);
			waiting.reject(new CoreError("hub_lost", "The pool was lost with the core"));
		}
	}

	/**
	 * A new core's pool is seeded with the tabs main holds a sidecar for. What the new pool has of each is what the
	 * handles can say: the tab id, its owner window, its device, its kind and status, the session file the core
	 * last held for it (F-OWN: the double-attach guard and the resume facts survive a loss) and who opened it (a
	 * paired device's list of this computer and the next saved layout nest the child). What a lost core loses: each tab's run (a turn on reads as
	 * idle until its next event), the last outcome, titles and the cached session id, the open asks and sign-ins,
	 * extension state, drafts, subagent levels, counters (`touched`, `prompted`, `exits`), each window's view (the
	 * first tab of a window is active and visible again; splits are gone) and every observer's debounce. The windows
	 * re-read their tab lists at their next resync.
	 */
	#reseed(): void {
		const tabs = [...this.#handles]
			.filter(([, handle]) => !handle.gone)
			.map(([tab, handle]) => ({
				tab,
				win: this.#windowId(handle.win),
				device: handle.device ?? null,
				hosted: handle.hosted,
				ownsWorktree: this.worktreeLifecycle?.owns(tab),
				openingRemote: handle.sidecar.coreFed === true,
				acquiring: this.#acquiring.get(tab)?.handle === handle,
				kind: handle.sidecar.kind,
				status: handle.sidecar.status,
				...(!handle.device &&
					!handle.hosted && { cwd: handle.sidecar.cwd, statusPayload: handle.sidecar.statusPayload }),
				backend: handle.sidecar.backend ?? null,
				accountId: handle.sidecar.accountId,
				modelId: handle.sidecar.model,
				subProvider: handle.sidecar.subProvider,
				resumeHandle: handle.sidecar.resumeHandle,
				sessionFile: handle.sessionFile,
				openedBy: handle.openedBy,
				openedBySession: handle.openedBySession,
				openedByDevice: handle.openedByDevice,
				...(handle.agentOpened ? { agentOpened: true } : {}),
				full: [...handle.shownIn],
				views: [...handle.views.keys()],
				lane: handle.sidecar.laneId ?? null,
				botChatId: handle.botChat?.botChatId ?? handle.sidecar.restoredBotId ?? null,
			}));
		// Opening the replacement already seeds it. Retrying seed itself would add every tab twice.
		this.#hub.call(this.#id, "seed", { tabs, now: Date.now(), wt: this.onWindowTabsChanged !== null });
	}

	/** One window's id, remembered: a destroyed window's `webContents` can no longer be read. */
	#windowId(win: ClientWindow): number {
		let id = this.#windowIds.get(win);
		if (id === undefined) {
			id = win.webContents.id;
			this.#windowIds.set(win, id);
			this.#windows.set(id, win);
		}
		return id;
	}

	#live(tab: string): TabHandle | undefined {
		const handle = this.#handles.get(tab);
		return handle && !handle.gone ? handle : undefined;
	}

	/** A method that was `async`: its synchronous part ran in the call, its promise settles by the core's `settle` item. */
	#later<T>(method: string, params: object): Promise<T> {
		const token = ++this.#token;
		const { promise, resolve, reject } = Promise.withResolvers<T>();
		this.#settling.set(token, { resolve: resolve as (value: unknown) => void, reject });
		try {
			this.#call(method, { ...params, token });
		} catch (error) {
			this.#settling.delete(token);
			return Promise.reject(error);
		}
		return promise;
	}

	// ---- what the core tells main -------------------------------------------------------------------------------

	#item(item: HubItem): void {
		this.#summaryRead = null;
		switch (item.k) {
			case "selectionCommitted": {
				const tab = item.tab as string;
				const sidecar = this.#live(tab)?.sidecar;
				if (!sidecar || item.lane !== (sidecar.laneId ?? null)) return;
				const selection = mirrorSelection(item);
				// A ready lane changed its model in place. Keep the options for its next restart.
				if (item.liveModel === true && selection) sidecar.applyAccountSelection?.({ ...selection, reopen: false });
				bumpCommittedSelectionVersion(tab);
				return;
			}
			case "pageSeen":
				for (const tab of item.tabs as string[]) this.onPageSeen?.(tab);
				return;
			case "workAnswer": {
				const tab = item.tab as string;
				recordWorkAnswer(this.#handles.get(tab)?.sidecar, tab, item.requestId as string, item.actor as string);
				return;
			}
			case "send": {
				// A test core's copy of a push no page of it heard (`MOMO_TEST_PAGES_ECHO`): the test's desktop windows and
				// a paired window the core's router has no device for hear it here.
				const channel = IPC_EVENTS[item.channel as keyof typeof IPC_EVENTS];
				for (const id of item.wins as number[]) {
					const win = this.#windows.get(id);
					if (win) forwardToWindow(win, channel, item.data);
				}
				return;
			}
			case "shown": {
				const handle = this.#handles.get(item.tab as string);
				if (!handle) return;
				handle.shownIn.add(item.win as number);
				// The first window shows the tab: its omp may suggest again (a phone's page is a window here).
				if (item.first === true) handle.sidecar.setShown?.(POOL_VIEWER, true);
				return;
			}
			case "unshown": {
				const handle = this.#handles.get(item.tab as string);
				if (!handle) return;
				handle.shownIn.delete(item.win as number);
				if (item.last === true) handle.sidecar.setShown?.(POOL_VIEWER, false);
				return;
			}
			case "sessionFile": {
				const handle = this.#handles.get(item.tab as string);
				if (handle) handle.sessionFile = (item.file as string | null) ?? null;
				return;
			}
			case "opener": {
				const handle = this.#handles.get(item.tab as string);
				if (handle) {
					handle.openedBy = (item.openedBy as string | null) ?? null;
					handle.openedBySession = (item.openedBySession as string | null) ?? null;
					handle.openedByDevice = (item.openedByDevice as string | null) ?? null;
					handle.agentOpened = item.agentOpened === true;
				}
				return;
			}
			case "worktreeExitSettings":
				this.worktreeLifecycle?.applyExitSettings(item.tab as string, item.settings);
				return;
			case "gone": {
				const tab = item.tab as string;
				const acquire = this.#acquiring.get(tab);
				if (acquire) acquire.cancelled = true;
				const handle = this.#handles.get(tab);
				if (handle) handle.gone = true;
				return;
			}
			case "listenClosed": {
				const id = item.win as number;
				this.#listenWindowClose(id);
				return;
			}
			case "pageTurn":
				this.onPageTurn?.(
					item.tab as string,
					item.command as RpcCommand,
					item.typed === true,
					(item.session as string | null) ?? undefined,
				);
				if (item.typed) this.onRunningChange?.();
				return;
			case "turnSwitched": {
				const sidecar = this.#handles.get(item.tab as string)?.sidecar;
				if (sidecar) this.onTurnSwitched?.(sidecar, item.label as string);
				return;
			}
			case "desktopWindowCwd": {
				const id = item.win as number;
				if (this.#windows.has(id)) this.#windowCwdSeeds.set(id, item.cwd as string);
				return;
			}
			case "command":
				// A command nobody reads the answer of.
				void this.#handles
					.get(item.tab as string)
					?.sidecar.rpcClient?.command(item.command as RpcCommand)
					.catch(() => {});
				return;
			case "emitView":
				this.#handles
					.get(item.tab as string)
					?.views.get(item.view as number)
					?.emit(item.event as string, item.arg ?? undefined);
				return;
			case "log":
				// A runtime-log line the core wrote (the settle diagnostic, pool/settle_watch.rs).
				writeRuntimeLog({
					source: item.source as RuntimeErrorSource,
					message: item.message as string,
					details: item.details as Record<string, unknown>,
				});
				return;
			case "modelWaitLocal":
				this.onModelWaitLocal?.(item.counts as Record<string, number>);
				return;
			case "hostExtensionPlan":
				this.onHostExtensionPlan?.(item.plan as ExtensionApplyPlan);
				return;
			case "turnStop":
				recordTurnStop({ command: item.command as string, tab: item.tab as string, by: item.by as TurnStopBy });
				return;
			case "reloadExtensions":
				void this.#handles
					.get(item.tab as string)
					?.sidecar.reloadExtensions?.(item.plan as ExtensionApplyPlan)
					?.catch(() => {});
				return;
			case "settle": {
				const token = item.token as number;
				const waiting = this.#settling.get(token);
				if (!waiting) return;
				this.#settling.delete(token);
				if (item.ok === true) waiting.resolve(item.value ?? null);
				else if (typeof item.code === "string" && item.code !== "main_error")
					waiting.reject(
						item.code === "already_answered" || item.code === "being_answered" || item.code === "session_running"
							? codedError(item.code, item.message as string)
							: new CoreError(item.code, item.message as string),
					);
				else waiting.reject(new Error(item.message as string));
				return;
			}
			default:
		}
	}

	/** The core asks about something only main can answer (the handles and collaborators), and waits for the value. */
	#ask(q: string, item: HubItem): unknown {
		this.#summaryRead = null;
		const tab = item.tab as string;
		switch (q) {
			case "blocked": {
				const prior = this.#acquiring.get(tab)?.handle;
				if (prior && prior !== this.#live(tab)) return true;
				// A deleted session the core refused before asking; a worktree being removed is not opened until git is
				// done with it.
				if (item.hosted === true) return false;
				const device = (item.device as string | null) ?? undefined;
				return !device && removalHolds(item.cwd as string);
			}
			case "spawn": {
				const acquire = this.#acquiring.get(tab);
				if (acquire) return this.#prepareMirror(item, tab, acquire);
				// Layout restores originate in the core. A nested close can cancel their factory too.
				const pending: PendingAcquire = {
					phase: "pending",
					botChat: (item.botChat as BotChatSpawn | null) ?? undefined,
					localFile: !item.device && typeof item.sessionPath === "string" ? item.sessionPath : undefined,
				};
				this.#acquiring.set(tab, pending);
				try {
					return this.#prepareMirror(item, tab, pending);
				} finally {
					this.#acquiring.delete(tab);
				}
			}
			case "switchBackend": {
				const handle = this.#live(tab);
				if (!handle || handle.hosted || handle.device || !handle.sidecar.switchBackend) return false;
				const sidecar = handle.sidecar;
				const backend = item.backend as IpcAgentBackendId | null | undefined;
				const selection = mirrorSelection(item);
				const current = () =>
					this.#live(tab) === handle &&
					(!("expectedLane" in item) || (sidecar.laneId ?? null) === item.expectedLane);
				const history = item.initialHistory as Array<{ role: string; content: string }> | null | undefined;
				if (item.rollback === true) {
					if (!current()) return false;
					if (selection && sidecar.applyAccountSelection) {
						sidecar.applyAccountSelection({ ...selection, ...(history && { initialHistory: history }) });
					} else if (typeof item.invalidateAccountId === "string" && item.invalidateAccountId) {
						sidecar.invalidateAccount?.(item.invalidateAccountId);
						if (history?.length) sidecar.setPendingInitialHistory?.(history);
						if (backend && !("expectedLane" in item)) sidecar.switchBackend?.(backend);
					} else if (backend) {
						sidecar.switchBackend?.(backend);
					}
					return true;
				}
				if (!backend) return false;
				const launch = (initialHistory?: Array<{ role: string; content: string }>) => {
					if (!current() || this.#call<boolean>("selectionBusy", { tab })) return false;
					if ("expectedLane" in item && (!selection || !sidecar.applyAccountSelection)) return false;
					if (selection && sidecar.applyAccountSelection) {
						if (item.preserveSession === true) sidecar.setPendingInitialHistory?.([]);
						return sidecar.applyAccountSelection({
							...selection,
							...(initialHistory && { initialHistory }),
							...(item.preserveSession === true && { preserveSession: true }),
						});
					}
					sidecar.switchBackend?.(backend);
					return true;
				};
				// Existing synchronous hub clients expect an immediate receipt. A page switch
				// carries its old lane id and the pool waits on the new lane's status itself.
				if (!("expectedLane" in item)) return launch();
				return runTabSelectionSerialized(tab, async () => {
					if (!current()) return false;
					// An invalidated account may still be finishing its read. A WSL
					// guest also uses the mirror's own guest connection for this read.
					const saved = history === null ? await sidecar.snapshotHistoryForSwitch?.() : undefined;
					if (saved && !saved.ok) return saved;
					if (history === null && !saved) return false;
					return {
						switched: launch(history ?? saved?.history),
						lane: sidecar.laneId ?? null,
						history: saved?.history,
					};
				});
			}
			case "acquired": {
				const handle = this.#handles.get(tab);
				const acquire = this.#acquiring.get(tab);
				const phase = acquire?.phase;
				if (typeof phase === "object") throw phase.bindError;
				if (handle && (!phase || phase === "pending")) {
					try {
						if (handle.hosted) this.#wireLight(tab, handle.sidecar);
						else this.onAcquire?.(tab, handle.sidecar);
					} catch (error) {
						// A failed hook may already have attached listeners. Return its failure on replay.
						if (acquire) acquire.phase = { bindError: error };
						throw error;
					}
					if (acquire) acquire.phase = "bound";
				}
				return phase === "saved";
			}
			case "facts": {
				const facts: Record<string, SidecarFacts> = {};
				for (const id of item.tabs as string[]) {
					const handle = this.#handles.get(id);
					if (!handle) continue;
					const sidecar = handle.sidecar;
					facts[id] = {
						...(item.includeStatus === true && { statusPayload: sidecar.statusPayload }),
						stockSpawn: sidecar instanceof SidecarManager ? sidecar.stockSpawn : undefined,
						controlPort: this.controlPort,
						botChatId: handle.botChat?.botChatId ?? sidecar.restoredBotId,
						...((handle.hosted || handle.device) && { cwd: sidecar.cwd }),
						...(sidecar.wslTabTag ? { wslTabTag: sidecar.wslTabTag } : {}),
						status: sidecar.status,
						processAlive: sidecar.processAlive === true,
						shared: sidecar.shared === true,
						...(sidecar.pid === undefined ? {} : { pid: sidecar.pid }),
						...(sidecar.laneTab === undefined ? {} : { laneTab: sidecar.laneTab }),
						sleep: typeof sidecar.sleep === "function",
						rpc: Boolean(sidecar.rpcClient),
						bridge: typeof sidecar.bridgeRequest === "function",
					};
				}
				return facts;
			}
			case "window": {
				const id = item.win as number;
				const win = this.#windows.get(id) ?? this.lookupWindow?.(id);
				if (win && !win.isDestroyed()) this.#windowId(win);
				const destroyed = !win || win.isDestroyed();
				return {
					destroyed,
					web: isWebWindow(id),
					...(item.view === true && !destroyed && { ...this.windowVisibility?.(win), now: Date.now() }),
				};
			}
			case "start":
			case "restart": {
				const sidecar = this.#handles.get(tab)?.sidecar;
				const file = (item.sessionFile as string | null) ?? undefined;
				if (!sidecar) return null;
				if (typeof item.cwd === "string") sidecar.restart(item.cwd);
				else if (q === "start" && !file) sidecar.start();
				else if (typeof item.lane === "string" && sidecar instanceof SidecarManager)
					return sidecar.restartForPool(item.lane, file);
				else sidecar.restart(undefined, file);
				return null;
			}
			case "reserveStockSleep":
			case "confirmStockSleep": {
				const sidecar = this.#live(tab)?.sidecar;
				if (!(sidecar instanceof SidecarManager)) return null;
				const lane = item.lane as string;
				const spawn = item.spawn as number;
				return q === "reserveStockSleep"
					? sidecar.reserveStockSleep(lane, spawn)
					: sidecar.confirmStockSleep(lane, spawn, item.seq as number, item.generation as number);
			}
			case "sleep": {
				const sidecar = this.#handles.get(tab)?.sidecar;
				if (!sidecar?.sleep) return false;
				return Promise.resolve(sidecar.sleep()).then(
					() => this.#handles.get(tab)?.sidecar === sidecar && sidecar.status === "asleep",
				);
			}
			case "adoptCwd":
				return this.#handles.get(tab)?.sidecar.adoptCwd(item.cwd as string) ?? false;
			case "sideChannel":
				void this.#handles.get(tab)?.sidecar.sendSideChannel(item.frame as object);
				return null;
			case "sideChannelLater": {
				const handle = item.untracked === true ? this.#live(tab) : this.#handles.get(tab);
				if (!handle) {
					if (item.untracked === true) return null;
					throw new Error("The answering session is gone.");
				}
				const frame = item.frame as object;
				if (handle.hosted && typeof item.actor === "string") hostedAnswerActor.set(frame, item.actor);
				return handle.sidecar.sendSideChannel(frame) ?? null;
			}
			case "quotaStopped":
				return this.quotaStopped?.(item.reset as number | null) ?? null;
			case "hostedTurn":
			case "pageGui": {
				const win = this.#windows.get(item.win as number);
				const handle = this.#handles.get(tab);
				const command = item.command as RpcCommand;
				const turn = command.type === "prompt" || command.type === "follow_up" || command.type === "steer";
				if (!win || (turn && (q !== "hostedTurn" || !handle?.hosted))) return null;
				return (
					this.pageGui?.(
						win,
						tab ?? null,
						handle?.sidecar ?? null,
						command,
						item.timeoutMs as number,
						item.forTab === true,
					) ?? null
				);
			}
			case "rpc":
				return this.#handles.get(tab)?.sidecar.rpcClient?.command(item.command as RpcCommand) ?? null;
			case "endViews": {
				const handle = this.#handles.get(tab);
				for (const id of item.views as number[]) handle?.views.get(id)?.end();
				return null;
			}
			case "dispose": {
				const handle = this.#handles.get(tab);
				if (!handle) return null;
				const { sidecar } = handle;
				sidecar.removeAllListeners();
				// Taken before dispose(), which forgets the child it kills.
				const exited =
					!handle.hosted && !handle.device && sidecar instanceof SidecarManager
						? sidecar.whenPoolClosed()
						: (sidecar.whenExited?.() ?? Promise.resolve());
				const stop = this.#disposeHandle(handle);
				this.#noteExiting(this.#exitingTabs, tab, exited);
				if (typeof item.ownerKey === "string") this.#noteExiting(this.#exiting, item.ownerKey, exited);
				if (item.device === null && item.hosted !== true) noteOmpExit(sidecar.cwd, exited);
				try {
					this.onTabReleased?.(tab, exited);
				} finally {
					if (this.#handles.get(tab) === handle) this.#handles.delete(tab);
				}
				return stop;
			}
			case "disposeSidecars": {
				const stops = [];
				for (const id of item.tabs as string[]) {
					const acquire = this.#acquiring.get(id);
					if (acquire) acquire.cancelled = true;
					const handle = this.#handles.get(id);
					if (!handle) continue;
					handle.sidecar.removeAllListeners();
					const stop = this.#disposeHandle(handle);
					if (stop) stops.push({ tab: id, ...stop });
					this.#handles.delete(id);
				}
				return stops;
			}
			case "announce": {
				const activity = item.activity as TabActivity;
				for (const observer of this.#activityObservers) {
					try {
						observer(activity);
					} catch {
						// An observer's failure is its own.
					}
				}
				return null;
			}
			case "restartFacts": {
				// The core decides an omp restart or an extension update's apply (`pool/rules.rs`): the sidecar's status
				// and whether its relaunch continuation is owed.
				const status = this.#handles.get(tab)?.sidecar.status;
				return status === undefined ? null : { status, resuming: this.continuationOwed?.(tab) === true };
			}
			case "selfDevice":
				return this.selfDeviceId?.() ?? null;
			case "onRunningChange":
				if (typeof item.aborted === "string") this.onPageAbort?.(item.aborted);
				this.onRunningChange?.();
				return null;
			case "onSessionFilesChanged":
				this.onSessionFilesChanged?.();
				return null;
			case "onWindowTabsChanged": {
				const win = this.#windows.get(item.win as number);
				if (win) this.onWindowTabsChanged?.(win, item.layout as PersistedTabLayout | null);
				const acquire = this.#acquiring.get(item.acquire as string);
				if (acquire) acquire.phase = "saved";
				return null;
			}
			case "exiting":
				return this.#findExiting(item.key as string);
			default:
				throw new Error(`The pool's core asked an unknown question: ${q}`);
		}
	}

	#prepareMirror(item: HubItem, tab: string, acquire: PendingAcquire) {
		const id = item.win as number;
		const win = this.#windows.get(id) ?? this.lookupWindow?.(id);
		if (!win || win.isDestroyed()) throw new Error("The window of the new tab is gone");
		this.#windowId(win);
		if (item.hosted === true) {
			const view = this.viewHosted?.(item.ownerRef as string);
			if (!view) return null;
			this.#hold(tab, view, win, undefined, true);
			return {
				kind: view.kind,
				status: view.status,
				reading: view instanceof HostedTabView ? view.runReading() : null,
			};
		}
		const device = (item.device as string | null) ?? undefined;
		const prior = this.#handles.get(tab);
		if (prior) {
			// A nested call can open the replacement core before the factory returns its handle.
			if (prior !== acquire.handle || prior.gone || prior.win !== win || prior.device !== device || prior.hosted)
				throw new Error("The tab ID is already held");
			return this.#mirrorFacts(prior.sidecar, device, prior.botChat);
		}
		const cwd = item.cwd as string;
		// One spelling per directory: the sidecar reports its realpath'd cwd.
		const botChat = acquire.botChat;
		const sidecar = this.#factory(
			device ? cwd : canonicalCwd(cwd),
			item.kind as "agent" | "chat",
			item.fresh === true,
			device,
			tab,
			isWebWindow(item.win as number),
			botChat,
			item.parentUnknown === true ? null : ((item.parentSession as string | null) ?? undefined),
			item.restorePending === true ? ((item.wslTabTag as string | null) ?? null) : undefined,
			(item.backend as IpcAgentBackendId | null) ?? undefined,
			item.resumeHandle ?? undefined,
			(item.restoredAccount as RestoredTabAccountSpec | null) ?? undefined,
		);
		const status = sidecar.status;
		const local = !device && sidecar instanceof SidecarManager ? sidecar : undefined;
		local?.bindPoolEntry(() => ({ pool: this.coreInstance(), poolTab: tab }), item.sessionPath as string | null);
		try {
			// R16 B2: Its saved session is read from disk if its account goes away before it ever starts.
			if (!local && typeof item.sessionPath === "string" && item.sessionPath)
				sidecar.rememberSessionFile?.(item.sessionPath);
			if (typeof item.restoredBotId === "string") sidecar.restoredBotId = item.restoredBotId;
			// Before anything can start it: the gate must be in place for the first `ready`.
			const gate =
				!botChat &&
				this.worktreeStartGate?.(tab, item.win as number, {
					kind: item.kind as "agent" | "chat",
					sessionPath: (item.sessionPath as string | null) ?? undefined,
					device,
					worktree: (item.worktree as IpcTabWorktree | null) ?? undefined,
					fresh: item.fresh === true,
					placeholder: item.placeholder === true,
					deferStart: item.deferStart === true,
				});
			if (gate) sidecar.setStartGate?.(gate);
			if (acquire.cancelled || win.isDestroyed()) throw new Error("Tab closed during acquire");
			this.#hold(tab, sidecar, win, device, false);
			this.#wireLight(tab, sidecar);
			if (!device) this.summaries?.track(sidecar);
		} catch (error) {
			if (this.#handles.get(tab)?.sidecar === sidecar) this.#handles.delete(tab);
			sidecar.dispose();
			throw error;
		}
		return this.#mirrorFacts(sidecar, device, botChat, status);
	}

	#mirrorFacts(sidecar: SidecarLike, device?: string, botChat?: BotChatSpawn, status = sidecar.status) {
		const botChatId = botChat?.botChatId ?? sidecar.restoredBotId;
		return {
			status,
			...(!device && { cwd: sidecar.cwd, statusPayload: sidecar.statusPayload }),
			...(sidecar.coreFed ? { openingRemote: true } : {}),
			...(sidecar.laneId !== undefined ? { lane: sidecar.laneId } : {}),
			...(botChatId ? { botChatId } : {}),
			...(sidecar.backend ? { backend: sidecar.backend } : {}),
			...(!device && "accountId" in sidecar ? { accountId: sidecar.accountId ?? null } : {}),
			...(!device && sidecar.model ? { modelId: sidecar.model } : {}),
			...(!device && sidecar.subProvider ? { subProvider: sidecar.subProvider } : {}),
		};
	}

	#disposeHandle(handle: TabHandle) {
		if (!handle.device && !handle.hosted && handle.sidecar instanceof SidecarManager)
			return handle.sidecar.disposeForPool();
		handle.sidecar.dispose();
		return undefined;
	}

	#findExiting(key: string): Promise<void> | null {
		if (this.#exiting.size === 0) return null;
		const exact = this.#exiting.get(key);
		if (key.includes("\0")) return exact ?? null;
		const target = canonicalLocalPath(key);
		let single: Promise<void> | null = exact ?? null;
		let matches: Promise<void>[] | null = null;
		for (const [exitingKey, promise] of this.#exiting) {
			if (exitingKey === key || exitingKey.includes("\0")) continue;
			if (canonicalLocalPath(exitingKey) !== target) continue;
			if (!single) single = promise;
			else if (matches) matches.push(promise);
			else matches = [single, promise];
		}
		return matches ? Promise.all(matches).then(() => undefined) : single;
	}

	#noteExiting(exiting: Map<string, Promise<void>>, key: string, exited: Promise<void>): void {
		exiting.set(key, exited);
		void exited.then(
			() => {
				if (exiting.get(key) === exited) exiting.delete(key);
			},
			() => undefined,
		);
	}

	#listenWindowClose(id: number): void {
		const win = this.#windows.get(id);
		if (win && !this.#listeningForClose.has(win)) {
			this.#listeningForClose.add(win);
			win.once("closed", () => this.#windowClosed(id));
		}
	}

	/** The window's one "closed" listener (registered at the core's word): every tab it owned or viewed goes. */
	#windowClosed(id: number): void {
		this.#windowCwdSeeds.delete(id);
		try {
			this.#call("windowClosed", { win: id });
		} catch (error) {
			// The quit closes every window after it ended the core, whose pool (and this window's tabs) went with it.
			if (!isCoreShutdown(error)) throw error;
		} finally {
			this.#windows.delete(id);
		}
	}

	// ---- the sidecar's listeners ----------------------------------------------------------------------------------

	/** Per-tab light wiring, attached for the entry's whole life: each event is fed to the core as the sidecar emits it. */
	#wireLight(tab: string, sidecar: SidecarLike): void {
		if (sidecar.coreFed) {
			sidecar.on("remoteHandle", (instance: number, handle: number | null) => {
				if (this.#id === instance && this.#live(tab)?.sidecar === sidecar)
					this.#hub.call(instance, "remoteHandle", { tab, handle, wt: this.onWindowTabsChanged !== null });
			});
		}
		const feed = (event: string, payload: unknown = null): void => {
			// A device's tab in the core feeds its pool there, before main hears it (`remote/devices/tabs.rs`).
			if (sidecar.coreFed === true) return;
			try {
				this.#call("feed", { tab, event, payload: payload ?? null, fromLink: sidecar.statusFromLink === true });
			} catch (error) {
				// An omp's last words (its exit) arrive after the quit ended the core: nothing is left to tell. A feed main
				// gave up went out in order, and the live core applies it: the listener has nothing after it to finish.
				if (!isCoreShutdown(error) && !isHubGivenUp(error)) throw error;
			}
		};
		sidecar.on("cwd", (cwd: string) => {
			if (this.#live(tab)?.sidecar === sidecar) feed("cwd", cwd);
		});
		sidecar.on("status", (payload: SidecarStatusPayload, hostTurn?: HostCloseTurn | null) => {
			const handle = this.#live(tab);
			if (handle?.sidecar !== sidecar) return;
			feed("status", {
				status: payload.status,
				...(!handle.device && !handle.hosted && { cwd: sidecar.cwd, statusPayload: payload }),
				hostTurn,
				sessionHeld: payload.sessionHeld,
				slow: payload.slow,
				queued: payload.queued,
				message: payload.message,
				sessionEnded: payload.sessionEnded,
				failure: payload.needsAccount ? { code: "needs_account" } : (failureOf(payload) ?? null),
			});
			// A lane's status reaches the pages from the core itself; main's predictions never do.
			if (sidecar.laneId === undefined) feed("pageStatus", { ...payload, cwd: sidecar.cwd });
		});
		// R7 P1-10: Keep Rust pool entry's `(accountId, backend, modelId, subProvider)` in sync
		// when a remote native `set_model` switches accounts inside `agent_lane`!
		sidecar.on(
			"agentBackend",
			(payload: {
				backend?: IpcAgentBackendId;
				accountId?: string | null;
				model?: string | null;
				subProvider?: string | null;
			}) => {
				const handle = this.#handles.get(tab);
				if (
					!handle ||
					handle.gone ||
					typeof payload?.accountId !== "string" ||
					!payload.accountId ||
					!payload.backend
				) {
					return;
				}
				try {
					const recorded = this.recordTabSelection(handle.win, tab, {
						accountId: payload.accountId,
						backend: payload.backend,
						modelId: typeof payload.model === "string" && payload.model ? payload.model : "@default",
						subProvider: typeof payload.subProvider === "string" ? payload.subProvider : null,
						failover: true,
						preserveResumeHandle: true,
					});
					// R8 P1-11: If Rust pool refused the late completion (e.g. account B was disabled/removed
					// while the remote switch was in flight), immediately invalidate it on the live sidecar!
					if (!recorded && handle.device === undefined) {
						sidecar.invalidateAccount?.(payload.accountId);
					}
				} catch {
					// Best-effort pool mirror sync.
				}
			},
		);
		// The host's reading of the turn on a re-attach (sent before its status): what the lost link hid of its start or end.
		sidecar.on("hostRun", (reading: RunReading) => feed("hostRun", reading));
		// A paired host deleted this session while the tab was away (`session_deleted`).
		sidecar.on("sessionDeleted", (sessionPath: string | null) => feed("sessionDeleted", sessionPath));
		// The host refused the tab because its session's folder is a finished Momo worktree.
		sidecar.on("folderGone", () => feed("folderGone"));
		// The host refused the tab because another tab there already shows its session.
		sidecar.on("shownElsewhere", (holder: TabHolder | null) => feed("shownElsewhere", holder));
		// A paired host told this tab it views a window of that host: the lists say so.
		sidecar.on("shared", () => feed("shared"));
		sidecar.on("worktreeWait", (frame: WorktreeWaitFrame) => {
			for (const win of this.windowsShowingTab(tab)) forwardToWindow(win, IPC_EVENTS.WORKTREE_WAIT, frame);
		});
		// The review list of the host's session this tab views: the sessions its agent opened are tabs of that host's
		// windows, never of this computer, so they come tagged with the device that opens them (agent-control.ts).
		sidecar.on(AGENT_REVIEW_EVENT, (review: AgentReviewResult) => {
			const handle = this.#live(tab);
			if (!handle?.device || !Array.isArray(review?.items)) return;
			const event = {
				tabId: tab,
				...reviewFromDevice(review, handle.device, this.selfDeviceId?.()),
			} satisfies AgentReviewEvent;
			for (const win of this.windowsShowingTab(tab))
				if (!win.isDestroyed()) win.webContents.send(AGENT_CONTROL_REVIEW, event);
		});
		// The paired device's tab a hosted view shows ended (closed, deleted, revoked).
		sidecar.on(VIEW_ENDED_EVENT, () => feed("viewEnded"));
		sidecar.on("sessionInfoUpdate", (frame: SessionInfoUpdateFrame) =>
			feed("sessionInfoUpdate", {
				title: frame.title,
				sessionId: frame.sessionId,
				autoTitle: frame.autoTitle,
				...(frame.titleSource !== undefined ? { titleSource: frame.titleSource } : {}),
			}),
		);
		// Every get_state the sidecar answers reports the live session.
		sidecar.on("session", (identity: SidecarSessionIdentity) =>
			feed("session", {
				sessionId: identity.sessionId,
				sessionFile: identity.sessionFile,
				sessionName: identity.sessionName,
			}),
		);
		sidecar.on("resumeHandle", (handle: unknown) => feed("resumeHandle", handle));
		sidecar.on("backendResolved", (backend: IpcAgentBackendId) => feed("backendResolved", backend));
		sidecar.on("extensionUi", (request: ExtensionUIRequest) =>
			feed("extensionUi", { request, kinds: kindsOf(request) }),
		);
		sidecar.on("openAsks", (requests: ExtensionUIRequest[]) =>
			feed("openAsks", { requests, kinds: requests.map(kindsOf) }),
		);
		sidecar.on("signIn", (arg: { active: string[]; ended?: { providerId: string; error: string | null } }) =>
			feed("signIn", arg),
		);
		// This computer stands in for the host's sign-in callback (sign-in-relay.ts).
		sidecar.on("signInRelay", relay => feed("signInRelay", relay));
		// A tool call blocks the turn until answered, so a hidden tab's calls are answered too.
		sidecar.on("hostToolCall", (request: HostToolCallRequest, botSource?: BotCallSource) => {
			const handle = this.#handles.get(tab);
			if (!handle || handle.sidecar !== sidecar) return;
			this.hostToolExecutor?.(
				sidecar,
				request,
				{ tabId: tab, win: handle.win },
				handle.hosted || handle.device ? undefined : botSource,
			);
		});
		sidecar.on("hostReplyDelivered", (id: string) => this.hostReplyDelivered?.(id));
		// Momo registers no host URI schemes: fail the read/write instead of leaving omp waiting, shown tab or hidden.
		sidecar.on("hostUriRequest", (request: HostUriRequest) => {
			// A lane refuses it itself, in the core.
			if (sidecar.laneId !== undefined) return;
			sidecar.sendSideChannel({
				type: "host_uri_result",
				id: request.id,
				isError: true,
				error: `Momo serves no host URI for ${request.url}`,
			});
		});
		sidecar.on("promptResult", (frame: PromptResultFrame) => {
			if (frame.agentInvoked === false && frame.id) feed("promptNoAgent", { id: frame.id });
			if (typeof frame.sessionSettled === "boolean")
				feed("settle", { settled: frame.sessionSettled, frame: "prompt_result" });
		});
		sidecar.on("sessionSettled", () => feed("settle", { settled: true, frame: "session_settled" }));
		// A paired host holds this tab's connection wait (its own connectivity decides, turn-resume.ts): mirror it.
		sidecar.on("awaitingConnection", (awaiting: boolean) => feed("awaitingConnection", awaiting));
		// And the retry it scheduled for the failed turn of a window's tab this one views.
		sidecar.on("scheduledRetry", (retry: IpcScheduledRetry | undefined) => feed("scheduledRetry", retry ?? null));
		// And the cut-off row of that window's tab: its Continue and Dismiss go back to the host (`continueHostCut`).
		sidecar.on("cutOff", (cutOff: IpcCutOff | undefined) => feed("cutOff", cutOff ?? null));
		// Agent-end means one run yielded; upstream prompt/session-settled frames keep background async work
		// represented as running until it is quiet. A lane's batch already reached the pages and the core's rules
		// (`pool/page.rs`); a tab without a lane, and a notice main made, go there now.
		sidecar.on("events", (events: AgentSessionEvent[], hostEvents = events) => {
			const handle = this.#handles.get(tab);
			if (handle && handle.shownIn.size > 0) this.onPagedEvents?.([...handle.shownIn], tab, events);
			if (pooledByCore.has(events)) return;
			feed("pageEvents", { events, ...(hostEvents !== events ? { host: hostEvents } : {}) });
		});
		// What only a tab without a lane hands main: the core sends it to the windows that show the tab.
		sidecar.on("beforeResponse", () => {
			if (sidecar.laneId === undefined) feed("pageFlush");
		});
		sidecar.on("subagentFrame", (frame: SubagentFrame) => {
			if (!pooledByCore.has(frame)) feed("pageSubagent", frame);
		});
		for (const [event, key] of FORWARDED_TAB_EVENTS) {
			sidecar.on(event, (payload: unknown) => {
				if (typeof payload === "object" && payload !== null && pooledByCore.has(payload)) return;
				feed("pageForward", { key, payload: payload ?? null });
			});
		}
		sidecar.on("lane", (lane: string) => {
			if (this.#live(tab)?.sidecar === sidecar) feed("lane", lane);
		});
	}

	// ---- the pool's methods ---------------------------------------------------------------------------------------

	/** Register a desktop window before acquiring its first tab, after its layout-close listener is in place. */
	registerWindow(win: ClientWindow, cwd: string): void {
		this.setWindowCwd(win, cwd, true);
	}

	setWindowCwd(win: ClientWindow, cwd: string, register = false): void {
		if (win.isDestroyed()) return;
		const id = register ? this.#windowId(win) : win.webContents.id;
		if (!isWebWindow(id) && this.#call<boolean>("setWindowCwd", { win: id, cwd, register })) {
			this.#windowCwdSeeds.set(id, cwd);
		}
	}

	windowCwd(wcId: number): string | null {
		return this.#call("windowCwd", { win: wcId });
	}

	/** Plan against this pool generation, register the reserved contents and ask the shell to create them. */
	async createDesktopWindow(win: ClientWindow, shell: DesktopWindowRequest, request: SpawnRequest & SpawnInputs) {
		this.#listenWindowClose(this.#windowId(win));
		const pool = this.coreInstance();
		const { result } = await core().call<{ created: boolean; retryIfEmpty: boolean }>(
			"pool.spawnWindow",
			{ pool, shell, request },
			{ timeoutMs: Infinity },
		);
		return result;
	}

	attachDesktopWindow(win: ClientWindow, localFile?: string): boolean {
		const attach = (tab?: string) => this.#call<boolean>("attachDesktopWindow", { win: this.#windowId(win), tab });
		if (!localFile) return attach();
		// Hold an explicit file across synchronous factory and onAcquire reentry, as for a regular tab open.
		const id = nextSnowflake();
		return this.#withAcquire(id, false, () => attach(id), undefined, localFile);
	}

	/** What the turn-wait line logs: stock's own settle predicate inputs and the pool's run flags. */
	settleFacts(tabId: string): Promise<Record<string, unknown>> {
		return this.#later("settleFacts", { tab: tabId });
	}

	get size(): number {
		return this.#call<number>("size");
	}

	/** Be told what tabs do (`TabActivity`); an observer that throws never breaks the pool. Returns the unsubscribe. */
	observeTabs(observer: (activity: TabActivity) => void): () => void {
		this.#activityObservers.add(observer);
		return () => this.#activityObservers.delete(observer);
	}

	/**
	 * App-wide state for every window (the desktop slot): one event, delivered as a batch of each window's active
	 * tab, which is the stream every window already reads. A window without a tab has no use for it.
	 */
	broadcastEvent(event: AgentSessionEvent): void {
		for (const [winId, tabId] of this.#call<Array<[number, string]>>("broadcastTargets")) {
			const win = this.#windows.get(winId);
			if (win) forwardToWindow(win, IPC_EVENTS.EVENTS_BATCH, { tabId, payload: [event] });
		}
	}

	/** App-wide state on a channel of its own, to every window that shows a tab (a window without one has no use for it). */
	broadcastApp(channel: string, payload: unknown): void {
		for (const [winId] of this.#call<Array<[number, string]>>("broadcastTargets")) {
			const win = this.#windows.get(winId);
			if (win) forwardToWindow(win, channel, payload);
		}
	}

	/** The facts of a live tab; null for an unknown (released) one. */
	tabFacts(tabId: string): TabFacts | null {
		return this.#call<TabFacts | null>("tabFacts", { tab: tabId });
	}

	/** The person looked at the tab: its entry keeps when, for the seen-since-run clock (`tab_seen`, pool/routes.rs). */
	tabSeen(tabId: string): void {
		this.#call("tabSeen", { tab: tabId });
	}

	/**
	 * What an automatic update restart must wait for on this computer's tabs (app-auto-update.ts): a tab compacting its
	 * context (a cut compaction does not resume).
	 */
	restartHolds(): { compacting: boolean } {
		return this.#call("restartHolds");
	}

	/**
	 * The omps of this computer's own tabs whose run is on (a turn, or background work keeping it), with their bridge
	 * requests: the update restart's background-work probe (background-work.ts). A view of a device's tab here and a
	 * paired host's tab are left out: the first is the device tab's (`LocalHostServices.runningBridges`), the second its host's.
	 */
	runningBridges(): BackgroundWorkMember[] {
		return this.#call<string[]>("runningBridges").flatMap(tab => {
			const sidecar = this.#live(tab)?.sidecar;
			const request = sidecar?.bridgeRequest?.bind(sidecar);
			return request ? [{ key: tab, request }] : [];
		});
	}

	#hold(tab: string, sidecar: SidecarLike, win: ClientWindow, device: string | undefined, hosted: boolean): void {
		const handle: TabHandle = {
			sidecar,
			win,
			device,
			hosted,
			gone: false,
			sessionFile: null,
			botChat: this.#acquiring.get(tab)?.botChat,
			openedBy: null,
			openedBySession: null,
			openedByDevice: null,
			agentOpened: false,
			shownIn: new Set(),
			views: new Map(),
		};
		this.#handles.set(tab, handle);
		const acquire = this.#acquiring.get(tab);
		if (acquire) acquire.handle = handle;
	}

	#withAcquire<T>(tab: string, refused: T, acquire: () => T, botChat?: BotChatSpawn, localFile?: string): T {
		if (this.#handles.has(tab) || this.#acquiring.has(tab)) return refused;
		// A synchronous core callback can reenter main before the first acquire has registered its session file.
		if (localFile) {
			for (const other of this.#acquiring.values())
				if (other.localFile === localFile && (botChat || other.botChat)) return refused;
		}
		this.#acquiring.set(tab, { phase: "pending", botChat, localFile });
		try {
			if (localFile) {
				const owner = this.sessionOwner(localFile);
				if (owner && (botChat || this.#live(owner.tabId)?.botChat)) return refused;
			}
			return acquire();
		} finally {
			this.#acquiring.delete(tab);
		}
	}

	/**
	 * Spawn + bind a sidecar for `cwd` to `win` as a tab. Returns null when creating or starting the sidecar throws.
	 * `tabId` defaults to a fresh snowflake; `sessionPath` resumes that session on first start. `kind` defaults to
	 * "agent"; "chat" marks a session outside any project. The first tab of a window becomes its active tab; later
	 * tabs start in the background (light TAB_STATUS wiring only). Removes the entry when the window closes.
	 *
	 * `deferStart` creates the tab WITHOUT spawning its process and without claiming the window's active slot: a
	 * sidecar holds ~200 MB of private memory, so a restored layout must not pay for tabs nobody has looked at. The
	 * spawn happens the first time the tab is rendered.
	 *
	 * `device` runs the tab on a paired host: the factory returns a CoreRemoteTab and the cwd is the host's path, so it
	 * is not resolved here (the host canonicalizes it). `task`: what another session's agent opened it for, on the
	 * entry before its first status reaches a window. `formerIds`: the ids the session's tab had before this one,
	 * newest first (a paired host's tab re-adopted after a relaunch: `readopt.ts`); they name it while it holds `sessionPath`.
	 */
	acquire(
		cwd: string,
		win: ClientWindow,
		tabId: string = nextSnowflake(),
		sessionPath?: string,
		kind: "agent" | "chat" = "agent",
		worktree?: IpcTabWorktree,
		fresh = false,
		placeholder = false,
		deferStart = false,
		title?: string,
		device?: string,
		agent?: {
			task?: string;
			opener?: string;
			role?: OrchestrationRoleKey;
			workerRoute?: WorkerRoute;
			/** An agent or a rule opens it, not the person: it stays off the top tab strip until shown (`agentOpened`). */
			background?: boolean;
		},
		formerIds?: string[],
		backend?: IpcAgentBackendId,
		resumeHandle?: unknown,
	): SidecarLike | null {
		const route = agent?.workerRoute ? WorkerRouteSchema.safeParse(agent.workerRoute) : undefined;
		if (route && !route.success) return null;
		return this.#acquire(win, tabId, {
			cwd,
			sessionPath,
			kind,
			worktree,
			fresh,
			placeholder,
			deferStart,
			title,
			device,
			task: agent?.task,
			opener: agent?.opener,
			...(agent?.background ? { agentOpened: true } : {}),
			...(route ? { workerRoute: route.data } : {}),
			...(agent?.role ? { role: agent.role } : {}),
			formerIds,
			...(backend ? { backend } : {}),
			...(resumeHandle === undefined ? {} : { resumeHandle }),
		});
	}

	acquireBotChat(win: ClientWindow, tabId: string, cwd: string, botChat: BotChatSpawn): SidecarLike | null {
		if (isWebWindow(win.webContents.id)) return null;
		const sessionPath = botChat.botChatSessionPath;
		return this.#acquire(win, tabId, { cwd, kind: "agent", fresh: !sessionPath, sessionPath }, botChat);
	}

	/** A second New chat before the dedicated new tab has a file joins that launch instead. */
	pendingBotChat(botId: string, port: number): string | null {
		for (const [tab, handle] of this.#handles) {
			const launch = handle.botChat;
			if (handle.gone || launch?.botChatId !== botId || launch.botChatPort !== port || launch.botChatSessionPath)
				continue;
			const status = handle.sidecar.status;
			if ((status === "starting" || status === "ready") && !this.sessionFileOf(tab)) return tab;
		}
		return null;
	}

	#acquire(
		win: ClientWindow,
		tabId: string,
		params: { cwd: string; sessionPath?: string; device?: string } & Record<string, unknown>,
		botChat?: BotChatSpawn,
	): SidecarLike | null {
		const localFile = params.device ? undefined : params.sessionPath;
		return this.#withAcquire(
			tabId,
			null,
			() => {
				params.win = this.#windowId(win);
				params.tab = tabId;
				const result = this.#call<{ ok: boolean; added: boolean }>("acquire", params);
				if (!result.added) this.#handles.delete(tabId);
				return result.ok ? (this.#live(tabId)?.sidecar ?? null) : null;
			},
			botChat,
			localFile,
		);
	}

	/**
	 * Show in `win` the tab this computer runs for a paired device on `sessionPath` (`sidecar` is its
	 * HostedTabView from LocalHostServices): an entry like a tab of the window's own, but one that only
	 * shows that omp. It owns the session here (F-OWN), so another window's open goes to it, and a window
	 * with no tab yet makes it active. False when the session was deleted.
	 */
	acquireHostedView(win: ClientWindow, tabId: string, sidecar: SidecarLike, sessionPath: string): boolean {
		return this.#withAcquire(tabId, false, () => {
			const winId = this.#windowId(win);
			// Open first: the handle belongs to this acquire, not the seed preceding its first attempt.
			this.#ensureOpen();
			this.#hold(tabId, sidecar, win, undefined, true);
			const shown = this.#call<boolean>("acquireHostedView", {
				win: winId,
				tab: tabId,
				kind: sidecar.kind,
				status: sidecar.status,
				// The device's tab may be mid-turn as this window joins it: its events so far reached nobody here.
				reading: sidecar instanceof HostedTabView ? sidecar.runReading() : null,
				sessionPath,
			});
			if (!shown) this.#handles.delete(tabId);
			return shown;
		});
	}

	/** Whether the tab is a window's view of a tab this computer runs for a paired device (`acquireHostedView`). */
	isHostedView(tabId: string): boolean {
		return this.#call<boolean>("isHostedView", { tab: tabId });
	}

	/**
	 * A paired device opens `sessionPath`, which a window of this computer has open: that tab's omp as the device's
	 * tab's sidecar (a HostedTabView), so one omp serves both. The device's prompts are journaled as `origin`'s and a
	 * transcript page is labelled for it; the first answer to an ask, the device's or a window's, wins; the window's
	 * close ends the view (`VIEW_ENDED_EVENT`). Null when no window's own tab here holds the session.
	 */
	viewForDevice(sessionPath: string, origin: PromptOrigin, hostName: string, ownedTab?: string): HostedTabView | null {
		const tab = ownedTab ?? this.#call<string | null>("viewTarget", { path: sessionPath });
		const handle = tab ? this.#live(tab) : undefined;
		if (!tab || !handle) return null;
		const idOf = (candidate: HostedTabView): number => {
			let id = this.#viewIds.get(candidate);
			if (id === undefined) {
				id = ++this.#nextView;
				this.#viewIds.set(candidate, id);
			}
			return id;
		};
		const view: HostedTabView = new HostedTabView({
			sidecar: handle.sidecar,
			promptOrigin: origin,
			poolRoutesQuestions: true,
			labelTranscript: data => {
				const page = data as { messages?: PromptOriginLabel[] } | undefined;
				if (!page?.messages?.some(message => message.promptFromId !== undefined)) return data;
				return { ...page, messages: localizePromptOrigins(page.messages, origin.deviceId, hostName) };
			},
			start: () => {
				this.#call("ensureStarted", { tab });
			},
			answer: frame => {
				this.#call("deviceAnswer", { tab, frame, view: idOf(view) });
			},
			stopped: () => this.noteStopped(tab),
			cancelWait: () => this.onCancelWait?.(tab),
			cutOff: choice => this.onCutOff?.(tab, choice),
			snapshot: () => this.#call("deviceSnapshot", { tab }),
			subagentLevel: level =>
				this.#call<SubagentSubscriptionLevel>("deviceSubagentLevel", { tab, view: idOf(view), level }),
			leave: left => {
				const id = idOf(left);
				this.#call("deviceViewLeft", { tab, view: id });
				this.#handles.get(tab)?.views.delete(id);
			},
		});
		const id = idOf(view);
		handle.views.set(id, view);
		this.#call("deviceViewAdded", { tab, view: id });
		return view;
	}

	/** Whether the tab holding `sessionPath` runs a turn or compacts: a delete waits for it (session-mutations.ts). */
	sessionRunning(sessionPath: string, device?: string): boolean {
		return this.#call<boolean>("sessionRunning", { path: sessionPath, device });
	}

	/**
	 * The person's Stop of the turn the tab holding `sessionPath` runs, in any window (a delete it refused: "Stop and
	 * delete", session-mutations.ts). Resolves once that tab's run has ended (its `idle` activity, or it went away),
	 * never on a timer; at once when nothing runs there. Rejects `session_running` if the run has not ended after
	 * `STOP_SESSION_WAIT_MS`.
	 */
	stopSession(sessionPath: string, device?: string): Promise<void> {
		return this.#later("stopSession", { path: sessionPath, device });
	}

	stopTabTurns(tab: string): Promise<void> {
		return this.#later("stopSession", { tab });
	}

	/** Switch `tabId`'s execution backend and persist it in the window's layout. */
	/** `true` switched, `false` refused, `"unchanged"` a no-op (R11 P2-9: nothing to commit). */
	setTabBackend(win: ClientWindow, tabId: string, backend: IpcAgentBackendId): boolean | "unchanged" {
		return this.#call<boolean | "unchanged">("setTabBackend", {
			win: this.#windowId(win),
			tab: tabId,
			backend,
		});
	}

	/** Atomically record a verified account/backend/model/subProvider binding on the pool entry. */
	recordTabSelection(
		win: ClientWindow,
		tabId: string,
		selection: {
			accountId: string | null;
			backend: IpcAgentBackendId | null;
			modelId: string | null;
			subProvider: string | null;
			rollback?: boolean;
			failover?: boolean;
			preserveResumeHandle?: boolean;
		},
	): boolean {
		return this.#call<boolean>("recordTabSelection", {
			win: this.#windowId(win),
			tab: tabId,
			accountId: selection.accountId,
			backend: selection.backend,
			modelId: selection.modelId,
			subProvider: selection.subProvider,
			...(selection.rollback ? { rollback: true } : {}),
			...(selection.failover ? { failover: true } : {}),
			...(selection.preserveResumeHandle ? { preserveResumeHandle: true } : {}),
		});
	}

	/**
	 * Show another window's tab in `win` too (multi-viewer: a paired web device opening a session that is already
	 * open). The window gets the tab's light channel at once and its full channel while the tab is visible there; a
	 * window with no tab yet makes it its active one. True when `win` shows the tab now, false when the tab is unknown.
	 */
	attachViewer(win: ClientWindow, tabId: string): boolean {
		return this.#call<boolean>("attachViewer", { win: this.#windowId(win), tab: tabId });
	}

	/**
	 * A viewer window leaves a tab (it closed it there). The sidecar and every other window are untouched; the draft
	 * the window reported stops counting. False when `win` is not a viewer of the tab (its owner closes it with `releaseTab`).
	 */
	detachViewer(win: ClientWindow, tabId: string): boolean {
		return this.#call<boolean>("detachViewer", { win: this.#windowId(win), tab: tabId });
	}

	/** Whether another window views the tab (multi-viewer). */
	isShared(tabId: string): boolean {
		return this.#call<boolean>("isShared", { tab: tabId });
	}

	/** A window last reported a non-empty composer draft for the tab (`noteDraft`). */
	hasDraft(tabId: string): boolean {
		return this.#call<boolean>("hasDraft", { tab: tabId });
	}

	/**
	 * A window reports whether its composer draft for the tab is empty (`DRAFT_COMMANDS`). Every window
	 * showing the tab has its own draft, so the tab's omp hears "empty" only once all of them are; the
	 * return value is what to send it. With one window that is its own report.
	 */
	noteDraft(tabId: string, winId: number, command: DraftCommand, empty: boolean): boolean {
		return this.#call<boolean>("noteDraft", { tab: tabId, win: winId, command, empty });
	}

	/**
	 * A window sets the tab's subagent stream level. The tab's omp holds one level, while every window that
	 * shows the tab (a work map open on the phone, none on the desktop) has its own: the omp is told the
	 * highest of them, so one window closing its map never drops another's event stream.
	 */
	noteSubagentLevel(tabId: string, winId: number, level: SubagentSubscriptionLevel): SubagentSubscriptionLevel {
		return this.#call<SubagentSubscriptionLevel>("noteSubagentLevel", { tab: tabId, win: winId, level });
	}

	/**
	 * A window toggled a composer mode (prewalk, agents pause, goal, fast/slow): most have no stock event, so the
	 * other windows that show the tab are told with a `config_update {modes: true}` frame and re-read them.
	 */
	noteModeChanged(tabId: string, exceptWinId: number): void {
		this.#call("noteModeChanged", { tab: tabId, win: exceptWinId });
	}

	/**
	 * A session renamed on disk while its tab holds no live omp (asleep): the tab entry, its strip and every
	 * window's session title learn the name now. A live omp's rename reports itself (`Sidecar`).
	 */
	noteSessionName(tabId: string, title: string): void {
		this.#call("noteSessionName", { tab: tabId, title });
	}

	/** Every live sidecar, across windows (account changes reach all tabs). */
	allSidecars(): SidecarLike[] {
		return this.#call<string[]>("tabIds").flatMap(tab => {
			const sidecar = this.#live(tab)?.sidecar;
			return sidecar ? [sidecar] : [];
		});
	}

	/** The window that owns a tab (not a viewer's); null for an unknown tab. */
	windowOfTab(tabId: string): ClientWindow | null {
		const id = this.#call<number | null>("windowOfTab", { tab: tabId });
		return id === null ? null : (this.#windows.get(id) ?? null);
	}

	/** The windows that show a tab: its owner, then its viewers (a paired phone's page viewing it). */
	windowsShowingTab(tabId: string): ClientWindow[] {
		return this.#call<number[]>("windowsShowingTab", { tab: tabId }).flatMap(id => {
			const win = this.#windows.get(id);
			return win ? [win] : [];
		});
	}

	/** Every window that owns a live tab, in tab acquisition order (the control tools' app-wide session list). */
	tabWindows(): ClientWindow[] {
		return this.#call<number[]>("tabWindows").flatMap(id => {
			const win = this.#windows.get(id);
			return win ? [win] : [];
		});
	}

	/**
	 * `tabWindows`, then each window's `tabsForWindow` and `openRequests`, with each tab's `tabFacts`,
	 * `formerTabIds`, `hasDraft` and `windowOfTab`: the control tools' snapshot in one wait of main's thread, which
	 * rebuilds it on every answer and push to the core, instead of several per tab.
	 */
	controlTabs(): ControlWindowTabs[] {
		type Row = IpcTabInfo & {
			control: Omit<ControlTabInfo, keyof IpcTabInfo | "owner"> & { owner: number | null };
		};
		return this.#call<{ win: number; tabs: Row[]; asks: IpcOpenExtensionRequest[] }[]>("controlTabs").flatMap(
			({ win: id, tabs, asks }) => {
				const win = this.#windows.get(id);
				// A tray task can keep a local lane after its window disappears. The pool owns its identity.
				if (!win || win.isDestroyed()) {
					tabs = tabs.filter(row => !isWebWindow(id) && !row.device && this.sidecarOf(row.tabId)?.processAlive);
				}
				return [
					{
						windowId: id,
						asks,
						tabs: tabs.map(({ control: { owner, ...control }, ...info }) => ({
							...info,
							...control,
							sessionMoved: control.sessionMoved || this.#moves.has(info.tabId),
							owner: owner === null ? null : (this.#windows.get(owner) ?? null),
						})),
					},
				];
			},
		);
	}

	/**
	 * omp on this computer was updated: every local tab moves to it (the core's `pool/rules.rs`).
	 * Idle tabs restart now on their session file; a tab in a turn, or whose relaunch continuation is still owed
	 * (`continuationOwed`), restarts when that ends. Returns how many tabs still wait. Tabs on paired hosts are the
	 * host's; a hosted view's omp is the device tab's.
	 */
	restartOnNewOmp(): number {
		return this.#call<number>("restartOnNewOmp");
	}

	/** The tab's relaunch continuation ended: a restart for the new omp that waited on it runs now (one tick later). */
	ompRestartIfWaiting(tabId: string): void {
		if (this.continuationOwed?.(tabId) === true) return;
		this.#call("ompRestartIfWaiting", { tab: tabId });
	}

	/**
	 * Every local tab's working directory, distinct, in order (asleep tabs included: they load plugins on wake).
	 * A hosted view's folder is LocalHostServices' to list.
	 */
	workspaceDirs(): string[] {
		return this.#call<string[]>("workspaceDirs");
	}

	/**
	 * An extension update landed on this computer (extension-reload.ts). Idle ready tabs apply it now,
	 * a tab in a turn when it ends. Returns how many tabs still wait. Tabs on paired hosts are the host's, and a
	 * hosted view's omp gets it as the device's tab (LocalHostServices).
	 */
	applyExtensionUpdate(plan: ExtensionApplyPlan): number {
		return this.#call<number>("applyExtensionUpdate", { plan });
	}

	// ---- which tabs wait on one provider together (pool/model_wait.rs) ---------------------------------------------

	/**
	 * A batch of a tab this computer runs outside the pool (a tab it hosts for a paired device, `hosted:<resumeId>`).
	 * The pool reads its own tabs' batches as it pages them; of these it reads only what ends or starts a wait.
	 */
	modelWaitObserve(key: string, events: readonly AgentSessionEvent[]): void {
		const read = events.filter(event => MODEL_WAIT_EVENTS.has(event.type)).map(modelWaitFrame);
		if (read.length > 0) this.#call("modelWaitObserve", { key, events: read });
	}

	/** A tab this computer ran outside the pool went away. */
	modelWaitForget(key: string): void {
		this.#call("modelWaitForget", { key });
	}

	/** A paired host's own per-provider count of its waiting sessions (`undefined`: none, or the host is gone). */
	modelWaitHostCounts(deviceId: string, counts: Record<string, number> | undefined): void {
		this.#call("modelWaitHostCounts", { scope: deviceId, counts: counts ?? null });
	}

	/** This computer's own waiting sessions per provider (the count a device using it as host shows). */
	modelWaitLocal(): Record<string, number> {
		return this.#call<Record<string, number>>("modelWaitLocal");
	}

	/** Resolves via the ACTIVE tab, so every existing ipc.ts handler keeps working unchanged. */
	sidecarForWindow(win: ClientWindow): SidecarLike | null {
		const tab = this.#call<string | null>("tabForWindow", { win: this.#windowId(win) });
		return tab ? (this.#live(tab)?.sidecar ?? null) : null;
	}

	/** The sidecar of one specific tab, scoped to the window that owns it. */
	sidecarForTab(win: ClientWindow, tabId: string): SidecarLike | null {
		const tab = this.#call<string | null>("tabForWindowTab", { win: this.#windowId(win), tab: tabId });
		return tab ? (this.#live(tab)?.sidecar ?? null) : null;
	}

	/**
	 * One tab of `win` — `tabId`, or the window's active tab when omitted — with the device it runs on, so a handler
	 * can route a remote tab to its host, its owner window's id (`winId`), which keys what the tab owns on this
	 * machine (its terminals) whichever window asks, and the session file it is on or opening (null for a fresh tab).
	 */
	tabTarget(
		win: ClientWindow,
		tabId?: string,
	): {
		tabId: string;
		sidecar: SidecarLike;
		device: string | undefined;
		winId: number;
		sessionFile: string | null;
	} | null {
		const target = this.#call<{ tabId: string; device?: string; winId: number; sessionFile: string | null } | null>(
			"tabTarget",
			{ win: this.#windowId(win), tab: tabId },
		);
		const sidecar = target ? this.#live(target.tabId)?.sidecar : undefined;
		return target && sidecar ? { ...target, sidecar, device: target.device } : null;
	}

	/**
	 * Send a command to the ready tab attached to `sessionPath`, mid-run or not —
	 * for mutations stock applies safely during a run (rename). Null until the
	 * owner's process is ready.
	 */
	commandForSession(sessionPath: string, command: RpcCommand, device?: string): Promise<RpcResponse | null> {
		return this.#later("commandForSession", { path: sessionPath, command, device });
	}

	/**
	 * The session is being deleted: close the tab holding it, as a closed tab goes, and resolve once no omp of this
	 * computer has the file open (the owner's, or the one a tab the user just closed ran). The owner's window hears the
	 * tab is gone (`TAB_LIST_CHANGED` `closed`) and drops it like its own close. False, with nothing closed, while the
	 * owner's run or compaction is in flight.
	 */
	closeSessionTab(sessionPath: string, device?: string): Promise<boolean> {
		return this.#later("closeSessionTab", { path: sessionPath, device });
	}

	/**
	 * Resolves once the omp of a tab released a moment ago has exited (at once when none is exiting, and for a tab of a
	 * paired device, whose omp is not a process here). A closed tab leaves the lists before its process is gone, and on
	 * Windows that process keeps its working folder from being removed until it is.
	 */
	whenTabExited(tabId: string): Promise<void> {
		return this.#exitingTabs.get(tabId) ?? Promise.resolve();
	}

	/**
	 * Resolves once any recently closed tab's omp for `sessionPath` has exited (at once when none is exiting),
	 * bounded by `timeoutMs` so a wedged child process can never hang a reopen indefinitely. Propagates any
	 * exit-wait rejection that lands before `timeoutMs` and never leaves an unhandled rejection behind.
	 */
	whenSessionExited(sessionPath: string, device?: string, timeoutMs = 5_000): Promise<void> {
		const key = device ? `${device}\0${sessionPath}` : sessionPath;
		const pending = this.#findExiting(key);
		if (!pending) return Promise.resolve();
		if (timeoutMs <= 0) return pending;
		return new Promise<void>((resolve, reject) => {
			let settled = false;
			const timer = setTimeout(() => {
				if (settled) return;
				settled = true;
				resolve();
			}, timeoutMs);
			timer.unref?.();
			pending.then(
				() => {
					clearTimeout(timer);
					if (settled) return;
					settled = true;
					resolve();
				},
				error => {
					clearTimeout(timer);
					if (settled) return;
					settled = true;
					reject(error);
				},
			);
		});
	}

	/**
	 * Main's own release of a tab no window asked to close: `releaseTabWhenExited` (Autopilot's `release`, worktree
	 * finalize) and a dormant Bots tab (`bot-chat-tab.ts`). A window's close goes through the core's `tab:close`, an
	 * agent's through `tabs.agentClose`.
	 */
	releaseTab(tabId: string): boolean {
		return this.#call<boolean>("releaseTab", { tab: tabId });
	}

	/** What `target`'s live connections report of `tabId`'s Files edits (the core's web router keeps them). */
	fileEdits(target: FileEditTarget, tabId: string): FileEdits {
		return this.#call<FileEdits>("fileEdits", { ...target, tab: tabId });
	}

	/** Release one tab like `releaseTab`; resolves once its omp process has exited. */
	releaseTabWhenExited(tabId: string): Promise<void> {
		return this.releaseTab(tabId) ? this.whenTabExited(tabId) : Promise.resolve();
	}

	/**
	 * Tell `win` that main closed its tab `tabId` (already released): the window drops it as it drops a tab whose session
	 * was deleted (`TAB_LIST_CHANGED` `closed`), and a page that was not connected finds it gone at its next resync.
	 */
	announceClosed(win: ClientWindow, tabId: string): void {
		this.#call("announceClosed", { win: this.#windowId(win), tab: tabId });
	}

	/**
	 * Bind a worktree `worktree.onStart` created to a tab that is still starting (it restarts there next). Pushes
	 * TAB_STATUS so the chip shows it. False when the tab is gone.
	 */
	bindWorktree(tabId: string, worktree: IpcTabWorktree): boolean {
		return this.#call<boolean>("bindWorktree", {
			tab: tabId,
			worktree,
			ownsWorktree: this.worktreeLifecycle?.owns(tabId),
		});
	}

	/** A tab's sidecar, any window (main-side flows that start from a tab id). */
	sidecarOf(tabId: string): SidecarLike | null {
		return this.#live(tabId)?.sidecar ?? null;
	}

	/**
	 * The tab/window currently attached to `sessionPath`, null when free (F-OWN). SPAWN_TAB and SESSION_OPEN_NEW_WINDOW
	 * consult this before spawning a second sidecar for the same file.
	 */
	sessionOwner(sessionPath: string, device?: string): IpcSessionOwner | null {
		return this.#call<IpcSessionOwner | null>("sessionOwner", { path: sessionPath, device });
	}

	/**
	 * Whether the owner tab of `sessionPath` has a process holding that session in memory. `asleep` (restored but never
	 * shown), `exited` and `error` have no process at all, so the file on disk is the entire session: a rename must go
	 * to the filesystem instead of a `set_session_name` with nobody to answer it. `starting` counts as live: that
	 * spawn is about to read the file. A child that is still running always counts, whatever the status says: a failed
	 * health check reports `error` over a live process that still holds the file.
	 */
	sessionOwnerIsLive(sessionPath: string, device?: string): boolean {
		return this.#call<boolean>("sessionOwnerIsLive", { path: sessionPath, device });
	}

	/**
	 * The owner BLOCKING `tabId`'s attach to `sessionPath` — the file's current owner when it is a different tab, else
	 * null (unowned, or owned by the issuer itself, which re-attaches freely). An untracked issuer (null tabId) is
	 * blocked by any owner: refusing is the safe direction there. F-OWN's refuse-or-focus decision point for the
	 * switch_session passthrough. The path is on the issuer's device.
	 */
	foreignSessionOwner(tabId: string | null, sessionPath: string): IpcSessionOwner | null {
		return this.#call<IpcSessionOwner | null>("foreignSessionOwner", { tab: tabId, path: sessionPath });
	}

	/**
	 * Record the session file a tab's sidecar is attached to. ipc.ts reports this from the RPC passthrough
	 * (switch_session success, get_state — the only main-observable carriers of the file path; session_info_update
	 * itself carries just the id). Null unregisters (fresh unsaved session).
	 */
	noteSessionFile(tabId: string, sessionFile: string | null): void {
		this.#call("noteSessionFile", { tab: tabId, file: sessionFile });
	}

	/**
	 * Re-root a tab to its live session's cwd. `switch_session` re-roots the agent with no main-observable event, so the
	 * chip and every `sidecar.cwd` consumer stay frozen at the spawn cwd until this is called — the RPC passthrough
	 * reports the post-switch cwd (get_state) here. Pushes TAB_STATUS when the cwd changed so the renderer's chip tracks
	 * the move. Returns true when the cwd changed (ipc.ts gates the window-record sync).
	 */
	adoptSessionCwd(tabId: string, cwd: string): boolean {
		return this.#call<boolean>("adoptSessionCwd", { tab: tabId, cwd });
	}

	/**
	 * Route a renderer side-channel response to the sidecar that RAISED the request (F-UI-ORIGIN), tracked by request id
	 * at forward time — not the window's active tab, which may have changed while the dialog was open. The response
	 * consumes the route once the sidecar took it: a paired host's tab that could not deliver it (the link down, or
	 * dropped while the answer was on its way, or the host refused it) rejects, the route and the open request stay and
	 * the card can be answered again. False when the id is unknown — the caller falls back to the active tab's sidecar.
	 *
	 * A shared tab's ask (multi-viewer) takes the first answer: `responder`'s closes the other windows' cards through a
	 * synthetic `cancel`, and an answer from another window after it is refused (`already_answered`), even while the
	 * first is still on its way.
	 */
	routeSideChannel(
		id: string,
		frame: object,
		tabId?: string,
		responder?: ClientWindow,
		claim?: number,
		submitted = false,
	): Promise<boolean> {
		return this.#later("routeSideChannel", {
			id,
			frame,
			tab: tabId,
			responder: responder ? this.#windowId(responder) : undefined,
			answerBot: answeringBot.get(frame),
			submitted,
			...(claim === undefined ? {} : { claim }),
		});
	}

	/**
	 * An agent's answer takes a question before its attachments go in (`TargetAnswer`): every other answer to it (the
	 * person's card, another agent, a device viewing the tab) is refused as `being_answered` until it lands or the claim
	 * is released. The rule lives in the core's pool (`pool/claims.rs`); these are its calls. Null: not open, or taken.
	 */
	claimRequest(tabId: string, requestId: string): number | null {
		return this.#call<number | null>("claimRequest", { tab: tabId, id: requestId });
	}

	/** Give a claimed question back unanswered. */
	releaseRequest(requestId: string, claim: number): void {
		this.#call("releaseRequest", { id: requestId, claim });
	}

	/** Whether `requestId` is a question `tabId`'s omp still waits on. */
	isRequestOpen(tabId: string, requestId: string): boolean {
		return this.#call<boolean>("isRequestOpen", { tab: tabId, id: requestId });
	}

	delegatedPrompt(tabId: string, text: string, revoke = false): void {
		this.#call("delegatedPrompt", { tab: tabId, text, revoke });
	}

	/**
	 * Where agent control sent a held question (`askHeld`): no `chat`, to the owner's windows as any other ask; a bot
	 * chat's id, kept off them for that bot; with `escalate`, shown in that chat's windows, whose answer goes to the
	 * asking tab. False when it is not open or not held.
	 */
	routeAsk(tabId: string, requestId: string, chat?: string, escalate = false): boolean {
		return this.#call<boolean>("routeAsk", { tab: tabId, id: requestId, ...(chat ? { chat, escalate } : {}) });
	}

	/** Throws `being_answered` when an agent's answer holds the question and `claim` is not its own. */
	guardAsk(requestId: string, claim?: number): void {
		this.#call("guardAsk", { id: requestId, ...(claim === undefined ? {} : { claim }) });
	}

	/** An answer with attachments is one claimed step in this main (`TargetAnswer`), here for this pool's tabs. */
	readonly targetAnswer: TargetAnswer = new TargetAnswer({
		askOpen: (tabId, id) => this.isRequestOpen(tabId, id),
		claim: (tabId, id) => this.claimRequest(tabId, id),
		release: (id, claim) => this.releaseRequest(id, claim),
		route: (tabId, id, response, claim) => this.routeSideChannel(id, response, tabId, undefined, claim),
	});

	/**
	 * Each of this window's tabs' status texts, widgets and title, for a page that loaded after they were
	 * sent: no later frame repeats them.
	 */
	extensionUiState(win: ClientWindow): IpcOpenExtensionRequest[] {
		return this.#call<IpcOpenExtensionRequest[]>("extensionUiState", { win: this.#windowId(win) });
	}

	/** The asks and approvals this window's tabs still wait on, for a page that loaded after they were raised. */
	openRequests(win: ClientWindow): IpcOpenExtensionRequest[] {
		return this.#call<IpcOpenExtensionRequest[]>("openRequests", { win: this.#windowId(win) });
	}

	/** The window's active tab id (null when the window has no tabs). */
	activeTabForWindow(win: ClientWindow): string | null {
		return this.#call<string | null>("activeTabForWindow", { win: this.#windowId(win) });
	}

	/**
	 * The window missed pushes (a paired page that could not resume its connection, or whose stream was dropped
	 * while hidden): the next `message_update` of each of its tabs goes out whole again, so a reply that streams on
	 * carries the text the page missed instead of deltas glued after a gap.
	 */
	resnapshotWindow(win: ClientWindow): void {
		this.#call("resnapshot", { win: this.#windowId(win) });
	}

	/** The window's tabs in acquisition order, each with the `botChatId` the core's pool keeps (`tab_status`). */
	tabsForWindow(win: ClientWindow): IpcTabInfo[] {
		return this.#call<IpcTabInfo[]>("tabsForWindow", { win: this.#windowId(win) });
	}

	/**
	 * The inputs of the resume rules (turn-resume.ts): what each tab is doing and why it may continue.
	 * A hosted view's turn is the device tab's, which LocalHostServices reports.
	 */
	resumeFacts(): ResumeFact[] {
		const facts =
			this.#call<
				Array<
					Omit<ResumeFact, "retry" | "lastRun"> & {
						retry?: { errorMessage: string; id: number };
						lastRun?: IpcTabRunOutcome & { id: number };
					}
				>
			>("resumeFacts");
		const retrying = new Set<string>();
		const ended = new Set<string>();
		const out = facts.map(({ retry, lastRun, ...fact }): ResumeFact => {
			const wired: ResumeFact = fact;
			if (retry) {
				retrying.add(fact.tabId);
				// One object per `auto_retry_start`: the resume rules count the retries they took over by identity.
				let kept = this.#retries.get(fact.tabId);
				if (kept?.id !== retry.id) {
					kept = { id: retry.id, retry: { errorMessage: retry.errorMessage } };
					this.#retries.set(fact.tabId, kept);
				}
				wired.retry = kept.retry;
			}
			if (lastRun) {
				ended.add(fact.tabId);
				// One object per finished run: the rules judge an outcome once and hold work for the failure they saw,
				// by identity, so a fresh parse of the same outcome must read as the same one.
				let kept = this.#outcomes.get(fact.tabId);
				if (kept?.id !== lastRun.id) {
					kept = lastRun;
					this.#outcomes.set(fact.tabId, kept);
				}
				wired.lastRun = kept;
			}
			return wired;
		});
		for (const tab of [...this.#retries.keys()]) if (!retrying.has(tab)) this.#retries.delete(tab);
		for (const tab of [...this.#outcomes.keys()]) if (!ended.has(tab)) this.#outcomes.delete(tab);
		return out;
	}

	/**
	 * The sessions this computer's windows run, for the one summary builder (session-summaries.ts). A tab on a paired
	 * host and a view of a device's tab here are left out: the host, and this computer's own tabs it runs for devices,
	 * say those.
	 */
	ownerLanes() {
		return this.#call<
			Array<{
				tabId: string;
				ownerRef: string;
				stamp: number;
				sessionPath?: string;
				journalId?: string;
				openedBySession?: string | null;
				cwd: string;
				kind: "agent" | "chat";
				title?: string;
				status: string;
				backend?: IpcAgentBackendId;
			}>
		>("ownerLanes");
	}

	summarySources(): SummarySource[] {
		const sources =
			this.#call<Array<{ tabId: string; ask: "approval" | "input" | null; requests?: SummaryRequest[] }>>(
				"summarySources",
			);
		const read = { sources, facts: null as Map<string, CoreSummaryFacts | null> | null };
		return sources.flatMap(({ tabId, requests }) => {
			const sidecar = this.#live(tabId)?.sidecar;
			if (!sidecar) return [];
			return [
				{
					sidecar,
					facts: (): SummaryFacts | null => {
						const facts = this.#summaryFacts(read).get(tabId) ?? null;
						return facts
							? {
									...facts,
									sessionPath: facts.sessionPath ?? unsavedSessionKey(tabId),
									...(requests && { requests }),
								}
							: null;
					},
				},
			];
		});
	}

	/**
	 * The facts of every source of one `summarySources`, read in one call when the summary builder asks for the first
	 * of them, and kept until anything could change them: the next call of the pool, anything the core tells main, or
	 * the end of this tick. The builder reads every source in one go; a read per tab was most of main's waits on the
	 * hub (9 500 a minute with 20 tabs).
	 */
	#summaryFacts(read: {
		sources: Array<{ tabId: string; ask: "approval" | "input" | null }>;
		facts: Map<string, CoreSummaryFacts | null> | null;
	}): Map<string, CoreSummaryFacts | null> {
		if (read.facts && this.#summaryRead === read) return read.facts;
		const answers = this.#call<Array<CoreSummaryFacts | null>>("summaryFactsAll", {
			sources: read.sources.map(({ tabId, ask }) => ({ tab: tabId, ask })),
		});
		read.facts = new Map(read.sources.map(({ tabId }, index) => [tabId, answers[index] ?? null]));
		this.#summaryRead = read;
		queueMicrotask(() => {
			if (this.#summaryRead === read) this.#summaryRead = null;
		});
		return read.facts;
	}

	/**
	 * Who opened what in this computer's windows (`setTabOpener`): child session file → its opener's file, for the
	 * devices paired to it (`LocalHostServices` `sessions.list`). A tab on a paired host and a view of a device's tab
	 * here are left out, as in `summarySources`.
	 */
	sessionOpeners(): Map<string, string> {
		return new Map(this.#call<Array<[string, string]>>("sessionOpeners"));
	}

	/**
	 * The tabs of this computer's windows that run on a paired device and that a session of this computer opened, for
	 * every other view of its sessions (its other windows, its phone pages, the devices paired to it): each nests the
	 * child under its opener as the window holding the tab does. A tab a session on a paired host opened is that
	 * host's, and a view of a device's tab here is left out.
	 */
	remoteOpenedTabs(): RemoteOpenedTab[] {
		return this.#call<RemoteOpenedTab[]>("remoteOpenedTabs");
	}

	/**
	 * The session files this computer's windows' tabs hold (a phone page's included), for the devices paired to it: such
	 * a session stays a row of its own on their list of this computer, as in its own sidebar. Left out as in
	 * `sessionOpeners`.
	 */
	windowSessionFiles(): Set<string> {
		return new Set(this.#call<string[]>("windowSessionFiles"));
	}

	/**
	 * The worktree each of this computer's own tabs is bound to, for the sidebar project list: where git cannot yet
	 * read a folder's branch (a worktree being made), the tab's binding names it.
	 */
	worktreeBindings(): Array<{ path: string; branch: string; baseCwd: string }> {
		return this.#call("worktreeBindings");
	}

	/** The session file a live tab shows, if it has one yet. */
	sessionFileOf(tabId: string): string | undefined {
		return this.#call<string | null>("sessionFileOf", { tab: tabId }) ?? undefined;
	}

	/** The user pressed Stop on this tab's run. */
	noteStopped(tabId: string): void {
		this.#call("noteStopped", { tab: tabId });
	}

	/**
	 * Whether a tab holds a new session nobody has written to yet (`IpcTabInfo.unstarted`). A `new_session` reset
	 * makes it one again; the person's first prompt or shell command ends it (a run's `agent_start` does too).
	 */
	noteUnstarted(tabId: string, unstarted: boolean): void {
		this.#call("noteUnstarted", { tab: tabId, unstarted });
	}

	/** The user is changing which session or branch this tab shows (`TOUCH_COMMANDS`): a scheduled retry no longer applies. */
	noteTouched(tabId: string): void {
		this.#call("noteTouched", { tab: tabId });
	}

	/** The person sent this tab a prompt of their own (`personsPrompt`): a run it starts is theirs, never a continuation's. */
	notePrompted(tabId: string): void {
		this.#call("notePrompted", { tab: tabId });
	}

	/** Mark an in-flight prompt submission before `agent_start` fires; returns a two-phase per-token guard. */
	beginPendingStart(tabId: string): PendingStartGuard {
		const token = this.#call<number | null>("pendingStart", { tab: tabId, active: true });
		if (typeof token !== "number") return { dispatch: () => {}, cancel: () => {} };
		let dispatched = false;
		let done = false;
		return {
			dispatch: requestId => {
				if (done || dispatched) return;
				dispatched = true;
				this.#call("pendingStart", { tab: tabId, dispatch: true, token, ...(requestId ? { requestId } : {}) });
			},
			cancel: error => {
				if (done) return;
				if (dispatched && error instanceof RpcTimeoutError) return;
				done = true;
				this.#call("pendingStart", { tab: tabId, active: false, token });
			},
		};
	}

	/** A command that may move this tab (`TOUCH_COMMANDS`) goes out; call the result once its answer was counted (`trackMove`). */
	beginMove(tabId: string): () => void {
		// A continuation whose check found no move on its way and whose command the core already wrote is sent first
		// (formal/turn-resume P9 `NoSendWhileMoveInFlight`, CORRESPONDENCE A18): the move's command goes after it.
		this.#hub.barrier();
		return this.#moves.begin(tabId);
	}

	/** Resolves once no move of the tab is on its way (turn-resume.ts: a continuation judges `touched` only then). */
	movesSettled(tabId: string): Promise<void> {
		return this.#moves.settled(tabId);
	}

	/**
	 * A provider sign-in (`login`) started on, or answered from, this tab. When the last one answers,
	 * a page that took the sign-in over after a reload (`IpcSignIn.active`) is told it is over.
	 */
	noteSignIn(tabId: string, active: boolean, login?: { providerId: string; error?: string | null }): void {
		this.#call("noteSignIn", { tab: tabId, active, login });
	}

	signInActive(tabId: string): boolean {
		return this.#call<boolean>("signInActive", { tab: tabId });
	}

	/** Show or clear the tab's "waiting for the internet connection" state. */
	setAwaitingConnection(tabId: string, awaiting: boolean): void {
		this.#call("setAwaitingConnection", { tab: tabId, awaiting });
	}

	/** Show or clear the tab's calm "continuing where it left off" row (a relaunch's resume). */
	setResuming(tabId: string, resuming: boolean): void {
		this.#call("setResuming", { tab: tabId, resuming });
	}

	/** Show (or with `undefined` clear) a tab's cut-off row: its turn waits for the person's Continue or Dismiss. */
	setCutOff(tabId: string, cutOff: IpcCutOff | undefined): void {
		this.#call("setCutOff", { tab: tabId, cutOff: cutOff ?? null });
	}

	/**
	 * Which tab a relaunch continues first: 0 the window's focused tab, 1 another pane of its split, 2 the rest, so the
	 * work the user is looking at starts before the background tabs compete for the same spawns.
	 */
	resumeRank(tabId: string): number {
		return this.#call<number>("resumeRank", { tab: tabId });
	}

	/** Show (or with `undefined` clear) the tab's scheduled retry (turn-resume.ts). */
	setScheduledRetry(tabId: string, retry: IpcScheduledRetry | undefined): void {
		this.#call("setScheduledRetry", { tab: tabId, retry });
	}

	/** Spawn a deferred tab's process now (a background tab a relaunch must resume); the sidecar, or null for an unknown tab. */
	startTab(tabId: string): SidecarLike | null {
		return this.#call<boolean>("startTab", { tab: tabId }) ? (this.#live(tabId)?.sidecar ?? null) : null;
	}

	/**
	 * Close the tabs on `device` (undefined: this computer's own) that a relaunch restored and nobody has shown since
	 * (`asleep`: no omp, here or on the host) whose folder is in `folders`, as a deleted session's tab closes; the ids
	 * closed. Fed the finished worktrees of that computer's project list (`finishedWorktreeFolders`): such a session
	 * never comes back through a tab nobody uses (the user's report, 29 Oct 2026).
	 */
	closeAsleepTabsIn(device: string | undefined, folders: ReadonlySet<string>): string[] {
		return this.#call<string[]>("closeAsleepTabsIn", { device, folders: [...folders] });
	}

	/**
	 * The tab here that shows paired host `host`'s run on `sessionFile` (its `host.autopilotNotice`), in `resumeFacts`
	 * order and never a hosted view; null when none does (autopilot-notice-route.ts).
	 */
	hostNoticeTab(host: string, sessionFile: string): string | null {
		return this.#call<string | null>("hostNoticeTab", { host, sessionFile });
	}

	/** The session files the tabs here hold on paired host `device`: what `sessions.deleted` asks that host about. */
	deviceSessionFiles(device: string): string[] {
		return this.#call<string[]>("deviceSessionFiles", { device });
	}

	/**
	 * Paired host `device` deleted these sessions (`host.sessionsDeleted`, or its `sessions.deleted` answer as the link
	 * came up): every tab here on one closes as a delete's does, asleep, ready or running (a running one stops as
	 * closing a tab does), the tombstones are recorded under that host so no restore brings them back; the ids closed.
	 * `backend`: the backend whose native session ids the paths are; its tombstones then block only that backend's.
	 */
	closeHostDeletedSessions(device: string, sessionPaths: readonly string[], backend?: IpcAgentBackendId): string[] {
		return this.#call<string[]>("closeHostDeletedSessions", {
			device,
			paths: sessionPaths,
			...(backend ? { backend } : {}),
		});
	}

	/** Name a tab after it exists (a relaunched one, from its saved session); a new tab gets its task in `acquire`. */
	setTabTask(tabId: string, task: string): void {
		this.#call("setTabTask", { tab: tabId, task });
	}

	/** The ids a tab had in earlier launches while it still holds the session they named (newest first). */
	formerTabIds(tabId: string): readonly string[] {
		return this.#call<string[]>("formerTabIds", { tab: tabId });
	}

	/**
	 * Record that `openerTabId`'s agent opened `tabId` (`momo_session_open`): the windows nest the session under
	 * its opener, and the layout keeps the opener's session file so the family survives a relaunch.
	 */
	setTabOpener(tabId: string, openerTabId: string | null): void {
		this.#call("setTabOpener", { tab: tabId, opener: openerTabId });
	}

	/** The tab on this computer attached to `sessionPath`, if any. */
	tabForSession(sessionPath: string): string | null {
		return this.#call<string | null>("tabForSession", { path: sessionPath });
	}

	/** What every live tab is doing right now — the ⌘Q guard's inventory (a hosted view's turn is the host role's). */
	tabInventory(): WindowTabFact[] {
		return this.#call<WindowTabFact[]>("tabInventory");
	}

	/** The tabs whose omp runs on this computer, for idle release: pid, title, whether it is quiet. */
	memoryTabs(): Array<{
		cwd?: string;
		sessionPath?: string;
		alive?: boolean;
		botChatId?: string;
		tabId: string;
		pid?: number;
		/** The lane its sidecar runs now (`SidecarManager.laneTab`). */
		laneTab?: string;
		label: string;
		quiet: boolean;
		/** The backend running it; absent: omp. */
		backend?: IpcAgentBackendId;
		/** Its backend can sleep and wake (`AgentAdapter::hibernate`). */
		supportsHibernation: boolean;
		resumeHandle?: unknown;
	}> {
		return this.#call<ReturnType<SidecarPool["memoryTabs"]>>("memoryTabs");
	}

	/**
	 * Give a quiet tab's omp back while memory is short (`idle-release.ts`): checked again, then stock's own settle
	 * predicate (`isSettled`: idle, nothing queued, no background job or delivery that could wake it), then once more
	 * after that answer. Resolves whether it went asleep.
	 */
	/**
	 * The person's Sleep workspace: every tab of this computer whose folder is `path` or inside it goes asleep by the
	 * same checks as `releaseIdle`, each waking on its session when shown or messaged; a shown, working or asked tab,
	 * or one whose backend cannot sleep, stays and the answer says why.
	 */
	async sleepWorkspace(path: string): Promise<{
		kind: "slept";
		slept: Array<{ tabId: string; label: string }>;
		kept: Array<{ tabId: string; label: string; reason: string }>;
	}> {
		const answer = await this.#later<{
			slept: Array<{ tabId: string; label: string }>;
			kept: Array<{ tabId: string; label: string; reason: string }>;
		}>("sleepWorkspace", { path });
		return { kind: "slept", ...answer };
	}

	releaseIdle(tabId: string): Promise<boolean> {
		return this.#later("releaseIdle", { tab: tabId });
	}

	/**
	 * Serializable layout for the window, excluding transient run/status data. A paired device's window also names
	 * the stored sessions it views (another window owns them): after a relaunch it views them again (`restoreLayout`).
	 */
	tabLayoutForWindow(win: ClientWindow): PersistedTabLayout | null {
		return this.#call<PersistedTabLayout | null>("tabLayoutForWindow", { win: this.#windowId(win) });
	}

	desktopLayoutsToSave(
		windows: readonly ClientWindow[],
		quitApproved: boolean,
		stored: PersistedTabLayout[] | null,
	): PersistedTabLayout[] | null {
		return this.#call("desktopLayoutsToSave", {
			windows: windows.map(win => this.#windowId(win)),
			quitApproved,
			stored,
		});
	}

	/**
	 * Recreate saved tabs with fresh runtime ids, then restore their active index. Every tab is acquired with
	 * `deferStart`: only the panes the view ends up showing get a process, so a restored ten-tab session costs one
	 * sidecar instead of ten.
	 */
	restoreLayout(win: ClientWindow, layout: PersistedTabLayout): number {
		return this.#call<number>("restoreLayout", { win: this.#windowId(win), layout });
	}

	disposeAll(): void {
		this.#call("disposeAll");
	}
}
