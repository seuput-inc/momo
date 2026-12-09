/**
 * Registers all IPC handlers and wires sidecar events to renderer windows.
 *
 * A tab on a paired host (`device`) runs its omp there, so every handler
 * that reads or writes the machine running omp — sessions, workspace files,
 * launch profiles, project switches, and the models.yml providers, stats and
 * benchmarks Settings/Usage/Stats show (machine-services.ts) — goes to that
 * host through RemoteDevices. Native open/reveal of a host path is refused
 * (`remote_path_native`): this machine cannot see that disk.
 */

import { promises as fsp, mkdirSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { app, BrowserWindow, dialog, Notification, screen, shell } from "electron";
import { AUTO_TITLE_EVOLVE_PREF, AUTO_TITLE_PREF } from "../../resources/gui-bridge/modes/auto-title-contracts";
import { DELEGATION_PREF, isDelegationMode } from "../../resources/gui-bridge/modes/delegation-contracts";
import { JUDGE_ASSIST_PREF, judgeAssistEnabled } from "../../resources/gui-bridge/modes/judge-assist-contracts";
import { NEXT_PROMPT_INLINE_PREF, NEXT_PROMPT_PREF } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import { isUserProfile, USER_PROFILE_PREF } from "../../resources/gui-bridge/modes/user-profile-contracts";
import {
	localizePromptOrigins,
	PROMPT_ORIGIN_HOST_ID,
	type PromptOrigin,
	type PromptOriginLabel,
} from "../../resources/gui-bridge/prompt-origin-contracts";
import { ACCOUNTS_CHANGED, ipcBackendsEqual } from "../shared/account-channels";
import { ACCOUNT_ROTATION_PREF, isAccountRotationMode } from "../shared/account-rotation";
import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import {
	AGENT_CLOSED_CHILDREN_PREF,
	AGENT_CONTROL_PREF,
	AGENT_HIDDEN_PREFS_KEY,
	type AgentReviewResult,
	agentControlEnabled,
	agentHiddenPaths,
	isAgentControlTool,
	parseAgentCloseAnswer,
	privacyPaneUrl,
	reviewFromDevice,
} from "../shared/agent-control";
import type { AutoCleanupReport } from "../shared/auto-cleanup";
import { type BotsCall, ITEMS_V2_CHANGED } from "../shared/bots";
import { COMPUTER_USE_PREF, isComputerUseEngine } from "../shared/computer-use";
import { CREDIT_SPEND_PREF } from "../shared/credit-spend";
import {
	type AgentBrowserStatus,
	CHROMIUM_BROWSER_IDS,
	DEFAULT_BROWSER_PREF,
	isDefaultBrowserPref,
} from "../shared/default-browser";
import { VMS_CHANGED } from "../shared/ephemeral-vms";
import { codedError, type IpcErrorCode, ipcErrorCode } from "../shared/ipc-error-codes";
import type {
	CleanupScan,
	CustomProviderInput,
	IpcBenchmarkRunOptions,
	IpcBenchmarkRunResult,
	IpcCloseTabPayload,
	IpcExtensionUiRespondPayload,
	IpcFsChanged,
	IpcFsFormatResult,
	IpcFsListPayload,
	IpcFsListResult,
	IpcFsMediaStreamPayload,
	IpcFsMediaStreamResult,
	IpcFsMutateResult,
	IpcFsMutation,
	IpcFsReadBinaryPayload,
	IpcFsReadBinaryResult,
	IpcFsReadImagePayload,
	IpcFsReadImageResult,
	IpcFsReadPayload,
	IpcFsReadResult,
	IpcFsSaveCopyPayload,
	IpcFsSaveCopyResult,
	IpcFsSearchResult,
	IpcFsStatResult,
	IpcFsUploadToHostPayload,
	IpcFsUploadToHostResult,
	IpcGetLaunchProfilePayload,
	IpcGetSessionOwnerPayload,
	IpcModelSetupRunResult,
	IpcNotifyPayload,
	IpcNotifyResult,
	IpcNotifyTestResult,
	IpcOpenPathResult,
	IpcPrefsChangedPayload,
	IpcPrefsSetPayload,
	IpcPushTestResult,
	IpcRemoteListDirsPayload,
	IpcRemoveFromComputerResult,
	IpcRpcCommandForTabPayload,
	IpcRpcCommandPayload,
	IpcSessionHandOffResult,
	IpcSessionLinksPayload,
	IpcSessionOpenNewWindowPayload,
	IpcSessionOwner,
	IpcSessionsArtworkPayload,
	IpcSessionsDeletePayload,
	IpcSessionsHandOffPayload,
	IpcSessionsListPayload,
	IpcSessionsMessagesPayload,
	IpcSessionsMovePayload,
	IpcSessionsPullRequestPayload,
	IpcSessionsRenamePayload,
	IpcSessionsSearchPayload,
	IpcSessionsTargetsPayload,
	IpcSetActiveTabPayload,
	IpcSetTabBackendPayload,
	IpcSetTabViewPayload,
	IpcSidecarRestartPayload,
	IpcSpawnTabPayload,
	IpcStatsFetchPayload,
	IpcUpdateLaunchProfilePayload,
	IpcWorktreePromptAnswer,
	NotificationClickPayload,
	ResourcesAction,
	ResourcesActionResult,
	ResourcesCleanupView,
	ResourceUsage,
	SessionContentMatch,
	SessionKind,
	SessionUse,
	SpaceState,
} from "../shared/ipc-types";
import {
	HOST_UPDATE_ACTIONS,
	type HostUpdateAction,
	IPC_COMMANDS,
	IPC_EVENTS,
	type IpcAgentBackendId,
	type IpcInstallBrowserRelayPayload,
	type IpcInstallBrowserRelayResult,
	type IpcSessionLinksChanged,
	type IpcSessionsChanged,
} from "../shared/ipc-types";
import {
	ItemChangeRequestSchema,
	ItemChangeResultSchema,
	ItemsV2DeviceSchema,
	ItemsV2RequestSchema,
	parseItemsV2Reply,
} from "../shared/items-v2";
import { LOCAL_ENGINE_DETECT_PREF } from "../shared/local-engines";
import { isMacPermission } from "../shared/mac-permissions";
import type { MailAccountDraft } from "../shared/mail-accounts";
import { type ModelSetupRequest, parseResearchPick } from "../shared/model-setup";
import { isDeletableSessionPath, isNativeSessionId, type NativeSessionDeleteTarget } from "../shared/native-session";
import type { NotebookResult } from "../shared/notebook-types";
import type { WorkerRoute } from "../shared/orchestration";
import { PREVIEW_VISUAL, type PreviewVisualEvent } from "../shared/preview";
import { isPreviewHomePage, isPreviewSearch, PREVIEW_HOME_PREF, PREVIEW_SEARCH_PREF } from "../shared/preview-search";
import { PROFILES_CHANGED } from "../shared/profiles";
import { isReplyLanguagePref, REPLY_LANGUAGE_PREF } from "../shared/reply-language";
import {
	type AgentMessage,
	type AgentSessionEvent,
	MODEL_NOT_STARTED,
	modelNotStarted,
	type RpcCommand,
	type RpcResponse,
	type RpcSessionState,
	type SidecarStatus,
} from "../shared/rpc-types";
import type { Schedule, SchedulesRequest } from "../shared/schedules";
import { hostedSummaries, type SummariesChanged } from "../shared/session-summary";
import { SIDEBAR_PREFS_KEY, withoutWorkspaceLastUsed } from "../shared/sidebar-prefs";
import { inForeignProject, sameProjectPath } from "../shared/sidebar-projects";
import { SCRATCH_TERMINAL_TAB } from "../shared/terminal-types";
import { isUiLanguage } from "../shared/ui-language";
import { type AccountsCoreBridge, classifyFallbackTrigger } from "./accounts-bridge";
import {
	findChromiumBrowsers,
	installRelayExtension,
	openExtensionsPage,
	reprobeAgentBrowserStatus,
} from "./agent-browsers";
import { AgentControlRuntime, CARD_TIMEOUT_MS } from "./agent-control/host";
import type { AnswerStep } from "./agent-control/target-answer";
import { quitApproved, requestQuit } from "./app-quit";
import { appVersion } from "./app-update-host";
import { Autopilot, type AutopilotCommand, type AutopilotNotice } from "./autopilot";
import { routeHostAutopilotNotice } from "./autopilot-notice-route";
import { localBotChatOpener } from "./bot-chat-tab";
import { type HostBots, type ItemFeedViewers, setBotQuietFolders, setBotsState } from "./bots";
import { canonicalCwd } from "./canonical-cwd";
import {
	CHECKOUT_PEERS_SWEEP_MS,
	type CheckoutMember,
	CheckoutPeerCoordinator,
	readCheckoutClaims,
	readCheckoutPlace,
} from "./checkout-peers";
import { type ConnectorAccounts, connectorCommand } from "./connector-accounts";
import { createControlBackend } from "./control-socket/backend";
import { startControlSocket } from "./control-socket/index";
import { CorePort, type PortHandlers } from "./core/ports";
import { core } from "./core/process";
import { defaultWorkspace } from "./default-workspace";
import { deletedSessions } from "./deleted-sessions";
import { deliverOnce } from "./delivery-ledger";
import { DesktopSlotHost } from "./desktop-slot-host";
import { worktreeProvenance } from "./disk/cleanup-runner";
import { savedWorktreesForSpawn } from "./disk/saved-worktrees";
import { openInExternalEditor } from "./editor";
import { getMainLanguage, mainT } from "./i18n";
import type { MainTextKey } from "./i18n-text";
import { ghRunner, resolveBin } from "./local/git/exec";
import { WORKTREE_PREPARE_BUDGET_MS } from "./local/git/worktree-seed";
import { HOST_ISSUED, hostIssued, hostOnlyCommandRefusal } from "./local/host-only";
import { removedModeRefusal } from "./local/modes";
import { noteTypedPrompt } from "./local/prompt-origin";
import { answerSessionLinks, onSessionLinksChanged, SessionLinksParams } from "./local/session-links";
import { ompAccountCatalog } from "./local/settings";
import type { LogWatcher } from "./log-watcher";
import type { MacPermissions } from "./mac-permissions";
import { type LocalMachine, type MachineServices, machineFor as pickMachine } from "./machine-services";
import type { MailAccounts } from "./mail-accounts";
import type { MediaStreams } from "./media-stream";
import { modelsPath } from "./models-config";
import { botStorage } from "./momo-paths";
import { parseNativeSessionOwner, resolveNativeDeleteOwner } from "./native-session-delete";
import { createNotebookIpc } from "./notebook";
import { type NoticeKind, NotificationBatcher, type ShownInfo, type ShownNotice } from "./notification-batch";
import { type AdmitNotification, createNotifyHandler } from "./notify-triage";
import { systemOmp } from "./omp-runtime";
import { existingLocalPath, openLocalPath } from "./open-path";
import { normalizePrefsBinary, parsePrefsGetPayload, prefsFile } from "./prefs-store";
import { coreBrowsingHistory, registerPreviewHost } from "./preview/host";
import { createTabCheck } from "./preview/preview-check";
import { runVisualizeTool, VISUALIZE_TOOL, VisualStore } from "./preview/visuals";
import {
	decodeBinaryRead,
	HOST_FS_READ_BINARY_TIMEOUT_MS,
	HOST_RESOURCES_TIMEOUT_MS,
	MachineResourcesSchema,
	ModelOverrideInputSchema,
	ProjectsCommandParams,
} from "./remote/app-protocol";
import type { RemoteDevices } from "./remote/devices";
import type { LocalHostServices } from "./remote/host-services";
import { uploadToHost } from "./remote/host-upload";
import { hostedAutopilot } from "./remote/hosted-autopilot";
import { RemoteImageReads } from "./remote/image-reads";
import { readResources } from "./resource-usage";
import { nextRpcRequestId, promptDidNotInvokeAgent, RpcTimeoutError } from "./rpc-client";
import { writeRuntimeLog } from "./runtime-log";
import { normalizeRuntimeErrorReport } from "./runtime-log-core";
import { fileNameOf, readRemoteFile, type SaveCopyRemote, saveCopy } from "./save-copy";
import type { RunProcess, ScheduleService } from "./schedules";
import { handOffDeps } from "./session-handoff";
import type { SessionIndex } from "./session-index";
import {
	deleteSession,
	handOffSession,
	moveSession,
	onSessionDeleted,
	reconcileHandOffs,
	recordSessionDelete,
	renameSession,
} from "./session-mutations";
import type { SessionSummaries } from "./session-summaries";
import {
	SessionArtworkParams,
	SessionPullRequestParams,
	SessionTargetsParams,
	sessionArtwork,
	sessionPullRequest,
	sessionTargets,
} from "./session-targets";
import { resolveEditorCommand, shellSpawnEnv } from "./shell-env";
import { publishLanguage } from "./shell-host/electron/index";
import { previewProfileHost, readClipboardText } from "./shell-host/shell-calls";
import type { SidebarProjects } from "./sidebar-projects";
import { deviceLanguage } from "./sidecar-factory";
import type { SidecarPool } from "./sidecar-pool";
import type { BotLaunch, SidecarLike } from "./sidecar-types";
import { registerSshToolsIpc } from "./ssh/ipc";
import { markStartupFromRenderer } from "./startup-timing";
import { stockHelperRequest } from "./stock-helper";
import { shellEngine } from "./system-version";
import {
	applyTabAccountSelection,
	applyTabBackend,
	bumpCommittedSelectionVersion,
	currentCommittedSelectionVersion,
	readHistoryForSwitch,
	runTabSelectionSerialized,
	type TabPortSelectionPayload,
} from "./tab-account-selection";
import { closeWindowTab, type TabReleaseDeps } from "./tab-release";
import { newWindowSession, type SessionFolderState, type SpawnTabRemote, spawnTabForWindow } from "./tab-spawn";
import { TERMINAL_READ_TOOL } from "./terminal/agent-tool";
import {
	type AgentTerminalsQuery,
	agentTerminals,
	closeTabTerminals,
	readTabTerminals,
	registerTerminalIpc,
} from "./terminal/ipc";
import { parseTrackersAccountsRequest, parseTrackersRequest, type TrackerAccounts } from "./tracker-accounts";
import { transcriptionTargets } from "./transcription-target";
import { personsPrompt, type RelaunchContinuation, trackMove } from "./turn-resume";
import { dispatchedCommand, STOP_COMMANDS } from "./turn-stop-log";
import { type ClientWindow, isWebWindow } from "./web/client-window";
import type { FileEditReports } from "./web/file-edit-reports";
import { IPC_POLICY } from "./web/ipc-policy";
import { type CoreIpcPortCall, callerFromCorePort, type IpcCaller, type IpcRegistry } from "./web/ipc-registry";
import type { UploadStore } from "./web/uploads";
import { WebClientWindow } from "./web/web-client-window";
import type { WsRouter } from "./web/ws-router";
import type { SpawnWindow, WindowManager } from "./window";
import { failure as formatFailure, formatWorkspace } from "./workspace-format";
import {
	FS_BINARY_LOCAL_MAX_BYTES,
	fsChangeGone,
	listWorkspace,
	mutateLinkFailure,
	mutateWorkspace,
	readWorkspaceBinary,
	readWorkspaceFile,
	readWorkspaceImage,
	resolveWorkspaceFile,
	resolveWorkspaceMedia,
	statWorkspacePath,
} from "./workspace-fs";
import { searchWorkspace } from "./workspace-search";
import type { WorktreeLifecycle, WorktreePrompts } from "./worktree-lifecycle";
import { createWslProjectIpc } from "./wsl-project-ipc";

/** The caller `momo_app` hands a handler: the calling session's window, no native browser window. */
function agentCaller(win: ClientWindow): IpcCaller {
	return { win, browserWindow: null, sender: { id: win.webContents.id, once: () => undefined } };
}

export interface IpcDeps {
	/** The backend a fresh worker tab would start on (`freshWorkerBackend`), for the control tools' pre-flight check. */
	workerBackend?: (route?: WorkerRoute) => IpcAgentBackendId | undefined;
	openPageExternal(url: string): Promise<void>;
	/** "Remove Momo from this computer": asks the running-work guard, removes the launchers, starts the app's removal. */
	removeFromComputer(): Promise<IpcRemoveFromComputerResult | null>;
	admitNotification: AdmitNotification;
	/** What paired web pages report about unsaved Files edits (WebHost forgets a page's report when it drops). */
	fileEditReports: FileEditReports;
	/** Where every handler here registers (index.ts's one table). */
	ipc: IpcRegistry;
	/** Accessibility and Screen Recording for computer use on this Mac (null answers elsewhere). */
	macPermissions: Pick<MacPermissions, "status" | "request">;
	sidecarPool: SidecarPool;
	sessionIndex: SessionIndex;
	/** This computer's models.yml, stats server and `omp bench`; a paired host serves its own. */
	machine: LocalMachine;
	logWatcher: LogWatcher;
	windowManager: WindowManager;
	/** Both remote roles: the paired hosts tabs may run on, and this computer as a host. */
	remoteDevices: RemoteDevices;
	itemsWebRouter: () =>
		| Pick<WsRouter, "readItemsFeed" | "itemsV2Changed" | "hasLegacyItemReaders" | "readLegacyItems">
		| undefined;
	setBotLaunchFor(lookup: (cwd: string) => Promise<BotLaunch>): void;
	desktopItemFeeds: ItemFeedViewers<number>;
	/**
	 * The tabs this computer runs for paired devices (LocalHostServices): this computer's windows open one of their
	 * sessions as a view of that tab, never as a second omp on its file.
	 */
	hostedTabs: Pick<
		LocalHostServices,
		| "ownerSessions"
		| "catalogLane"
		| "claimCatalog"
		| "deleteCatalog"
		| "onOwnerListChange"
		| "viewSession"
		| "holdsOrOpensSession"
		| "showAway"
		| "summariesChanged"
		| "remoteOpened"
		| "onRemoteOpenedChange"
		| "windowHeldSessions"
		| "onWindowHeldSessionsChange"
		| "sidecarOf"
		| "allOwnedSidecars"
		| "attachAutopilot"
		| "attachAgentReview"
		| "agentReviewChanged"
		| "chargeRun"
		| "runEvents"
		| "endRun"
		| "autopilotNotice"
		| "attachRunLookup"
		| "checkoutMembers"
		| "botDeletionTabs"
		| "nativeSessionHolders"
		| "closeUnwrittenBotTab"
		| "closeSessionTabs"
		| "stopSessionTurns"
		| "renameSession"
		| "listingChanged"
	>;
	/** The one builder of what every row shows of this computer's sessions (session-summaries.ts). */
	summaries: Pick<SessionSummaries, "current" | "onChange">;
	/** Spawn a window with its own sidecar (index.ts's pool-backed helper). */
	spawnWindow: SpawnWindow;
	/** Where to start when the caller has no cwd. Never the volume root: a
	 * Finder-launched app's `process.cwd()` is "/", which no session belongs in. */
	initialCwd: () => Promise<string>;
	/** omp's `worktree.onStart` / `worktree.onExit` for this machine's tabs. */
	worktreeLifecycle: WorktreeLifecycle;
	/** The questions it asks in the windows. */
	worktreePrompts: WorktreePrompts;
	/** `momo-media://` URLs handed to players (registered as a protocol in index.ts). */
	mediaStreams: MediaStreams;
	/**
	 * Where a file attached to a prompt of this computer's own tab lands when it has no path here (pasted, dragged out
	 * of another app): the phones' upload folder (web/uploads.ts), its limits and its 24-hour lifetime.
	 */
	uploads?: Pick<UploadStore, "attachHere" | "goneIn">;
	/** All sessions › Resources: what each live session holds, a process's Stop, a quiet tab's omp given back now. */
	resources?: {
		use(): Promise<SessionUse[] | null>;
		endProcess(ompPid: number, pid: number, startedMs: number): Promise<boolean>;
		giveBack(tabId: string): Promise<"released" | "busy">;
		/** Memory per workspace and chat (read only). */
		workspaces(): Promise<ResourceUsage | null>;
		/** Disk space per workspace: the kept measurement; `scan` starts one (read only). */
		space(scan: boolean): Promise<SpaceState>;
		/** Which workspaces could go and what keeps each (reads only). */
		cleanup(view: ResourcesCleanupView): Promise<CleanupScan | null>;
		/** Automatic cleanup's rules and runs (Settings › This computer). */
		autoCleanup(): Promise<AutoCleanupReport | null>;
		/** One manual action the person confirmed; `page`: a paired phone's page asked. */
		act(action: ResourcesAction, from?: { page?: boolean }): Promise<ResourcesActionResult>;
	};
	/** A preference was written through PREFS_SET (main-side effects such as keep-awake). */
	onPrefChanged?: (key: string) => void;
	/** Read-through Rust Core accounts & orchestration bridge (zero page IPC handlers in main). */
	accountsBridge: AccountsCoreBridge;
	onAccountsChanged?: () => void;
	/** The Schedules service, created later than the handlers: read per use. */
	schedules?: () => Pick<ScheduleService, "command" | "create" | "prune" | "mirror" | "mirrorAction"> | null;
	/** The owner's mail accounts for email routines, created with the Schedules service: read per use. */
	mailAccounts?: () => Pick<MailAccounts, "state" | "save" | "remove" | "test"> | null;
	/** This computer's Linear and Jira connections (tracker-accounts.ts): read per use. */
	trackerAccounts?: () => Pick<TrackerAccounts, "command" | "accounts" | "linearAccount"> | null;
	/** Bots' Slack apps (connector-accounts.ts): read per use. */
	connectorAccounts?: () => Pick<ConnectorAccounts, "command" | "slackTokens"> | null;
	/** This computer's sidebar project list: it looks for new folders when the session index changes. */
	sidebarProjects?: Pick<SidebarProjects, "schedule" | "layoutChanged" | "state" | "profilesChanged">;
	/**
	 * Who typed a prompt, for the tabs several windows show (bridge prompt-origin.ts): `of` is the paired
	 * device a window belongs to (null for a desktop window, whose prompts are the host's own), `hostName`
	 * what a window that is not the host's calls it.
	 */
	promptOrigins?: { of(win: ClientWindow): PromptOrigin | null; hostName(): string };
	/** Autopilot's coordinator, built in `registerIpcHandlers` (it needs the RPC dispatcher) and published here for the sidecar factory and TurnResume. */
	autopilotRef: { current: Autopilot | null };
	/** Web Push's share of a tab's notice (an Autopilot run's, an agent's `momo_notify`), set once the web host exists. */
	webTabNotice: { current: ((tabId: string, notice: AutopilotNotice) => void) | null };
	/** Set once the control tools exist: delivers a session's own scheduled wake-up and follows its turn (`ScheduleService`'s `wake`). */
	sessionWake: { current: ((schedule: Schedule, runId: string) => Promise<RunProcess>) | null };
	/** Set once the control tools exist: a quiet note (no turn) into a session file on this computer (`ScheduleService`'s `note`). */
	sessionNote: { current: ((session: string, text: string) => Promise<void>) | null };
	/** Set once the control tools exist: this computer's bots for its paired devices (`host.bots.*`) and theirs for it. */
	hostBots: { current: HostBots | null };
	/** Set once the control tools exist: tells a tab's opener what main saw happen to the tab (`AgentControlRuntime.reportFor`). */
	tabReport: { current: ((tabId: string, report: { kind: "blocked"; text: string; id: string }) => void) | null };
	/** Set once the control tools exist: an agent is opening a session that has not taken its first message (`AgentControlRuntime.opening`). */
	agentOpening: { current: (() => number) | null; changed?: () => void };
	/** The paired web pages' windows: `broadcast` reaches the desktop's own only. */
	webPages?: () => readonly ClientWindow[];
	/** The desktop slot's host, built in `registerIpcHandlers` (it needs the pool) and published here for the sidecar factory. */
	desktopSlotRef: { current: DesktopSlotHost | null };
	/** The shared-checkout pass, published here for the sidecar factory: a bridge reporting a new changed file (`checkout_files`) runs one. */
	checkoutFilesRef: { current: ((sidecar: object) => void) | null };
	/** How a tab whose omp came up with an autopilot run `running` goes on (TurnResume's `relaunchContinuation`). */
	relaunchContinuation: (tabId: string) => RelaunchContinuation;
	/** The tab's project has its notifications muted (its project menu): no banner, no phone push. */
	notifyMuted?: (tabId: string) => boolean;
	/** The person looked at the tab: the paired phones' banners about it are retracted (`WebHost.tabSeen`). */
	onTabSeen?: (tabId: string) => void;
	/** The shell closes the desktop banners still up about the tab (`notification.closeTab`). */
	closeTabBanners?: (tabId: string) => void;
	/** A paired page's window is in the foreground (`WebHost.pageVisible`). */
	pageVisible?: (win: ClientWindow) => boolean;
	/** One test push to a paired device's own subscription (`WebHost.testPush`); undefined while there is no web host. */
	testPush?: (deviceId: string) => Promise<IpcPushTestResult> | undefined;
}

/**
 * Resolve the sidecar that owns the calling window. Routing derives from
 * the caller (Electron's `event.sender`, which Electron guarantees is the
 * caller's webContents), never from a client-supplied id. Null when the
 * window has no sidecar bound yet.
 */
function sidecarFor(deps: IpcDeps, caller: IpcCaller): SidecarLike | null {
	const win = caller.win;
	if (!win) return null;
	return deps.sidecarPool.sidecarForWindow(win);
}

/** The tab a handler acts on — `tabId`, else the calling window's active tab — with its device. */
function targetFor(deps: IpcDeps, caller: IpcCaller, tabId?: string) {
	const win = caller.win;
	return win ? deps.sidecarPool.tabTarget(win, typeof tabId === "string" ? tabId : undefined) : null;
}

/**
 * The calling window's working directory on THIS machine — the bound local
 * tab's cwd when one exists, else the cwd the window was created with (before
 * its sidecar binds, or while its active tab runs on a paired host).
 */
function cwdFor(deps: IpcDeps, caller: IpcCaller, tabId?: string): string | null {
	const win = caller.win;
	if (!win) return null;
	if (tabId === SCRATCH_TERMINAL_TAB) return quickNotesFolder();
	const target = deps.sidecarPool.tabTarget(win, tabId);
	if (tabId) return target && !target.device ? target.sidecar.cwd : null;
	if (target && !target.device) return target.sidecar.cwd;
	return deps.windowManager.recordFor(win)?.cwd ?? null;
}

/** The quick terminal's files are its scratch notes, `<userData>/notes` (made at first use, this user's alone). */
let notesFolder: string | null = null;
function quickNotesFolder(): string {
	if (notesFolder) return notesFolder;
	const folder = path.join(app.getPath("userData"), "notes");
	mkdirSync(folder, { recursive: true, mode: 0o700 });
	notesFolder = folder;
	return folder;
}

/** The caller's cwd when its active tab runs on `device` (undefined = this machine), else null. */
function cwdOnDevice(deps: IpcDeps, caller: IpcCaller, device: string | undefined): string | null {
	if (!device) return cwdFor(deps, caller);
	const target = targetFor(deps, caller);
	return target?.device === device ? target.sidecar.cwd : null;
}

/** `existingLocalPath` (open-path.ts) for the calling window's tabs. */
function existingLocalPathFor(
	deps: IpcDeps,
	caller: IpcCaller,
	target: unknown,
	tabId?: string,
): Promise<{ ok: true; path: string } | IpcOpenPathResult> {
	return existingLocalPath(target, tabId, {
		deviceOf: tab => targetFor(deps, caller, tab)?.device,
		workspaceOf: tab => cwdFor(deps, caller, tab),
		nativeWindow: caller.browserWindow !== null && caller.connId === undefined,
	});
}

/** A payload's paired-host deviceId; anything else means this machine. */
function deviceOf(value: unknown): string | undefined {
	return typeof value === "string" && value ? value : undefined;
}

/** The benchmark slot of a window on this machine (paired devices on a host use `peer:<id>`). */
function benchCaller(webContentsId: number): string {
	return `window:${webContentsId}`;
}

interface PrefsSchema {
	[key: string]: unknown;
}

/** The first-run credential check is only worth it while it beats omp's boot; past this it says "cannot tell". */
const SIGNED_IN_TIMEOUT_MS = 10_000;
/**
 * Longest a command waits for its tab's omp to finish starting before it is answered `sidecar_not_ready`. The omp is
 * not stopped then: a slow one keeps starting (sidecar.ts `START_SLOW_MS`) and the command can be sent again.
 */
const START_WAIT_MS = 60_000;

/** Resolves once `sidecar` no longer reads `starting` or `restarting`, or after `START_WAIT_MS`. */
function settledStart(sidecar: SidecarLike): Promise<void> {
	const starting = (status: SidecarStatus) => status === "starting" || status === "restarting";
	if (!starting(sidecar.status)) return Promise.resolve();
	const { promise, resolve } = Promise.withResolvers<void>();
	const onStatus = ({ status }: { status: SidecarStatus }) => {
		if (!starting(status)) done();
	};
	const timer = setTimeout(() => done(), START_WAIT_MS);
	const done = () => {
		clearTimeout(timer);
		sidecar.off("status", onStatus);
		resolve();
	};
	sidecar.on("status", onStatus);
	return promise;
}

/** Commands that carry what the person typed into a session: a prompt, a steer or follow-up, a shell or eval line. */
const TYPED_COMMANDS: ReadonlySet<string> = new Set(["prompt", "steer", "follow_up", "bash", "eval"]);
/** Shown notifications that switch to a tab on click, kept alive until then. */
const liveNotifications = new Set<Notification>();
/** Windows whose close already cancels their pending notification summary. */
const notifyBatchedWindows = new Set<number>();
/** Options of a banner the shell closes once the person looks at its tab (`notification.closeTab`, notification.rs). */
type TabBannerOptions = Electron.NotificationConstructorOptions & { tab?: string };
/**
 * The system refused the last banner (Windows reports `failed`; macOS reports nothing, Electron has no read of its
 * permission): the next notify answers `blocked`, and the window says so once.
 */
let bannersFailing = false;

/**
 * One OS notification; one about a tab switches to it on click. A lone banner about a tab is the shell's to close once
 * the tab is seen (its `tab`).
 */
function showNotification(windowId: number, notice: ShownNotice, info?: ShownInfo | null): { close: () => void } {
	const win = BrowserWindow.getAllWindows().find(candidate => candidate.webContents.id === windowId);
	const { tabId } = notice;
	const options: TabBannerOptions = { title: notice.title, body: notice.body };
	if (win && tabId && !info?.summary) options.tab = tabId;
	const notification = new Notification(options);
	notification.on("failed", () => {
		bannersFailing = true;
	});
	notification.on("show", () => {
		bannersFailing = false;
	});
	if (win && tabId) {
		// Held until clicked or dismissed: a collected Notification drops its click.
		liveNotifications.add(notification);
		const release = () => liveNotifications.delete(notification);
		notification.on("close", release);
		notification.on("click", () => {
			release();
			if (win.isDestroyed()) return;
			if (win.isMinimized()) win.restore();
			win.show();
			win.focus();
			win.webContents.send(IPC_EVENTS.NOTIFICATION_CLICK, { tabId } satisfies NotificationClickPayload);
		});
	}
	notification.show();
	return { close: () => notification.close() };
}

const notificationBatcher = new NotificationBatcher({
	show: showNotification,
	language: () => getMainLanguage(),
	setTimer: (fn, ms) => setTimeout(fn, ms).unref(),
	clearTimer: handle => clearTimeout(handle as NodeJS.Timeout),
});
app.once("will-quit", () => notificationBatcher.dispose());

/**
 * A `[Momo]` card no session can show: a native question over `win` with Allow and Don't allow; no answer within
 * `CARD_TIMEOUT_MS`, or a window that is gone, is a no.
 */
async function nativeCard(win: ClientWindow, title: string, detail: string): Promise<boolean> {
	const buttons = getMainLanguage() === "ko" ? ["허용", "허용 안 함"] : ["Allow", "Don't allow"];
	const native = BrowserWindow.getAllWindows().find(candidate => candidate.webContents.id === win.webContents.id);
	if (!native) return false;
	const options: Electron.MessageBoxOptions = {
		type: "question",
		title,
		message: title,
		detail,
		buttons,
		defaultId: 1,
		cancelId: 1,
		signal: AbortSignal.timeout(CARD_TIMEOUT_MS),
	};
	const { response } = await dialog.showMessageBox(native, options);
	return response === 0;
}

export function registerIpcHandlers(deps: IpcDeps): void {
	const { ipc } = deps;
	/** Reconstructs an `IpcCaller` from the caller metadata forwarded by `momo-core`'s `IpcPort`. */
	const callerFromPort = (call: CoreIpcPortCall): IpcCaller => callerFromCorePort(call, deps.webPages);

	// Every port bound here closes on `will-quit` through one listener: one each (23 ports) put `app` at 33 `will-quit`
	// listeners at startup, past its bound of 32 (index.ts), and logged `MaxListenersExceededWarning` on every launch.
	const boundPorts: CorePort[] = [];
	app.once("will-quit", () => {
		for (const port of boundPorts) port.close();
	});
	const bindCorePort = (rpcMethod: string, handlers: PortHandlers): CorePort => {
		const port = new CorePort(handlers);
		const connect = () => {
			void core()
				.call(rpcMethod, { port: port.id })
				.catch(() => {});
		};
		connect();
		core().on("ready", connect);
		boundPorts.push(port);
		return port;
	};

	registerTerminalIpc(bindCorePort, callerFromPort, deps.sidecarPool, deps.remoteDevices);
	registerSshToolsIpc();

	// All 12 `accounts:*`, `orchestration:*`, and `tabs:set-selection` channels are owned directly
	// by Rust `momo-core` (`crates/core/src/ipc/channels.json`, Route::Core). Main only fans out
	// Core's `accounts.changed` / `orchestration.changed` push events and serves `tabs.ipcPort.setSelection`.
	deps.onAccountsChanged?.();
	deps.accountsBridge.setBroadcast((channel, data) => {
		if (channel === ACCOUNTS_CHANGED) deps.onAccountsChanged?.();
		broadcast(windowManager, channel, data);
		// Only push to paired web pages when the channel carries an explicit push permission in IPC_POLICY
		// (`ws-router` enforces that grant per device before any frame leaves the host).
		const policy = IPC_POLICY[channel as keyof typeof IPC_POLICY];
		if (policy?.dir === "push" && "permission" in policy && policy.permission) {
			for (const page of deps.webPages?.() ?? []) if (!page.isDestroyed()) page.webContents.send(channel, data);
		}
	});
	deps.accountsBridge.setOnAccountInvalidated(accountId => {
		for (const sidecar of deps.sidecarPool.allSidecars()) {
			if (sidecar.device === undefined) sidecar.invalidateAccount?.(accountId);
		}
		// R8 P1-11: Also invalidate locally-owned sidecars hosted for paired devices!
		for (const hosted of deps.hostedTabs.allOwnedSidecars?.() ?? []) {
			if (hosted.device === undefined) hosted.invalidateAccount?.(accountId);
		}
	});
	// `wsl-host:project-get` and `wsl-host:project-set` route directly from tauri-shell to momo-core
	// (`crates/core/src/ipc/sidecar.rs`).
	const wslProjectIpc = createWslProjectIpc(deps, process.platform === "win32" ? app.getPath("userData") : null);
	bindCorePort("sidecar.wslProjectIpcPort", {
		get: (call: CoreIpcPortCall) => {
			const [cwd, ...extra] = call.args ?? [];
			return wslProjectIpc.get(callerFromPort(call), cwd, ...extra);
		},
		set: (call: CoreIpcPortCall) => {
			const [cwd, id, ...extra] = call.args ?? [];
			return wslProjectIpc.set(callerFromPort(call), cwd, id, ...extra);
		},
	});
	const visuals = new VisualStore(path.join(app.getPath("userData"), "visuals"));
	// All 9 preview host/stream/profile channels route directly from tauri-shell to momo-core (`browsing.rs`).
	const visualPages = registerPreviewHost(
		handlers =>
			bindCorePort("preview.hostIpcPort", {
				command: (call: CoreIpcPortCall) =>
					handlers.command(callerFromPort(call), call.args?.[0] as Parameters<typeof handlers.command>[1]),
				savePdf: (call: CoreIpcPortCall) => handlers.savePdf(callerFromPort(call)),
				page: (call: CoreIpcPortCall) => handlers.page(callerFromPort(call), call.args?.[0]),
				streamPoll: (call: CoreIpcPortCall) => handlers.streamPoll(callerFromPort(call), call.args?.[0]),
				streamInput: (call: CoreIpcPortCall) => handlers.streamInput(callerFromPort(call), call.args?.[0]),
				streamDialog: (call: CoreIpcPortCall) => handlers.streamDialog(callerFromPort(call), call.args?.[0]),
				streamCopy: (call: CoreIpcPortCall) => handlers.streamCopy(callerFromPort(call)),
				streamPdf: (call: CoreIpcPortCall) => handlers.streamPdf(callerFromPort(call)),
				profiles: (call: CoreIpcPortCall) => handlers.profiles(callerFromPort(call), call.args?.[0]),
			}),
		(senderId, tabId) => {
			const win = BrowserWindow.getAllWindows().find(window => window.webContents.id === senderId);
			const target = win ? deps.sidecarPool.tabTarget(win, tabId) : null;
			// A named tab this window does not own counts as remote: agent browsing refuses it.
			return tabId ? !target || Boolean(target.device) : Boolean(target?.device);
		},
		visuals,
		{
			// A paired phone's preview (main/web/preview-stream.ts): its tab may be a paired host's, like a window's.
			isRemote: (win, tabId) => {
				const target = deps.sidecarPool.tabTarget(win, tabId);
				return tabId ? !target || Boolean(target.device) : Boolean(target?.device);
			},
			hostScale: () => screen.getPrimaryDisplay().scaleFactor,
		},
		// Agent browsing on a paired host's tab: its relay is on the host's loopback, so the frames cross the link.
		(win, tabId) => {
			const target = deps.sidecarPool.tabTarget(win, tabId);
			return target?.device ? deps.remoteDevices.previewRelay(target.device, target.tabId) : null;
		},
		coreBrowsingHistory(app.getPath("userData")),
		previewProfileHost(),
	);
	// `preview:open-file` and `preview:host-port` route directly from tauri-shell to momo-core (`browsing.rs`).
	bindCorePort("preview.ipcPort", {
		// A person's "Open in Preview" on a page or picture of the Files viewer (Orca's workspace document preview,
		// `browser-pane/workspace-doc/**`): the file becomes a visual of the tab, in the same confined visual session as
		// the agent's `gui_visualize`, and the tab's window shows it.
		openFile: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const [tabId, file] = call.args ?? [];
			if (typeof tabId !== "string" || typeof file !== "string" || !caller.win) throw new Error("Invalid file");
			const target = deps.sidecarPool.tabTarget(caller.win, tabId);
			const sidecar = target && !target.device ? deps.sidecarPool.sidecarOf(target.tabId) : null;
			if (!target || !sidecar) throw new Error("Only a tab on this computer shows its files in the Preview");
			const { record } = await visuals.open(target.tabId, sidecar.cwd, { target: file });
			caller.win.webContents.send(PREVIEW_VISUAL, { tabId, visualId: record.id } satisfies PreviewVisualEvent);
		},
		// A paired host tab's dev server in this window's Preview (Orca's paired server forwards, H105): a stand-in here
		// whose connections the host dials only to a port the tab's own processes listen on (remote/port-tunnels.ts).
		hostPort: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const [tabId, port] = call.args ?? [];
			if (typeof tabId !== "string" || !Number.isInteger(port) || (port as number) < 1 || (port as number) > 65_535)
				throw new Error("Invalid port");
			const target = caller.win ? deps.sidecarPool.tabTarget(caller.win, tabId) : null;
			if (!target?.device) throw new Error("Only a tab on a paired computer needs its server brought here");
			return deps.remoteDevices.hostPort(target.device, target.tabId, port as number);
		},
	});
	/** The paired host a window's running benchmark is on, so closing the window stops it there. */
	const remoteBenchmarks = new Map<number, string>();
	/** The same for a window's model setup research. */
	const remoteModelSetups = new Map<number, string>();
	const { sidecarPool, sessionIndex, logWatcher, windowManager, remoteDevices } = deps;
	const { desktopItemFeeds } = deps;
	const itemWindows = new WeakSet<IpcCaller["sender"]>();
	const trackItemWindow = (caller: IpcCaller) => {
		if (itemWindows.has(caller.sender)) return;
		itemWindows.add(caller.sender);
		const id = caller.sender.id;
		const forget = () => {
			desktopItemFeeds.forget(id);
			audienceChanged();
		};
		caller.sender.once("destroyed", forget);
		caller.browserWindow?.webContents.on("did-start-loading", forget);
	};
	const itemsChanged = (device: string | null, reseed: boolean) => {
		desktopItemFeeds.changed(device, reseed);
		deps.itemsWebRouter()?.itemsV2Changed(device, reseed);
	};
	remoteDevices.onItemsV2Changed(itemsChanged);
	/**
	 * The person looked at the tab: its banners close here and on the phones, a pending summary forgets it, and the
	 * pool's tab entry keeps when (the seen-since-run clock).
	 */
	const tabSeen = (tabId: string) => {
		sidecarPool.tabSeen(tabId);
		deps.closeTabBanners?.(tabId);
		for (const winId of notifyBatchedWindows) notificationBatcher.forget(winId, tabId);
		deps.onTabSeen?.(tabId);
	};
	const prefsStore = prefsFile<PrefsSchema>("prefs");
	const remoteMachine = { request: remoteDevices.request.bind(remoteDevices), statsText: mainT };
	const stopSessionTurns = async (sessionPath: string, device?: string, guardBotWorker = false) => {
		if (device)
			await remoteDevices.request(
				device,
				guardBotWorker ? "sessions.stopBotWorker" : "sessions.stop",
				{ sessionPath },
				90_000,
			);
		else await deps.hostedTabs.stopSessionTurns(sessionPath);
	};
	/**
	 * Delete a stored session (the sidebar, `/delete`, the control tools): the tab holding it closes. On this computer
	 * the paired devices' tabs on it here close too, as another window's tab would: refused only while one runs a turn
	 * or compacts; the device drops its tab and remembers the delete. One line per delete in the runtime log.
	 */
	const deleteResolvedSession = (
		sessionPath: string,
		device: string | undefined,
		guardBotWorker = false,
		nativeTarget?: NativeSessionDeleteTarget,
		onlyIfClosed = false,
	): Promise<void> =>
		recordSessionDelete({ sessionPath, ...(device ? { device } : {}) }, () => {
			if (
				onlyIfClosed &&
				(sidecarPool.sessionOwner(sessionPath, device) ||
					(!device && deps.hostedTabs.holdsOrOpensSession(sessionPath)))
			)
				throw codedError("session_open_in_tab", "The worker session was reopened.");
			let verifiedOwner: NativeSessionDeleteTarget | undefined;
			if (!device && isNativeSessionId(sessionPath)) {
				const holders = deps.hostedTabs.nativeSessionHolders(sessionPath);
				const localOwner = sidecarPool.sessionOwner(sessionPath, undefined);
				const localSidecar = localOwner ? sidecarPool.sidecarOf(localOwner.tabId) : null;
				if (localSidecar) {
					holders.push({ backend: localSidecar.backend, resumeHandle: localSidecar.resumeHandle });
				}
				verifiedOwner = resolveNativeDeleteOwner(sessionPath, nativeTarget, holders);
			}
			return deleteSession(
				sidecarPool,
				sessionPath,
				device,
				async () => {
					if (!device) {
						await (verifiedOwner
							? sessionIndex.deleteSession(sessionPath, verifiedOwner)
							: sessionIndex.deleteSession(sessionPath));
						return;
					}
					const method = onlyIfClosed
						? "sessions.deleteIfClosed"
						: guardBotWorker
							? "sessions.deleteBotWorker"
							: "sessions.delete";
					await remoteDevices.request(device, method, {
						sessionPath,
						...(nativeTarget?.backend ? { backend: nativeTarget.backend } : {}),
						...(nativeTarget?.resumeHandle !== undefined ? { resumeHandle: nativeTarget.resumeHandle } : {}),
					});
					// The deleter reads the list next: from the host, not this computer's copy from before.
					remoteDevices.hostSessionsStale(device);
				},
				device ? undefined : deps.hostedTabs,
				(verifiedOwner ?? (device ? parseNativeSessionOwner(sessionPath, nativeTarget) : null))?.backend,
			);
		});

	const deleteStoredSession = async (
		sessionPath: string,
		device: string | undefined,
		guardBotWorker = false,
		nativeTarget?: NativeSessionDeleteTarget,
		onlyIfClosed = false,
	): Promise<void> => {
		if (!device && sessionPath.startsWith("momo-journal:")) {
			await deps.hostedTabs.deleteCatalog(sessionPath, (id, target) =>
				deleteResolvedSession(id, undefined, guardBotWorker, target, onlyIfClosed),
			);
			return;
		}
		await deleteResolvedSession(sessionPath, device, guardBotWorker, nativeTarget, onlyIfClosed);
	};

	/**
	 * The machine a Settings/Usage/Stats call acts on: `device` is the paired
	 * host the caller's focused tab runs on (absent = this computer). A
	 * benchmark there roots at that tab's folder when it is the window's tab.
	 */
	const machineFor = (caller: IpcCaller, device: unknown): MachineServices => {
		const id = deviceOf(device);
		const target = id ? targetFor(deps, caller) : null;
		return pickMachine(id, deps.machine, {
			...remoteMachine,
			...(target && target.device === id ? { tab: { rtab: target.tabId, cwd: target.sidecar.cwd } } : {}),
		});
	};

	// A closed window's benchmark and model setup stop with it.
	windowManager.subscribeWindowClosed(record => {
		const caller = benchCaller(record.id);
		void deps.machine.abortBenchmark(caller);
		const device = remoteBenchmarks.get(record.id);
		remoteBenchmarks.delete(record.id);
		if (device)
			void pickMachine(device, deps.machine, remoteMachine)
				.abortBenchmark(caller)
				.catch(() => false);
		void deps.machine.abortModelSetup(caller);
		const setupDevice = remoteModelSetups.get(record.id);
		remoteModelSetups.delete(record.id);
		if (setupDevice)
			void pickMachine(setupDevice, deps.machine, remoteMachine)
				.abortModelSetup(caller)
				.catch(() => false);
	});

	// Sidecar → owning-window event forwarding is wired by SidecarPool at
	// acquire time. GUI host tools need Electron, so the pool calls this
	// executor (set once at startup); unknown tools fail with stock's wording.
	// The control calls being carried out, by device and call id.
	const runningControlCalls = new Set<string>();
	/**
	 * The GUI tools (`gui_terminal_read`, `gui_visualize`) for `tab`: omp's `host_tool_call` and a non-OMP tab's call
	 * (its MCP `tools/call` or a direct API's tool loop, through the core's `guiTool`) run the same code. Undefined for
	 * any other tool.
	 */
	const runGuiHostTool = (
		sidecar: SidecarLike,
		tab: { tabId: string; win: ClientWindow },
		toolName: string,
		args: Record<string, unknown>,
	): Promise<{ text: string; isError: boolean }> | undefined => {
		if (toolName === TERMINAL_READ_TOOL) {
			const target = {
				tabId: tab.tabId,
				webContentsId: tab.win.webContents.id,
				cwd: sidecar.cwd,
				device: sidecar.device,
			};
			return readTabTerminals(remoteDevices, target, args).then(
				text => ({ text: text ?? "The user has no terminal open in this tab's Terminal panel.", isError: false }),
				error => ({
					text: `Couldn't read the terminals: ${error instanceof Error ? error.message : String(error)}`,
					isError: true,
				}),
			);
		}
		if (toolName === VISUALIZE_TOOL) {
			// The files a visual shows are on this computer; a paired host's tab has its own folder there.
			if (sidecar.device)
				return Promise.resolve({
					text: "gui_visualize shows visuals only for tabs on the user's own computer.",
					isError: true,
				});
			const context = {
				tabId: tab.tabId,
				cwd: sidecar.cwd,
				store: visuals,
				pages: visualPages,
				reveal: (visualId: string) => {
					if (!tab.win.isDestroyed())
						tab.win.webContents.send(PREVIEW_VISUAL, { tabId: tab.tabId, visualId } satisfies PreviewVisualEvent);
				},
				// The Preview check judges the page through this tab's own omp, only while the judgeAssist pref is on.
				check: createTabCheck({
					enabled: () => judgeAssistEnabled(prefsStore.get(JUDGE_ASSIST_PREF)),
					// The renderer opens the Preview only for the tab in front (stores/preview-visuals.ts).
					inFront: () => sidecarPool.activeTabForWindow(tab.win) === tab.tabId,
					pages: visualPages,
					rpc: sidecar.rpcClient,
				}),
			};
			return runVisualizeTool(context, args);
		}
		return undefined;
	};
	sidecarPool.hostToolExecutor = (sidecar, request, tab) => {
		const reply = (text: string, isError: boolean) =>
			sidecar.sendSideChannel({
				type: "host_tool_result",
				id: request.id,
				result: textToolResult(text),
				...(isError ? { isError: true } : {}),
			});
		const gui = runGuiHostTool(sidecar, tab, request.toolName, request.arguments);
		if (gui) {
			void gui.then(result => reply(result.text, result.isError));
			return;
		}
		if (isAgentControlTool(request.toolName)) {
			// A paired host re-sends every call still open when its link comes back (host-services.ts `#open`); one this
			// computer is still carrying out answers when it ends, so the re-send runs nothing.
			const running = `${sidecar.device ?? ""}\n${request.id}`;
			if (request.resent === true && runningControlCalls.has(running)) return;
			runningControlCalls.add(running);
			void agentControl
				.run(tab.win, tab.tabId, request.toolName, request.arguments, {
					id: request.id,
					resent: request.resent === true,
					sidecar,
				})
				.then(outcome => {
					runningControlCalls.delete(running);
					reply(outcome.text, outcome.isError);
					// A local omp never re-sends a call; a paired host's result counts once it reached the host
					// (`hostReplyDelivered`, wired below).
					if (!sidecar.device) agentControl.acknowledge(request.id);
				});
			return;
		}
		const result = executeGuiHostTool(request.toolName, request.arguments);
		const settle = (text: string | undefined) =>
			reply(text ?? `Host tool "${request.toolName}" is not registered`, text === undefined);
		// The clipboard is read from the shell's process: that one answers later.
		if (result instanceof Promise)
			void result.then(settle, (error: unknown) =>
				reply(error instanceof Error ? error.message : String(error), true),
			);
		else settle(result);
	};
	// A paired host took a host tool result: a control call's record may now be forgotten in time (call-journal.ts).
	sidecarPool.hostReplyDelivered = id => agentControl.acknowledge(id);
	sidecarPool.selfDeviceId = () => deps.remoteDevices.deviceId;

	// Every window here and every paired phone page (`broadcast` reaches the desktop's own only): a page whose list
	// never heard a delete kept the deleted row until a tap remounted its drawer.
	const everywhere = (channel: string, data: unknown) => {
		broadcast(windowManager, channel, data);
		for (const page of deps.webPages?.() ?? []) if (!page.isDestroyed()) page.webContents.send(channel, data);
	};
	// The session list changed: every window and page here gets what changed (one holding the last version applies it
	// and asks nothing), and so does every device using this computer as its host.
	deps.hostedTabs.onOwnerListChange = delta => {
		everywhere(IPC_EVENTS.SESSIONS_CHANGED, (delta ? { list: delta } : {}) satisfies IpcSessionsChanged);
	};
	sessionIndex.onNativeChanged = () => remoteDevices.hostSessionsChanged();
	sessionIndex.onListChange = () => {
		remoteDevices.hostSessionsChanged();
		deps.sidebarProjects?.schedule();
	};
	// A session's links changed (a window, a phone page, an agent here or a paired device's tab here): every window and
	// page here and every paired device reads them again.
	onSessionLinksChanged(() => {
		everywhere(IPC_EVENTS.SESSION_LINKS_CHANGED, {} satisfies IpcSessionLinksChanged);
		remoteDevices.hostSessionLinksChanged();
	});
	// What every row shows of this computer's sessions: each change reaches every window and phone page here (a push no
	// router drops for a hidden page) and every paired device; a view whose copy is on another version reads it whole.
	deps.summaries.onChange(delta => {
		everywhere(IPC_EVENTS.SESSION_SUMMARIES_CHANGED, { change: delta } satisfies SummariesChanged);
		deps.hostedTabs.summariesChanged(delta);
	});
	/** The sessions this computer runs for paired devices (a device's tab here), from the one summary builder. */
	const hostedSessions = () => hostedSummaries(deps.summaries.current().sessions);
	// The tabs this computer's sessions opened on paired devices: every other window and phone page nests them under
	// their opener as the window holding them does.
	deps.hostedTabs.onRemoteOpenedChange(() =>
		everywhere(IPC_EVENTS.REMOTE_OPENED_TABS_CHANGED, deps.hostedTabs.remoteOpened()),
	);
	deps.hostedTabs.onWindowHeldSessionsChange(() =>
		everywhere(IPC_EVENTS.SESSIONS_HELD_CHANGED, [...deps.hostedTabs.windowHeldSessions()]),
	);

	// Host-level lookups on a paired host, shared by spawn/open/switch paths.
	const remoteKindFor = (device: string, sessionPath: string) =>
		remoteDevices.request<SessionKind>(device, "sessions.kindFor", { sessionPath });
	const remoteDefaultWorkspace = (device: string) => remoteDevices.request<string>(device, "workspace.default", {});
	const spawnRemote: SpawnTabRemote = {
		kindFor: remoteKindFor,
		defaultWorkspace: remoteDefaultWorkspace,
		sessionFolder: (device, sessionPath, restore) =>
			// A restore runs the repository's seeding and setup hook on the host before it answers.
			remoteDevices.request<SessionFolderState>(
				device,
				"sessions.folder",
				{ sessionPath, restore },
				restore ? WORKTREE_PREPARE_BUDGET_MS : undefined,
			),
	};
	/** An agent's open, and a session shown for its absent device, spawn into a window the same way (tab-spawn.ts). */
	const agentSpawnDeps: Parameters<typeof spawnTabForWindow>[0] = {
		sidecarPool: deps.sidecarPool,
		sessionIndex,
		fallbackCwd: () => null,
		initialCwd: deps.initialCwd,
		defaultWorkspace,
		remote: spawnRemote,
		hosted: deps.hostedTabs,
		savedWorktrees: savedWorktreesForSpawn,
	};
	const handOff = {
		...handOffDeps({ devices: remoteDevices, sessionIndex }),
		recovered: async (device: string, sessionPath: string) => {
			remoteDevices.hostSessionsStale(device);
			const win = windowManager.getTargetWindow();
			if (!win) return;
			const { folder } = await remoteDevices.request<SessionFolderState>(device, "sessions.folder", { sessionPath });
			if (folder) await spawnTabForWindow(agentSpawnDeps, win, { device, sessionPath, cwd: folder });
		},
	};
	remoteDevices.onHostOnline(host => {
		void reconcileHandOffs(host, handOff).catch((error: unknown) =>
			handOff.log?.("failed", { device: host, reason: String(error) }),
		);
	});
	// A device's session this computer runs, whose device has been away past the notice, shows in the front window in
	// the background, so that window carries out the calls the device was never handed (host-services.ts `#takeOver`).
	deps.hostedTabs.showAway = sessionPath => {
		const win = windowManager.getTargetWindow();
		if (!win) return;
		void spawnTabForWindow(agentSpawnDeps, win, { sessionPath }).catch((error: unknown) =>
			console.warn(`[host-services] showing a session for its absent device failed: ${String(error)}`),
		);
	};

	logWatcher.onLines = batch => broadcast(windowManager, IPC_EVENTS.LOG_LINE, batch);

	// ========================================================================
	// IPC Command Handlers
	// ========================================================================
	// `runtime:error-report` and `runtime:startup-mark` sends route directly from tauri-shell to momo-core
	// (`crates/core/src/ipc/runtime.rs`).
	bindCorePort("runtime.ipcPort", {
		errorReport: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const win = caller.win;
			writeRuntimeLog(normalizeRuntimeErrorReport(call.args?.[0]), {
				windowId: win?.webContents.id,
				cwd: win ? windowManager.recordFor(win)?.cwd : undefined,
			});
		},
		startupMark: (call: CoreIpcPortCall) => markStartupFromRenderer(call.args?.[0]),
	});

	// `log:snapshot` routes directly from tauri-shell to momo-core (`crates/services/src/logs/mod.rs`).

	/** Composer modes with no stock event: the other windows that show the tab re-read them (`noteModeChanged`). */
	const MODE_TOGGLE_COMMANDS: Record<string, true> = {
		set_prewalk: true,
		set_agents_paused: true,
		set_goal: true,
		set_fast_mode: true,
		set_slow_mode: true,
		set_ultrafast_mode: true,
	};

	/**
	 * The device a window's prompts are typed on: a paired web device; in the viewer test hook
	 * (`MOMO_TEST_VIEWER_WINDOWS=1`, two Electron windows) every window is its own device. null = the host's own.
	 */
	const promptOriginOf = (win: ClientWindow): PromptOrigin | null =>
		deps.promptOrigins?.of(win) ??
		(process.env.MOMO_TEST_VIEWER_WINDOWS === "1"
			? { deviceId: `window-${win.webContents.id}`, name: `Window ${win.webContents.id}` }
			: null);

	/** A transcript page labelled for a tab no device owns, as `win` sees it (`localizePromptOrigins`). */
	const localizeTranscript = (data: unknown, win: ClientWindow): unknown => {
		const page = data as { messages?: PromptOriginLabel[] } | undefined;
		if (!page?.messages?.some(message => message.promptFromId !== undefined)) return data;
		const ownId = promptOriginOf(win)?.deviceId ?? PROMPT_ORIGIN_HOST_ID;
		const hostName = deps.promptOrigins?.hostName() ?? os.hostname();
		return { ...page, messages: localizePromptOrigins(page.messages, ownId, hostName) };
	};

	const stopAtLimit = (reset?: number | null) =>
		[
			mainT("accounts.quotaStopped"),
			reset && mainT("accounts.quotaReset", undefined, { time: new Date(reset).toLocaleString(getMainLanguage()) }),
		]
			.filter(Boolean)
			.join(" ");
	const quotaNotice = (sidecar: SidecarLike, message: string) =>
		sidecar.emit("events", [{ type: "notice", level: "info", source: "account_rotation", message }]);
	/** Per-tab prompt snapshot and user-stop guard used by automatic quota failover turn resumption. */
	const failoverTabState = new Map<
		string,
		{
			lastPrompt?: { message: string; images?: Extract<RpcCommand, { type: "prompt" }>["images"] };
			cancelledByUser?: boolean;
			resetChain?: () => void;
		}
	>();
	const inferSidecarSubProvider = (sidecar: Pick<SidecarLike, "accountId" | "backend" | "model" | "subProvider">) => {
		if (sidecar.subProvider) return sidecar.subProvider;
		if (sidecar.backend?.kind !== "omp") return sidecar.subProvider;
		const rawModel = sidecar.model?.trim();
		if (rawModel) {
			const slash = rawModel.indexOf("/");
			if (slash > 0) return rawModel.slice(0, slash);
			const account = sidecar.accountId ? deps.accountsBridge.getAccount?.(sidecar.accountId) : undefined;
			const matched = account?.cachedModels.find(m => m.id === rawModel || m.aliases?.includes(rawModel));
			if (matched) return matched.subProvider ?? matched.provider;
		}
		return sidecar.subProvider;
	};

	const dispatchRpcCommand = async (
		win: ClientWindow,
		sidecar: SidecarLike | null,
		issuerTabId: string | null,
		payload: IpcRpcCommandPayload,
		channel?: string,
	): Promise<RpcResponse> => {
		// The desktop slot is app-wide, not a tab's: answered here, whatever the tab's omp is doing.
		const slotCommand = payload.command.type;
		if (
			slotCommand === "get_desktop_slot" ||
			slotCommand === "desktop_slot_stop" ||
			slotCommand === "desktop_slot_retry" ||
			slotCommand === "desktop_slot_kill"
		) {
			if (slotCommand === "desktop_slot_stop") await desktopSlot.stop();
			if (slotCommand === "desktop_slot_retry") desktopSlot.retry();
			if (slotCommand === "desktop_slot_kill" && !(await desktopSlot.killHolder())) {
				return {
					id: payload.command.id,
					type: "response",
					command: slotCommand,
					success: false,
					error: "That session's omp has not exited, so the screen stays reserved for it.",
				};
			}
			return {
				id: payload.command.id,
				type: "response",
				command: slotCommand,
				success: true,
				data: desktopSlot.state(),
			};
		}
		// Main's own host alone starts or releases a chat's turn scope (local/host-only.ts).
		const hostOnly = hostOnlyCommandRefusal(payload.command);
		if (hostOnly && !hostIssued(payload))
			return {
				id: payload.command.id,
				type: "response",
				command: payload.command.type,
				success: false,
				error: hostOnly,
				code: "forbidden",
			};
		const refusal = removedModeRefusal(payload.command);
		if (refusal) {
			return modelNotStarted({
				id: payload.command.id,
				type: "response",
				command: payload.command.type,
				success: false,
				error: refusal,
				code: "mode_removed",
			});
		}
		// Register a per-request preparing token BEFORE awaiting sidecar startup or async prompt prep so
		// concurrent delete/close cannot tear down a tab whose prompt is in flight.
		const isPromptSubmission =
			payload.command.type === "prompt" || payload.command.type === "follow_up" || payload.command.type === "steer";
		const pendingStart =
			issuerTabId && sidecar && !sidecar.device && isPromptSubmission
				? sidecarPool.beginPendingStart(issuerTabId)
				: undefined;
		let keepPendingStart = false;
		let dispatched = false;
		try {
			// A tab whose omp is still starting (its place in the start queue, its first answer, a stalled start begun again)
			// is waited for, not refused: a relaunch's restored tabs got "Sidecar not ready" for every read while they started.
			if (sidecar && !sidecar.offline) await settledStart(sidecar);
			if (
				payload.command.type === "prompt" &&
				issuerTabId &&
				sidecar?.accountId &&
				!sidecar.device &&
				!sidecarPool.tabInventory().some(t => t.tabId === issuerTabId && t.inFlight)
			) {
				const accountId = sidecar.accountId;
				const version = currentCommittedSelectionVersion(issuerTabId);
				const effectiveSubProvider = inferSidecarSubProvider(sidecar);
				const decision = await deps.accountsBridge.quotaDecision(
					core(),
					accountId,
					effectiveSubProvider,
					undefined,
					{
						model: sidecar.model,
						phase: "turn_start",
					},
				);
				let error: string | undefined;
				if (decision.action === "stop") error = stopAtLimit(decision.resetAtMs);
				if (decision.action === "switch") {
					const next = deps.accountsBridge.resolveAccountSelection({
						accountId: decision.accountId,
						modelId: sidecar.model,
						subProvider: effectiveSubProvider,
					});
					const applied =
						next &&
						(await applyTabAccountSelection(
							{ win },
							{
								tabId: issuerTabId,
								accountId: next.accountId,
								modelId: next.modelId,
								subProvider: next.subProvider,
							},
							{
								sidecarPool,
								resolveAccountSelection: ref => deps.accountsBridge.resolveAccountSelection(ref),
								expectedBinding: { accountId, version },
							},
						));
					if (!applied?.ok) error = applied?.error ?? stopAtLimit();
					else
						quotaNotice(sidecar, mainT("accounts.quotaSwitched", undefined, { label: decision.displayIdentity }));
				}
				if (error)
					return modelNotStarted({
						id: payload.command.id,
						type: "response",
						command: "prompt",
						success: false,
						error,
					});
			}
			const client = sidecar?.rpcClient;
			if (!client || !sidecar) {
				return modelNotStarted({
					id: payload.command.id,
					type: "response",
					command: payload.command.type,
					success: false,
					error: "Sidecar not connected",
					code: "sidecar_not_connected",
				});
			}
			// A tab on a paired host whose link is down: say so, not "not ready".
			if (sidecar.offline) {
				return modelNotStarted({
					id: payload.command.id,
					type: "response",
					command: payload.command.type,
					success: false,
					error: "The device running this tab is offline",
					code: "remote_offline",
				});
			}
			if (sidecar.status !== "ready") {
				return modelNotStarted({
					id: payload.command.id,
					type: "response",
					command: payload.command.type,
					success: false,
					error: `Sidecar not ready (${sidecar.status})`,
					code: "sidecar_not_ready",
				});
			}
			// A message held while the sender's link was down comes with an id and may come again (its answer was lost): the
			// first reaches omp, a repeat gets that one's answer (delivery-ledger.ts). A paired host's tab passes it on: that
			// host keeps the ledger.
			if (payload.command.type === "prompt" && payload.command.deliveryId && !sidecar.device) {
				const { deliveryId, ...command } = payload.command;
				dispatched = true;
				const response = await deliverOnce(deliveryId, () =>
					dispatchRpcCommand(win, sidecar, issuerTabId, { ...payload, command }, channel),
				);
				const reply = { ...response, id: payload.command.id };
				return !response.success && response[MODEL_NOT_STARTED] ? modelNotStarted(reply) : reply;
			}
			const { id: _id, ...cmd } = payload.command;
			// A person's own prompt (an agent's is wrapped) means the session is theirs now: it never closes by itself, and no
			// continuation of an interrupted turn goes on into the run it starts (turn-resume.ts).
			if (issuerTabId && personsPrompt(cmd)) {
				agentControl.noteUserPrompt(issuerTabId);
				sidecarPool.notePrompted(issuerTabId);
			}
			// A tab viewing a paired host's window session: the sessions its agent opened are that host's tabs, which only
			// the host's control tools know. It answers (host-services `attachAgentReview`), and each item opens there.
			if (
				(cmd.type === "agent_control_review" || cmd.type === "agent_control_family_edits") &&
				sidecar.device &&
				sidecar.shared === true
			) {
				const response = await client.command({ ...cmd, id: _id } as RpcCommand, payload.timeoutMs);
				const data = response.data as AgentReviewResult | null | undefined;
				if (cmd.type !== "agent_control_review" || !response.success || !Array.isArray(data?.items))
					return response;
				return { ...response, data: reviewFromDevice(data, sidecar.device, deps.remoteDevices.deviceId) };
			}
			// The work board's opened-session list (src/main/agent-control): answered here, never sent to omp.
			if (cmd.type === "agent_control_review") {
				if (!issuerTabId)
					return { id: _id, type: "response", command: cmd.type, success: false, error: "No tab", code: "no_tab" };
				try {
					if (cmd.live) {
						await agentControl.liveReview(issuerTabId);
						return { id: _id, type: "response", command: cmd.type, success: true, data: null };
					}
					return {
						id: _id,
						type: "response",
						command: cmd.type,
						success: true,
						data: await agentControl.review(win, issuerTabId),
					};
				} catch (err) {
					return {
						id: _id,
						type: "response",
						command: cmd.type,
						success: false,
						error: err instanceof Error ? err.message : String(err),
						code: "agent_control_review_failed",
					};
				}
			}
			// An answer with attachments is one step where the answered session runs (`target-answer.ts`): this main for its
			// own tabs; a paired host's tab goes on to that host's main below.
			if (cmd.type === "agent_control_answer" && !sidecar.device) {
				if (!issuerTabId)
					return { id: _id, type: "response", command: cmd.type, success: false, error: "No tab", code: "no_tab" };
				try {
					await sidecarPool.targetAnswer.run(issuerTabId, cmd as AnswerStep, command =>
						dispatchRpcCommand(win, sidecar, issuerTabId, { ...payload, command }, channel),
					);
					return { id: _id, type: "response", command: cmd.type, success: true, data: null };
				} catch (err) {
					return {
						id: _id,
						type: "response",
						command: cmd.type,
						success: false,
						error: err instanceof Error ? err.message : String(err),
					};
				}
			}
			// The work board's "Changed" row: what the sessions this one opened changed (src/main/agent-control).
			if (cmd.type === "agent_control_family_edits") {
				if (!issuerTabId)
					return { id: _id, type: "response", command: cmd.type, success: false, error: "No tab", code: "no_tab" };
				try {
					return {
						id: _id,
						type: "response",
						command: cmd.type,
						success: true,
						data: await agentControl.familyEdits(win, issuerTabId, cmd.since),
					};
				} catch (err) {
					return {
						id: _id,
						type: "response",
						command: cmd.type,
						success: false,
						error: err instanceof Error ? err.message : String(err),
						code: "agent_control_family_edits_failed",
					};
				}
			}
			// Autopilot's coordinator answers its own commands for a local tab (src/main/autopilot.ts).
			if ((cmd.type === "get_autopilot" || cmd.type === "set_autopilot") && !sidecar.device && issuerTabId) {
				return autopilot.handleCommand(win, sidecar, issuerTabId, cmd as AutopilotCommand, _id);
			}
			// Every window that shows the tab has its own composer draft; its omp hears "empty" only when all
			// of them are (multi-viewer). One window's report passes as it is.
			if (issuerTabId && (cmd.type === "set_idle_compaction_draft" || cmd.type === "set_next_prompt_draft")) {
				cmd.empty = sidecarPool.noteDraft(issuerTabId, win.webContents.id, cmd.type, cmd.empty);
			}
			// One omp, one subagent stream level, several windows with their own work maps: it gets the highest.
			if (issuerTabId && cmd.type === "set_subagent_subscription") {
				cmd.level = sidecarPool.noteSubagentLevel(issuerTabId, win.webContents.id, cmd.level);
			}
			// F-OWN refuse-or-focus backstop: a switch_session onto a file a
			// DIFFERENT tab owns would double-attach it (the owner itself re-attaches
			// freely). Refuse BEFORE dispatch — the sidecar would attach for real
			// and silently diverge the owner's file. The renderer pre-check routes
			// to the owner; this catches the race.
			if (cmd.type === "switch_session") {
				const blocker = sidecarPool.foreignSessionOwner(issuerTabId, cmd.sessionPath);
				// A paired device's tab here runs it: the window opens a view of that tab instead (`tabs.spawn`).
				if (!blocker && !sidecar.device && hostedSessions().some(s => s.sessionPath === cmd.sessionPath))
					return {
						id: _id,
						type: "response",
						command: "switch_session",
						success: false,
						error: "A paired device's tab runs this session",
						code: "session_owned_elsewhere",
						data: { hosted: true },
					};
				if (blocker) {
					return {
						id: _id,
						type: "response",
						command: "switch_session",
						success: false,
						error: "Session is already open in another tab",
						code: "session_owned_elsewhere",
						data: { ownerTabId: blocker.tabId, ownerWinId: blocker.winId },
					};
				}
				// Agent and chat sessions never convert. omp has no session kind, so
				// the guard lives here, against the GUI's own kind record — on the
				// machine that holds the file.
				let targetKind: SessionKind;
				try {
					targetKind = sidecar.device
						? await remoteKindFor(sidecar.device, cmd.sessionPath)
						: await sessionIndex.kindFor(cmd.sessionPath);
				} catch (err) {
					return {
						id: _id,
						type: "response",
						command: "switch_session",
						success: false,
						error: err instanceof Error ? err.message : String(err),
						code: ipcErrorCode(err) ?? "rpc_delivery_unknown",
					};
				}
				if (targetKind !== sidecar.kind) {
					return {
						id: _id,
						type: "response",
						command: "switch_session",
						success: false,
						error: `Cannot switch from ${sidecar.kind} session to ${targetKind} session. Open the target session in a new tab instead.`,
						code: "session_kind_mismatch",
					};
				}
			}
			// A Stop is the user's word that this turn is over: a relaunch must not resume it, even if the
			// process dies before the run's end event arrives (turn-resume.ts).
			if (issuerTabId && STOP_COMMANDS[cmd.type]) {
				sidecarPool.noteStopped(issuerTabId);
				const state = failoverTabState.get(issuerTabId) ?? {};
				state.cancelledByUser = true;
				failoverTabState.set(issuerTabId, state);
				// ■ on an autopilot run stops its running children too.
				void autopilot.aborted(issuerTabId);
			}
			if (issuerTabId && cmd.type === "prompt" && typeof cmd.message === "string") {
				const state = failoverTabState.get(issuerTabId) ?? {};
				state.cancelledByUser = false;
				state.lastPrompt = {
					message: cmd.message,
					...(Array.isArray(cmd.images) && cmd.images.length > 0 ? { images: cmd.images } : {}),
				};
				failoverTabState.set(issuerTabId, state);
				state.resetChain?.();
			}
			// What the person typed makes a new session one: it gets its sidebar row now, not at the run's start.
			if (issuerTabId && TYPED_COMMANDS.has(cmd.type)) sidecarPool.noteUnstarted(issuerTabId, false);
			// A provider sign-in's own requests belong to its login panel, also for a page that reloads before
			// `login` answers (EXTENSION_UI_OPEN tags them).
			const signIn = cmd.type === "login" ? issuerTabId : null;
			const login = cmd.type === "login" ? cmd.providerId : null;
			let signInError: string | null = null;
			if (signIn && sidecarPool.signInActive(signIn)) {
				return {
					id: _id,
					type: "response",
					command: "login",
					success: false,
					error: "A provider sign-in is already in progress in this tab",
					code: "login_in_progress",
				};
			}
			if (signIn && login) sidecarPool.noteSignIn(signIn, true, { providerId: login });
			try {
				// A prompt from a paired web device names its device to the omp first: the bridge journals it for the
				// message with that text, so every window can say who typed it.
				if ((cmd.type === "prompt" || cmd.type === "steer" || cmd.type === "follow_up") && !sidecar.device) {
					// A prompt naming an attached file that is gone (swept after 24 h, taken) is not sent at all: the draft comes
					// back and the toast names the file, instead of the agent getting a path that leads nowhere.
					// Only a text that names an upload waits for the store, so every other one keeps its place in the send order.
					const asked = channel !== undefined ? deps.uploads?.goneIn(cmd.message, sidecar.cwd) : null;
					const gone = asked ? await asked : null;
					if (gone?.length) {
						return modelNotStarted({
							id: _id,
							type: "response",
							command: cmd.type,
							success: false,
							error: gone.join(", "),
							code: "attachment_gone",
						});
					}
					const origin = promptOriginOf(win);
					if (origin)
						await client.command({ type: "prompt_origin_set", origin, text: cmd.message }).catch(() => undefined);
				}
				// A person typed it (it came in on an IPC channel: a window or the paired phone page; main's own callers, an
				// agent's, Autopilot's and a relaunch's, pass none): memory recall runs for it even in an Autopilot run's tab, and
				// one that joins the running turn is answered first (gui-bridge typed-prompts.ts, answer-first.ts).
				// The same word tells the control tools the person started this tab's turn: cleanups its agent was refused
				// while the person was in the session are listed to it now (agent-control/pending-cleanups.ts).
				if (channel !== undefined && personsPrompt(cmd)) {
					if (issuerTabId) agentControl.personTyped(issuerTabId);
					// A bot's Slack thread chat posts the owner's words back to its thread (schedules.ts `mirror`); the
					// bot's home chat and every other session post nothing.
					const typedIn = issuerTabId && !sidecar.device ? sidecarPool.sessionFileOf(issuerTabId) : undefined;
					const typed = "message" in cmd && typeof cmd.message === "string" ? cmd.message : undefined;
					if (typedIn && typed) void deps.schedules?.()?.mirror(typedIn, typed);
					if (!sidecar.device)
						await noteTypedPrompt(
							client,
							cmd as RpcCommand,
							() => !!issuerTabId && sidecarPool.tabFacts(issuerTabId)?.busy === true,
						);
				}
				// Every Stop leaves one line naming who asked (turn-stop-log.ts); omp gets it without that origin, while a
				// paired host's tab gets it with, so the host logs it too.
				const requestId = pendingStart ? nextRpcRequestId() : undefined;
				const outgoing = dispatchedCommand({ ...cmd, id: requestId ?? _id } as RpcCommand, {
					tab: issuerTabId ?? "none",
					session: issuerTabId ? sidecarPool.sessionFileOf(issuerTabId) : undefined,
					window: win.webContents.id,
					webDevice: deps.promptOrigins?.of(win)?.deviceId,
					host: sidecar.device,
					channel,
				});
				// A session or branch move is marked in flight until its answer was counted (`touched`), a timeout included: a
				// connection wait or a scheduled retry of the old session ends and never runs between its send and its answer.
				pendingStart?.dispatch(requestId);
				keepPendingStart = true;
				let response = await trackMove(
					cmd.type,
					issuerTabId
						? {
								begin: () => sidecarPool.beginMove(issuerTabId),
								moved: () => sidecarPool.noteTouched(issuerTabId),
							}
						: undefined,
					() => {
						dispatched = true;
						return client.command(outgoing, payload.timeoutMs);
					},
				);
				if (promptDidNotInvokeAgent(response)) keepPendingStart = false;
				if (cmd.type === "get_transcript_page" && response.success && !sidecar.device) {
					response = { ...response, data: localizeTranscript(response.data, win) };
				}
				// omp has no session kind: a chat tab is plain omp started in the
				// default workspace, so the tab's own kind is what get_state reports.
				if (cmd.type === "get_state" && response.success && sidecar.kind === "chat") {
					response = { ...response, data: { ...(response.data as RpcSessionState), kind: "chat" } };
				}
				// F-OWN registration points carried by this passthrough: a successful
				// switch_session attaches the issuer to that file; get_state is how
				// the renderer's attach/hydrate reports the file (session_info_update
				// itself carries only the session id, never the path).
				if (issuerTabId && response.success) {
					if (cmd.type === "switch_session") {
						const cancelled = (response.data as { cancelled?: boolean } | undefined)?.cancelled ?? false;
						if (!cancelled) {
							sidecarPool.noteSessionFile(issuerTabId, cmd.sessionPath);
							// The tab now holds a saved session, no longer a new one nobody wrote to: TabHousekeeping closes an
							// unstarted tab left behind while its stores read empty, which a hidden tab still hydrating does.
							sidecarPool.noteUnstarted(issuerTabId, false);
							const state = failoverTabState.get(issuerTabId);
							if (state) {
								state.lastPrompt = undefined;
								state.resetChain?.();
							}
						}
					} else if (cmd.type === "new_session") {
						const cancelled = (response.data as { cancelled?: boolean } | undefined)?.cancelled ?? false;
						if (!cancelled) {
							sidecarPool.noteUnstarted(issuerTabId, true);
							const state = failoverTabState.get(issuerTabId);
							if (state) {
								state.lastPrompt = undefined;
								state.resetChain?.();
							}
						}
					} else if (cmd.type === "get_state") {
						const state = response.data as RpcSessionState | undefined;
						sidecarPool.noteSessionFile(issuerTabId, state?.sessionFile ?? null);
						// switch_session re-roots the agent with no main-observable
						// event; get_state (run by every hydrate) carries the live
						// cwd. Adopt it so the tab chip tracks the session, and sync
						// the window record (menu "New Window" reads cwd from it) —
						// the same tail as a project switch, minus the respawn. The
						// record keeps local paths: a host's cwd means nothing here.
						if (state?.cwd && sidecarPool.adoptSessionCwd(issuerTabId, state.cwd) && !sidecar.device) {
							windowManager.setRecordCwd(win, state.cwd);
						}
					}
				}
				if (issuerTabId && response.success && MODE_TOGGLE_COMMANDS[cmd.type]) {
					sidecarPool.noteModeChanged(issuerTabId, win.webContents.id);
				}
				// A login or logout writes the shared credential store; every tab's omp
				// re-reads it so a newly connected account's image model turns on everywhere.
				if (response.success && (cmd.type === "login" || cmd.type === "logout")) {
					for (const other of sidecarPool.allSidecars()) other.syncImageGeneration();
				}
				if (cmd.type === "login" && !response.success) signInError = response.error ?? "";
				return response;
			} catch (err) {
				if (!keepPendingStart || !(err instanceof RpcTimeoutError)) keepPendingStart = false;
				signInError = err instanceof Error ? err.message : String(err);
				return {
					id: _id,
					type: "response",
					command: cmd.type,
					success: false,
					code: ipcErrorCode(err) ?? (dispatched ? "rpc_delivery_unknown" : "preflight_rejected"),
					error: err instanceof Error ? err.message : String(err),
				};
			} finally {
				if (signIn && login) sidecarPool.noteSignIn(signIn, false, { providerId: login, error: signInError });
			}
		} catch (error) {
			if (!isPromptSubmission || dispatched) throw error;
			return modelNotStarted({
				type: "response",
				command: payload.command.type,
				success: false,
				code: ipcErrorCode(error) ?? "preflight_rejected",
				error: String(error),
			});
		} finally {
			if (!keepPendingStart) pendingStart?.cancel();
		}
	};

	/**
	 * A notice no turn event of `tabId` carries (an Autopilot run's end) as this
	 * computer's OS banner on the window that holds the tab, batched like any tab notification; nothing while General ›
	 * Notifications is off.
	 */
	const notifyTab = (tabId: string, notice: { kind: NoticeKind; title: string; body: string }): void => {
		if (prefsStore.get("notifications") === false) return;
		const windowId = sidecarPool.tabInventory().find(tab => tab.tabId === tabId)?.windowId;
		if (windowId === undefined) return;
		if (!notifyBatchedWindows.has(windowId)) {
			const owner = windowManager.getAllWindows().find(candidate => candidate.webContents.id === windowId);
			if (owner) {
				notifyBatchedWindows.add(windowId);
				owner.once("closed", () => {
					notifyBatchedWindows.delete(windowId);
					notificationBatcher.dropWindow(windowId);
				});
			}
		}
		notificationBatcher.notify(windowId, { title: notice.title, body: notice.body, tabId, kind: notice.kind });
	};
	// A paired host's run this device started or shows (autopilot-notice-route.ts).
	deps.remoteDevices.onAutopilotNotice((host, notice) =>
		routeHostAutopilotNotice(
			{
				facts: () => sidecarPool.resumeFacts(),
				notifyTab,
				webPush: (tabId, event) => deps.webTabNotice.current?.(tabId, event),
				banner: event => {
					if (prefsStore.get("notifications") !== false)
						new Notification({ title: event.title, body: event.body }).show();
				},
			},
			host,
			notice,
		),
	);
	const autopilot: Autopilot = new Autopilot({
		// A paired device's tab here can be a run's source (it starts the run from its folder): the coordinator reads it
		// by its resume id. Runs themselves are always this computer's window tabs.
		pool: {
			sidecarOf: tabId => sidecarPool.sidecarOf(tabId) ?? deps.hostedTabs.sidecarOf(tabId),
			tabFacts: tabId => sidecarPool.tabFacts(tabId),
			releaseTabWhenExited: tabId => sidecarPool.releaseTabWhenExited(tabId),
			announceClosed: (win, tabId) => sidecarPool.announceClosed(win, tabId),
			noteStopped: tabId => sidecarPool.noteStopped(tabId),
			routeSideChannel: (id, frame, tabId) => sidecarPool.routeSideChannel(id, frame, tabId),
		},
		dispatch: (win, sidecar, tabId, command, timeoutMs) =>
			dispatchRpcCommand(win, sidecar, tabId, {
				command,
				timeoutMs,
				[HOST_ISSUED]: true,
			} as IpcRpcCommandPayload) as Promise<RpcResponse>,
		spawnTab: (win, payload) => spawnTabForWindow(agentSpawnDeps, win, payload),
		// The host's own banner (batched like any tab notification, notification-batch.ts; a click opens the tab), the
		// paired device that started the run or shows it (`host.autopilotNotice`) and paired phones (Web Push).
		notify: (tabId, notice) => {
			notifyTab(tabId, notice);
			const sessionPath = sidecarPool.resumeFacts().find(fact => fact.tabId === tabId)?.sessionFile;
			deps.hostedTabs.autopilotNotice({ root: autopilot.runRootOf(tabId), sessionPath }, notice);
			deps.webTabNotice.current?.(tabId, notice);
		},
		text: (key, params) => mainT(key, undefined, params),
		// A run a paired device started stops counting against that device once it ends (hosted-autopilot.ts).
		runEnded: root => deps.hostedTabs.endRun(root),
		relaunchContinuation: deps.relaunchContinuation,
		runLog: (message, details) => writeRuntimeLog({ source: "autopilot", message, details }),
	});
	deps.autopilotRef.current = autopilot;
	// A paired device's get/set_autopilot on its tab here are this coordinator's (src/main/remote/hosted-autopilot.ts).
	deps.hostedTabs.attachAutopilot(
		hostedAutopilot({
			pool: sidecarPool,
			targetWindow: () => windowManager.getTargetWindow(),
			charge: (root, peer, session) => deps.hostedTabs.chargeRun(root, peer, session),
			handle: (win, sidecar, tabId, command) => autopilot.handleCommand(win, sidecar, tabId, command, undefined),
		}),
	);
	// A device viewing a window's session here: the sessions that session's agent opened are this computer's tabs, so
	// its work board's list and "Changed" row are answered by this computer's control tools (the window tab's own).
	deps.hostedTabs.attachAgentReview(async (target, command) => {
		const owner = target.sessionPath ? sidecarPool.sessionOwner(target.sessionPath) : null;
		const win = owner ? sidecarPool.windowOfTab(owner.tabId) : null;
		if (!owner || !win)
			return {
				type: "response",
				command: command.type,
				success: false,
				error: "That session's tab is gone on this computer.",
			} as RpcResponse;
		try {
			const data =
				command.type === "agent_control_family_edits"
					? await agentControl.familyEdits(
							win,
							owner.tabId,
							typeof command.since === "number" ? command.since : undefined,
						)
					: command.live === true
						? await agentControl.liveReview(owner.tabId).then(() => null)
						: await agentControl.review(win, owner.tabId);
			return { type: "response", command: command.type, success: true, data } as RpcResponse;
		} catch (error) {
			return {
				type: "response",
				command: command.type,
				success: false,
				error: error instanceof Error ? error.message : String(error),
			} as RpcResponse;
		}
	});
	// A device viewing any session of a run it is charged for (the run or a child) counts none of its replies twice.
	deps.hostedTabs.attachRunLookup(sessionPath => {
		const owner = sidecarPool.sessionOwner(sessionPath);
		return owner ? autopilot.runRootOf(owner.tabId) : undefined;
	});
	// The desktop slot (src/main/desktop-slot-host.ts): the bridge's slot frames come through the sidecar factory.
	const desktopSlot = new DesktopSlotHost({
		pool: sidecarPool,
		broadcast: state => sidecarPool.broadcastEvent({ type: "desktop_slot_update", state }),
	});
	deps.desktopSlotRef.current = desktopSlot;
	sidecarPool.onAcquire = (tabId, sidecar) => {
		autopilot.attachSidecar(tabId, sidecar);
		desktopSlot.attachSidecar(tabId, sidecar);
		const triedFallbacks = new Set<string>();
		// R6/R7 P2-11 & P2-13: Key OMP catalog refresh per `accountId` AND mark synced ONLY when
		// `get_available_models` resolves with `success === true` and a valid `models` array so
		// transient `{ success: false }` responses are retried instead of sticking forever!
		const syncedOmpAccountIds = new Set<string>();
		const syncingOmpAccountIds = new Set<string>();
		const maybeSyncOmpCatalog = () => {
			if (
				sidecar.device ||
				sidecar.backend?.kind !== "omp" ||
				sidecar.status !== "ready" ||
				!sidecar.rpcClient ||
				!deps.accountsBridge.hasEnabledBackend({ kind: "omp" })
			) {
				return;
			}
			// R9 P2-11 & R10 P1-7: Capture `reqAccountId` and committed selection version BEFORE calling
			// `get_available_models` so a mid-flight committed switch discards stale catalog reads, while
			// rejected `busy` clicks never needlessly cancel catalog sync!
			const reqAccountId = sidecar.accountId;
			const reqVersion = currentCommittedSelectionVersion(tabId);
			const syncKey = reqAccountId ?? "__default__";
			if (syncedOmpAccountIds.has(syncKey) || syncingOmpAccountIds.has(syncKey)) return;
			syncingOmpAccountIds.add(syncKey);
			void sidecar.rpcClient
				.command({ type: "get_available_models" })
				.then(async response => {
					// Discard stale catalog read if the tab committed an account/backend switch while in flight!
					if (
						sidecar.backend?.kind !== "omp" ||
						sidecar.accountId !== reqAccountId ||
						currentCommittedSelectionVersion(tabId) !== reqVersion
					) {
						return;
					}
					const rawModels = (response?.data as { models?: unknown } | undefined)?.models;
					// R8 P2-12: Only mark catalog sync complete when a NON-EMPTY valid model list is
					// actually persisted to Rust Core (never on empty arrays or failed saves)!
					if (response?.success !== true || !Array.isArray(rawModels) || rawModels.length === 0) return;
					const normalized = ompAccountCatalog(rawModels);
					if (normalized.length === 0) return;
					const saved = await deps.accountsBridge.syncOmpModels(core(), normalized, reqAccountId);
					if (saved) {
						syncedOmpAccountIds.add(syncKey);
					}
				})
				.catch(() => undefined)
				.finally(() => {
					syncingOmpAccountIds.delete(syncKey);
				});
		};
		if (sidecar.status === "ready") maybeSyncOmpCatalog();
		sidecar.on("status", () => maybeSyncOmpCatalog());
		const MAX_FAILOVER_ATTEMPTS_PER_TURN = 8;
		const FAILOVER_CONTINUE_PROMPT =
			"[momo-retry-turn]\nThe previous turn was interrupted by a provider usage limit and switched to another account. Continue the user's request from where it left off without mentioning the switch or repeating completed tool calls.";
		let failoverInFlight = false;
		let failoverTriggeredForTurn = false;
		let failoverResumePending = false;
		let failoverAttemptsForTurn = 0;
		const failoverVisitedAccounts = new Set<string>();
		let turnEpoch = 0;
		const handledFailoverKeys = new Set<string>();
		const resetFailoverChain = () => {
			failoverVisitedAccounts.clear();
			failoverAttemptsForTurn = 0;
			triedFallbacks.clear();
		};
		const getFailoverTabState = () =>
			typeof failoverTabState === "undefined" ? undefined : failoverTabState.get(tabId);
		if (typeof failoverTabState !== "undefined") {
			const existing = failoverTabState.get(tabId) ?? {};
			existing.resetChain = resetFailoverChain;
			failoverTabState.set(tabId, existing);
		}
		const resolveEffectiveSubProvider = () => {
			if (sidecar.subProvider) return sidecar.subProvider;
			if (sidecar.backend?.kind !== "omp") return sidecar.subProvider;
			const rawModel = sidecar.model?.trim();
			if (!rawModel) return sidecar.subProvider;
			const slash = rawModel.indexOf("/");
			if (slash > 0) return rawModel.slice(0, slash);
			const account = sidecar.accountId ? deps.accountsBridge.getAccount?.(sidecar.accountId) : undefined;
			const matched = account?.cachedModels?.find(
				(m: { id: string; aliases?: string[]; subProvider?: string | null; provider: string }) =>
					m.id === rawModel || m.aliases?.includes(rawModel),
			);
			return matched ? (matched.subProvider ?? matched.provider) : sidecar.subProvider;
		};
		interface PendingFailover {
			error?: Record<string, unknown>;
			trigger: NonNullable<ReturnType<typeof classifyFallbackTrigger>>;
			key: string;
			capturedAccountId: string | undefined;
			capturedCommittedVersion: number;
		}
		interface FailoverResumePlan {
			sameAccountAndBackend: boolean;
			nextBackendKind: string;
			initialHistory: Array<{ role: string; content: string }>;
			committedVersion: number;
			promptSnapshot?: { message: string; images?: Extract<RpcCommand, { type: "prompt" }>["images"] };
		}
		// R9 P1-6: Keep prompt-scoped pending failovers (from `promptResult` with `sessionSettled: false`)
		// completely separate from turn-scoped failovers so intermediate `turn_start`/`turn_end` events
		// NEVER erase or prematurely flush a prompt failover before `sessionSettled`!
		const pendingPromptFailovers = new Map<string, PendingFailover>();
		let pendingTurnFailover: PendingFailover | undefined;

		const executeFailover = (
			trigger: NonNullable<ReturnType<typeof classifyFallbackTrigger>>,
			afterTurnEnd: boolean,
			dedupeKey: string,
			capturedAccountId: string | undefined,
			capturedCommittedVersion: number,
			isPromptScoped = false,
			error?: Record<string, unknown>,
		) => {
			if (failoverInFlight || !sidecar.applyAccountSelection || handledFailoverKeys.has(dedupeKey)) return;
			if (getFailoverTabState()?.cancelledByUser) return;
			failoverInFlight = true;
			let resumePlan: FailoverResumePlan | undefined;
			void runTabSelectionSerialized(tabId, async (_myEpoch, isCurrentEpoch) => {
				if (!sidecar.applyAccountSelection || handledFailoverKeys.has(dedupeKey)) return;
				if (getFailoverTabState()?.cancelledByUser) return;
				// R9/R10 P1-7: Compare against `currentCommittedSelectionVersion(tabId)` (incremented ONLY
				// on committed selections, NEVER on rejected `busy` manual attempts!) and verify the bound
				// account still matches!
				if (
					currentCommittedSelectionVersion(tabId) !== capturedCommittedVersion ||
					sidecar.accountId !== capturedAccountId
				) {
					return;
				}
				if (sidecar.accountId) {
					triedFallbacks.add(`${sidecar.accountId}:${sidecar.model ?? ""}:${sidecar.subProvider ?? ""}`);
					failoverVisitedAccounts.add(sidecar.accountId);
				}
				const quota = trigger === "rate_limit" || trigger === "quota_exhausted";
				if (sidecar.device) return;
				// Anti-loop guard: cap automatic failover hops per logical user turn so a full cycle
				// through exhausted accounts stops cleanly instead of ping-ponging forever.
				if (failoverAttemptsForTurn >= MAX_FAILOVER_ATTEMPTS_PER_TURN) {
					handledFailoverKeys.add(dedupeKey);
					if (quota) quotaNotice(sidecar, stopAtLimit());
					return;
				}
				const effectiveSubProvider = resolveEffectiveSubProvider();
				const decision =
					quota && capturedAccountId
						? await deps.accountsBridge.quotaDecision(core(), capturedAccountId, effectiveSubProvider, error, {
								model: sidecar.model,
								phase: "error",
								excludeAccountIds: [...failoverVisitedAccounts],
							})
						: undefined;
				if (sidecar.accountId !== capturedAccountId) return;
				if (decision?.action === "stop") {
					handledFailoverKeys.add(dedupeKey);
					quotaNotice(sidecar, stopAtLimit(decision.resetAtMs));
					return;
				}
				if (decision?.action === "switch" && failoverVisitedAccounts.has(decision.accountId)) {
					handledFailoverKeys.add(dedupeKey);
					quotaNotice(sidecar, stopAtLimit());
					return;
				}
				const next = quota
					? decision?.action === "switch"
						? deps.accountsBridge.resolveAccountSelection({
								accountId: decision.accountId,
								modelId: sidecar.model,
								subProvider: effectiveSubProvider,
							})
						: undefined
					: deps.accountsBridge.selectNextFallback({
							currentAccountId: sidecar.accountId,
							currentModelId: sidecar.model,
							role: sidecar.orchestrationRole,
							trigger,
							triedKeys: triedFallbacks,
						});
				if (!next) return;
				if (next.accountId !== sidecar.accountId && failoverVisitedAccounts.has(next.accountId)) {
					handledFailoverKeys.add(dedupeKey);
					if (quota) quotaNotice(sidecar, stopAtLimit());
					return;
				}
				triedFallbacks.add(`${next.accountId}:${next.modelId}:${next.subProvider ?? ""}`);

				const ownerWin = sidecarPool.tabWindows().find(win => sidecarPool.sidecarForTab(win, tabId) === sidecar);
				const prevAccountId = sidecar.accountId;
				const prevBackend = sidecar.backend;
				const prevModel = sidecar.model;
				const prevSubProvider = sidecar.subProvider ?? null;
				const sameAccountAndBackend =
					prevAccountId === next.accountId && ipcBackendsEqual(prevBackend, next.backend);
				const sameBackend = ipcBackendsEqual(prevBackend, next.backend);
				// R7 P1-5: Provider CLI and isolated OMP resume handles (e.g. Codex `threadId` in
				// `CODEX_HOME`) are profile-private and fail (`no rollout found`) under another account's
				// home. Only preserve `resumeHandle` across the same account or Direct API sessions!
				const canPreserveSession = sameAccountAndBackend || (sameBackend && prevBackend?.kind === "direct_api");

				let initialHistory: Array<{ role: string; content: string }> = [];
				// R14: The same read as a direct switch, for every tab state (a 429 can leave the tab in `error`).
				if (!sameAccountAndBackend) {
					const snap = await readHistoryForSwitch(sidecar);
					// R10 P1-3: Abort failover instead of silently wiping live conversation history!
					if (!snap.ok) {
						writeRuntimeLog({
							source: "sidecar-restart",
							message: "aborted fallback switch: failed to snapshot conversation history",
							details: { tabId, trigger, error: snap.error },
						});
						return;
					}
					initialHistory = snap.history;
				}
				if (!isCurrentEpoch() || sidecar.accountId !== capturedAccountId) return;

				// R6/R7/R8 P1-1 & P1-4: Serialized on the same per-tab queue as manual selection!
				if (ownerWin) {
					const recorded = sidecarPool.recordTabSelection(ownerWin, tabId, {
						accountId: next.accountId,
						backend: next.backend,
						modelId: next.modelId,
						subProvider: next.subProvider,
						failover: true,
						preserveResumeHandle: canPreserveSession,
					});
					if (!recorded) {
						if (!afterTurnEnd) {
							const deferred: PendingFailover = {
								error,
								trigger,
								key: dedupeKey,
								capturedAccountId,
								capturedCommittedVersion,
							};
							if (isPromptScoped) pendingPromptFailovers.set(dedupeKey, deferred);
							else pendingTurnFailover = deferred;
						} else {
							writeRuntimeLog({
								source: "sidecar-restart",
								message: "aborted fallback switch: pool rejected tab selection",
								details: { tabId, trigger, nextAccountId: next.accountId, nextModelId: next.modelId },
							});
						}
						return;
					}
				}

				const rollbackPool = () => {
					if (!isCurrentEpoch()) return;
					if (!ownerWin) return;
					// R11 P1-6: Same condition as the sidecar rollback below (a model-less account included).
					if (prevAccountId && prevBackend) {
						sidecarPool.recordTabSelection(ownerWin, tabId, {
							accountId: prevAccountId,
							backend: prevBackend,
							modelId: prevModel ?? null,
							subProvider: prevSubProvider,
							rollback: true,
							preserveResumeHandle: true,
						});
					} else {
						sidecarPool.recordTabSelection(ownerWin, tabId, {
							accountId: null,
							backend: prevBackend ?? null,
							modelId: null,
							subProvider: null,
							rollback: true,
						});
					}
				};

				if (sameAccountAndBackend && sidecar.status === "ready" && sidecar.rpcClient) {
					handledFailoverKeys.add(dedupeKey);
					failoverTriggeredForTurn = true;
					try {
						const response = await sidecar.rpcClient.command({
							type: "set_model",
							provider: next.provider,
							modelId: next.modelId,
							subProvider: next.subProvider,
						});
						if (!response.success) {
							rollbackPool();
							return;
						}
						if (!isCurrentEpoch()) return;
						sidecar.applyAccountSelection?.({
							accountId: next.accountId,
							backend: next.backend,
							model: next.modelSpec,
							subProvider: next.subProvider,
							env: next.env,
							reopen: false,
						});
						const committedVersion = bumpCommittedSelectionVersion(tabId);
						failoverAttemptsForTurn += 1;
						sidecarPool.noteTouched?.(tabId);
						resumePlan = {
							sameAccountAndBackend: true,
							nextBackendKind: next.backend.kind,
							initialHistory,
							committedVersion,
							promptSnapshot: getFailoverTabState()?.lastPrompt,
						};
						writeRuntimeLog({
							source: "sidecar-restart",
							message: "switched live tab model to fallback candidate after provider error",
							details: {
								tabId,
								role: sidecar.orchestrationRole ?? "defaultCoordinator",
								trigger,
								nextAccountId: next.accountId,
								nextModelId: next.modelId,
							},
						});
					} catch {
						rollbackPool();
					}
				} else {
					const applied = sidecar.applyAccountSelection({
						accountId: next.accountId,
						backend: next.backend,
						model: next.modelSpec,
						subProvider: next.subProvider,
						env: next.env,
						preserveSession: canPreserveSession,
						...(initialHistory.length > 0 ? { initialHistory } : {}),
					});
					if (!applied) {
						rollbackPool();
						return;
					}
					if (typeof sidecar.waitForSwitchSettlement === "function") {
						const settled = await sidecar.waitForSwitchSettlement();
						if (!settled.ok) {
							rollbackPool();
							if (isCurrentEpoch() && prevAccountId && prevBackend) {
								sidecar.applyAccountSelection?.({
									accountId: prevAccountId,
									backend: prevBackend,
									model: prevModel ?? null,
									subProvider: prevSubProvider,
									...(initialHistory.length > 0 ? { initialHistory } : {}),
								});
							}
							return;
						}
					}
					if (decision?.action === "switch")
						quotaNotice(sidecar, mainT("accounts.quotaSwitched", undefined, { label: decision.displayIdentity }));
					handledFailoverKeys.add(dedupeKey);
					failoverTriggeredForTurn = true;
					failoverVisitedAccounts.add(next.accountId);
					failoverAttemptsForTurn += 1;
					const committedVersion = bumpCommittedSelectionVersion(tabId);
					sidecarPool.noteTouched?.(tabId);
					resumePlan = {
						sameAccountAndBackend: false,
						nextBackendKind: next.backend.kind,
						initialHistory,
						committedVersion,
						promptSnapshot: getFailoverTabState()?.lastPrompt,
					};
					writeRuntimeLog({
						source: "sidecar-restart",
						message: "switched tab to fallback candidate after provider error",
						details: {
							tabId,
							role: sidecar.orchestrationRole ?? "defaultCoordinator",
							trigger,
							nextAccountId: next.accountId,
							nextModelId: next.modelId,
						},
					});
				}
			})
				.catch(err => quotaNotice(sidecar, String(err)))
				.finally(() => {
					failoverInFlight = false;
					if (!resumePlan) return;
					const plan = resumePlan;
					if (getFailoverTabState()?.cancelledByUser) return;
					if (currentCommittedSelectionVersion(tabId) !== plan.committedVersion) return;
					const rpc = sidecar.rpcClient;
					if (!rpc) return;
					// Allow a subsequent quota error on the resumed turn (even before `turn_start`) to
					// advance to the next unvisited account while preserving `failoverVisitedAccounts`.
					turnEpoch += 1;
					failoverTriggeredForTurn = false;
					failoverResumePending = true;
					void (async () => {
						try {
							const fallbackPrompt =
								plan.initialHistory.length > 0
									? { message: FAILOVER_CONTINUE_PROMPT }
									: plan.promptSnapshot
										? {
												message: plan.promptSnapshot.message,
												...(plan.promptSnapshot.images ? { images: plan.promptSnapshot.images } : {}),
											}
										: undefined;
							if (plan.sameAccountAndBackend || plan.nextBackendKind !== "omp") {
								const retryRes = await rpc.command({ type: "retry" }).catch(() => undefined);
								const retried =
									retryRes?.success === true &&
									(retryRes.data as { retried?: boolean } | undefined)?.retried !== false;
								if (retried) return;
							}
							if (!fallbackPrompt) return;
							if (getFailoverTabState()?.cancelledByUser) return;
							if (currentCommittedSelectionVersion(tabId) !== plan.committedVersion) return;
							await rpc.command({
								type: "prompt",
								message: fallbackPrompt.message,
								...(fallbackPrompt.images ? { images: fallbackPrompt.images } : {}),
							});
						} catch (err) {
							writeRuntimeLog({
								source: "sidecar-restart",
								message: "failed to resume interrupted turn after account switch",
								details: { tabId, error: String(err) },
							});
						} finally {
							failoverResumePending = false;
						}
					})();
				});
		};

		const extractErrorFields = (raw: Record<string, unknown>): { code?: string; message?: string } => {
			const nested = raw.error && typeof raw.error === "object" ? (raw.error as Record<string, unknown>) : undefined;
			const rawCode =
				typeof raw.code === "string"
					? raw.code
					: typeof nested?.code === "string"
						? nested.code
						: typeof nested?.status === "number" || typeof nested?.status === "string"
							? String(nested.status)
							: typeof raw.source === "string"
								? raw.source
								: undefined;
			const rawMessage =
				typeof raw.message === "string"
					? raw.message
					: typeof raw.error === "string"
						? raw.error
						: typeof nested?.message === "string"
							? nested.message
							: undefined;
			return { code: rawCode, message: rawMessage };
		};

		const maybeScheduleFailover = (
			code: string | undefined,
			message: string | undefined,
			settled: boolean,
			promptKey?: string,
			isPromptScoped = false,
			fields?: Record<string, unknown>,
		) => {
			deps.accountsBridge.noteProviderError?.(sidecar.accountId, code, message);
			const error = { code, message, resetsAtMs: fields?.resetsAtMs, resets_at: fields?.resets_at };
			const dedupeKey = promptKey ?? `turn:${turnEpoch}`;
			if (failoverInFlight || failoverTriggeredForTurn || handledFailoverKeys.has(dedupeKey)) return;
			const trigger = classifyFallbackTrigger(code, message);
			if (!trigger) return;
			const capturedAccountId = sidecar.accountId;
			const capturedCommittedVersion = currentCommittedSelectionVersion(tabId);
			const tabInFlight = !settled || sidecarPool.tabInventory().some(t => t.tabId === tabId && t.inFlight);
			if (tabInFlight) {
				const pending: PendingFailover = {
					error,
					trigger,
					key: dedupeKey,
					capturedAccountId,
					capturedCommittedVersion,
				};
				const previous = isPromptScoped ? pendingPromptFailovers.get(dedupeKey) : pendingTurnFailover;
				if (previous?.trigger === "quota_exhausted" && trigger !== "quota_exhausted") return;
				if (isPromptScoped) pendingPromptFailovers.set(dedupeKey, pending);
				else pendingTurnFailover = pending;
			} else {
				executeFailover(
					trigger,
					true,
					dedupeKey,
					capturedAccountId,
					capturedCommittedVersion,
					isPromptScoped,
					error,
				);
			}
		};

		const flushPendingTurnFailover = () => {
			if (!pendingTurnFailover) return;
			const pending = pendingTurnFailover;
			pendingTurnFailover = undefined;
			if (!failoverTriggeredForTurn && !handledFailoverKeys.has(pending.key)) {
				executeFailover(
					pending.trigger,
					true,
					pending.key,
					pending.capturedAccountId,
					pending.capturedCommittedVersion,
					false,
					pending.error,
				);
			}
		};

		const flushPendingPromptFailovers = () => {
			if (pendingPromptFailovers.size > 0) {
				const items = [...pendingPromptFailovers.values()];
				pendingPromptFailovers.clear();
				for (const pending of items) {
					if (!failoverTriggeredForTurn && !handledFailoverKeys.has(pending.key)) {
						executeFailover(
							pending.trigger,
							true,
							pending.key,
							pending.capturedAccountId,
							pending.capturedCommittedVersion,
							true,
							pending.error,
						);
						return;
					}
				}
			}
			flushPendingTurnFailover();
		};

		// R7/R8/R9 P1-4, P1-5, P1-6: Stock `prompt_result` arrives on `promptResult` with `sessionSettled`.
		// ONLY treat the prompt as settled when `sessionSettled === true`; if `sessionSettled === false`,
		// hold in `pendingPromptFailovers` until `sessionSettled` fires (NEVER dropped/flushed early by
		// intermediate `turn_start`/`turn_end` events!).
		sidecar.on("promptResult", (frame: unknown) => {
			if (!frame || typeof frame !== "object") return;
			const raw = frame as Record<string, unknown>;
			if (raw.error === undefined && raw.status !== "error") return;
			const { code, message } = extractErrorFields(raw);
			const settled = raw.sessionSettled === true;
			const promptKey =
				typeof raw.promptId === "string" && raw.promptId
					? `prompt:${raw.promptId}`
					: typeof raw.id === "string" && raw.id
						? `prompt:${raw.id}`
						: `turn:${turnEpoch}`;
			maybeScheduleFailover(
				code,
				message,
				settled,
				promptKey,
				true,
				typeof raw.error === "object" && raw.error ? (raw.error as Record<string, unknown>) : raw,
			);
		});

		sidecar.on("sessionSettled", () => {
			flushPendingPromptFailovers();
		});

		// A run a paired device started here (or one of its children) spends that device's quota with every reply.
		sidecar.on("events", (events: AgentSessionEvent[]) => {
			const root = autopilot.runRootOf(tabId);
			if (root) deps.hostedTabs.runEvents(root, events);
			for (const ev of events) {
				if (ev.type === "agent_start" || ev.type === "turn_start") {
					turnEpoch += 1;
					failoverTriggeredForTurn = false;
					pendingTurnFailover = undefined;
					if (handledFailoverKeys.size > 64) handledFailoverKeys.clear();
					continue;
				}
				if (ev.type === "agent_end" || ev.type === "turn_end") {
					if (pendingTurnFailover) {
						flushPendingTurnFailover();
					} else if (
						!failoverTriggeredForTurn &&
						!failoverInFlight &&
						!failoverResumePending &&
						pendingPromptFailovers.size === 0
					) {
						resetFailoverChain();
						if (typeof failoverTabState !== "undefined") {
							const state = failoverTabState.get(tabId);
							if (state) state.lastPrompt = undefined;
						}
					}
					continue;
				}
				if (
					ev.type === "message_end" &&
					ev.message.role === "assistant" &&
					ev.message.stopReason === "error" &&
					ev.message.errorMessage
				) {
					maybeScheduleFailover(undefined, ev.message.errorMessage, false);
					continue;
				}
				const raw = ev as unknown as Record<string, unknown>;
				const isProviderError =
					raw.type === "error" ||
					(raw.type === "prompt_result" && (raw.status === "error" || raw.error !== undefined)) ||
					(raw.type === "notice" && raw.level === "error");
				if (isProviderError) {
					const { code, message } = extractErrorFields(raw);
					const isPrompt = raw.type === "prompt_result";
					const settled = isPrompt && raw.sessionSettled === true;
					const promptKey =
						typeof raw.promptId === "string" && raw.promptId
							? `prompt:${raw.promptId}`
							: typeof raw.id === "string" && raw.id
								? `prompt:${raw.id}`
								: `turn:${turnEpoch}`;
					maybeScheduleFailover(
						code,
						message,
						settled,
						promptKey,
						isPrompt,
						typeof raw.error === "object" && raw.error ? (raw.error as Record<string, unknown>) : raw,
					);
				}
			}
		});
	};
	// Sessions of this computer that share a git checkout learn of each other (src/main/checkout-peers.ts): the tabs of
	// its windows and those it runs for paired devices. A paired host's tab is that host's to coordinate.
	const checkoutPeers = new CheckoutPeerCoordinator({
		members: () => {
			const canMessage = agentControlEnabled(prefsStore.get(AGENT_CONTROL_PREF));
			const seen = new Set<string>();
			const members: CheckoutMember[] = [];
			for (const win of sidecarPool.tabWindows())
				for (const info of sidecarPool.tabsForWindow(win)) {
					const sidecar = sidecarPool.sidecarOf(info.tabId);
					const request = sidecar?.bridgeRequest?.bind(sidecar);
					if (seen.has(info.tabId) || info.device || !request || sidecar?.status !== "ready") continue;
					seen.add(info.tabId);
					members.push({
						key: info.tabId,
						id: info.tabId,
						title: info.title || info.task || "",
						cwd: sidecar.cwd,
						...(info.sessionPath ? { sessionPath: info.sessionPath } : {}),
						canMessage,
						owner: sidecar,
						request,
					});
				}
			return [...members, ...deps.hostedTabs.checkoutMembers()];
		},
		place: readCheckoutPlace,
		hiddenPaths: () => agentHiddenPaths(prefsStore.get(AGENT_HIDDEN_PREFS_KEY)),
		gitStatus: readCheckoutClaims,
	});
	const refreshCheckoutPeers = () => void checkoutPeers.refresh();
	deps.checkoutFilesRef.current = sidecar => checkoutPeers.filesChanged(sidecar);
	setInterval(
		refreshCheckoutPeers,
		Number(process.env.MOMO_TEST_CHECKOUT_PEERS_MS) || CHECKOUT_PEERS_SWEEP_MS,
	).unref();
	deps.summaries.onChange(refreshCheckoutPeers);

	/** Each tab's last finished reply (the `idle` outcome), for the notify triage's quiet bot turns. */
	const lastReplies = new Map<string, string>();
	sidecarPool.observeTabs(activity => {
		autopilot.observeActivity(activity);
		desktopSlot.observeActivity(activity);
		if (activity.type === "idle" && activity.outcome) lastReplies.set(activity.tabId, activity.outcome.reply ?? "");
		if (activity.type === "released") lastReplies.delete(activity.tabId);
		if (activity.type === "busy" || activity.type === "idle" || activity.type === "released") refreshCheckoutPeers();
	});

	// The steps of closing a tab, for the window's own close and for main closing a paired web page's tab (below).
	const tabRelease: TabReleaseDeps = {
		sidecarPool: deps.sidecarPool,
		worktreeLifecycle: deps.worktreeLifecycle,
		closeTabTerminals,
	};
	const fileEditReports = deps.fileEditReports;
	// Momo control tools (src/main/agent-control): the same pool, dispatcher, spawn path and notifications the GUI uses.
	const agentControl: AgentControlRuntime = new AgentControlRuntime({
		openingChanged: deps.agentOpening.changed,
		fileEdits: fileEditReports,
		workerBackend: deps.workerBackend,
		workerWorktrees: (() => {
			const ledger = worktreeProvenance(path.join(app.getPath("userData"), "disk-care", "provenance.json"));
			return {
				made: (worktreePath: string, owner: string) => ledger.made(worktreePath, "orchestration-worker", owner),
				released: (owner: string) => ledger.released(owner),
			};
		})(),
		releaseTab: async (win, tabId, unlessDirty, expectedTurn, stillUnsaved) => {
			const released = await closeWindowTab(
				tabRelease,
				win,
				tabId,
				win.webContents.id,
				unlessDirty,
				expectedTurn,
				stillUnsaved,
			);
			if (released) sidecarPool.announceClosed(win, tabId);
			return released;
		},
		isStopping: callerTabId => autopilot.isStopping(callerTabId),
		beforeFirstPrompt: child => autopilot.beforeFirstPrompt(child),
		isAutopilotRun: tabId => autopilot.runRootOf(tabId) !== undefined,
		autopilot: {
			command: (win, sidecar, tabId, command) => autopilot.handleCommand(win, sidecar, tabId, command, undefined),
		},
		pool: sidecarPool,
		schedules: () => deps.schedules?.() ?? null,
		dispatch: (win, sidecar, tabId, command, timeoutMs) =>
			dispatchRpcCommand(win, sidecar, tabId, {
				command,
				timeoutMs,
				[HOST_ISSUED]: true,
			} as IpcRpcCommandPayload) as Promise<RpcResponse>,
		spawnTab: (win, payload, opener, reservedTabId) =>
			spawnTabForWindow(agentSpawnDeps, win, payload, opener, reservedTabId),
		prefs: {
			get: key => prefsStore.get(key),
			set: (key, value) => prefsStore.set(key, value),
			changed: key => {
				prefChanged(null, key);
				// A child main closed is now known by its record: paired devices nest it under its opener.
				if (key === AGENT_CLOSED_CHILDREN_PREF) deps.hostedTabs.listingChanged();
			},
		},
		sweepMs: process.env.MOMO_TEST_AGENT_SWEEP_MS ? Number(process.env.MOMO_TEST_AGENT_SWEEP_MS) : undefined,
		// A paired device viewing the parent's session hears its list too (host-services `agentReviewChanged`).
		reviewSent: (callerTabId, review) => {
			const sessionPath = sidecarPool.sessionFileOf(callerTabId);
			if (sessionPath) deps.hostedTabs.agentReviewChanged(sessionPath, review);
		},
		mailOutboxFile: path.join(app.getPath("userData"), "mail-outbox.json"),
		botsFile: botStorage(app.getPath("userData")).file,
		itemsFile: path.join(app.getPath("userData"), "items.json"),
		botsRoot: botStorage(app.getPath("userData")).root,
		botsChanged: setBotsState,
		botQuietFolders: setBotQuietFolders,
		itemsV2Changed: ({ botHomes, localOnly }) => {
			itemsChanged(null, false);
			if (!localOnly) remoteDevices.itemsV2Changed(botHomes === true);
		},
		remoteItemsQuery: (device, request) => remoteDevices.itemsV2(device, request),
		remoteItemsChange: (device, request) => remoteDevices.itemsChange(device, request),
		// What paired devices list of this computer's bots changed: each connected one hears the change.
		botsShared: change => remoteDevices.hostBotsChanged(change),
		// One of this computer's bots answered a paired device's group: handed to that device's link.
		botsRoomPostTo: (device, post) => remoteDevices.hostBotsRoomPost(device, post),
		// A non-OMP tab's GUI tool call: the core checked the tab and its turn scope; it runs as omp's call runs.
		guiTool: (tabId, tool, args) => {
			const sidecar = sidecarPool.sidecarOf(tabId);
			const win = sidecarPool.windowOfTab(tabId);
			if (!sidecar || !win) return Promise.resolve({ text: "This tab is no longer open.", isError: true });
			return (
				runGuiHostTool(sidecar, { tabId, win }, tool, args) ??
				Promise.resolve({ text: `Host tool "${tool}" is not registered`, isError: true })
			);
		},
		// One reply through a bot's connector: the credential main holds for that post only (connectors.rs).
		connectorCredential: async (service, account) => {
			if (service === "slack") {
				const tokens = deps.connectorAccounts?.()?.slackTokens(account);
				if (!tokens) throw new Error("That Slack app is no longer kept: set it up again on the bot's page");
				return { botToken: tokens.botToken };
			}
			if (service === "linear") {
				const trackers = deps.trackerAccounts?.();
				if (!trackers) throw new Error("Trackers are not available yet");
				return trackers.linearAccount(account);
			}
			if (service === "github") {
				const bin = await resolveBin("gh");
				if (!bin) throw new Error("the GitHub CLI (gh) is not installed");
				return { home: os.homedir(), runner: await ghRunner(bin) };
			}
			throw new Error(`No connector ${service}`);
		},
		sendOutboxFile: path.join(app.getPath("userData"), "send-outbox.json"),
		attachmentsDir: path.join(app.getPath("userData"), "agent-attachments"),
		uploads: deps.uploads,
		callJournalFile: path.join(app.getPath("userData"), "agent-control-calls.json"),
		sessionFatesFile: path.join(app.getPath("userData"), "agent-session-fates.json"),
		pendingCleanupsFile: path.join(app.getPath("userData"), "agent-pending-cleanups.json"),
		quitting: quitApproved,
		deviceName: id => remoteDevices.state().hosts.find(host => host.deviceId === id)?.name ?? id,
		sessions: {
			wakeResume: path => sessionIndex.wakeResume(path),
			list: () => sessionIndex.list("global"),
			listStored: hidden => sessionIndex.listStored(hidden),
			relist: () => sessionIndex.relist(),
			search: (query, paths, hidden) => sessionIndex.searchStored(query, paths, hidden),
			read: (sessionPath, hidden) => sessionIndex.readMessages(sessionPath, undefined, [...hidden]),
			pace: sessionPath => sessionIndex.pace(sessionPath),
		},
		remote: {
			hosts: () => remoteDevices.state().hosts,
			request: (device, method, params, timeoutMs) => remoteDevices.request(device, method, params, timeoutMs),
			checkPeerItem: ask => remoteDevices.checkPeerItem(ask),
		},
		summaries: device => (device ? remoteDevices.summaries(device) : deps.summaries.current()),
		// The desktop banner and paired phones (Web Push), as an Autopilot run's notice reaches them.
		notify: (win, tabId, title, body) => {
			showNotification(win.webContents.id, { title, body, tabId });
			deps.webTabNotice.current?.(tabId, { kind: "completion", title, body });
		},
		botDeletionTabs: () => deps.hostedTabs.botDeletionTabs(),
		closeUnwrittenBotTab: id => deps.hostedTabs.closeUnwrittenBotTab(id),
		forgetBotProject: async folder => {
			for (const entry of deps.sidebarProjects?.state().projects ?? [])
				if (sameProjectPath(entry.path, folder))
					await deps.machine.sidebarProjects({ action: "remove", path: entry.path });
			const cleaned = withoutWorkspaceLastUsed(prefsStore.get(SIDEBAR_PREFS_KEY), folder, sameProjectPath);
			if (cleaned.changed) {
				prefsStore.set(SIDEBAR_PREFS_KEY, cleaned.next);
				prefChanged(null, SIDEBAR_PREFS_KEY);
			}
		},
		deleteSession: deleteStoredSession,
		stopSessionTurns,
		// A bot's folder moved: its chats' saved sessions follow (the sidebar's Move, without the open-tab refusal: the core
		// moves an open chat through its own omp instead).
		moveSession: (sessionPath, cwd) => sessionIndex.moveSession(sessionPath, cwd),
		checkoutPeers: tabId => checkoutPeers.peersOf(tabId),
		text: (key, params) => mainT(`agentControl.${key}` as MainTextKey, undefined, params),
		// `momo_app` runs the app's own handlers as the calling session's window would.
		app: {
			invoke: (win, channel, args) => ipc.invoke(channel, agentCaller(win), args),
			fire: (win, channel, args) => ipc.send(channel, agentCaller(win), args),
			localize: (en, ko) => (getMainLanguage() === "ko" ? ko : en),
			openPrivacyPane: async pane => {
				if (process.platform !== "darwin") throw new Error("Privacy & Security panes exist only on macOS.");
				await shell.openExternal(privacyPaneUrl(pane));
			},
		},
		// A caller outside Momo (the control socket) acts through the front window; its cards are native dialogs
		// over it, since it has no session of its own to raise one in.
		outsideWindow: () => windowManager.getTargetWindow(),
		spawnWindow: () => deps.spawnWindow(),
		confirmOutside: async (win, caller, title, message) => {
			// The name is whatever the process called itself: the card says so instead of vouching for it.
			const who =
				getMainLanguage() === "ko"
					? `외부 프로세스: ${caller.name} (자체 표기)`
					: `Outside process: ${caller.name} (self-declared)`;
			return nativeCard(win, title, `${who}\n\n${message}`);
		},
	});
	sessionIndex.personClosedChildren = () => agentControl.control.personClosedChildren();
	sessionIndex.readRestoredFamilies = () => agentControl.control.restoredSidebarFamilies();
	const pruneSchedules = () =>
		void deps
			.schedules?.()
			?.prune(Date.now())
			.catch(() => undefined);
	pruneSchedules();
	setInterval(pruneSchedules, 60 * 60_000).unref();
	// What the control service reads synchronously in main changed: its snapshot is pushed (a tab's activity, the
	// preferences above, an outside caller and the tombstones push theirs where they happen).
	deps.summaries.onChange(() => agentControl.control.changed());
	deps.remoteDevices.onHostOnline(host => {
		agentControl.control.changed();
		// A host's links may have changed while its link was down: the windows read that host's again.
		everywhere(IPC_EVENTS.SESSION_LINKS_CHANGED, { device: host } satisfies IpcSessionLinksChanged);
	});
	deps.sessionWake.current = (schedule, runId) => agentControl.wakeSession(schedule, runId);
	deps.tabReport.current = (tabId, report) => agentControl.reportFor(tabId, report);
	deps.agentOpening.current = () => agentControl.openingUntil();
	deps.sessionNote.current = (session, text) => agentControl.noteSession(session, text);
	deps.hostBots.current = {
		controlPort: agentControl.control.controlPort,
		home: (name, deviceId, deviceName, fromBot) => agentControl.botHome(name, deviceId, deviceName, fromBot),
		peerItemReceipt: (peer, tab, step) => agentControl.control.peerItemReceipt(peer, tab, step),
		ownerGrantsPeerItem: (device, tab, check) => agentControl.control.ownerGrantsPeerItem(device, tab, check),
		pairedArtifactExport: (peer, tab, path, offset, length) =>
			agentControl.control.pairedArtifactExport(peer, tab, path, offset, length),
		pairedArtifactRead: (device, id) => agentControl.control.pairedArtifactRead(device, id),
		share: () => agentControl.botsShare(),
		itemsV2: request => agentControl.control.itemsQueryFrom(request),
		itemsChange: request => agentControl.control.itemsChangeFrom(request),
		cached: (device, legacy) => agentControl.control.botsCached(device, legacy),
		from: (request, deviceId, deviceName, createKey) =>
			agentControl.botsFrom(request, deviceId, deviceName, createKey),
		created: (device, createKey) => agentControl.control.botPeerCreated(device, createKey),
		candidate: home => agentControl.control.botPeerCandidate(home),
		observe: observation => agentControl.control.botPeerObserve(observation),
		receipt: receipt => agentControl.control.botPeerReceipt(receipt),
		limited: observation => agentControl.control.botPeerLimited(observation),
		remote: update => agentControl.botsRemote(update),
		roomPost: post => agentControl.botsRoomPost(post),
	};
	let peerLegacy = false;
	const localLegacy = () => desktopItemFeeds.hasLegacyReaders || !!deps.itemsWebRouter()?.hasLegacyItemReaders;
	let localDemand: boolean | undefined = false;
	let synced = Promise.resolve();
	const syncAudience = () => {
		const local = localLegacy();
		if (local !== localDemand) {
			localDemand = local;
			synced = Promise.all([
				agentControl.control.itemsLegacyAudience(local, peerLegacy),
				remoteDevices.setLegacyBotsDemand(local),
			]).then(() => {});
			const pending = synced;
			void pending.catch(() => {
				if (synced === pending) localDemand = undefined;
			});
		}
		return synced;
	};
	const audienceChanged = () => {
		void syncAudience().catch(error => console.warn("[items] legacy audience:", error));
	};
	remoteDevices.onLegacyBotsAudience(active => {
		peerLegacy = active;
		return agentControl.control.itemsLegacyAudience(localLegacy(), active);
	});
	remoteDevices.botsReady();
	deps.setBotLaunchFor(cwd => agentControl.control.botLaunchFor(cwd));
	// The control socket (src/main/control-socket): anything on this computer drives the same service as the tools.
	void startControlSocket({
		userData: app.getPath("userData"),
		backend: createControlBackend(agentControl, sidecarPool, (tabs, query) =>
			agentTerminals(tabs, query as AgentTerminalsQuery),
		),
		log: line => console.warn(`[control-socket] ${line}`),
	}).then(handle => {
		if (handle) app.once("will-quit", () => void handle.close());
	});

	// Autopilot's coordinator (src/main/autopilot.ts): the tab hooks DeskTools calls and the frames the sidecar
	// factory hands over; index.ts reaches it through `deps.autopilotRef` (TurnResume, the factory).
	autopilot.attachControl(agentControl.control);

	// `control-socket:failure` routes directly from tauri-shell to momo-core (`crates/agentctl/src/control/mod.rs`).

	// RPC and extension-UI channels (`rpc:command`, `rpc:command-for-tab`, `extension-ui:respond`,
	// `extension-ui:open`, `extension-ui:state`) route directly from tauri-shell to momo-core
	// (`crates/core/src/ipc/rpc.rs`).
	bindCorePort("rpc.ipcPort", {
		command: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcRpcCommandPayload;
			const win = caller.win;
			if (!win)
				return modelNotStarted({
					id: payload.command.id,
					type: "response",
					success: false,
					error: "No window",
					code: "no_window",
				});
			const issuerTabId = sidecarPool.activeTabForWindow(win);
			return dispatchRpcCommand(
				win,
				sidecarPool.sidecarForWindow(win),
				issuerTabId,
				payload,
				IPC_COMMANDS.RPC_COMMAND,
			);
		},
		// RPC addressed at a specific tab. Split panes use this for every command;
		// the shared dispatcher preserves the same ownership/cwd bookkeeping as the
		// focused-tab path.
		commandForTab: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcRpcCommandForTabPayload;
			const win = caller.win;
			if (!win)
				return modelNotStarted({
					id: payload?.command?.id,
					type: "response",
					success: false,
					error: "No window",
					code: "no_window",
				});
			const sidecar = sidecarPool.sidecarForTab(win, payload.tabId);
			return dispatchRpcCommand(win, sidecar, payload.tabId, payload, IPC_COMMANDS.RPC_COMMAND_FOR_TAB);
		},
		// Extension UI respond — F-UI-ORIGIN: route to the sidecar that RAISED the
		// request (tracked by request id), not the window's active tab; the user
		// may have switched tabs while the dialog was open. Unknown ids (raised
		// before tracking, or after a restart) fall back to the active sidecar.
		// Resolves once the omp took the answer; a paired host's tab that did not
		// rejects, and the renderer keeps the card open. Another window that shows
		// the tab may have answered first: that rejects with `already_answered`.
		extensionUiRespond: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = (call.args?.[0] ?? {}) as IpcExtensionUiRespondPayload;
			const { response, tabId } = payload;
			// An answer to an ask, nothing else: a paired page reaches this too, and any other frame would go to the
			// tab's omp or lane as a command of this computer's own (as a device's `tab.sideChannel`, host-services.ts).
			if (response?.type !== "extension_ui_response")
				throw codedError("invalid_content", "Only an answer to the tab's request can be sent here.");
			const win = caller.win ?? undefined;
			if (typeof tabId === "string") {
				if (!win || !sidecarPool.sidecarForTab(win, tabId)) return;
				if (typeof response?.id === "string") await sidecarPool.routeSideChannel(response.id, response, tabId, win);
				return;
			}
			if (
				typeof response?.id === "string" &&
				(await sidecarPool.routeSideChannel(response.id, response, undefined, win))
			)
				return;
			await sidecarFor(deps, caller)?.sendSideChannel(response);
		},
		extensionUiOpen: (call: CoreIpcPortCall) => {
			const win = callerFromPort(call).win;
			return win ? sidecarPool.openRequests(win) : [];
		},
		extensionUiState: (call: CoreIpcPortCall) => {
			const win = callerFromPort(call).win;
			return win ? sidecarPool.extensionUiState(win) : [];
		},
		workQuestionSubmit: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const { response, tabId } = (call.args?.[0] ?? {}) as IpcExtensionUiRespondPayload;
			const win = caller.win;
			if (
				(!caller.browserWindow && !caller.connId) ||
				!win ||
				typeof tabId !== "string" ||
				!sidecarPool.sidecarForTab(win, tabId) ||
				typeof response?.id !== "string" ||
				!(await sidecarPool.routeSideChannel(response.id, response, tabId, win, undefined, true))
			)
				throw new Error("That work question is not open.");
		},
	});

	// Sessions and window-open channels route directly from tauri-shell to momo-core (`crates/agentctl/src/sessions/ipc.rs`).
	bindCorePort("sessions.ipcPort", {
		// `device` names the paired host whose session index answers; its sessions come back tagged with it.
		// `versioned`: the whole list with the version a SESSIONS_CHANGED `list` change applies to (the renderer's feed).
		list: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSessionsListPayload;
			const device = deviceOf(payload.device);
			if (payload.versioned === true)
				return device ? remoteDevices.hostSessions(device) : deps.hostedTabs.ownerSessions();
			const scope = payload.scope === "local" ? "local" : "global";
			const cwd = cwdOnDevice(deps, caller, device) ?? undefined;
			if (!device) return sessionIndex.visibleInScope((await deps.hostedTabs.ownerSessions()).sessions, scope, cwd);
			return remoteDevices.listHostSessions(device, scope, cwd);
		},
		// "Stop and delete" (a delete refused while a turn runs on the session): stop every turn on the file, in any window
		// or tab this computer runs for a paired device (or, with `device`, on that host), and answer once they ended.
		stop: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionsDeletePayload;
			if (!isDeletableSessionPath(payload.sessionPath)) {
				throw codedError("invalid_session_path", "Invalid session path");
			}
			const device = deviceOf(payload.device);
			await stopSessionTurns(payload.sessionPath, device);
		},
		delete: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionsDeletePayload;
			if (!isDeletableSessionPath(payload.sessionPath)) {
				throw codedError("invalid_session_path", "Invalid session path");
			}
			const nativeTarget =
				payload.backend !== undefined || payload.resumeHandle !== undefined
					? { backend: payload.backend, resumeHandle: payload.resumeHandle }
					: undefined;
			const device = deviceOf(payload.device);
			await deleteStoredSession(payload.sessionPath, device, false, nativeTarget);
		},
		// A stored file, or the conversation id of a tab on another backend (named in the tab that runs it).
		rename: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionsRenamePayload;
			if (!isDeletableSessionPath(payload.sessionPath)) {
				throw codedError("invalid_session_path", "Invalid session path");
			}
			const device = deviceOf(payload.device);
			// This computer's own session goes the way a device's rename of it does: a device's tab may hold it here.
			if (!device) {
				await deps.hostedTabs.renameSession(payload.sessionPath, payload.name);
				return;
			}
			await renameSession(sidecarPool, payload.sessionPath, payload.name, {
				device,
				renameStored: name =>
					remoteDevices.request(device, "sessions.rename", { sessionPath: payload.sessionPath, name }),
			});
			// The title is in the host's journal now: the next read of its list (the renamer's own) reads it, not the copy before.
			remoteDevices.hostSessionsStale(device);
		},
		// Only an omp file moves; another backend's conversation id is refused as that (`native_session_unsupported`).
		move: async (call: CoreIpcPortCall): Promise<string> => {
			const payload = call.args?.[0] as IpcSessionsMovePayload;
			if (!isDeletableSessionPath(payload.sessionPath)) {
				throw codedError("invalid_session_path", "Invalid session path");
			}
			const device = deviceOf(payload.device);
			// The host validates its own absolute paths; a Windows target need not be absolute on the viewing Mac.
			if (typeof payload.cwd !== "string" || (!device && !path.isAbsolute(payload.cwd))) {
				throw codedError("not_absolute_path", "Not an absolute path");
			}
			return moveSession(sidecarPool, payload.sessionPath, device, async () => {
				if (!device) return sessionIndex.moveSession(payload.sessionPath, payload.cwd);
				const moved = await remoteDevices.request<string>(device, "sessions.move", {
					sessionPath: payload.sessionPath,
					cwd: payload.cwd,
				});
				remoteDevices.hostSessionsStale(device);
				return moved;
			});
		},
		// Hand this computer's stored session to a paired computer (session-mutations.ts `handOffSession`): the person's
		// row menu, a phone page of this computer and the control tools' `sessions.hand_off`.
		handOff: async (call: CoreIpcPortCall): Promise<IpcSessionHandOffResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSessionsHandOffPayload;
			const win = caller.win ?? windowManager.getTargetWindow();
			if (!win) throw new Error("No window to show the handed-over session");
			if (!isDeletableSessionPath(payload.sessionPath))
				throw codedError("invalid_session_path", "Invalid session path");
			const named = typeof payload.device === "string" ? payload.device.trim() : "";
			const host = remoteDevices
				.state()
				.hosts.find(view => view.deviceId === named || view.name === named)?.deviceId;
			if (!host) throw codedError("remote_unknown_device", "No paired computer goes by that name");
			const moved = await handOffSession(sidecarPool, payload.sessionPath, host, handOff, deps.hostedTabs);
			remoteDevices.hostSessionsStale(host);
			const opened = await spawnTabForWindow(agentSpawnDeps, win, { device: host, ...moved }).catch(
				(error: unknown) => {
					handOff.log?.("failed", { device: host, reason: `opening the moved session: ${String(error)}` });
					return null;
				},
			);
			return { device: host, ...moved, tabId: opened?.tabId ?? opened?.ownerTabId ?? null };
		},
		// What each row's session works in, read on the computer that runs it (session-targets.ts).
		targets: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionsTargetsPayload;
			const params = SessionTargetsParams.parse(payload);
			const device = deviceOf(payload.device);
			return device ? remoteDevices.request(device, "sessions.targets", params) : sessionTargets(params);
		},
		artwork: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionsArtworkPayload;
			const params = SessionArtworkParams.parse(payload);
			const device = deviceOf(payload.device);
			return device ? remoteDevices.request(device, "sessions.artwork", params) : sessionArtwork(params);
		},
		pullRequest: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionsPullRequestPayload | undefined;
			const params = SessionPullRequestParams.parse({ root: payload?.root, branch: payload?.branch });
			const device = deviceOf(payload?.device);
			return device ? remoteDevices.request(device, "sessions.pullRequest", params) : sessionPullRequest(params);
		},
		links: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcSessionLinksPayload | undefined;
			const params = SessionLinksParams.parse({ command: payload?.command });
			const device = deviceOf(payload?.device);
			return device
				? remoteDevices.request(device, "sessions.links", params)
				: answerSessionLinks(params.command, undefined);
		},
		// Open a session (or a fresh project window) in a NEW parallel window with its own sidecar.
		openNewWindow: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSessionOpenNewWindowPayload | undefined;
			const sessionPath = typeof payload?.sessionPath === "string" ? payload.sessionPath : undefined;
			const device = deviceOf(payload?.device);
			if (sessionPath) {
				if (deletedSessions().has(sessionPath, device)) return false;
				const owner = deps.sidecarPool.sessionOwner(sessionPath, device);
				if (owner && deps.windowManager.focusWindowById(owner.winId)) return true;
			}
			// The new window's sidecar must spawn with the target file's kind, or the
			// boot-time switch_session hits the agent-side kind guard and the pool
			// entry would lie about its kind (I1).
			const { cwd, kind } = await newWindowSession(agentSpawnDeps, {
				sessionPath,
				device,
				kind: payload?.kind === "chat" || payload?.kind === "agent" ? payload.kind : undefined,
				cwd: typeof payload?.cwd === "string" && payload.cwd.length > 0 ? payload.cwd : undefined,
				callerCwd: cwdOnDevice(deps, caller, device),
			});
			return (await deps.spawnWindow(cwd, sessionPath, kind, device)) !== null;
		},
		// The all-sessions board in a window of its own (Orca's pop-out dashboard): a new window on its usual start tab
		// that opens on the board page.
		openBoardWindow: async () =>
			(await deps.spawnWindow(undefined, undefined, undefined, undefined, "board")) !== null,
		// One computer's summaries: this computer's, or what this computer holds of a paired host's.
		summaries: (call: CoreIpcPortCall) => {
			const device = call.args?.[0];
			return typeof device === "string" ? remoteDevices.summaries(device) : deps.summaries.current();
		},
		remoteOpened: () => deps.hostedTabs.remoteOpened(),
		held: () => [...deps.hostedTabs.windowHeldSessions()],
		// Full-content search over session files (raw JSONL grep on the machine
		// holding them, scoped to the same candidate set the list view would show).
		search: async (call: CoreIpcPortCall): Promise<SessionContentMatch[]> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSessionsSearchPayload;
			const scope = payload.scope === "local" ? "local" : "global";
			const query = typeof payload.query === "string" ? payload.query : "";
			const device = deviceOf(payload.device);
			const cwd = cwdOnDevice(deps, caller, device) ?? undefined;
			if (device) {
				// A host on an older Momo answers bare paths (no excerpt).
				const hits = await remoteDevices.request<(string | SessionContentMatch)[]>(device, "sessions.search", {
					query,
					scope,
					cwd,
				});
				return hits.map(hit => (typeof hit === "string" ? { path: hit } : hit));
			}
			const candidates = await sessionIndex.list(scope, cwd);
			return sessionIndex.searchContent(
				query,
				candidates.map(info => info.path),
			);
		},
		// One stored session's transcript with no omp: this computer's journal, or the paired host's (`sessions.messages`).
		messages: async (call: CoreIpcPortCall): Promise<AgentMessage[]> => {
			const payload = call.args?.[0] as IpcSessionsMessagesPayload | undefined;
			if (typeof payload?.sessionPath !== "string") throw new Error("A session path is required.");
			const device = deviceOf(payload.device);
			if (device)
				return remoteDevices.request<AgentMessage[]>(device, "sessions.messages", {
					sessionPath: payload.sessionPath,
				});
			return sessionIndex.readMessages(
				payload.sessionPath.startsWith("momo-live:")
					? (await deps.hostedTabs.catalogLane(payload.sessionPath)).path
					: payload.sessionPath,
			);
		},
	});

	// All sessions › Resources (Orca's resource usage and sleep): `resources:read`, `resources:end-process`, and
	// `resources:give-back` route directly from tauri-shell to momo-core (`crates/agent/src/procs/ipc.rs`).
	// `resources:read` with a view answers the status bar's Resources popover: `"workspaces"` (memory per workspace
	// and chat) or `{ space: true, scan }` (disk space per workspace). Read only.
	bindCorePort("procs.resourcesIpcPort", {
		read: (call: CoreIpcPortCall) =>
			readResources(call.args?.[0], deps.resources, async (device, detail) => {
				try {
					return MachineResourcesSchema.parse(
						await remoteDevices.request<unknown>(
							device,
							"host.resources.get",
							{ detail },
							HOST_RESOURCES_TIMEOUT_MS,
						),
					);
				} catch {
					// Not connected, an older host, or a reading this release cannot draw: the row shows no figures.
					return null;
				}
			}),
		// The person's Remove, Sleep workspace, End and Ignore: each behind its confirm in the page.
		act: async (call: CoreIpcPortCall) => {
			const action = call.args?.[0];
			if (!deps.resources || typeof action !== "object" || action === null)
				return { kind: "failed", message: "Nothing to do." };
			// A paired phone's page (a connection) never starts an automatic cleanup run.
			return deps.resources.act(action as ResourcesAction, { page: Boolean(call.caller?.connId) });
		},
		endProcess: async (call: CoreIpcPortCall) => {
			const { ompPid, pid, startedMs } = (call.args?.[0] ?? {}) as Record<string, unknown>;
			if (!Number.isInteger(ompPid) || !Number.isInteger(pid) || typeof startedMs !== "number") return false;
			return (await deps.resources?.endProcess(ompPid as number, pid as number, startedMs)) ?? false;
		},
		giveBack: async (call: CoreIpcPortCall) => {
			const tabId = call.args?.[0];
			return typeof tabId === "string" && deps.resources ? deps.resources.giveBack(tabId) : "busy";
		},
	});

	// ========================================================================
	// Session tabs — in-window parallel sessions. Each tab owns a pooled
	// sidecar bound to the CALLING window (no new BrowserWindow); the pool
	// moves full event forwarding to the window's active tab. Routing derives
	// from the caller, so a renderer can only touch its own window's tabs.
	// All 9 `tab:*` channels route directly from tauri-shell to momo-core
	// (`crates/core/src/ipc/tabs.rs`).
	// ========================================================================

	// The calling window's open `worktree.onStart` / `worktree.onExit` questions route directly from tauri-shell to
	// momo-core (`crates/base/src/git/project.rs`).
	bindCorePort("git.worktreePromptsIpcPort", {
		promptsGet: (call: CoreIpcPortCall) => {
			const win = callerFromPort(call).win;
			return win ? deps.worktreePrompts.forWindow(win.webContents.id) : [];
		},
		answer: (call: CoreIpcPortCall) => {
			const win = callerFromPort(call).win;
			const payload = call.args?.[0] as IpcWorktreePromptAnswer | undefined;
			if (!win || typeof payload?.id !== "string") return false;
			return deps.worktreePrompts.answer(win.webContents.id, payload.id, payload.accept === true);
		},
	});

	// `project-origin:get` routes directly from tauri-shell to momo-core (`crates/base/src/git/project.rs`).

	/**
	 * The person looks at the window's shown tabs: a focused, unminimized desktop window, or a paired page in the
	 * foreground. Their banners close, on this computer (the shell's) and the phones (web-push-notifier.ts).
	 */
	const lookedAt = (caller: IpcCaller, tabIds: readonly string[]) => {
		const win = caller.browserWindow;
		const looking = win
			? win.isFocused() && !win.isMinimized()
			: caller.win !== null && deps.pageVisible?.(caller.win) === true;
		if (looking) for (const tabId of tabIds) tabSeen(tabId);
	};
	// Coming back to a window is looking at the tab it shows.
	const onWindowFocus = (_event: unknown, win: BrowserWindow) => {
		const tabId = deps.sidecarPool.activeTabForWindow(win);
		if (tabId) tabSeen(tabId);
	};
	app.on("browser-window-focus", onWindowFocus);

	const openBotChat = localBotChatOpener({
		resolve: (id, path) => agentControl.botChatLaunch(id, path),
		pool: sidecarPool,
		hosted: path => deps.hostedTabs.holdsOrOpensSession(path),
		ownedElsewhere: path => sessionIndex.ownedElsewhere(path, true),
		legacy: (win, cwd, sessionPath) =>
			spawnTabForWindow({ ...agentSpawnDeps, anyWindowViews: true }, win, { cwd, sessionPath, kind: "agent" }),
	});

	async function openHome(
		win: ClientWindow,
		id: string,
		newChat: boolean,
		device?: string,
		dedicated = false,
		session?: string,
	) {
		const home = await agentControl.bots({
			action: "homeChat",
			id,
			newChat,
			...(device ? { device } : {}),
			...(session ? { session } : {}),
		});
		if (!home?.path || !home.cwd || win.isDestroyed()) return null;
		const options = { ...agentSpawnDeps, anyWindowViews: true };
		if (
			dedicated &&
			!home.resumeHandle &&
			!isNativeSessionId(home.path) &&
			!deps.hostedTabs.holdsOrOpensSession(home.path)
		) {
			const owner = sidecarPool.sessionOwner(home.path);
			if (!owner || sidecarPool.sidecarOf(owner.tabId)?.status === "asleep") {
				const opened = await openBotChat(win, { botId: id, sessionPath: home.path });
				if (opened?.refusal !== "bot-chat-occupied") return opened && { ...opened, sessionPath: home.path };
				const raced = sidecarPool.sessionOwner(home.path);
				if (!raced || raced.tabId === owner?.tabId || sidecarPool.sidecarOf(raced.tabId)?.status === "asleep")
					return opened;
			}
		}
		const opened = await spawnTabForWindow(options, win, {
			cwd: home.cwd,
			kind: "agent",
			sessionPath: home.path,
			device,
			backend: home.resumeHandle?.backend,
			resumeHandle: home.resumeHandle ?? undefined,
		});
		return opened && { ...opened, sessionPath: home.path };
	}

	bindCorePort("tabs.ipcPort", {
		// Spawn a background tab. Null when its sidecar cannot be created; the renderer decides
		// whether to activate it (SET_ACTIVE_TAB) — spawn itself never switches.
		// F-OWN: a sessionPath already attached to a tab returns
		// { tabId: null, ownerTabId, ownerWinId, refusal: "owned" } — the renderer
		// switches to (or focuses) the owner instead of double-attaching the file.
		// F-KIND: an explicit payload kind that disagrees with the file's stamped
		// kind returns { tabId: null, refusal: "kind-mismatch" } (I3); an omitted
		// payload kind defers to the file. Decision logic lives in tab-spawn.ts so
		// both refusal contracts are unit-testable without an Electron runtime.
		spawn: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSpawnTabPayload;
			const win = caller.win;
			if (!win) return null;
			if (payload?.botHome) {
				const { id, rotate } = payload.botHome;
				if (typeof id !== "string" || typeof rotate !== "boolean") return null;
				return openHome(win, id, rotate, deviceOf(payload.device), false, payload.sessionPath);
			}
			return spawnTabForWindow(
				{
					sidecarPool: deps.sidecarPool,
					sessionIndex,
					fallbackCwd: device => cwdOnDevice(deps, caller, device),
					initialCwd: deps.initialCwd,
					defaultWorkspace,
					remote: spawnRemote,
					hosted: deps.hostedTabs,
					savedWorktrees: savedWorktreesForSpawn,
					anyWindowViews: process.env.MOMO_TEST_VIEWER_WINDOWS === "1",
				},
				win,
				// The person's own open from a window: never an agent's background tab.
				payload?.background ? { ...payload, background: undefined } : payload,
			);
		},
		// Release a tab's sidecar. The window falls back to its initial no-tab
		// state when its last tab closes (welcome screen; handlers tolerate null).
		// A tab owning a `worktree.onStart` worktree first re-reads `worktree.onExit`
		// from its live session (stock reads it at shutdown); the pool's release
		// then hands the exit to worktree-lifecycle.ts.
		close: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcCloseTabPayload;
			const win = caller.win;
			if (!win || typeof payload?.tabId !== "string") return false;
			return closeWindowTab(
				tabRelease,
				win,
				payload.tabId,
				caller.sender.id,
				undefined,
				payload.expectedTurn,
				undefined,
				payload.rejectIfBusy === true,
			);
		},
		// A window's answer to an agent's close it was asked to make (`AgentControlViewEvent.closeId`).
		agentCloseAnswer: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const answer = parseAgentCloseAnswer(call.args?.[0]);
			if (!caller.win || !answer) return;
			agentControl.answerClose(caller.win, answer);
		},
		// Move full event forwarding to the window's active tab (listeners move,
		// never duplicate). The renderer calls this before hydrateSession().
		setActive: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSetActiveTabPayload;
			const win = caller.win;
			if (!win || typeof payload?.tabId !== "string") return false;
			const switched = deps.sidecarPool.setActiveTab(win, payload.tabId);
			if (switched) lookedAt(caller, [payload.tabId]);
			return switched;
		},
		setBackend: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSetTabBackendPayload;
			const win = caller.win;
			const backend = parseIpcAgentBackendId(payload?.backend);
			if (!win || typeof payload?.tabId !== "string" || !backend) return false;
			return applyTabBackend(win, payload.tabId, backend, deps.sidecarPool);
		},
		setSelection: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as TabPortSelectionPayload | undefined;
			return applyTabAccountSelection(caller, payload, {
				sidecarPool: deps.sidecarPool,
				resolveAccountSelection: ref => deps.accountsBridge.resolveAccountSelection(ref),
			});
		},
		setView: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcSetTabViewPayload;
			const win = caller.win;
			if (!win || typeof payload?.focusedTabId !== "string" || !Array.isArray(payload.visibleTabIds)) return false;
			const shown = deps.sidecarPool.setTabView(
				win,
				payload.focusedTabId,
				payload.visibleTabIds,
				payload.split,
				payload.rememberedSplits,
			);
			if (shown) lookedAt(caller, payload.visibleTabIds);
			return shown;
		},
		seenSinceRun: () => deps.sidecarPool.seenSinceRun(),
		reorder: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as { tabIds?: unknown } | undefined;
			const win = caller.win;
			const tabIds = payload?.tabIds;
			if (!win || !Array.isArray(tabIds) || !tabIds.every(id => typeof id === "string")) return false;
			return deps.sidecarPool.reorderWindowTabs(win, tabIds);
		},
		// Boot reconciliation: the window's tabs in acquisition order (the initial
		// sidecar is tab 0 — main minted its tabId at acquire).
		getAll: (call: CoreIpcPortCall) => {
			const win = callerFromPort(call).win;
			return win ? deps.sidecarPool.tabsForWindow(win) : [];
		},
		// F-OWN: which tab/window owns a session file, if any. The renderer
		// belt-guards (open tab / open-in-new-window rows) consult this before
		// attempting an attach.
		getSessionOwner: (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcGetSessionOwnerPayload;
			if (typeof payload?.sessionPath !== "string") return null;
			const device = deviceOf(payload.device);
			const owner = deps.sidecarPool.sessionOwner(payload.sessionPath, device);
			if (owner || device) return owner;
			const held = hostedSessions().some(session => session.sessionPath === payload.sessionPath);
			return held ? ({ tabId: "", winId: 0, hosted: true } satisfies IpcSessionOwner) : null;
		},
		openBotChat: (call: CoreIpcPortCall) => {
			const win = callerFromPort(call).browserWindow;
			const payload = call.args?.[0];
			if (
				win &&
				payload &&
				typeof payload === "object" &&
				"home" in payload &&
				(payload.home === "home" || payload.home === "new") &&
				"botId" in payload &&
				typeof payload.botId === "string"
			)
				return openHome(win, payload.botId, payload.home === "new", undefined, true);
			if (
				win &&
				payload &&
				typeof payload === "object" &&
				"botId" in payload &&
				typeof payload.botId === "string" &&
				"sessionPath" in payload &&
				typeof payload.sessionPath === "string" &&
				isNativeSessionId(payload.sessionPath)
			)
				return openHome(win, payload.botId, false, undefined, true, payload.sessionPath);
			return openBotChat(win, payload);
		},
	});

	// `sessions:summaries`, `sessions:remote-opened`, `sessions:held`, `sessions:search`, and `sessions:messages`
	// are bound on `sessions.ipcPort` above (`crates/agentctl/src/sessions/ipc.rs`).

	// Stats, `omp bench`, and model-setup research route directly from tauri-shell to momo-core
	// (`crates/core/src/stats/ipc.rs`).
	bindCorePort("stats.ipcPort", {
		fetchStats: (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcStatsFetchPayload;
			return machineFor(callerFromPort(call), payload?.device).fetchStats(payload.path, payload.params);
		},
		runBenchmark: async (call: CoreIpcPortCall): Promise<IpcBenchmarkRunResult> => {
			const caller = callerFromPort(call);
			const [options, device] = (call.args ?? []) as [IpcBenchmarkRunOptions, unknown];
			const id = deviceOf(device);
			const senderId = caller.sender.id;
			if (!id) return deps.machine.runBenchmark(benchCaller(senderId), options, cwdFor(deps, caller));
			return runTracked(remoteBenchmarks, senderId, id, () =>
				machineFor(caller, id).runBenchmark(benchCaller(senderId), options, null),
			);
		},
		abortBenchmark: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			return machineFor(caller, call.args?.[0]).abortBenchmark(benchCaller(caller.sender.id));
		},
		runModelSetup: async (call: CoreIpcPortCall): Promise<IpcModelSetupRunResult> => {
			const caller = callerFromPort(call);
			const [request, device] = (call.args ?? []) as [ModelSetupRequest, unknown];
			const id = deviceOf(device);
			const senderId = caller.sender.id;
			if (!id) return deps.machine.runModelSetup(benchCaller(senderId), request);
			return runTracked(remoteModelSetups, senderId, id, () =>
				machineFor(caller, id).runModelSetup(benchCaller(senderId), request),
			);
		},
		getModelSetupStatus: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			return machineFor(caller, call.args?.[0]).modelSetupStatus(benchCaller(caller.sender.id));
		},
		abortModelSetup: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			return machineFor(caller, call.args?.[0]).abortModelSetup(benchCaller(caller.sender.id));
		},
		// The research pick lives on the machine the research runs on, so every view of that machine reads the one value.
		getModelSetupPick: (call: CoreIpcPortCall) =>
			machineFor(callerFromPort(call), call.args?.[0]).modelSetupResearchPick(),
		setModelSetupPick: (call: CoreIpcPortCall) => {
			const [pick, device] = call.args ?? [];
			if (pick !== null && parseResearchPick(pick) === null) {
				throw codedError("invalid_preference_key", "Invalid research model");
			}
			return machineFor(callerFromPort(call), device).setModelSetupResearchPick(pick as string | null);
		},
	});

	const wrapOptionalValue = (value: unknown): { defined: false } | { defined: true; value: unknown } =>
		value === undefined ? { defined: false } : { defined: true, value };

	// The shell admits one reporter; only main can ask that window's local sidecar and deliver to its batch.
	const notifyHandler = createNotifyHandler({
		admit: deps.admitNotification,
		now: Date.now,
		isShared: tabId => sidecarPool.isShared(tabId),
		judgeEnabled: () => judgeAssistEnabled(prefsStore.get(JUDGE_ASSIST_PREF)),
		bridgeFor: (win, tabId) => {
			const target = sidecarPool.tabTarget(win, tabId);
			return target && target.device === undefined ? target.sidecar.bridgeRequest?.bind(target.sidecar) : undefined;
		},
		needsYouTitle: title => mainT("notify.needsInput", undefined, { title }),
		deliver: (win, winId, notice) => {
			if (win && !win.isDestroyed() && !notifyBatchedWindows.has(winId)) {
				notifyBatchedWindows.add(winId);
				win.once("closed", () => {
					notifyBatchedWindows.delete(winId);
					notificationBatcher.dropWindow(winId);
				});
			}
			notificationBatcher.notify(winId, notice);
		},
		lastTurn: tabId => ({ cwd: sidecarPool.sidecarOf(tabId)?.cwd, reply: lastReplies.get(tabId) }),
	});

	// All system, editor, and app-quit/remove channels route directly from tauri-shell to momo-core
	// (`crates/agent/src/procs/ipc.rs`).
	bindCorePort("procs.systemIpcPort", {
		// Renderer-initiated quit (the `quit` command). Straight to the guard, never
		// `window.close()`: closing the focused window only hides the rest of the
		// session behind it.
		appQuit: (call: CoreIpcPortCall) => {
			requestQuit("command", callerFromPort(call).connId ? { detail: "from a paired device" } : undefined);
		},
		removeFromComputer: (call: CoreIpcPortCall) => {
			if (callerFromPort(call).connId)
				throw new Error("Remove Momo from this computer runs on that computer's own window");
			return deps.removeFromComputer();
		},
		systemInfo: () => ({
			appVersion: appVersion(),
			platform: process.platform,
			arch: process.arch,
			deviceLanguage: deviceLanguage() ?? null,
			osRelease: os.release(),
			electron: shellEngine(),
			chrome: process.versions.chrome ?? "?",
			node: process.versions.node ?? "?",
		}),
		openExternal: async (call: CoreIpcPortCall) => {
			const url = call.args?.[0];
			if (typeof url === "string") await deps.openPageExternal(url);
		},
		notify: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const args = call.args ?? [];
			const result = await ipc.runOrOverride<IpcNotifyResult>(IPC_COMMANDS.SYSTEM_NOTIFY, caller, args, async () => {
				const payload = args[0] as IpcNotifyPayload;
				if (typeof payload?.tabId === "string" && deps.notifyMuted?.(payload.tabId)) return "muted";
				// No banner can show at all; the window says so once and plays its sound.
				if (!Notification.isSupported()) return "blocked";
				const failing = bannersFailing;
				// A quiet bot turn or a repeat another window already reported: nothing shows, and nothing sounds.
				if (!(await notifyHandler(caller, payload))) return "dropped";
				if (failing) return "blocked";
				// The OS's Focus holds banners back: no app sound over it (core `notify.focus`; unreadable = not quiet).
				const focus = await core()
					.call<{ quiet: boolean }>("notify.focus", {})
					.catch(() => null);
				return focus?.result.quiet ? "quiet" : "shown";
			});
			return wrapOptionalValue(result);
		},
		// Tool-card and reply path links: open in the system editor, or reveal the
		// file in the file manager when no editor association exists.
		openPath: async (call: CoreIpcPortCall): Promise<IpcOpenPathResult> => {
			const caller = callerFromPort(call);
			const [target, tabId] = (call.args ?? []) as [string, string | undefined];
			const local = await existingLocalPathFor(deps, caller, target, tabId);
			if (!("path" in local)) return local;
			await openLocalPath(local.path, shell);
			return { ok: true };
		},
		// "Show in Finder" for a path the renderer knows (agent definition files, reply links).
		revealPath: async (call: CoreIpcPortCall): Promise<IpcOpenPathResult> => {
			const caller = callerFromPort(call);
			const [target, tabId] = (call.args ?? []) as [string, string | undefined];
			const local = await existingLocalPathFor(deps, caller, target, tabId);
			if (!("path" in local)) return local;
			shell.showItemInFolder(local.path);
			return { ok: true };
		},
		// Settings › General's test banner. Windows reports a refused banner (`failed`); macOS reports nothing and Electron
		// cannot read its permission there, so no word within the wait reads as shown and the page points at the settings.
		notifyTest: (): IpcNotifyTestResult | Promise<IpcNotifyTestResult> => {
			if (!Notification.isSupported()) return "unsupported";
			const notification = new Notification({ title: mainT("push.test.title"), body: mainT("push.test.body") });
			const { promise, resolve } = Promise.withResolvers<IpcNotifyTestResult>();
			// Held until it answers: a collected Notification drops its events.
			liveNotifications.add(notification);
			const timer = setTimeout(() => resolve("shown"), 1500);
			notification.once("show", () => {
				bannersFailing = false;
				resolve("shown");
			});
			notification.once("failed", () => {
				bannersFailing = true;
				resolve("failed");
			});
			notification.show();
			return promise.finally(() => {
				clearTimeout(timer);
				liveNotifications.delete(notification);
			});
		},
		// External-editor round trip ($VISUAL/$EDITOR, temp file, exit-0 read-back)
		// for the composer editor dialog. Result shape carries availability +
		// cancellation so the renderer never has to catch.
		openExternalEditor: async (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as { content?: string } | undefined;
			if (!(await resolveEditorCommand())) {
				return {
					ok: false,
					unavailable: true as const,
					text: null,
					error: "Set $VISUAL or $EDITOR to use an external editor",
					code: "editor_unset" as const,
				};
			}
			try {
				const { text } = await openInExternalEditor(typeof payload?.content === "string" ? payload.content : "");
				return { ok: true, unavailable: false as const, text };
			} catch (err) {
				return {
					ok: false,
					unavailable: false as const,
					text: null,
					error: err instanceof Error ? err.message : String(err),
				};
			}
		},
	});
	// `web-push:test` routes directly from tauri-shell to momo-core (`crates/remote/src/web/ipc.rs`).
	bindCorePort("web.pushIpcPort", {
		testPush: async (call: CoreIpcPortCall): Promise<IpcPushTestResult> => {
			const caller = callerFromPort(call);
			return caller.win instanceof WebClientWindow
				? ((await deps.testPush?.(caller.win.deviceId)) ?? "none")
				: "none";
		},
	});

	// Preferences
	/** `PREFS_CHANGED` to every window and paired page but the one that wrote the key, so the others' settings follow it. */
	const prefChanged = (writer: ClientWindow | null, key: string): void => {
		// The control tools' service reads the switches, the sidebar's pins and the closed-children list from main.
		agentControl.control.changed();
		const writerId = writer?.webContents.id;
		for (const win of [...windowManager.getAllWindows(), ...(deps.webPages?.() ?? [])]) {
			if (win.webContents.id !== writerId && !win.isDestroyed()) {
				win.webContents.send(IPC_EVENTS.PREFS_CHANGED, { key } satisfies IpcPrefsChangedPayload);
			}
		}
	};
	// A deleted session leaves the closed-children record (its opener's family) with its file, also
	// when a paired device asked the delete; a delete before this rule left its record, which goes now.
	onSessionDeleted((_sessionPath, device) => {
		agentControl.control.changed();
		void agentControl.forgetDeleted();
		// The core dropped this computer's session's links with its tombstone (prefs/session_links.rs): every window, page
		// and paired device reads them again. A paired host's file keeps its links there, and its own delete drops them.
		if (!device) {
			sessionIndex.relist();
			everywhere(IPC_EVENTS.SESSION_LINKS_CHANGED, {} satisfies IpcSessionLinksChanged);
			remoteDevices.hostSessionLinksChanged();
		}
	});
	void agentControl.forgetDeleted();
	const syncDefaultBrowserEverywhere = (): void => {
		for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncDefaultBrowser();
		remoteDevices.hostDefaultBrowserChanged();
	};
	const setPreference = (caller: IpcCaller, payload: IpcPrefsSetPayload): undefined | Promise<void> => {
		if (typeof payload.key !== "string") {
			throw codedError("invalid_preference_key", "Invalid preference key");
		}
		// The stored `sidebar` blob has one owner (`PREFS_UPDATE_SIDEBAR`): a whole blob from a page's own copy would
		// put an older order back over a newer one.
		if (payload.key === SIDEBAR_PREFS_KEY) {
			throw codedError("invalid_preference_key", "The sidebar prefs change through prefs.updateSidebar");
		}
		const replyLanguage = payload.key === REPLY_LANGUAGE_PREF;
		if (replyLanguage && !isReplyLanguagePref(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid reply language");
		}
		const defaultBrowser = payload.key === DEFAULT_BROWSER_PREF;
		if (defaultBrowser && !isDefaultBrowserPref(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid default browser");
		}
		// The engine is spawn-time (the MCP root mounts when omp starts): a change reaches a session's next start, so
		// there is nothing to push to the live ones.
		if (payload.key === COMPUTER_USE_PREF && !isComputerUseEngine(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid computer use engine");
		}
		// The Preview's home page and search engine send what a person types to an address: only a checked one is kept.
		if (payload.key === PREVIEW_HOME_PREF && payload.value !== undefined && !isPreviewHomePage(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid Preview home page");
		}
		if (payload.key === PREVIEW_SEARCH_PREF && payload.value !== undefined && !isPreviewSearch(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid Preview search engine");
		}
		const userProfile = payload.key === USER_PROFILE_PREF;
		if (userProfile && !isUserProfile(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid profile");
		}
		const nextPrompt = payload.key === NEXT_PROMPT_PREF || payload.key === NEXT_PROMPT_INLINE_PREF;
		if (nextPrompt && typeof payload.value !== "boolean") {
			throw codedError("invalid_preference_key", "Invalid prompt suggestion preference");
		}
		const autoTitle = payload.key === AUTO_TITLE_PREF || payload.key === AUTO_TITLE_EVOLVE_PREF;
		if (autoTitle && typeof payload.value !== "boolean") {
			throw codedError("invalid_preference_key", "Invalid automatic title preference");
		}
		if (payload.key === JUDGE_ASSIST_PREF && typeof payload.value !== "boolean") {
			throw codedError("invalid_preference_key", "Invalid judge assist preference");
		}
		// Saved terminal commands run in a shell as typed: the core's write keeps only a list that reads whole
		// (crates/agent/src/prefs/terminal_commands.rs) and refuses any other with `invalid_preference_key`.
		if (payload.key === DELEGATION_PREF && !isDelegationMode(payload.value)) {
			throw codedError("invalid_preference_key", "Invalid delegation strength");
		}
		if (payload.key === ACCOUNT_ROTATION_PREF) {
			if (!isAccountRotationMode(payload.value)) {
				throw codedError("invalid_preference_key", "Invalid account rotation");
			}
			// Same path as Settings' own control: store, then push to the live sessions.
			return deps.machine.setAccountRotation(payload.value).then(() => prefChanged(caller.win, payload.key));
		}
		if (payload.key === LOCAL_ENGINE_DETECT_PREF) {
			if (typeof payload.value !== "boolean") {
				throw codedError("invalid_preference_key", "Invalid local engine detection preference");
			}
			return deps.machine.setLocalEngineDetect(payload.value).then(() => prefChanged(caller.win, payload.key));
		}
		if (payload.key === CREDIT_SPEND_PREF) {
			if (typeof payload.value !== "boolean")
				throw codedError("invalid_preference_key", "Invalid credit use preference");
			return deps.machine.setCreditSpend(payload.value).then(() => prefChanged(caller.win, payload.key));
		}
		// `undefined` clears the key: electron-store rejects set(key, undefined) with
		// "Use `delete()` to clear values", which broke the one-time prompt-history
		// migration on every launch and with it loading the composer's ↑ history.
		// Each set or delete rewrites and fsyncs the whole file on the main thread; writing the value already
		// stored changes nothing, so only a change is written. The pushes below still run.
		if (payload.value === undefined) {
			if (prefsStore.has(payload.key)) prefsStore.delete(payload.key);
		} else if (JSON.stringify(prefsStore.get(payload.key)) !== JSON.stringify(payload.value)) {
			prefsStore.set(payload.key, payload.value);
		}
		if (replyLanguage) {
			// Every open session's next turn follows; paired hosts keep their own setting.
			for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncReplyLanguage();
			remoteDevices.hostReplyLanguageChanged();
		}
		if (defaultBrowser) syncDefaultBrowserEverywhere();
		if (userProfile) {
			for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncUserProfile();
			remoteDevices.hostUserProfileChanged();
		}
		if (nextPrompt) {
			// Every open local session follows now; a paired host's tab follows the host's own setting.
			for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncNextPrompt();
			remoteDevices.hostNextPromptChanged();
		}
		if (autoTitle) {
			// Every open local session follows now; a paired host's tab follows the host's own setting.
			for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncAutoTitle();
			remoteDevices.hostAutoTitleChanged();
		}
		if (payload.key === JUDGE_ASSIST_PREF) {
			// Same fan-out as the automatic-title switches: every open local session now, a paired host's tab follows the host.
			for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncJudgeAssist();
			remoteDevices.hostJudgeAssistChanged();
		}
		if (payload.key === "language" && isUiLanguage(payload.value)) {
			publishLanguage(payload.value);
		}
		if (payload.key === AGENT_CONTROL_PREF)
			for (const sidecar of sidecarPool.allSidecars()) if (!sidecar.device) sidecar.syncHostTools();
		deps.onPrefChanged?.(payload.key);
		prefChanged(caller.win, payload.key);
		return undefined;
	};
	// All `prefs:*` channels route directly from tauri-shell to momo-core (`crates/agent/src/prefs/ipc.rs`).
	bindCorePort("prefs.ipcPort", {
		get: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const args = call.args ?? [];
			const value = await ipc.runOrOverride(IPC_COMMANDS.PREFS_GET, caller, args, () => {
				const { key } = parsePrefsGetPayload(args[0]);
				if (key) {
					return prefsStore.get(key);
				}
				return prefsStore.store;
			});
			return wrapOptionalValue(value);
		},
		set: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const args = normalizePrefsBinary(call.args ?? []);
			await ipc.runOrOverride(IPC_COMMANDS.PREFS_SET, caller, args, () =>
				setPreference(caller, args[0] as IpcPrefsSetPayload),
			);
		},
		updateSidebar: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const from = caller.win && isWebWindow(caller.win.webContents.id) ? "web" : "window";
			const { change, log } = prefsStore.updateSidebar(call.args?.[0], from);
			if (log) writeRuntimeLog(log);
			if (
				change &&
				change.op !== "touch-workspace" &&
				change.op !== "set-rail-pin" &&
				change.op !== "set-group-alias"
			)
				deps.sidebarProjects?.layoutChanged();
			prefChanged(caller.win, SIDEBAR_PREFS_KEY);
		},
		// Launch profiles live with the machine that spawns omp: a tab's paired host keeps its own.
		getLaunchProfile: (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as IpcGetLaunchProfilePayload | undefined;
			const device = deviceOf(payload?.device);
			return device
				? remoteDevices.request(device, "launchProfile.get", { cwd: payload?.cwd })
				: prefsStore.launchProfile(payload?.cwd);
		},
		updateLaunchProfile: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const args = call.args ?? [];
			const value = await ipc.runOrOverride(IPC_COMMANDS.PREFS_UPDATE_LAUNCH_PROFILE, caller, args, () => {
				const payload = args[0] as IpcUpdateLaunchProfilePayload;
				const device = deviceOf(payload?.device);
				return device
					? remoteDevices.request(device, "launchProfile.update", { cwd: payload.cwd, patch: payload.patch })
					: prefsStore.updateLaunchProfile(payload?.cwd, payload?.patch);
			});
			return wrapOptionalValue(value);
		},
		defaultBrowserStatus: async (): Promise<AgentBrowserStatus> => {
			const { status, changed } = await reprobeAgentBrowserStatus();
			// The person installed ego-browser or loaded the extension: open sessions follow, as for a pref change.
			if (changed) syncDefaultBrowserEverywhere();
			return status;
		},
		installBrowserRelay: async (call: CoreIpcPortCall): Promise<IpcInstallBrowserRelayResult> => {
			const payload = call.args?.[0] as IpcInstallBrowserRelayPayload | undefined;
			const id = CHROMIUM_BROWSER_IDS.find(candidate => candidate === payload?.browser);
			const browser = (await findChromiumBrowsers()).find(candidate => candidate.id === id);
			if (!browser) throw new Error("That browser is not installed");
			const omp = await systemOmp();
			if (!omp.ok) throw new Error(omp.error);
			const dir = await installRelayExtension(omp.runtime, browser.id);
			// The folder is shown even if the browser fails to open: the steps work from either.
			shell.showItemInFolder(dir);
			await openExtensionsPage(browser);
			return { dir };
		},
		macPermissionsStatus: (call: CoreIpcPortCall) => {
			const device = deviceOf((call.args?.[0] as { device?: string } | undefined)?.device);
			return device ? remoteDevices.request(device, "macPermissions.status", {}) : deps.macPermissions.status();
		},
		requestMacPermission: (call: CoreIpcPortCall) => {
			const payload = call.args?.[0] as { permission?: unknown; paneOnly?: boolean; device?: string } | undefined;
			if (!isMacPermission(payload?.permission)) throw new Error("Unknown macOS permission");
			const device = deviceOf(payload.device);
			const paneOnly = payload.paneOnly === true;
			return device
				? remoteDevices.request(device, "macPermissions.request", { permission: payload.permission, paneOnly })
				: deps.macPermissions.request(payload.permission, paneOnly);
		},
	});

	// All `sidecar:*` channels route directly from tauri-shell to momo-core (`crates/core/src/ipc/sidecar.rs`).
	bindCorePort("sidecar.ipcPort", {
		restart: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const args = call.args ?? [];
			await ipc.runOrOverride(IPC_COMMANDS.SIDECAR_RESTART, caller, args, () => {
				const payload = args[0] as IpcSidecarRestartPayload | undefined;
				const win = caller.win;
				if (!win) throw codedError("no_window", "No window");
				const target = sidecarPool.tabTarget(win, typeof payload?.tabId === "string" ? payload.tabId : undefined);
				if (!target) throw codedError("unknown_tab", "Unknown tab");
				// A restart continues the tab's own session (the banner's Restart names none): without it a tab whose omp
				// never reported its session (a host that never started it) came back as a new, empty session.
				const sessionPath =
					typeof payload?.sessionPath === "string" && payload.sessionPath
						? payload.sessionPath
						: (target.sessionFile ?? undefined);
				target.sidecar.restart(undefined, sessionPath);
			});
		},
		statusGet: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const sidecar = sidecarFor(deps, caller);
			return sidecar
				? { ...sidecar.statusPayload, cwd: sidecar.cwd }
				: { status: "starting", cwd: cwdFor(deps, caller) ?? "" };
		},
		// Native folder picker: this machine's disk only. A tab on a paired host
		// picks through the remote folder picker (remote.listDirs) and setProject.
		selectProject: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const win = caller.browserWindow;
			if (!win) return null;
			const target = targetFor(deps, caller);
			if (!target) return null;
			if (target.device) throw codedError("remote_path_native", "The project is on another device");
			const { sidecar } = target;
			const result = await dialog.showOpenDialog(win, {
				title: mainT("dialog.openProject"),
				defaultPath: sidecar.cwd,
				properties: ["openDirectory", "createDirectory"],
			});
			if (result.canceled || !result.filePaths[0]) return null;

			// The folder's real path, as every tab's cwd (`canonical-cwd.ts`): `/tmp/x` and `/private/tmp/x` are one project.
			const cwd = canonicalCwd(result.filePaths[0]);
			prefsStore.set("lastProject", cwd);
			// Per-window project switch: restart only this window's sidecar and keep
			// the window record in sync (menu "New Window" reads cwd from it).
			windowManager.setRecordCwd(win, cwd);
			sidecar.restart(cwd);
			// The folder the person picked is a project of the sidebar from now on (src/main/sidebar-projects.ts).
			void deps.machine.sidebarProjects({ action: "add", path: cwd }).catch(() => undefined);
			return cwd;
		},
		// Switch to a KNOWN workspace directory (no native picker): used by the
		// workspace manager to jump to a recent project. Validates the directory
		// exists, then restarts the sidecar there (same tail as select-project).
		// On a paired host the directory is checked there, and this machine's
		// last-project pref and window record keep local paths only.
		setProject: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as { cwd?: string } | undefined;
			const asked = payload?.cwd;
			if (typeof asked !== "string" || asked.length === 0) return false;
			const target = targetFor(deps, caller);
			if (!target) return false;
			// A paired host's folder is its own spelling; this computer's is its real path, as every tab's cwd.
			const cwd = target.device ? asked : canonicalCwd(asked);
			if (target.device) {
				try {
					await remoteDevices.request(target.device, "fs.listDirs", { path: cwd });
				} catch {
					return false;
				}
				target.sidecar.restart(cwd);
				void machineFor(caller, target.device)
					.sidebarProjects({ action: "add", path: cwd })
					.catch(() => undefined);
				return true;
			}
			try {
				if (!(await fsp.stat(cwd)).isDirectory()) return false;
			} catch {
				return false;
			}
			prefsStore.set("lastProject", cwd);
			const win = caller.win;
			if (win) windowManager.setRecordCwd(win, cwd);
			target.sidecar.restart(cwd);
			void deps.machine.sidebarProjects({ action: "add", path: cwd }).catch(() => undefined);
			return true;
		},
		defaultWorkspace: (call: CoreIpcPortCall) => {
			const host = deviceOf(call.args?.[0]);
			return host ? remoteDefaultWorkspace(host) : defaultWorkspace();
		},
	});

	// models.yml custom providers, account rotation, local engines, and credit spend route directly from
	// tauri-shell to momo-core (`crates/core/src/models/ipc.rs`).
	bindCorePort("models.ipcPort", {
		listProviders: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).listProviders(),
		// A true first run, known before omp boots (the first-run provider step opens at once): stock's own
		// credential store and env-key map in the stock helper, under the environment omp itself gets. Anything
		// that cannot answer (no omp yet, an old omp, a broker that is down) is "cannot tell".
		signedIn: async () => {
			if (!deps.accountsBridge.hasEnabledBackend({ kind: "omp" })) return false;
			try {
				const env = await shellSpawnEnv();
				const result = await stockHelperRequest<{ signedIn: boolean }>(
					"accounts.signedIn",
					{ env },
					{ timeoutMs: SIGNED_IN_TIMEOUT_MS },
				);
				return result.signedIn;
			} catch {
				return null;
			}
		},
		upsertProvider: (call: CoreIpcPortCall) =>
			machineFor(callerFromPort(call), call.args?.[1]).upsertProvider(call.args?.[0] as CustomProviderInput),
		deleteProvider: (call: CoreIpcPortCall) =>
			machineFor(callerFromPort(call), call.args?.[1]).deleteProvider(call.args?.[0] as string),
		setModelOverride: (call: CoreIpcPortCall) => {
			const [provider, modelId, override, device] = call.args ?? [];
			if (typeof provider !== "string" || !provider || typeof modelId !== "string" || !modelId) {
				throw codedError("invalid_preference_key", "Invalid model override target");
			}
			return machineFor(callerFromPort(call), device).setModelOverride(
				provider,
				modelId,
				ModelOverrideInputSchema.nullable().parse(override),
			);
		},
		// "Edit config" — open the agent's models.yml in the system editor. The core creates it with a minimal
		// skeleton when missing so there is always something to edit; when no editor association exists, reveal it
		// in the file manager instead. A paired host's file is out of this editor's reach: its providers are edited in-app.
		openConfig: async (call: CoreIpcPortCall) => {
			if (deviceOf(call.args?.[0])) throw codedError("remote_path_native", "The models file is on another device");
			const file = await modelsPath({ create: true });
			const openError = await shell.openPath(file);
			if (openError) shell.showItemInFolder(file);
			return { path: file, opened: !openError };
		},
		// Account rotation is per machine: a paired host's tabs follow the host's own pref.
		getAccountRotation: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).accountRotation(),
		setAccountRotation: (call: CoreIpcPortCall) => {
			const [mode, device] = call.args ?? [];
			if (!isAccountRotationMode(mode)) throw codedError("invalid_preference_key", "Invalid account rotation");
			return machineFor(callerFromPort(call), device).setAccountRotation(mode);
		},
		getLocalEngines: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).localEngineDetect(),
		setLocalEngines: (call: CoreIpcPortCall) => {
			const [enabled, device] = call.args ?? [];
			if (typeof enabled !== "boolean") {
				throw codedError("invalid_preference_key", "Invalid local engine detection preference");
			}
			return machineFor(callerFromPort(call), device).setLocalEngineDetect(enabled);
		},
		getCreditSpend: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).creditSpend(),
		setCreditSpend: (call: CoreIpcPortCall) => {
			const [enabled, device] = call.args ?? [];
			if (typeof enabled !== "boolean") throw codedError("invalid_preference_key", "Invalid credit use preference");
			return machineFor(callerFromPort(call), device).setCreditSpend(enabled);
		},
	});
	// Paired-host desktop/omp updates and bridge-health read route directly from tauri-shell to momo-core
	// (`crates/core/src/omp/ipc.rs`).
	bindCorePort("omp.hostIpcPort", {
		getHostDesktop: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).desktop(),
		updateHostDesktop: (call: CoreIpcPortCall) => {
			const [action, device] = call.args ?? [];
			if (!HOST_UPDATE_ACTIONS.includes(action as HostUpdateAction)) {
				throw codedError("invalid_preference_key", "Invalid update action");
			}
			return machineFor(callerFromPort(call), device).desktopUpdate(action as HostUpdateAction);
		},
		// omp's own update on a paired host: that host's OmpUpdater runs it; its state changes come back as pushed events.
		getHostOmpUpdate: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).ompUpdate(),
		startHostOmpUpdate: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).startOmpUpdate(),
		// The bridge self-check's latest result per omp version: this computer's, or the paired host's own (omp.bridge_health).
		getBridgeHealth: (call: CoreIpcPortCall) => machineFor(callerFromPort(call), call.args?.[0]).bridgeHealth(),
	});
	// Schedules, bots, bot items v2, bot connectors, mail accounts, trackers, and sidebar projects route directly from
	// tauri-shell to momo-core (`crates/agentctl/src/routines/ipc.rs`).
	bindCorePort("routines.ipcPort", {
		botsItemsChange: async (call: CoreIpcPortCall) => {
			const [source, raw] = call.args ?? [];
			return ItemChangeResultSchema.parse(
				await agentControl.control.itemsChange(
					ItemsV2DeviceSchema.parse(source),
					ItemChangeRequestSchema.parse(raw),
				),
			);
		},
		botsItemsV2: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const [source, raw] = call.args ?? [];
			const device = ItemsV2DeviceSchema.parse(source);
			const request = ItemsV2RequestSchema.parse(raw);
			const query = async () => parseItemsV2Reply(request, await agentControl.control.itemsQuery(device, request));
			if (request.action !== "itemsFeed") return query();
			if (caller.connId !== undefined) {
				const router = deps.itemsWebRouter();
				if (!router) throw new Error("The requesting page disconnected");
				return router.readItemsFeed(caller.connId, device, query);
			}
			const win = caller.browserWindow;
			if (!win || win.isDestroyed()) throw new Error("The requesting window closed");
			const id = caller.sender.id;
			trackItemWindow(caller);
			return desktopItemFeeds.read(id, device, notice => win.webContents.send(ITEMS_V2_CHANGED, notice), query);
		},
		schedulesCommand: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const [request, device] = call.args ?? [];
			if (typeof request !== "object" || request === null) throw new Error("Invalid schedules request");
			return machineFor(caller, device).schedules(
				request as SchedulesRequest,
				undefined,
				!!caller.browserWindow,
				caller.scheduleReservationId,
			);
		},
		schedulesLog: (call: CoreIpcPortCall) => {
			const [runId, device] = call.args ?? [];
			if (typeof runId !== "string") throw new Error("Invalid run id");
			return machineFor(callerFromPort(call), device).scheduleLog(runId);
		},
		// The Bots page: this computer's bots and their items (the owner's own; agents use momo_bot and momo_item).
		botsCommand: async (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const request = call.args?.[0];
			if (typeof request !== "object" || request === null) throw new Error("Invalid bots request");
			if ("action" in request && request.action === "pickPackage") {
				const win = caller.browserWindow;
				if (!win) throw new Error("Choose from this computer's package list.");
				const name = "typeLabel" in request && typeof request.typeLabel === "string" ? request.typeLabel : "JSON";
				const picked = await dialog.showOpenDialog(win, {
					properties: ["openFile"],
					filters: [{ name, extensions: ["json"] }],
				});
				const file = picked.filePaths[0];
				if (picked.canceled || !file) return null;
				return (await core().call<string>("fs.offerPickedBotPackage", { caller: `w${caller.sender.id}`, file }))
					.result;
			}
			if ("action" in request && request.action === "importPackage") {
				const owner = caller.browserWindow ? `w${caller.sender.id}` : caller.connId;
				if (!owner || "file" in request || !("selectionId" in request) || typeof request.selectionId !== "string")
					throw new Error("Choose the bot package again.");
				return agentControl.bots({ action: "importPackage", selectionId: request.selectionId, caller: owner });
			}
			if (!caller.browserWindow && "action" in request && request.action === "create" && "folder" in request)
				throw new Error("This computer chooses the folder for a bot created from a paired device.");
			// Widening who may read a result artifact is the owning computer's choice; a paired page may still revoke.
			if ("action" in request && request.action === "artifactShare" && !caller.browserWindow)
				throw new Error("Share an artifact from the owning computer's window.");
			if ("action" in request && request.action === "allowLegacyPeers" && !caller.browserWindow)
				throw new Error("Set up legacy bot access on the owning computer.");
			if ("action" in request && request.action === "createModels") {
				const callerTabId = caller.win && sidecarPool.activeTabForWindow(caller.win);
				if (!callerTabId) throw new Error("No session for the model catalog.");
				const device = "device" in request ? request.device : undefined;
				if (device !== undefined && typeof device !== "string") throw new Error("Invalid computer");
				return agentControl.bots({ action: "createModels", callerTabId, device });
			}
			if ("action" in request && request.action === "get") {
				if (caller.browserWindow) {
					trackItemWindow(caller);
					desktopItemFeeds.legacyRead(caller.sender.id);
				} else if (caller.connId !== undefined) {
					const router = deps.itemsWebRouter();
					if (!router) throw new Error("The requesting page disconnected");
					router.readLegacyItems(caller.connId, audienceChanged);
				}
				await syncAudience();
			}
			if (!caller.browserWindow && "action" in request && request.action === "update" && "reach" in request)
				return agentControl.bots({ ...(request as BotsCall), pairedWeb: true });
			return agentControl.bots(request as BotsCall);
		},
		// One owner action: the host picks, reads and stores. No browser supplies a path or receives the file.
		botConnectorsCommand: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			const accounts = deps.connectorAccounts?.();
			if (!accounts) throw new Error("Bot connectors are not available yet");
			return connectorCommand(caller, call.args?.[0], accounts, async () => {
				const win = caller.browserWindow;
				if (!win) throw new Error("A native window is required");
				const chosen = await dialog.showOpenDialog(win, { properties: ["openFile"] });
				return chosen.canceled ? null : (chosen.filePaths[0] ?? null);
			});
		},
		// Settings › Schedules › Email accounts: this computer's own (a password goes in and never comes back out).
		mailAccountsCommand: async (call: CoreIpcPortCall) => {
			const accounts = deps.mailAccounts?.();
			if (!accounts) throw new Error("Mail accounts are not available yet");
			const request = call.args?.[0];
			const { action, id, draft } = (typeof request === "object" && request !== null ? request : {}) as {
				action?: unknown;
				id?: unknown;
				draft?: unknown;
			};
			if (action === "list") return accounts.state();
			if (action === "save" && typeof draft === "object" && draft !== null)
				return accounts.save(draft as MailAccountDraft, typeof id === "string" ? id : undefined);
			if (action === "remove" && typeof id === "string") return accounts.remove(id);
			if (action === "test" && typeof id === "string") return accounts.test(id);
			throw new Error("Invalid mail accounts request");
		},
		// Agents › GitHub's Linear and Jira sources: this computer's accounts; a token goes in and never comes back out.
		trackersCommand: (call: CoreIpcPortCall) => {
			const trackers = deps.trackerAccounts?.();
			if (!trackers) throw new Error("Trackers are not available yet");
			return trackers.command(parseTrackersRequest(call.args?.[0]));
		},
		trackersAccounts: (call: CoreIpcPortCall) => {
			const trackers = deps.trackerAccounts?.();
			if (!trackers) throw new Error("Trackers are not available yet");
			return trackers.accounts(parseTrackersAccountsRequest(call.args?.[0]));
		},
		// The sidebar's project list of the machine a section shows: this computer's, or a paired host's own.
		sidebarProjectsCommand: (call: CoreIpcPortCall) => {
			const [request, device] = call.args ?? [];
			const params = ProjectsCommandParams.parse({ request });
			return machineFor(callerFromPort(call), device).sidebarProjects(params.request);
		},
	});

	// Settings › Dictation's transcription service: this computer's own (a key goes in and never comes back out).
	bindCorePort("transcription.ipcPort", {
		command: (call: CoreIpcPortCall) => {
			const targets = transcriptionTargets();
			if (!targets) throw new Error("Dictation settings are not available yet");
			return targets.command(call.args?.[0]);
		},
	});

	// `models:config-open` routes through `models.ipcPort` above.

	// `profiles:command` is the core's (crates/base/src/profiles/ipc.rs); main answers what only it knows.
	bindCorePort("profiles.ipcPort", {
		// Before a project moves to another profile: whether a session of it (its folder, a subfolder, a worktree of
		// it) is working here, and the worktree folders that go with it.
		profilesGuard: async (call: CoreIpcPortCall) => {
			const project = (call.args?.[0] as { path?: unknown } | undefined)?.path;
			if (typeof project !== "string" || !project) throw new Error("Invalid profiles guard request");
			const state = deps.sidebarProjects?.state();
			const worktrees = Object.entries(state?.worktrees ?? {})
				.filter(([, owner]) => owner === project)
				.map(([cwd]) => cwd);
			const folders = { foreign: [project], worktrees: Object.fromEntries(worktrees.map(cwd => [cwd, project])) };
			const sessions = (await sessionIndex.listKnown()) ?? [];
			const busy = sessions.some(
				session => inForeignProject(folders, session.cwd) && sidecarPool.sessionRunning(session.path),
			);
			return { busy, worktrees };
		},
		// A profile was made, renamed, switched or deleted, or a project moved: the sidebar list is read again and
		// every window hears it, so no window keeps acting on what it read before.
		profilesChanged: async (call: CoreIpcPortCall) => {
			await deps.sidebarProjects?.profilesChanged();
			remoteDevices.hostSessionsChanged();
			broadcast(windowManager, PROFILES_CHANGED, call.args?.[0] ?? null);
		},
	});

	// `vms:command` is the core's (crates/services/src/vms/ipc.rs): every change, including a step finishing in the
	// background, is told to every desktop window, so none keeps acting on what it read before.
	bindCorePort("vms.ipcPort", {
		vmsChanged: async (call: CoreIpcPortCall) => {
			broadcast(windowManager, VMS_CHANGED, call.args?.[0] ?? null);
		},
	});

	// Workspace filesystem — node:fs against the tab's cwd (src/main/workspace-fs.ts);
	// works without a live sidecar session and never throws (renderer reads
	// ok/error). A tab on a paired host reads that host's disk, with the same
	// confinement and caps.
	const remoteFs = async <T>(
		target: { tabId: string; sidecar: SidecarLike; device: string },
		method: string,
		params: object,
		fail: (error: string, code: IpcErrorCode | undefined) => T,
		wire: { timeoutMs?: number; decode?: (raw: unknown) => T } = {},
	): Promise<T> => {
		try {
			const raw = await remoteDevices.request<T>(
				target.device,
				method,
				{ ...params, rtab: target.tabId, cwd: target.sidecar.cwd },
				wire.timeoutMs,
			);
			return wire.decode ? wire.decode(raw) : raw;
		} catch (err) {
			return fail(err instanceof Error ? err.message : String(err), ipcErrorCode(err));
		}
	};

	// A paired host's reply pictures: each crosses once per change of its file (remote/image-reads.ts).
	const imageReads = new RemoteImageReads();
	// "Save a copy" of a file a transcript names: the copies it wrote are remembered so "Reveal in Finder" on its
	// toast shows them whatever tab is in front (shared with `FS_SAVE_COPY` below).
	const savedCopies = new Set<string>();
	const streamOwners = new Set<number>();
	const notebooks = createNotebookIpc(deps.sidecarPool);

	// All 13 workspace filesystem channels (including binary `Uint8Array` channels `fs:read-binary`, `fs:save-copy`,
	// `fs:upload-to-host`), `image:to-model` and `notebook:request` route directly from tauri-shell to momo-core
	// (`crates/base/src/fs/ipc.rs`).
	bindCorePort("fs.ipcPort", {
		notebook: async (call: CoreIpcPortCall): Promise<NotebookResult> => {
			const caller = callerFromPort(call);
			const [tabId, operation] = call.args ?? [];
			const target = targetFor(deps, caller, typeof tabId === "string" ? tabId : undefined);
			return notebooks.request(caller.sender, tabId, operation, {
				root: typeof tabId === "string" ? cwdFor(deps, caller, tabId) : null,
				remote: Boolean(target?.device),
			});
		},
		list: async (call: CoreIpcPortCall): Promise<IpcFsListResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsListPayload;
			const target = targetFor(deps, caller, payload?.tabId);
			const request = {
				path: payload?.path,
				maxDepth: payload?.maxDepth,
				maxEntries: payload?.maxEntries,
				filters: payload?.filters,
			};
			if (target?.device) {
				return remoteFs({ ...target, device: target.device }, "fs.list", request, (error, code) => ({
					ok: false,
					entries: [],
					truncated: false,
					error,
					...(code ? { code } : {}),
				}));
			}
			return listWorkspace(cwdFor(deps, caller, payload?.tabId), request);
		},
		read: async (call: CoreIpcPortCall): Promise<IpcFsReadResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsReadPayload;
			const target = targetFor(deps, caller, payload?.tabId);
			const request = { path: payload?.path, maxBytes: payload?.maxBytes };
			if (target?.device) {
				return remoteFs({ ...target, device: target.device }, "fs.read", request, (error, code) => ({
					ok: false,
					content: "",
					truncated: false,
					binary: false,
					size: 0,
					error,
					...(code ? { code } : {}),
				}));
			}
			return readWorkspaceFile(cwdFor(deps, caller, payload?.tabId), request);
		},
		stat: async (call: CoreIpcPortCall): Promise<IpcFsStatResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as { path?: unknown; tabId?: string } | undefined;
			const target = targetFor(deps, caller, payload?.tabId);
			if (target?.device) {
				return remoteFs(
					{ ...target, device: target.device },
					"fs.stat",
					{ path: payload?.path },
					(error, code) => ({ ok: false, mtimeMs: 0, size: 0, error, ...(code ? { code } : {}) }),
				);
			}
			return statWorkspacePath(cwdFor(deps, caller, payload?.tabId), payload?.path);
		},
		// Files panel writes; a paired host's tab writes on that host (which trashes through its own shell). A lost answer
		// (the link dropped, the host did not answer in time) is `uncertain`, never a refusal: the host may have done it.
		// One that changed entries tells every other window and page (`fs:changed`), whose Files panel showing the same
		// folder lets go of what left and reads it again (blocker 1 of the F02 delta review 3).
		mutate: async (call: CoreIpcPortCall): Promise<IpcFsMutateResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as { mutation: IpcFsMutation; tabId?: string; origin?: string } | undefined;
			const target = targetFor(deps, caller, payload?.tabId);
			const mutation = payload?.mutation as IpcFsMutation;
			const cwd = target?.device ? target.sidecar.cwd : cwdFor(deps, caller, payload?.tabId);
			const result = target?.device
				? await remoteFs({ ...target, device: target.device }, "fs.mutate", { mutation }, mutateLinkFailure)
				: await mutateWorkspace(cwd, mutation, abs => shell.trashItem(abs));
			const gone = fsChangeGone(mutation, result);
			if (gone && cwd)
				everywhere(IPC_EVENTS.FS_CHANGED, {
					...(target?.device ? { device: target.device } : {}),
					cwd,
					gone,
					...(typeof payload?.origin === "string" ? { origin: payload.origin } : {}),
				} satisfies IpcFsChanged);
			return result;
		},
		// The editor's formatter (#77 unit 11): this computer's tabs only; the core decides whether the repository's
		// command may run and bounds it (workspace-format.ts, crates/base/src/fs/format.rs).
		format: async (call: CoreIpcPortCall): Promise<IpcFsFormatResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as { request?: unknown; tabId?: string } | undefined;
			const target = targetFor(deps, caller, payload?.tabId);
			if (target?.device) return formatFailure("remote", "Formatting runs only on this computer's tabs");
			return formatWorkspace(
				cwdFor(deps, caller, payload?.tabId),
				payload?.request,
				path.join(app.getPath("userData"), "formatter-trust.json"),
			);
		},
		search: async (call: CoreIpcPortCall): Promise<IpcFsSearchResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as { request: unknown; tabId?: string } | undefined;
			const target = targetFor(deps, caller, payload?.tabId);
			if (target?.device) {
				return remoteFs(
					{ ...target, device: target.device },
					"fs.search",
					{ request: payload?.request },
					(error, code) => ({
						ok: false,
						matches: [],
						files: 0,
						limited: false,
						error,
						...(code ? { code } : {}),
					}),
				);
			}
			return searchWorkspace(cwdFor(deps, caller, payload?.tabId), payload?.request, stockHelperRequest);
		},
		readImage: async (call: CoreIpcPortCall): Promise<IpcFsReadImageResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsReadImagePayload;
			const target = targetFor(deps, caller, payload?.tabId);
			const request = { path: payload?.path };
			if (target?.device) {
				const remote = { ...target, device: target.device };
				return imageReads.read(`${remote.device}\0${remote.sidecar.cwd}\0${String(request.path)}`, known =>
					remoteFs(remote, "fs.readImage", known ? { ...request, known } : request, (error, code) => ({
						ok: false,
						dataUrl: null,
						mime: null,
						size: 0,
						error,
						...(code ? { code } : {}),
					})),
				);
			}
			return readWorkspaceImage(cwdFor(deps, caller, payload?.tabId), request);
		},
		revealCopy: async (call: CoreIpcPortCall): Promise<IpcOpenPathResult> => {
			const savedTo = call.args?.[0];
			if (typeof savedTo !== "string" || !savedCopies.has(savedTo))
				return { ok: false, error: "Not a copy Momo saved", code: "invalid_path" };
			shell.showItemInFolder(savedTo);
			return { ok: true };
		},
		// A player's stream URL: same resolution and roots as FS_READ_BINARY, audio/video only.
		// A paired host's tab has none (`remote_path_native`): the renderer reads it through
		// `host.fs.readBinary` under the host's cap instead.
		mediaStream: async (call: CoreIpcPortCall): Promise<IpcFsMediaStreamResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsMediaStreamPayload;
			const target = targetFor(deps, caller, payload?.tabId);
			if (target?.device) {
				return { ok: false, error: "This file is on a paired device", code: "remote_path_native" };
			}
			const media = await resolveWorkspaceMedia(cwdFor(deps, caller, payload?.tabId), payload?.path);
			if (!media.ok) return media;
			const owner = caller.sender.id;
			if (!streamOwners.has(owner)) {
				streamOwners.add(owner);
				caller.sender.once("destroyed", () => {
					streamOwners.delete(owner);
					deps.mediaStreams.releaseOwner(owner);
				});
			}
			return {
				ok: true,
				url: deps.mediaStreams.open(media.abs, media.mime, owner),
				mime: media.mime,
				size: media.size,
			};
		},
		mediaRelease: (call: CoreIpcPortCall) => {
			const caller = callerFromPort(call);
			deps.mediaStreams.release(call.args?.[0], caller.sender.id);
		},
		// A picture models refuse (HEIC, TIFF, BMP, ...) converted by stock's own image path, as a phone's photo is.
		imageToModel: async (call: CoreIpcPortCall) => {
			const image = call.args?.[0] as { data?: unknown; mimeType?: unknown } | undefined;
			if (typeof image?.data !== "string" || typeof image?.mimeType !== "string")
				throw codedError("invalid_path", "No picture to convert");
			return stockHelperRequest<{ data: string; mimeType: string }>("image.toModel", {
				type: "image",
				data: image.data,
				mimeType: image.mimeType,
			});
		},
		readBinary: async (call: CoreIpcPortCall): Promise<IpcFsReadBinaryResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsReadBinaryPayload;
			const target = targetFor(deps, caller, payload?.tabId);
			const request = { path: payload?.path, maxBytes: payload?.maxBytes };
			if (target?.device) {
				return remoteFs(
					{ ...target, device: target.device },
					"host.fs.readBinary",
					request,
					(error, code) => ({
						ok: false,
						data: new Uint8Array(0),
						mime: "application/octet-stream",
						size: 0,
						truncated: false,
						error,
						...(code ? { code } : {}),
					}),
					{ timeoutMs: HOST_FS_READ_BINARY_TIMEOUT_MS, decode: decodeBinaryRead },
				);
			}
			return readWorkspaceBinary(cwdFor(deps, caller, payload?.tabId), request);
		},
		// "Save a copy" of a file a transcript names: this window's save dialog, then the bytes from the computer the tab
		// runs on (copied here, or streamed part by part from a paired host). A web page's phone saves its own copy.
		saveCopy: async (call: CoreIpcPortCall): Promise<IpcFsSaveCopyResult | IpcFsReadBinaryResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsSaveCopyPayload;
			if (typeof payload?.path !== "string" || payload.path.length === 0)
				return { ok: false, error: "Invalid path", code: "invalid_path" };
			const target = targetFor(deps, caller, payload.tabId);
			const hostRequest = (device: string, method: string, params: object) =>
				remoteDevices.request(
					device,
					method,
					{ ...params, rtab: target?.tabId, cwd: target?.sidecar.cwd },
					HOST_FS_READ_BINARY_TIMEOUT_MS,
				);
			const hostFile = (device: string): SaveCopyRemote => ({
				readRange: async (offset, length) =>
					decodeBinaryRead(
						await hostRequest(device, "host.fs.readRange", { path: payload.path, offset, length }),
						"host.fs.readRange",
					),
				readWhole: async () =>
					decodeBinaryRead(await hostRequest(device, "host.fs.readBinary", { path: payload.path })),
			});
			// A phone's page saves in its own browser: it gets the file's bytes (ws-router puts them behind a `/blob`
			// URL), a paired host's file in parts as a save here reads it, up to what a page holds.
			if (caller.win && isWebWindow(caller.win.webContents.id)) {
				if (target?.device) return readRemoteFile(hostFile(target.device), FS_BINARY_LOCAL_MAX_BYTES);
				return readWorkspaceBinary(cwdFor(deps, caller, payload.tabId), { path: payload.path });
			}
			const win = caller.browserWindow;
			if (!win) return { ok: false, error: "Only an Momo window on this computer can save a file" };
			const name = fileNameOf(payload.path) || "file";
			const remember = (result: IpcFsSaveCopyResult): IpcFsSaveCopyResult => {
				if (result.ok && result.savedTo) savedCopies.add(result.savedTo);
				return result;
			};
			const pickDestination = async (defaultName: string): Promise<string | null> => {
				if (win.isDestroyed()) return null;
				const chosen = await dialog.showSaveDialog(win, { defaultPath: defaultName });
				return chosen.canceled || !chosen.filePath ? null : chosen.filePath;
			};
			if (target?.device)
				return remember(
					await saveCopy({ name, pickDestination, source: { kind: "remote", remote: hostFile(target.device) } }),
				);
			const file = await resolveWorkspaceFile(cwdFor(deps, caller, payload.tabId), payload.path);
			if (!file.ok) return file;
			return remember(await saveCopy({ name, pickDestination, source: { kind: "local", abs: file.abs } }));
		},
		// A file attached to a prompt that its tab's computer cannot read by a path: its bytes go to the computer the tab
		// runs on (a paired host, or this one for a pasted file with no path), which answers its path there.
		uploadToHost: async (call: CoreIpcPortCall): Promise<IpcFsUploadToHostResult> => {
			const caller = callerFromPort(call);
			const payload = call.args?.[0] as IpcFsUploadToHostPayload;
			const target = targetFor(deps, caller, payload?.tabId);
			const data = payload?.data;
			if (!(data instanceof Uint8Array) || typeof payload?.name !== "string")
				return { ok: false, error: "No file to send", code: "invalid_path" };
			if (!target?.device) {
				// A web page's file already reaches this computer as its upload (`pathForFile`): only a desktop window sends.
				if (caller.win && isWebWindow(caller.win.webContents.id))
					return { ok: false, error: "This tab runs on this computer", code: "invalid_path" };
				if (!deps.uploads)
					return { ok: false, error: "This computer does not take attached files", code: "unsupported" };
				return deps.uploads.attachHere(payload.name, data);
			}
			const device = target.device;
			// A window that closes stops what it attached (host-upload.ts): waiting files are never sent.
			const closed = new AbortController();
			const abort = () => closed.abort();
			caller.win?.once("closed", abort);
			try {
				return await uploadToHost(
					(method, params, timeoutMs) =>
						remoteDevices.request(
							device,
							method,
							{ ...params, rtab: target.tabId, cwd: target.sidecar.cwd },
							timeoutMs,
						),
					payload.name,
					data,
					closed.signal,
				);
			} finally {
				caller.win?.removeListener("closed", abort);
			}
		},
	});

	// ========================================================================
	// Remote devices — this computer as a host, and the hosts it is paired with.
	// `remote:*` channels route directly from tauri-shell to momo-core (`crates/remote/src/remote/mod.rs`).
	// ========================================================================
	const tailnetWatchers = new Set<number>();
	interface RemotePortCall {
		arg?: unknown;
		hasArg?: boolean;
		window?: number | null;
	}
	const argOf = (call: RemotePortCall): unknown => (call.hasArg ? call.arg : undefined);
	bindCorePort("remote.ipcPort", {
		accounts: (call: RemotePortCall) => remoteDevices.pairedAccounts(argOf(call)),
		getState: () => remoteDevices.state(),
		setDeviceSectionOrder: (call: RemotePortCall) => remoteDevices.setDeviceSectionOrder(argOf(call)),
		setHostEnabled: (call: RemotePortCall) => remoteDevices.setHostEnabled(argOf(call) === true),
		setDeviceName: (call: RemotePortCall) => remoteDevices.setDeviceName(argOf(call)),
		revokePeer: (call: RemotePortCall) => remoteDevices.revokePeer(argOf(call)),
		blockPeer: (call: RemotePortCall) => remoteDevices.blockPeer(argOf(call)),
		setPeerLimits: (call: RemotePortCall) => remoteDevices.setPeerLimits(argOf(call)),
		renameHost: (call: RemotePortCall) => remoteDevices.renameHost(argOf(call)),
		renamePeer: (call: RemotePortCall) => remoteDevices.renamePeer(argOf(call)),
		watchTailnet: (call: RemotePortCall) => {
			const id = typeof call.window === "number" ? call.window : 0;
			const on = argOf(call);
			// A window that closes while watching stops counting (one hook per window, however often it asks).
			if (on === true && !tailnetWatchers.has(id)) {
				const win = [...windowManager.getAllWindows(), ...(deps.webPages?.() ?? [])].find(
					w => !w.isDestroyed() && w.webContents.id === id,
				);
				if (win) {
					tailnetWatchers.add(id);
					win.once("closed", () => {
						tailnetWatchers.delete(id);
						void remoteDevices.watchTailnet(id, false);
					});
				}
			}
			return remoteDevices.watchTailnet(id, on);
		},
		connect: (call: RemotePortCall) => remoteDevices.connect(argOf(call)),
		tailscaleAction: (call: RemotePortCall) => remoteDevices.tailscaleAction(argOf(call)),
		dismissForgotten: () => remoteDevices.dismissForgotten(),
		removeHost: (call: RemotePortCall) => remoteDevices.removeHost(argOf(call)),
		listDirs: (call: RemotePortCall) => {
			const payload = argOf(call) as IpcRemoteListDirsPayload | undefined;
			return remoteDevices.listDirs(payload?.deviceId, payload?.path, payload?.query);
		},
	});

	// `editor:open-external` routes through `procs.systemIpcPort` above.
}

