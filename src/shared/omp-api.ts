/**
 * The renderer's `window.omp`, built over a transport: Electron's preload passes one over `ipcRenderer`, a
 * paired web device's page one over its WebSocket. Every channel, payload and wrapper is the same either way;
 * only `fs.pathForFile` (a dropped file's local path) stays with the preload, because only Electron knows it.
 */

import {
	ACCOUNTS_ADD_API,
	ACCOUNTS_ADD_CLI_CANCEL,
	ACCOUNTS_ADD_CLI_START,
	ACCOUNTS_ADD_OMP,
	ACCOUNTS_CHANGED,
	ACCOUNTS_CLI_LOGIN_STATUS,
	ACCOUNTS_LIST,
	ACCOUNTS_PROBE_HOST,
	ACCOUNTS_REMOVE,
	ACCOUNTS_UPDATE,
	ACCOUNTS_VERIFY,
	ORCHESTRATION_CHANGED,
	ORCHESTRATION_GET,
	ORCHESTRATION_UPDATE,
	REMOTE_ACCOUNTS,
	TABS_SET_SELECTION,
} from "./account-channels";
import type { AccountRotationMode, AccountRotationState } from "./account-rotation";
import type {
	AccountMutationResponse,
	AccountsAddApiRequest,
	AccountsAddCliCancelRequest,
	AccountsAddCliCancelResponse,
	AccountsAddCliStartRequest,
	AccountsAddCliStartResponse,
	AccountsAddOmpRequest,
	AccountsCliLoginStatusRequest,
	AccountsCliLoginStatusResponse,
	AccountsListResponse,
	AccountsProbeHostResponse,
	AccountsRemoveRequest,
	AccountsRemoveResponse,
	AccountsTabSelectionRequest,
	AccountsTabSelectionResponse,
	AccountsUpdateRequest,
	AccountsVerifyRequest,
} from "./accounts";
import {
	AGENT_DETECT_BACKENDS,
	AGENT_HEALTH_CHECK,
	AGENT_LIST_BACKENDS,
	AGENT_RESOLVE_BACKEND,
} from "./agent-backend-channels";
import type {
	BackendId,
	DetectBackendsRequest,
	DetectBackendsResponse,
	HealthCheckResponse,
	ListBackendsResponse,
	ResolveBackendRequest,
	ResolveBackendResponse,
} from "./agent-backends";
import {
	AGENT_CONTROL_APP,
	AGENT_CONTROL_REVIEW,
	AGENT_CONTROL_VIEW,
	type AgentAppEvent,
	type AgentControlViewEvent,
	type AgentReviewEvent,
} from "./agent-control";
import type {
	AiMemoryCareSummary,
	AiMemoryDeleted,
	AiMemoryFeedback,
	AiMemoryHandoff,
	AiMemoryLintFinding,
	AiMemoryObservations,
	AiMemoryOverview,
	AiMemoryPage,
	AiMemoryPageRef,
	AiMemoryProfile,
	AiMemoryProject,
	AiMemoryProjectRef,
	AiMemorySession,
	AiMemoryState,
	AiMemorySweep,
	AiMemoryWriteInput,
} from "./ai-memory";
import { BOT_CONNECTORS_COMMAND } from "./bot-connector-channels";
import type { BotConnectorsApi } from "./bot-connectors";
import {
	BOTS_COMMAND,
	BOTS_STATE,
	type BotDeletedSession,
	type BotDeletePreview,
	type BotsState,
	ITEMS_V2_CHANGE,
	ITEMS_V2_CHANGED,
	ITEMS_V2_QUERY,
} from "./bots";
import type { CliToolKind, CliToolsState } from "./cli-tools";
import type { CliToolId, CliUpdateState } from "./cli-update";
import type { CreditSpendState } from "./credit-spend";
import type { DiagnosticBundleRequest, DiagnosticBundleResult } from "./diagnostic-bundle";
import type { DiskCareState } from "./disk-care";
import { VMS_CHANGED, VMS_COMMAND, type VmsApi, type VmsState } from "./ephemeral-vms";
import type { ExtensionUpdateState } from "./extension-update";
import type { GithubBranchPr } from "./github";
import type { GithubAuthState, GithubStarState } from "./github-auth";
import type {
	AutoCloseTurn,
	CustomProviderInput,
	CustomProvidersConfig,
	DeepLinkPayload,
	DiskFullState,
	HostDesktopState,
	HostUpdateAction,
	HostView,
	IpcActiveTabEnvelope,
	IpcBenchmarkRunOptions,
	IpcBenchmarkRunResult,
	IpcExtensionUiPayload,
	IpcFileEditReportPayload,
	IpcFsChanged,
	IpcFsListResult,
	IpcFsMediaStreamResult,
	IpcFsReadBinaryResult,
	IpcFsReadImageResult,
	IpcFsReadResult,
	IpcFsSaveCopyPayload,
	IpcFsSaveCopyResult,
	IpcFsUploadToHostResult,
	IpcHostOmpUpdate,
	IpcHostSchedules,
	IpcInstallBrowserRelayPayload,
	IpcModelSetupRunResult,
	IpcModelWaitTogether,
	IpcNotifyKind,
	IpcNotifyPayload,
	IpcNotifyResult,
	IpcNotifyTestResult,
	IpcOpenExtensionRequest,
	IpcOpenPathResult,
	IpcPrefsChangedPayload,
	IpcPushTestResult,
	IpcRemoveFromComputerResult,
	IpcSessionHandOffResult,
	IpcSessionLinksChanged,
	IpcSessionOpenNewWindowPayload,
	IpcSessionOwner,
	IpcSessionsChanged,
	IpcSetTabViewPayload,
	IpcSidecarRestartPayload,
	IpcSidecarStatusPayload,
	IpcSignIn,
	IpcSignInEndedPayload,
	IpcSignInRelayPayload,
	IpcSpawnTabPayload,
	IpcSpawnTabResult,
	IpcTabInfo,
	IpcTabListChangedPayload,
	IpcTabStatusPayload,
	IpcWorktreeNotice,
	IpcWorktreePrompt,
	IpcWorktreePromptAnswer,
	LocalBuildRequest,
	LogBatch,
	MenuAction,
	ModelOverrideInput,
	NotificationClickPayload,
	OmpApi,
	PeerLimits,
	RemoteDirListing,
	RemoteOpenedTab,
	RemoteState,
	ResourcesActionResult,
	RunProgressState,
	RuntimeErrorReport,
	SessionContentMatch,
	SessionInfo,
	SystemInfo,
	TailnetComputer,
	TrayState,
	UpdateStatus,
} from "./ipc-types";
import { IPC_COMMANDS, IPC_EVENTS } from "./ipc-types";
import type { LocalEngineDetectState } from "./local-engines";
import { MAIL_ACCOUNTS_COMMAND, type MailAccountsApi } from "./mail-accounts";
import {
	MOBILE_WEB_COMMAND,
	MOBILE_WEB_GET_STATE,
	MOBILE_WEB_STATE,
	type MobileWebState,
	WEB_BLOCKS_LIST,
	WEB_BLOCKS_REMOVE,
	WEB_DEVICE_CONNECTED,
	WEB_DEVICES_CHANGED,
	WEB_DEVICES_LIST,
	WEB_DEVICES_RENAME,
	WEB_DEVICES_REVOKE,
	WEB_DEVICES_SET_GRANTS,
	WEB_DEVICES_SET_LIMITS,
	WEB_PAIRING_REQUEST,
	WEB_PAIRING_RESPOND,
	type WebDeviceConnected,
	type WebDeviceInfo,
	type WebPairingRequest,
} from "./mobile-web";
import type { ModelSetupRequest, ModelSetupResearchPick, ModelSetupStatus } from "./model-setup";
import type { OmpUpdatedNotice, OmpUpdateState } from "./omp-update";
import type {
	OrchestrationGetResponse,
	OrchestrationUpdateRequest,
	OrchestrationUpdateResponse,
} from "./orchestration";
import {
	PREVIEW_COMMAND,
	PREVIEW_DEVICE,
	PREVIEW_HISTORY,
	PREVIEW_HOST_PORT,
	PREVIEW_OPEN_FILE,
	PREVIEW_PAGE,
	PREVIEW_PROFILES,
	PREVIEW_SAVE_PDF,
	PREVIEW_STATE,
	PREVIEW_STREAM_COPY,
	PREVIEW_STREAM_DIALOG,
	PREVIEW_STREAM_INPUT,
	PREVIEW_STREAM_PDF,
	PREVIEW_STREAM_POLL,
	PREVIEW_VISUAL,
	PREVIEW_VISUALS,
	type PreviewState,
	type PreviewVisualEvent,
} from "./preview";
import { PROFILES_CHANGED, PROFILES_COMMAND, type ProfilesApi, type ProfilesState } from "./profiles";
import type { ProjectOrigin } from "./project-origin";
import { createSessionRpcClient, timeoutForCommand } from "./rpc-client";
import type {
	AgentMessage,
	AgentSessionEvent,
	AvailableCommand,
	CommandOutputFrame,
	ConfigUpdateFrame,
	ExtensionErrorFrame,
	ExtensionUIRequest,
	ExtensionUIResponse,
	ImageContent,
	ModelCatalogUpdateFrame,
	PromptResultFrame,
	RpcBtwFrame,
	RpcCommand,
	RpcLiveFrame,
	RpcResponse,
	SessionInfoUpdateFrame,
	SubagentFrame,
	WorktreeWaitFrame,
} from "./rpc-types";
import { SCHEDULES_COMMAND, SCHEDULES_LOG, SCHEDULES_STATE } from "./schedule-channels";
import type { SchedulesState } from "./schedules";
import type { SessionLinksCommand } from "./session-links";
import type { VersionedSessionList } from "./session-list-delta";
import type { SummariesChanged, VersionedSummaries } from "./session-summary";
import type { SessionArtworks, SessionTargetQuery, SessionTargets } from "./session-target";
import type { GitAslrAction, GitAslrResult, SetupItemId, SetupState } from "./setup";
import { type IpcSidebarProjects, SIDEBAR_PROJECTS_COMMAND, SIDEBAR_PROJECTS_STATE } from "./sidebar-projects";
import {
	SSH_TOOLS_AGENT,
	SSH_TOOLS_COMMAND,
	SSH_TOOLS_PROMPT,
	SSH_TOOLS_PROMPTS,
	SSH_TOOLS_STATE,
	type SshPrompt,
	type SshToolsState,
} from "./ssh-tools";
import { TRACKERS_ACCOUNTS, TRACKERS_COMMAND } from "./tracker-channels";
import type { TrackersApi } from "./trackers";
import { TRANSCRIPTION_TARGET_COMMAND, type TranscriptionTargetApi } from "./transcription-target";
import {
	USAGE_HISTORY,
	USAGE_OVERVIEW,
	USAGE_REFRESH,
	type UsageHistory,
	type UsageHistoryRequest,
	type UsageOverview,
	type UsageRefreshRequest,
	type UsageSort,
} from "./usage-overview";

/** How `window.omp` reaches main: Electron's `ipcRenderer`, or a web device's socket. */
export interface OmpTransport {
	/** A request with a reply. The IPC boundary is untyped: `T` is what the channel's handler returns. */
	invoke<T>(channel: string, ...args: unknown[]): Promise<T>;
	/** Fire-and-forget. */
	send(channel: string, ...args: unknown[]): void;
	/** A main→renderer push channel's payloads; returns the unsubscribe. */
	on(channel: string, listener: (data: unknown) => void): () => void;
}

function deletionPreview(preview: BotDeletePreview | undefined): BotDeletePreview {
	if (
		!preview ||
		![preview.chats, preview.workers, preview.kept].every(n => Number.isSafeInteger(n) && n >= 0) ||
		typeof preview.digest !== "string" ||
		!/^[a-f0-9]{64}$/.test(preview.digest)
	)
		throw new Error("The bot's computer did not return a valid deletion preview.");
	const { chats, workers, kept, digest } = preview;
	return { chats, workers, kept, digest };
}

/**
 * The chats a completed bot delete names as removed: only well-formed entries. An older computer names none, and
 * then nothing is dropped from the views by guess.
 */
function deletedSessions(deleted: unknown): BotDeletedSession[] {
	if (!Array.isArray(deleted)) return [];
	return deleted.flatMap(entry => {
		if (!entry || typeof entry !== "object") return [];
		const { path, device } = entry as Record<string, unknown>;
		if (typeof path !== "string" || !path) return [];
		if (device !== undefined && (typeof device !== "string" || !device)) return [];
		return [device === undefined ? { path } : { path, device }];
	});
}

/** `window.omp` without `fs.pathForFile`, which only the Electron preload can answer. */
export type TransportOmpApi = Omit<OmpApi, "fs"> & { fs: Omit<OmpApi["fs"], "pathForFile"> };