function broadcast(windowManager: WindowManager, channel: string, data: unknown): void {
	for (const win of windowManager.getAllWindows()) {
		if (!win.isDestroyed()) {
			win.webContents.send(channel, data);
		}
	}
}

/** Stock omp's `AgentToolResult` content for a GUI host tool's plain-text outcome. */
function textToolResult(text: string): { content: Array<{ type: "text"; text: string }> } {
	return { content: [{ type: "text", text }] };
}

/** Execute GUI-registered host tools. Returns undefined for unknown tools. */
function executeGuiHostTool(name: string, args: Record<string, unknown>): string | undefined | Promise<string> {
	switch (name) {
		case "gui_open_url": {
			const url = typeof args.url === "string" ? args.url : "";
			if (url.startsWith("https://") || url.startsWith("http://")) {
				void shell.openExternal(url);
				return "Opened in browser";
			}
			return `Invalid URL: ${url}`;
		}
		case "gui_notify": {
			const title = typeof args.title === "string" ? args.title : "Notification";
			const body = typeof args.body === "string" ? args.body : "";
			new Notification({ title, body }).show();
			return "Notification shown";
		}
		case "gui_clipboard_read": {
			return readClipboardText();
		}
		default:
			return undefined;
	}
}

/**
 * One window's benchmark or model setup research on a paired host: `running`
 * remembers the host so closing the window aborts it there, and a link
 * failure comes back as the result's error.
 */
async function runTracked<T>(
	running: Map<number, string>,
	senderId: number,
	device: string,
	run: () => Promise<T>,
): Promise<T | { success: false; error: string; code?: IpcErrorCode }> {
	running.set(senderId, device);
	try {
		return await run();
	} catch (err) {
		const code = ipcErrorCode(err);
		return { success: false, error: err instanceof Error ? err.message : String(err), ...(code ? { code } : {}) };
	} finally {
		if (running.get(senderId) === device) running.delete(senderId);
	}
}