export function createOmpApi(transport: OmpTransport, native?: OmpApi["windowChrome"]["native"]): TransportOmpApi {
	const rpcCommand = (cmd: RpcCommand, timeoutMs?: number): Promise<RpcResponse> =>
		transport.invoke(IPC_COMMANDS.RPC_COMMAND, {
			command: cmd,
			timeoutMs: timeoutMs ?? timeoutForCommand(cmd),
		});

	/** This window's or page's name on its Files panel writes: their `fs:changed` comes back to the others only. */
	const fsOrigin = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
	function subscribe<T>(channel: string, callback: (data: T) => void): () => void {
		return transport.on(channel, data => {
			// Node aborts the remaining listeners of an emit once one throws, so a
			// single bad handler would silently freeze every other feature listening
			// to the same main->renderer channel. Isolate it and report instead.
			try {
				callback(data as T);
			} catch (error) {
				const failure = error instanceof Error ? error : new Error(String(error));
				transport.send(IPC_COMMANDS.RUNTIME_ERROR_REPORT, {
					source: "preload",
					message: `IPC handler for "${channel}" failed: ${failure.message}`,
					stack: failure.stack,
					details: { channel },
				} satisfies RuntimeErrorReport);
			}
		});
	}

	/** The tab main routes untargeted commands to; full-stream envelopes of other tabs are dropped. */
	let activeTabId: string | null = null;

	function subscribeActiveTab<T>(channel: string, callback: (data: T) => void): () => void {
		return subscribe<IpcActiveTabEnvelope<T>>(channel, envelope => {
			if (activeTabId === null || envelope.tabId === activeTabId) callback(envelope.payload);
		});
	}

	function subscribeTab<T>(channel: string, callback: (data: T, tabId: string) => void): () => void {
		return subscribe<IpcActiveTabEnvelope<T>>(channel, envelope => callback(envelope.payload, envelope.tabId));
	}

	function accountTarget(device?: string): ReturnType<NonNullable<OmpApi["accountTarget"]>> {
		const invoke = (channel: string, ...args: unknown[]) =>
			device === undefined
				? transport.invoke(channel, ...args)
				: transport.invoke(REMOTE_ACCOUNTS, { device, channel, args });
		return {
			usageOverview: (sort?: UsageSort) => invoke(USAGE_OVERVIEW, sort ? { sort } : {}) as Promise<UsageOverview>,
			usageRefresh: (request?: UsageRefreshRequest) =>
				invoke(USAGE_REFRESH, request ?? {}) as Promise<UsageOverview>,
			usageHistory: (request?: UsageHistoryRequest) => invoke(USAGE_HISTORY, request ?? {}) as Promise<UsageHistory>,
			accounts: {
				list: (revalidateModels?: boolean) =>
					(revalidateModels
						? invoke(ACCOUNTS_LIST, true)
						: invoke(ACCOUNTS_LIST)) as Promise<AccountsListResponse>,
				probeHost: () => invoke(ACCOUNTS_PROBE_HOST) as Promise<AccountsProbeHostResponse>,
				addCliStart: (request: AccountsAddCliStartRequest) =>
					invoke(ACCOUNTS_ADD_CLI_START, request) as Promise<AccountsAddCliStartResponse>,
				addCliCancel: (request: AccountsAddCliCancelRequest) =>
					invoke(ACCOUNTS_ADD_CLI_CANCEL, request) as Promise<AccountsAddCliCancelResponse>,
				cliLoginStatus: (request: AccountsCliLoginStatusRequest) =>
					invoke(ACCOUNTS_CLI_LOGIN_STATUS, request) as Promise<AccountsCliLoginStatusResponse>,
				addApi: (request: AccountsAddApiRequest) =>
					invoke(ACCOUNTS_ADD_API, request) as Promise<AccountMutationResponse>,
				addOmp: (request: AccountsAddOmpRequest) =>
					invoke(ACCOUNTS_ADD_OMP, request) as Promise<AccountMutationResponse>,
				update: (request: AccountsUpdateRequest) =>
					invoke(ACCOUNTS_UPDATE, request) as Promise<AccountMutationResponse>,
				verify: (request: AccountsVerifyRequest) =>
					invoke(ACCOUNTS_VERIFY, request) as Promise<AccountMutationResponse>,
				remove: (request: AccountsRemoveRequest) =>
					invoke(ACCOUNTS_REMOVE, request) as Promise<AccountsRemoveResponse>,
				onChanged: device
					? undefined
					: (callback: (payload: AccountsListResponse) => void) =>
							subscribe<AccountsListResponse>(ACCOUNTS_CHANGED, callback),
			},

			orchestration: {
				get: () => invoke(ORCHESTRATION_GET) as Promise<OrchestrationGetResponse>,
				update: (request: OrchestrationUpdateRequest) =>
					invoke(ORCHESTRATION_UPDATE, request) as Promise<OrchestrationUpdateResponse>,
				onChanged: device
					? undefined
					: (callback: (payload: OrchestrationGetResponse) => void) =>
							subscribe<OrchestrationGetResponse>(ORCHESTRATION_CHANGED, callback),
			},
		};
	}

	return {
		terminal: {
			request: (tabId, operation) => transport.invoke("terminal:request", tabId, operation),
			shells: tabId => transport.invoke("terminal:shells", tabId),
		},
		notebook: {
			request: (tabId, operation) => transport.invoke("notebook:request", tabId, operation),
		},
		preview: {
			command: request => transport.invoke(PREVIEW_COMMAND, request),
			savePdf: () => transport.invoke(PREVIEW_SAVE_PDF),
			onState: callback => subscribe<PreviewState>(PREVIEW_STATE, callback),
			page: request => transport.invoke(PREVIEW_PAGE, request),
			visuals: () => transport.invoke(PREVIEW_VISUALS),
			history: request => transport.invoke(PREVIEW_HISTORY, request),
			openFile: (tabId, path) => transport.invoke(PREVIEW_OPEN_FILE, tabId, path),
			hostPort: (tabId, port) => transport.invoke(PREVIEW_HOST_PORT, tabId, port),
			device: request => transport.invoke(PREVIEW_DEVICE, request),
			profiles: request => transport.invoke(PREVIEW_PROFILES, request),
			onVisual: callback => subscribe<PreviewVisualEvent>(PREVIEW_VISUAL, callback),
			stream: {
				poll: request => transport.invoke(PREVIEW_STREAM_POLL, request),
				input: events => transport.send(PREVIEW_STREAM_INPUT, events),
				answerDialog: (id, answer) => transport.invoke(PREVIEW_STREAM_DIALOG, { id, ...answer }),
				selectedText: () => transport.invoke(PREVIEW_STREAM_COPY),
				pdf: () => transport.invoke(PREVIEW_STREAM_PDF),
			},
		},
		bots: {
			itemsV2: (device, request) => transport.invoke(ITEMS_V2_QUERY, device, request),
			itemChange: (device, request) => transport.invoke(ITEMS_V2_CHANGE, device, request),
			onItemsV2Changed: callback => subscribe(ITEMS_V2_CHANGED, callback),
			command: async request => {
				if (request.action !== "delete") return transport.invoke<BotsState>(BOTS_COMMAND, request);
				const state = await transport.invoke<BotsState>(BOTS_COMMAND, {
					...request,
					expected: deletionPreview(request.expected),
				});
				const invalidList = (list: Pick<BotsState, "bots" | "items">) =>
					!Array.isArray(list?.bots) ||
					!Array.isArray(list.items) ||
					list.items.some(item => typeof item?.id !== "string") ||
					list.bots.some(
						bot => typeof bot?.id !== "string" || (!("deleteChanged" in state) && bot.id === request.id),
					);
				if (
					invalidList(state) ||
					"refused" in state ||
					("remote" in state && (!Array.isArray(state.remote) || state.remote.some(invalidList)))
				)
					throw new Error("The bot's computer did not confirm deletion.");
				if ("deleteChanged" in state) return { ...state, deleteChanged: deletionPreview(state.deleteChanged) };
				return { ...state, deleted: deletedSessions(state.deleted) };
			},
			deletePreview: async ({ id }) =>
				deletionPreview(await transport.invoke<BotDeletePreview>(BOTS_COMMAND, { action: "deletePreview", id })),
			artifacts: request => transport.invoke(BOTS_COMMAND, request),
			createFolder: (name, device) => transport.invoke(BOTS_COMMAND, { action: "createFolder", name, device }),
			createModels: device => transport.invoke(BOTS_COMMAND, { action: "createModels", device }),
			file: request => transport.invoke(BOTS_COMMAND, { ...request, action: "file" }),
			memoryHistory: id => transport.invoke(BOTS_COMMAND, { action: "memoryHistory", id }),
			importSources: () => transport.invoke(BOTS_COMMAND, { action: "importSources" }),
			pickPackage: typeLabel => transport.invoke(BOTS_COMMAND, { action: "pickPackage", typeLabel }),
			exportPackage: request => transport.invoke(BOTS_COMMAND, { ...request, action: "export" }),
			onState: callback => subscribe<BotsState>(BOTS_STATE, callback),
		},
		schedules: {
			command: (request, device) => transport.invoke(SCHEDULES_COMMAND, request, device),
			readLog: (runId, device) => transport.invoke(SCHEDULES_LOG, runId, device),
			onState: callback => subscribe<SchedulesState>(SCHEDULES_STATE, callback),
			onHostState: callback =>
				subscribe<IpcHostSchedules>(IPC_EVENTS.HOST_SCHEDULES_STATE, update =>
					callback(update.device, update.state),
				),
		},
		botConnectors: {
			command: request => transport.invoke(BOT_CONNECTORS_COMMAND, request),
		} satisfies BotConnectorsApi,
		mailAccounts: {
			command: request => transport.invoke(MAIL_ACCOUNTS_COMMAND, request),
			test: id => transport.invoke(MAIL_ACCOUNTS_COMMAND, { action: "test", id }),
		} satisfies MailAccountsApi,
		trackers: {
			command: request => transport.invoke(TRACKERS_COMMAND, request),
			accounts: request => transport.invoke(TRACKERS_ACCOUNTS, request),
		} satisfies TrackersApi,
		transcriptionTarget: {
			command: request => transport.invoke(TRANSCRIPTION_TARGET_COMMAND, request),
		} satisfies TranscriptionTargetApi,
		wslHost: {
			get: cwd => transport.invoke(IPC_COMMANDS.WSL_PROJECT_GET, cwd),
			set: (cwd, id) => transport.invoke(IPC_COMMANDS.WSL_PROJECT_SET, cwd, id),
		},
		sidebarProjects: {
			command: (request, device) => transport.invoke(SIDEBAR_PROJECTS_COMMAND, request, device),
			onState: callback => subscribe<IpcSidebarProjects>(SIDEBAR_PROJECTS_STATE, callback),
		},
		profiles: {
			command: ((request: unknown) => transport.invoke(PROFILES_COMMAND, request)) as ProfilesApi["command"],
			onChanged: callback => subscribe<ProfilesState>(PROFILES_CHANGED, callback),
		},
		vms: {
			command: ((request: unknown) => transport.invoke(VMS_COMMAND, request)) as VmsApi["command"],
			onChanged: callback => subscribe<VmsState>(VMS_CHANGED, callback),
		},
		mobileWeb: {
			getState: () => transport.invoke(MOBILE_WEB_GET_STATE),
			command: request => transport.invoke(MOBILE_WEB_COMMAND, request),
			onState: callback => subscribe<MobileWebState>(MOBILE_WEB_STATE, callback),
			devices: {
				list: () => transport.invoke(WEB_DEVICES_LIST),
				revoke: deviceId => transport.invoke(WEB_DEVICES_REVOKE, deviceId),
				blocked: () => transport.invoke(WEB_BLOCKS_LIST),
				unblock: blockId => transport.invoke(WEB_BLOCKS_REMOVE, blockId),
				rename: (deviceId, name) => transport.invoke(WEB_DEVICES_RENAME, deviceId, name),
				setGrants: (deviceId, grants) => transport.invoke(WEB_DEVICES_SET_GRANTS, deviceId, grants),
				setLimits: (deviceId, limits) => transport.invoke(WEB_DEVICES_SET_LIMITS, deviceId, limits),
				onChanged: callback => subscribe<WebDeviceInfo[]>(WEB_DEVICES_CHANGED, callback),
				onConnected: callback => subscribe<WebDeviceConnected>(WEB_DEVICE_CONNECTED, callback),
			},
			pairing: {
				onRequest: callback => subscribe<WebPairingRequest>(WEB_PAIRING_REQUEST, callback),
				respond: response => transport.invoke(WEB_PAIRING_RESPOND, response),
			},
		},
		sshTools: {
			command: request => transport.invoke(SSH_TOOLS_COMMAND, request),
			agent: () => transport.invoke(SSH_TOOLS_AGENT),
			prompts: () => transport.invoke(SSH_TOOLS_PROMPTS),
			onState: callback => subscribe<SshToolsState>(SSH_TOOLS_STATE, callback),
			onPrompt: callback => subscribe<SshPrompt[]>(SSH_TOOLS_PROMPT, callback),
		},
		runtime: {
			report: (error: RuntimeErrorReport) => transport.send(IPC_COMMANDS.RUNTIME_ERROR_REPORT, error),
			logPath: () => transport.invoke(IPC_COMMANDS.RUNTIME_LOG_PATH) as Promise<string>,
			logSnapshot: () => transport.invoke(IPC_COMMANDS.LOG_SNAPSHOT) as Promise<LogBatch>,
			logTail: (maxLines: number) => transport.invoke(IPC_COMMANDS.RUNTIME_LOG_TAIL, maxLines) as Promise<string[]>,
			diagnostics: () => transport.invoke(IPC_COMMANDS.DIAGNOSTICS_BUILD) as Promise<string>,
			startupMark: mark => transport.send(IPC_COMMANDS.RUNTIME_STARTUP_MARK, mark),
		},
		app: {
			// Fire-and-forget: the guard may show a modal, and the renderer has nothing to learn from the outcome.
			quit: () => transport.send(IPC_COMMANDS.APP_QUIT),
			removeFromComputer: () =>
				transport.invoke(IPC_COMMANDS.APP_REMOVE) as Promise<IpcRemoveFromComputerResult | null>,
		},

		rpc: {
			...createSessionRpcClient(rpcCommand),
			commandForTab: (tabId: string, cmd: RpcCommand, timeoutMs?: number) =>
				transport.invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
					tabId,
					command: cmd,
					timeoutMs: timeoutMs ?? timeoutForCommand(cmd),
				}) as Promise<RpcResponse>,
		},

		events: {
			onBatch: (callback: (events: AgentSessionEvent[]) => void) =>
				subscribeActiveTab<AgentSessionEvent[]>(IPC_EVENTS.EVENTS_BATCH, callback),
			onTabStatus: (callback: (payload: IpcTabStatusPayload) => void) =>
				subscribe<IpcTabStatusPayload>(IPC_EVENTS.TAB_STATUS, callback),
			onExtensionUi: (
				callback: (
					request: ExtensionUIRequest,
					tabId: string,
					signIn?: IpcSignIn,
					resent?: boolean,
					answeredElsewhere?: boolean,
				) => void,
			) =>
				subscribe<IpcExtensionUiPayload>(IPC_EVENTS.EXTENSION_UI, data =>
					callback(data.request, data.tabId, data.signIn, data.resent === true, data.answeredElsewhere === true),
				),
			onSignInEnded: (callback: (payload: IpcSignInEndedPayload) => void) =>
				subscribe<IpcSignInEndedPayload>(IPC_EVENTS.SIGN_IN_ENDED, callback),
			onSignInRelay: (callback: (payload: IpcSignInRelayPayload) => void) =>
				subscribe<IpcSignInRelayPayload>(IPC_EVENTS.SIGN_IN_RELAY, callback),
			onLiveFrame: (callback: (frame: RpcLiveFrame) => void) =>
				subscribeActiveTab<RpcLiveFrame>(IPC_EVENTS.LIVE_FRAME, callback),
			onBtwFrame: (callback: (frame: RpcBtwFrame) => void) =>
				subscribeActiveTab<RpcBtwFrame>(IPC_EVENTS.BTW_FRAME, callback),
			onConfigUpdate: (callback: (payload: ConfigUpdateFrame) => void) =>
				subscribeActiveTab<ConfigUpdateFrame>(IPC_EVENTS.CONFIG_UPDATE, callback),
			onSessionsChanged: (callback: (change: IpcSessionsChanged) => void) =>
				subscribe<IpcSessionsChanged | undefined>(IPC_EVENTS.SESSIONS_CHANGED, change => callback(change ?? {})),
			onSummariesChanged: (callback: (change: SummariesChanged) => void) =>
				subscribe<SummariesChanged>(IPC_EVENTS.SESSION_SUMMARIES_CHANGED, callback),
			onRemoteOpenedChanged: (callback: (tabs: RemoteOpenedTab[]) => void) =>
				subscribe<RemoteOpenedTab[]>(IPC_EVENTS.REMOTE_OPENED_TABS_CHANGED, callback),
			onHeldSessionsChanged: (callback: (files: string[]) => void) =>
				subscribe<string[]>(IPC_EVENTS.SESSIONS_HELD_CHANGED, callback),
			onSessionLinksChanged: (callback: (change: IpcSessionLinksChanged) => void) =>
				subscribe<IpcSessionLinksChanged | undefined>(IPC_EVENTS.SESSION_LINKS_CHANGED, change =>
					callback(change ?? {}),
				),
			onLogBatch: (callback: (batch: LogBatch) => void) => subscribe<LogBatch>(IPC_EVENTS.LOG_LINE, callback),
			onWorktreeWait: (callback: (frame: WorktreeWaitFrame) => void) =>
				subscribe<WorktreeWaitFrame>(IPC_EVENTS.WORKTREE_WAIT, callback),
			onTabBatch: (callback: (events: AgentSessionEvent[], tabId: string) => void) =>
				subscribeTab<AgentSessionEvent[]>(IPC_EVENTS.EVENTS_BATCH, callback),
			onTabSidecarStatus: (callback: (status: IpcSidecarStatusPayload, tabId: string) => void) =>
				subscribeTab<IpcSidecarStatusPayload>(IPC_EVENTS.SIDECAR_STATUS, callback),
			onTabSubagentFrame: (callback: (frame: SubagentFrame, tabId: string) => void) =>
				subscribeTab<SubagentFrame[]>(IPC_EVENTS.SUBAGENT_FRAMES, (frames, tabId) => {
					for (const frame of frames) callback(frame, tabId);
				}),
			onTabModelCatalogUpdate: (callback: (frame: ModelCatalogUpdateFrame, tabId: string) => void) =>
				subscribeTab<ModelCatalogUpdateFrame>(IPC_EVENTS.MODEL_CATALOG_UPDATE, callback),
			onModelsConfigChanged: (callback: () => void) =>
				subscribe<undefined>(IPC_EVENTS.MODELS_CONFIG_CHANGED, () => callback()),
			onTabCommandsUpdate: (callback: (commands: AvailableCommand[], tabId: string) => void) =>
				subscribeTab<AvailableCommand[]>(IPC_EVENTS.COMMANDS_UPDATE, callback),
			onTabConfigUpdate: (callback: (frame: ConfigUpdateFrame, tabId: string) => void) =>
				subscribeTab<ConfigUpdateFrame>(IPC_EVENTS.CONFIG_UPDATE, callback),
			onTabPromptResult: (callback: (frame: PromptResultFrame, tabId: string) => void) =>
				subscribeTab<PromptResultFrame>(IPC_EVENTS.PROMPT_RESULT, callback),
			onTabCommandOutput: (callback: (frame: CommandOutputFrame, tabId: string) => void) =>
				subscribeTab<CommandOutputFrame>(IPC_EVENTS.COMMAND_OUTPUT, callback),
			onTabSessionInfoUpdate: (callback: (frame: SessionInfoUpdateFrame, tabId: string) => void) =>
				subscribeTab<SessionInfoUpdateFrame>(IPC_EVENTS.SESSION_INFO_UPDATE, callback),
			onTabExtensionError: (callback: (frame: ExtensionErrorFrame, tabId: string) => void) =>
				subscribeTab<ExtensionErrorFrame>(IPC_EVENTS.EXTENSION_ERROR, callback),
			onMenuAction: (callback: (action: MenuAction) => void) =>
				subscribe<{ action: MenuAction }>(IPC_EVENTS.MENU_ACTION, data => callback(data.action)),
			onDeepLink: (callback: (link: DeepLinkPayload) => void) =>
				subscribe<DeepLinkPayload>(IPC_EVENTS.DEEP_LINK, callback),
			onNotificationClick: (callback: (payload: NotificationClickPayload) => void) =>
				subscribe<NotificationClickPayload>(IPC_EVENTS.NOTIFICATION_CLICK, callback),
			onUpdaterStatus: (callback: (status: UpdateStatus) => void) =>
				subscribe<UpdateStatus>(IPC_EVENTS.UPDATER_STATUS, callback),
			onBridgeHealth: (callback: () => void) => subscribe<undefined>(IPC_EVENTS.BRIDGE_HEALTH, () => callback()),
			onDiskFull: callback => subscribe<DiskFullState>(IPC_EVENTS.DISK_FULL, callback),
			onTabListChanged: callback => subscribe<IpcTabListChangedPayload>(IPC_EVENTS.TAB_LIST_CHANGED, callback),
			onAgentControlView: callback => subscribe<AgentControlViewEvent>(AGENT_CONTROL_VIEW, callback),
			onAgentControlApp: callback => subscribe<AgentAppEvent>(AGENT_CONTROL_APP, callback),
			onAgentControlReview: callback => subscribe<AgentReviewEvent>(AGENT_CONTROL_REVIEW, callback),
		},

		updater: {
			check: () => transport.invoke(IPC_COMMANDS.UPDATER_CHECK),
			download: () => transport.invoke(IPC_COMMANDS.UPDATER_DOWNLOAD),
			apply: () => transport.invoke(IPC_COMMANDS.UPDATER_APPLY),
			postpone: () => transport.invoke(IPC_COMMANDS.UPDATER_POSTPONE),
			installMode: () => transport.invoke(IPC_COMMANDS.UPDATER_INSTALL_MODE),
			getStatus: () => transport.invoke(IPC_COMMANDS.UPDATER_GET_STATUS),
			version: () => transport.invoke(IPC_COMMANDS.UPDATER_VERSION),
			authInfo: () => transport.invoke(IPC_COMMANDS.UPDATER_AUTH_INFO),
			testAuth: (token?: string) => transport.invoke(IPC_COMMANDS.UPDATER_AUTH_TEST, token),
			saveAuth: (token: string) => transport.invoke(IPC_COMMANDS.UPDATER_AUTH_SAVE, token),
			clearAuth: () => transport.invoke(IPC_COMMANDS.UPDATER_AUTH_CLEAR),
			localBuild: (request: LocalBuildRequest) => transport.invoke(IPC_COMMANDS.UPDATER_LOCAL_BUILD, request),
		},

		bridgeHealth: {
			take: () => transport.invoke(IPC_COMMANDS.BRIDGE_HEALTH_TAKE),
		},
		diskFull: {
			get: () => transport.invoke(IPC_COMMANDS.DISK_FULL_GET),
		},
		controlSocket: {
			failure: () => transport.invoke(IPC_COMMANDS.CONTROL_SOCKET_FAILURE),
		},

		resume: {
			cancelWait: (tabId: string) => transport.invoke(IPC_COMMANDS.RESUME_CANCEL_WAIT, tabId),
			stop: (tabId: string) => transport.invoke(IPC_COMMANDS.RESUME_STOP, tabId),
			continueCut: (tabId: string) => transport.invoke(IPC_COMMANDS.RESUME_CONTINUE, tabId),
			dismissCut: (tabId: string) => transport.invoke(IPC_COMMANDS.RESUME_DISMISS, tabId),
			reportOnline: (online: boolean) => transport.send(IPC_COMMANDS.CONNECTIVITY_REPORT, online),
		},

		setup: {
			getState: () => transport.invoke(IPC_COMMANDS.SETUP_GET_STATE) as Promise<SetupState>,
			retry: (item: SetupItemId) => transport.invoke(IPC_COMMANDS.SETUP_RETRY, item) as Promise<void>,
			cancel: () => transport.invoke(IPC_COMMANDS.SETUP_CANCEL) as Promise<boolean>,
			gitAslr: (action: GitAslrAction) =>
				transport.invoke(IPC_COMMANDS.SETUP_GIT_ASLR, action) as Promise<GitAslrResult>,
			onState: (callback: (state: SetupState) => void) => subscribe<SetupState>(IPC_EVENTS.SETUP_STATE, callback),
		},

		cliUpdate: {
			getState: () => transport.invoke(IPC_COMMANDS.CLI_UPDATE_GET_STATE) as Promise<CliUpdateState>,
			now: (tool?: CliToolId) => transport.invoke(IPC_COMMANDS.CLI_UPDATE_NOW, tool) as Promise<void>,
			onState: (callback: (state: CliUpdateState) => void) =>
				subscribe<CliUpdateState>(IPC_EVENTS.CLI_UPDATE_STATE, callback),
		},

		cliTools: {
			getState: () => transport.invoke(IPC_COMMANDS.CLI_TOOLS_GET_STATE) as Promise<CliToolsState>,
			install: (cli: CliToolKind) => transport.invoke(IPC_COMMANDS.CLI_TOOLS_INSTALL, cli) as Promise<CliToolsState>,
			check: (cli?: CliToolKind) => transport.invoke(IPC_COMMANDS.CLI_TOOLS_CHECK, cli) as Promise<CliToolsState>,
			update: (cli: CliToolKind) => transport.invoke(IPC_COMMANDS.CLI_TOOLS_UPDATE, cli) as Promise<CliToolsState>,
			onState: (callback: (state: CliToolsState) => void) =>
				subscribe<CliToolsState>(IPC_EVENTS.CLI_TOOLS_STATE, callback),
		},

		aiMemory: {
			getState: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_GET_STATE) as Promise<AiMemoryState>,
			retry: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_RETRY) as Promise<void>,
			purge: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_PURGE) as Promise<void>,
			setTerminal: (enabled: boolean) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_SET_TERMINAL, enabled) as Promise<void>,
			openWeb: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_OPEN_WEB) as Promise<void>,
			copyWebPassword: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_COPY_WEB_PASSWORD) as Promise<void>,
			revealData: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_REVEAL_DATA) as Promise<void>,
			projects: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_PROJECTS) as Promise<AiMemoryProject[]>,
			search: (query: string, project?: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_SEARCH, query, project) as Promise<AiMemoryPageRef[]>,
			recent: (project?: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_RECENT, project) as Promise<AiMemoryPageRef[]>,
			handoffs: (project?: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_HANDOFFS, project) as Promise<AiMemoryHandoff[]>,
			readPage: (ref: AiMemoryProjectRef & { path: string }) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_READ_PAGE, ref) as Promise<AiMemoryPage>,
			overview: (project: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_OVERVIEW, project) as Promise<AiMemoryOverview>,
			pages: (project: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_PAGES, project) as Promise<AiMemoryPageRef[]>,
			sessions: (project: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_SESSIONS, project) as Promise<AiMemorySession[]>,
			observations: (project: AiMemoryProjectRef, sessionId: string, offset?: number) =>
				transport.invoke(
					IPC_COMMANDS.AI_MEMORY_OBSERVATIONS,
					project,
					sessionId,
					offset,
				) as Promise<AiMemoryObservations>,
			profile: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_PROFILE) as Promise<AiMemoryProfile>,
			lint: (project: AiMemoryProjectRef) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_LINT, project) as Promise<AiMemoryLintFinding[]>,
			sweep: (project: AiMemoryProjectRef, dryRun: boolean) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_SWEEP, project, dryRun) as Promise<AiMemorySweep>,
			writePage: (input: AiMemoryWriteInput) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_WRITE_PAGE, input) as Promise<void>,
			deletePage: (ref: AiMemoryProjectRef & { path: string; title?: string }) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_DELETE_PAGE, ref) as Promise<AiMemoryDeleted>,
			restorePage: (ref: AiMemoryProjectRef & { path: string }, rev: string) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_RESTORE_PAGE, ref, rev) as Promise<void>,
			feedback: (ref: AiMemoryProjectRef & { path: string }, signal: AiMemoryFeedback) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_FEEDBACK, ref, signal) as Promise<void>,
			cancelHandoff: (project: AiMemoryProjectRef, id: string) =>
				transport.invoke(IPC_COMMANDS.AI_MEMORY_CANCEL_HANDOFF, project, id) as Promise<void>,
			care: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_CARE) as Promise<AiMemoryCareSummary | null>,
			undoCare: () => transport.invoke(IPC_COMMANDS.AI_MEMORY_CARE_UNDO) as Promise<number>,
			onState: (callback: (state: AiMemoryState) => void) =>
				subscribe<AiMemoryState>(IPC_EVENTS.AI_MEMORY_STATE, callback),
		},

		extensionUpdate: {
			getState: () => transport.invoke(IPC_COMMANDS.EXTENSION_UPDATE_GET_STATE) as Promise<ExtensionUpdateState>,
			now: (key?: string) => transport.invoke(IPC_COMMANDS.EXTENSION_UPDATE_NOW, key) as Promise<void>,
			onState: (callback: (state: ExtensionUpdateState) => void) =>
				subscribe<ExtensionUpdateState>(IPC_EVENTS.EXTENSION_UPDATE_STATE, callback),
		},

		ompUpdate: {
			getState: () => transport.invoke(IPC_COMMANDS.OMP_UPDATE_GET_STATE) as Promise<OmpUpdateState>,
			now: () => transport.invoke(IPC_COMMANDS.OMP_UPDATE_NOW) as Promise<void>,
			onState: (callback: (state: OmpUpdateState) => void) =>
				subscribe<OmpUpdateState>(IPC_EVENTS.OMP_UPDATE_STATE, callback),
			onUpdated: (callback: (notice: OmpUpdatedNotice) => void) =>
				subscribe<OmpUpdatedNotice>(IPC_EVENTS.OMP_UPDATED, callback),
		},

		modelWait: {
			onTogether: (callback: (together: IpcModelWaitTogether) => void) =>
				subscribe<IpcModelWaitTogether>(IPC_EVENTS.MODEL_WAIT_TOGETHER, callback),
		},

		hostOmpUpdate: {
			get: (device: string) => transport.invoke(IPC_COMMANDS.HOST_OMP_UPDATE_GET, device) as Promise<OmpUpdateState>,
			now: (device: string) => transport.invoke(IPC_COMMANDS.HOST_OMP_UPDATE_NOW, device) as Promise<OmpUpdateState>,
			onState: (callback: (update: IpcHostOmpUpdate) => void) =>
				subscribe<IpcHostOmpUpdate>(IPC_EVENTS.HOST_OMP_UPDATE_STATE, callback),
		},

		diskCare: {
			getState: () => transport.invoke(IPC_COMMANDS.DISK_CARE_GET_STATE) as Promise<DiskCareState>,
			run: () => transport.invoke(IPC_COMMANDS.DISK_CARE_RUN) as Promise<DiskCareState>,
			onState: (callback: (state: DiskCareState) => void) =>
				subscribe<DiskCareState>(IPC_EVENTS.DISK_CARE_STATE, callback),
		},

		githubAuth: {
			refresh: (force?: boolean) =>
				transport.invoke(IPC_COMMANDS.GITHUB_AUTH_REFRESH, force === true) as Promise<GithubAuthState>,
			startLogin: (scopes?: "project") =>
				transport.invoke(IPC_COMMANDS.GITHUB_AUTH_LOGIN_START, scopes) as Promise<GithubAuthState>,
			openLogin: () => transport.invoke(IPC_COMMANDS.GITHUB_AUTH_LOGIN_OPEN) as Promise<GithubAuthState>,
			cancelLogin: () => transport.invoke(IPC_COMMANDS.GITHUB_AUTH_LOGIN_CANCEL) as Promise<GithubAuthState>,
			logout: () => transport.invoke(IPC_COMMANDS.GITHUB_AUTH_LOGOUT) as Promise<GithubAuthState>,
			switchAccount: (login: string) =>
				transport.invoke(IPC_COMMANDS.GITHUB_AUTH_SWITCH, login) as Promise<GithubAuthState>,
			fillIdentity: () => transport.invoke(IPC_COMMANDS.GITHUB_AUTH_FILL_IDENTITY) as Promise<GithubAuthState>,
			productStar: (star: boolean) =>
				transport.invoke(IPC_COMMANDS.GITHUB_PRODUCT_STAR, star) as Promise<GithubStarState>,
			onState: (callback: (state: GithubAuthState) => void) =>
				subscribe<GithubAuthState>(IPC_EVENTS.GITHUB_AUTH_STATE, callback),
		},

		ui: {
			respondExtensionUi: (response: ExtensionUIResponse, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.EXTENSION_UI_RESPOND, { response, tabId }) as Promise<void>,
			submitWorkQuestion: (response: ExtensionUIResponse, tabId: string) =>
				transport.invoke(IPC_COMMANDS.WORK_QUESTION_SUBMIT, { response, tabId }) as Promise<void>,
			openRequests: () => transport.invoke(IPC_COMMANDS.EXTENSION_UI_OPEN) as Promise<IpcOpenExtensionRequest[]>,
			shownState: () => transport.invoke(IPC_COMMANDS.EXTENSION_UI_STATE) as Promise<IpcOpenExtensionRequest[]>,
		},

		sessions: {
			list: (scope: "local" | "global", device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_LIST, { scope, device }) as Promise<SessionInfo[]>,
			listShared: (device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_LIST, {
					scope: "global",
					device,
					versioned: true,
				}) as Promise<VersionedSessionList>,
			delete: (
				sessionPath: string,
				device?: string,
				target?: import("./native-session").NativeSessionDeleteTarget,
			) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_DELETE, {
					sessionPath,
					device,
					...(target?.backend ? { backend: target.backend } : {}),
					...(target?.resumeHandle !== undefined ? { resumeHandle: target.resumeHandle } : {}),
				}) as Promise<void>,
			/** Stop every turn on the session (on `device` when given) and resolve once they have ended. */
			stop: (sessionPath: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_STOP, { sessionPath, device }) as Promise<void>,
			rename: (sessionPath: string, name: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_RENAME, { sessionPath, name, device }) as Promise<void>,
			search: (query: string, scope: "local" | "global", device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_SEARCH, { query, scope, device }) as Promise<SessionContentMatch[]>,
			messages: (sessionPath: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_MESSAGES, { sessionPath, device }) as Promise<AgentMessage[]>,
			move: (sessionPath: string, cwd: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_MOVE, { sessionPath, cwd, device }) as Promise<string>,
			/** Hand this computer's stored session to the paired computer `device` (id or name): where it lives now. */
			handOff: (sessionPath: string, device: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_HAND_OFF, {
					sessionPath,
					device,
				}) as Promise<IpcSessionHandOffResult>,
			/** What each row's session works in (`session-target.ts`), read on the computer that runs it. */
			targets: (sessions: SessionTargetQuery[], device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_TARGETS, { sessions, device }) as Promise<SessionTargets>,
			/** Repository images by root; resolves once each was looked up (bounded, cached on that computer). */
			artwork: (roots: string[], device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_ARTWORK, { roots, device }) as Promise<SessionArtworks>,
			/** The pull request of a row's branch, read in its repository root on that computer (null: none). */
			pullRequest: (root: string, branch: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_PULL_REQUEST, {
					root,
					branch,
					device,
				}) as Promise<GithubBranchPr | null>,
			links: (command: SessionLinksCommand, device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_LINKS, { command, device }),
			saveDiagnosticBundle: (request: DiagnosticBundleRequest) =>
				transport.invoke(IPC_COMMANDS.SESSIONS_DUMP_BUNDLE, request) as Promise<DiagnosticBundleResult>,
			openInNewWindow: (payload: IpcSessionOpenNewWindowPayload) =>
				transport.invoke(IPC_COMMANDS.SESSION_OPEN_NEW_WINDOW, payload) as Promise<boolean>,
			/** A new window that opens on the all-sessions board (false on a phone's page: a page is one window). */
			openBoardWindow: () => transport.invoke(IPC_COMMANDS.BOARD_OPEN_WINDOW) as Promise<boolean>,
			// One channel for every resources read: no view = each session (All sessions › Resources), else the status
			// bar's views (`"workspaces"`, `{ space, scan }`), so the popover adds no channel to the first screen.
			use: ((view?: unknown) => transport.invoke(IPC_COMMANDS.RESOURCES_READ, view)) as OmpApi["sessions"]["use"],
			act: action => transport.invoke(IPC_COMMANDS.RESOURCES_ACT, action) as Promise<ResourcesActionResult>,
			endProcess: (ompPid: number, pid: number, startedMs: number) =>
				transport.invoke(IPC_COMMANDS.RESOURCES_END_PROCESS, { ompPid, pid, startedMs }) as Promise<boolean>,
			giveBack: (tabId: string) =>
				transport.invoke(IPC_COMMANDS.RESOURCES_GIVE_BACK, tabId) as Promise<"released" | "busy">,
			consumePendingOpen: () => transport.invoke(IPC_COMMANDS.SESSION_CONSUME_PENDING) as Promise<string | null>,
			summaries: (device?: string) =>
				transport.invoke(IPC_COMMANDS.SESSION_SUMMARIES, device) as Promise<VersionedSummaries | null>,
			remoteOpened: () => transport.invoke(IPC_COMMANDS.REMOTE_OPENED_TABS) as Promise<RemoteOpenedTab[]>,
			held: () => transport.invoke(IPC_COMMANDS.SESSIONS_HELD) as Promise<string[]>,
		},

		tabs: {
			list: () => transport.invoke(IPC_COMMANDS.GET_TABS) as Promise<IpcTabInfo[]>,
			seenSinceRun: () => transport.invoke(IPC_COMMANDS.TABS_SEEN_SINCE_RUN) as Promise<string[]>,
			spawn: (payload: IpcSpawnTabPayload) =>
				transport.invoke(IPC_COMMANDS.SPAWN_TAB, payload) as Promise<IpcSpawnTabResult | null>,
			openBotChat: (botId, sessionPath, home) =>
				transport.invoke<IpcSpawnTabResult | null>(IPC_COMMANDS.OPEN_BOT_CHAT, {
					botId,
					sessionPath,
					...(home && { home }),
				}),
			close: (tabId: string, expectedTurn?: AutoCloseTurn, options?: { rejectIfBusy?: boolean }) =>
				transport.invoke<boolean>(
					IPC_COMMANDS.CLOSE_TAB,
					expectedTurn === undefined && !options?.rejectIfBusy
						? { tabId }
						: {
								tabId,
								...(expectedTurn === undefined ? {} : { expectedTurn }),
								...(options?.rejectIfBusy ? { rejectIfBusy: true } : {}),
							},
				),
			setActive: async (tabId: string) => {
				const switched = await transport.invoke<boolean>(IPC_COMMANDS.SET_ACTIVE_TAB, { tabId });
				if (switched) activeTabId = tabId;
				return switched;
			},
			setBackend: (tabId: string, backend) =>
				transport.invoke<boolean>(IPC_COMMANDS.SET_TAB_BACKEND, { tabId, backend }),
			setSelection: (request: AccountsTabSelectionRequest) =>
				transport.invoke<AccountsTabSelectionResponse>(TABS_SET_SELECTION, request),
			setView: async (
				focusedTabId: string,
				visibleTabIds: string[],
				split?: IpcSetTabViewPayload["split"],
				rememberedSplits?: IpcSetTabViewPayload["rememberedSplits"],
			) => {
				const switched = await transport.invoke<boolean>(IPC_COMMANDS.SET_TAB_VIEW, {
					focusedTabId,
					visibleTabIds,
					split,
					rememberedSplits,
				});
				if (switched) activeTabId = focusedTabId;
				return switched;
			},
			reorder: (tabIds: string[]) => transport.invoke(IPC_COMMANDS.REORDER_TABS, { tabIds }) as Promise<boolean>,
			reportFileEdits: async (dirtyTabId: string | null) => {
				const payload: IpcFileEditReportPayload = { dirtyTabId };
				await transport.invoke(IPC_COMMANDS.FILE_EDIT_REPORT, payload);
			},
			answerAgentClose: async answer => {
				await transport.invoke(IPC_COMMANDS.AGENT_CLOSE_ANSWER, answer);
			},
			getSessionOwner: (sessionPath: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.GET_SESSION_OWNER, {
					sessionPath,
					device,
				}) as Promise<IpcSessionOwner | null>,
		},

		remote: {
			getState: () => transport.invoke(IPC_COMMANDS.REMOTE_GET_STATE) as Promise<RemoteState>,
			setDeviceSectionOrder: async order => {
				await transport.invoke(IPC_COMMANDS.REMOTE_SET_DEVICE_SECTION_ORDER, order);
			},
			setHostEnabled: (enabled: boolean) =>
				transport.invoke(IPC_COMMANDS.REMOTE_SET_HOST_ENABLED, enabled) as Promise<RemoteState>,
			setDeviceName: (name: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_SET_DEVICE_NAME, name) as Promise<RemoteState>,
			revokePeer: (deviceId: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_REVOKE_PEER, deviceId) as Promise<RemoteState>,
			blockPeer: (deviceId: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_BLOCK_PEER, deviceId) as Promise<RemoteState>,
			setPeerLimits: (deviceId: string, limits: PeerLimits) =>
				transport.invoke(IPC_COMMANDS.REMOTE_SET_PEER_LIMITS, { deviceId, limits }) as Promise<RemoteState>,
			renameHost: (deviceId: string, name: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_RENAME_HOST, { deviceId, name }) as Promise<RemoteState>,
			renamePeer: (deviceId: string, name: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_RENAME_PEER, { deviceId, name }) as Promise<RemoteState>,
			watchTailnet: (on: boolean) =>
				transport.invoke(IPC_COMMANDS.REMOTE_WATCH_TAILNET, on) as Promise<TailnetComputer[]>,
			connect: (nodeId: string) => transport.invoke(IPC_COMMANDS.REMOTE_CONNECT, nodeId) as Promise<HostView>,
			tailscaleAction: (action: "install" | "start-app") =>
				transport.invoke(IPC_COMMANDS.REMOTE_TAILSCALE_ACTION, action) as Promise<RemoteState>,
			dismissForgotten: () => transport.invoke(IPC_COMMANDS.REMOTE_DISMISS_FORGOTTEN) as Promise<RemoteState>,
			removeHost: (deviceId: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_REMOVE_HOST, deviceId) as Promise<RemoteState>,
			listDirs: (deviceId: string, path?: string, query?: string) =>
				transport.invoke(IPC_COMMANDS.REMOTE_LIST_DIRS, { deviceId, path, query }) as Promise<RemoteDirListing>,
			onState: (callback: (state: RemoteState) => void) => subscribe<RemoteState>(IPC_EVENTS.REMOTE_STATE, callback),
			onTailnet: (callback: (computers: TailnetComputer[]) => void) =>
				subscribe<TailnetComputer[]>(IPC_EVENTS.REMOTE_TAILNET, callback),
		},

		stats: {
			fetch: (path: string, params?: Record<string, string>, device?: string) =>
				transport.invoke(IPC_COMMANDS.STATS_FETCH, { path, params, device }),
		},

		bench: {
			run: (options: IpcBenchmarkRunOptions, device?: string) =>
				transport.invoke(IPC_COMMANDS.BENCH_RUN, options, device) as Promise<IpcBenchmarkRunResult>,
			abort: (device?: string) => transport.invoke(IPC_COMMANDS.BENCH_ABORT, device) as Promise<boolean>,
		},

		modelSetup: {
			run: (request: ModelSetupRequest, device?: string) =>
				transport.invoke(IPC_COMMANDS.MODEL_SETUP_RUN, request, device) as Promise<IpcModelSetupRunResult>,
			status: (device?: string) =>
				transport.invoke(IPC_COMMANDS.MODEL_SETUP_STATUS, device) as Promise<ModelSetupStatus>,
			abort: (device?: string) => transport.invoke(IPC_COMMANDS.MODEL_SETUP_ABORT, device) as Promise<boolean>,
			researchPick: (device?: string) =>
				transport.invoke(IPC_COMMANDS.MODEL_SETUP_PICK_GET, device) as Promise<ModelSetupResearchPick>,
			setResearchPick: (pick: string | null, device?: string) =>
				transport.invoke(IPC_COMMANDS.MODEL_SETUP_PICK_SET, pick, device) as Promise<ModelSetupResearchPick>,
		},

		system: {
			info: () => transport.invoke(IPC_COMMANDS.SYSTEM_INFO) as Promise<SystemInfo>,
			openExternal: (url: string) => transport.invoke(IPC_COMMANDS.SYSTEM_OPEN_EXTERNAL, url),
			openPath: (path: string, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.SYSTEM_OPEN_PATH, path, tabId) as Promise<IpcOpenPathResult>,
			revealPath: (path: string, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.SYSTEM_REVEAL_PATH, path, tabId) as Promise<IpcOpenPathResult>,
			showSaveDialog: (defaultPath?: string, filters?: { name: string; extensions: string[] }[]) =>
				transport.invoke(IPC_COMMANDS.SYSTEM_SAVE_DIALOG, defaultPath, filters),
			saveImage: (defaultName: string, mimeType: string, data: string) =>
				transport.invoke(IPC_COMMANDS.SYSTEM_SAVE_IMAGE, defaultName, mimeType, data),
			showOpenDialog: (
				filters?: { name: string; extensions: string[] }[],
				options?: { directory?: boolean; title?: string; buttonLabel?: string },
			) => transport.invoke(IPC_COMMANDS.SYSTEM_OPEN_DIALOG, filters, options),
			/** Resolves what became of it: undefined from a page (which shows its own) or an older main. */
			notify: (title: string, body?: string, tabId?: string, kind?: IpcNotifyKind) =>
				transport.invoke(IPC_COMMANDS.SYSTEM_NOTIFY, {
					title,
					body,
					tabId,
					kind,
				} satisfies IpcNotifyPayload) as Promise<IpcNotifyResult | undefined>,
			/** Whether the person is away from this computer; null when it cannot be told (a page, an error). */
			desktopAway: () => transport.invoke(IPC_COMMANDS.SYSTEM_DESKTOP_AWAY) as Promise<boolean | null>,
			notifyTest: () => transport.invoke(IPC_COMMANDS.SYSTEM_NOTIFY_TEST) as Promise<IpcNotifyTestResult>,
			openNotificationSettings: () => transport.invoke(IPC_COMMANDS.SYSTEM_NOTIFY_SETTINGS) as Promise<void>,
			testPush: () => transport.invoke(IPC_COMMANDS.WEB_PUSH_TEST) as Promise<IpcPushTestResult>,
		},

		prefs: {
			get: (key?: string) => transport.invoke(IPC_COMMANDS.PREFS_GET, { key }),
			set: (key: string, value: unknown) => transport.invoke(IPC_COMMANDS.PREFS_SET, { key, value }),
			getLaunchProfile: (cwd, device) => transport.invoke(IPC_COMMANDS.PREFS_GET_LAUNCH_PROFILE, { cwd, device }),
			defaultBrowserStatus: () => transport.invoke(IPC_COMMANDS.DEFAULT_BROWSER_STATUS),
			installBrowserRelay: browser =>
				transport.invoke(IPC_COMMANDS.DEFAULT_BROWSER_INSTALL_RELAY, {
					browser,
				} satisfies IpcInstallBrowserRelayPayload),
			macPermissionsStatus: device => transport.invoke(IPC_COMMANDS.MAC_PERMISSIONS_STATUS, { device }),
			requestMacPermission: (permission, options) =>
				transport.invoke(IPC_COMMANDS.MAC_PERMISSIONS_REQUEST, { permission, ...options }),
			updateLaunchProfile: (cwd, patch, device) =>
				transport.invoke(IPC_COMMANDS.PREFS_UPDATE_LAUNCH_PROFILE, { cwd, patch, device }),
			updateSidebar: change => transport.invoke(IPC_COMMANDS.PREFS_UPDATE_SIDEBAR, change),
			onChanged: callback => subscribe<IpcPrefsChangedPayload>(IPC_EVENTS.PREFS_CHANGED, callback),
		},

		sidecar: {
			restart: (payload?: IpcSidecarRestartPayload) => transport.invoke(IPC_COMMANDS.SIDECAR_RESTART, payload),
			selectProject: () => transport.invoke(IPC_COMMANDS.SIDECAR_SELECT_PROJECT),
			setProject: (cwd: string) => transport.invoke(IPC_COMMANDS.SIDECAR_SET_PROJECT, { cwd }),
			defaultWorkspace: (device?: string) =>
				transport.invoke(IPC_COMMANDS.SIDECAR_DEFAULT_WORKSPACE, device) as Promise<string>,
			getStatus: () => transport.invoke(IPC_COMMANDS.SIDECAR_STATUS_GET),
		},

		tray: {
			pushState: (state: TrayState) => transport.send(IPC_EVENTS.TRAY_STATE_PUSH, state),
		},

		progress: {
			set: (state: RunProgressState) => transport.send(IPC_EVENTS.PROGRESS_SET, state),
		},

		windowChrome: {
			native,
		},

		models: {
			listProviders: (device?: string) =>
				transport.invoke(IPC_COMMANDS.MODELS_PROVIDERS_LIST, device) as Promise<CustomProvidersConfig>,
			signedIn: () => transport.invoke(IPC_COMMANDS.MODELS_SIGNED_IN) as Promise<boolean | null>,
			upsertProvider: (input: CustomProviderInput, device?: string) =>
				transport.invoke(IPC_COMMANDS.MODELS_PROVIDER_UPSERT, input, device) as Promise<void>,
			deleteProvider: (id: string, device?: string) =>
				transport.invoke(IPC_COMMANDS.MODELS_PROVIDER_DELETE, id, device) as Promise<void>,
			setModelOverride: (provider: string, modelId: string, override: ModelOverrideInput | null, device?: string) =>
				transport.invoke(IPC_COMMANDS.MODELS_OVERRIDE_SET, provider, modelId, override, device) as Promise<void>,
			openConfig: (device?: string) =>
				transport.invoke(IPC_COMMANDS.MODELS_CONFIG_OPEN, device) as Promise<{ path: string; opened: boolean }>,
		},

		accountRotation: {
			get: (device?: string) =>
				transport.invoke(IPC_COMMANDS.ACCOUNT_ROTATION_GET, device) as Promise<AccountRotationState>,
			set: (mode: AccountRotationMode, device?: string) =>
				transport.invoke(IPC_COMMANDS.ACCOUNT_ROTATION_SET, mode, device) as Promise<AccountRotationState>,
		},
		localEngines: {
			get: (device?: string) =>
				transport.invoke(IPC_COMMANDS.LOCAL_ENGINES_GET, device) as Promise<LocalEngineDetectState>,
			set: (enabled: boolean, device?: string) =>
				transport.invoke(IPC_COMMANDS.LOCAL_ENGINES_SET, enabled, device) as Promise<LocalEngineDetectState>,
		},
		creditSpend: {
			get: (device?: string) => transport.invoke(IPC_COMMANDS.CREDIT_SPEND_GET, device) as Promise<CreditSpendState>,
			set: (enabled: boolean, device?: string) =>
				transport.invoke(IPC_COMMANDS.CREDIT_SPEND_SET, enabled, device) as Promise<CreditSpendState>,
		},
		hostDesktop: {
			get: (device?: string) => transport.invoke(IPC_COMMANDS.HOST_DESKTOP_GET, device) as Promise<HostDesktopState>,
			update: (action: HostUpdateAction, device?: string) =>
				transport.invoke(IPC_COMMANDS.HOST_DESKTOP_UPDATE, action, device) as Promise<HostDesktopState>,
		},

		fs: {
			list: (path, maxDepth, maxEntries, tabId, filters) =>
				transport.invoke(IPC_COMMANDS.FS_LIST, {
					path,
					maxDepth,
					maxEntries,
					tabId,
					filters,
				}) as Promise<IpcFsListResult>,
			read: (path: string, maxBytes?: number, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.FS_READ, { path, maxBytes, tabId }) as Promise<IpcFsReadResult>,
			stat: (path, tabId) => transport.invoke(IPC_COMMANDS.FS_STAT, { path, tabId }),
			mutate: (mutation, tabId) => transport.invoke(IPC_COMMANDS.FS_MUTATE, { mutation, tabId, origin: fsOrigin }),
			onChanged: callback =>
				subscribe<IpcFsChanged>(IPC_EVENTS.FS_CHANGED, change => {
					if (change.origin !== fsOrigin) callback(change);
				}),
			format: (request, tabId) => transport.invoke(IPC_COMMANDS.FS_FORMAT, { request, tabId }),
			search: (request, tabId) => transport.invoke(IPC_COMMANDS.FS_SEARCH, { request, tabId }),
			readImage: (path: string, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.FS_READ_IMAGE, { path, tabId }) as Promise<IpcFsReadImageResult>,
			readBinary: (path: string, maxBytes?: number, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.FS_READ_BINARY, { path, maxBytes, tabId }) as Promise<IpcFsReadBinaryResult>,
			mediaStream: (path: string, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.FS_MEDIA_STREAM, { path, tabId }) as Promise<IpcFsMediaStreamResult>,
			releaseMediaStream: (url: string) => transport.send(IPC_COMMANDS.FS_MEDIA_RELEASE, url),
			uploadToHost: async (tabId: string, file: File) =>
				transport.invoke(IPC_COMMANDS.FS_UPLOAD_TO_HOST, {
					tabId,
					name: file.name,
					data: new Uint8Array(await file.arrayBuffer()),
				}) as Promise<IpcFsUploadToHostResult>,
			/** A picture in a format models refuse, as the one stock's image path makes of it (PNG or JPEG). */
			imageToModel: (image: { data: string; mimeType: string }) =>
				transport.invoke(IPC_COMMANDS.IMAGE_TO_MODEL, image) as Promise<{ data: string; mimeType: string }>,
			revealCopy: (savedTo: string) =>
				transport.invoke(IPC_COMMANDS.FS_REVEAL_COPY, savedTo) as Promise<IpcOpenPathResult>,
			saveCopy: (path: string, tabId?: string) =>
				transport.invoke(IPC_COMMANDS.FS_SAVE_COPY, {
					path,
					tabId,
				} satisfies IpcFsSaveCopyPayload) as Promise<IpcFsSaveCopyResult>,
		},
		draftPictures: {
			put: async (id: string, content: ImageContent) => {
				await transport.invoke(IPC_COMMANDS.DRAFT_PICTURES_PUT, id, content);
			},
			read: (id: string) => transport.invoke<string | null>(IPC_COMMANDS.DRAFT_PICTURES_READ, id),
			remove: async (id: string) => {
				await transport.invoke(IPC_COMMANDS.DRAFT_PICTURES_REMOVE, id);
			},
		},

		editor: {
			openExternal: (content: string) =>
				transport.invoke(IPC_COMMANDS.EDITOR_OPEN_EXTERNAL, { content }) as Promise<{
					ok: boolean;
					unavailable: boolean;
					text: string | null;
					error?: string;
				}>,
		},

		worktreeLifecycle: {
			prompts: () => transport.invoke(IPC_COMMANDS.WORKTREE_PROMPTS_GET) as Promise<IpcWorktreePrompt[]>,
			answer: async (id: string, accept: boolean) => {
				const payload: IpcWorktreePromptAnswer = { id, accept };
				await transport.invoke(IPC_COMMANDS.WORKTREE_PROMPT_ANSWER, payload);
			},
			onPrompts: (callback: (prompts: IpcWorktreePrompt[]) => void) =>
				subscribe<IpcWorktreePrompt[]>(IPC_EVENTS.WORKTREE_PROMPTS, callback),
			onNotice: (callback: (notice: IpcWorktreeNotice) => void) =>
				subscribe<IpcWorktreeNotice>(IPC_EVENTS.WORKTREE_NOTICE, callback),
		},

		projectOrigins: {
			get: (cwds: string[]) =>
				transport.invoke(IPC_COMMANDS.PROJECT_ORIGINS_GET, cwds) as Promise<Record<string, ProjectOrigin | null>>,
		},

		agentBackends: {
			list: () => transport.invoke(AGENT_LIST_BACKENDS) as Promise<ListBackendsResponse>,
			detect: (request?: DetectBackendsRequest) =>
				transport.invoke(AGENT_DETECT_BACKENDS, request) as Promise<DetectBackendsResponse>,
			resolve: (request?: ResolveBackendRequest) =>
				transport.invoke(AGENT_RESOLVE_BACKEND, request) as Promise<ResolveBackendResponse>,
			healthCheck: (backend: BackendId) =>
				transport.invoke(AGENT_HEALTH_CHECK, backend) as Promise<HealthCheckResponse>,
		},

		...accountTarget(),
		accountTarget,
		/** The registered accounts' usage, served by the core (`crates/core/src/usage`). */
		usage: {
			overview: (sort?: UsageSort) =>
				transport.invoke(USAGE_OVERVIEW, sort ? { sort } : {}) as Promise<UsageOverview>,
			history: (request?: UsageHistoryRequest) =>
				transport.invoke(USAGE_HISTORY, request ?? {}) as Promise<UsageHistory>,
			/** Reads every CLI account's usage with its own sign-in (no tab needed), then answers the overview. */
			refresh: (request?: UsageRefreshRequest) =>
				transport.invoke(USAGE_REFRESH, request ?? {}) as Promise<UsageOverview>,
		},
	};
}
