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
import { AGENT_CONTROL_APP, AGENT_CONTROL_REVIEW, AGENT_CONTROL_VIEW } from "./agent-control";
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
	ROOM_LIVE,
} from "./bots";
import { VMS_CHANGED, VMS_COMMAND, type VmsApi } from "./ephemeral-vms";
import {
	IPC_COMMANDS,
	IPC_EVENTS,
	type IpcActiveTabEnvelope,
	type IpcExtensionUiPayload,
	type IpcFileEditReportPayload,
	type IpcFsChanged,
	type IpcFsFilePreviewPayload,
	type IpcFsSaveCopyPayload,
	type IpcFsUploadPart,
	type IpcFsUploadToHostResult,
	type IpcHostSchedules,
	type IpcInstallBrowserRelayPayload,
	type IpcSessionLinksChanged,
	type IpcSessionsChanged,
	type IpcTabListChangedPayload,
	type IpcWorktreePromptAnswer,
	type MenuAction,
	type OmpApi,
	type RuntimeErrorReport,
	UPLOAD_PART_BYTES,
} from "./ipc-types";
import { MAIL_ACCOUNTS_COMMAND, type MailAccountsApi } from "./mail-accounts";
import {
	MOBILE_WEB_COMMAND,
	MOBILE_WEB_GET_STATE,
	MOBILE_WEB_STATE,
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
} from "./mobile-web";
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
	PREVIEW_VAULT,
	PREVIEW_VISUAL,
	PREVIEW_VISUALS,
} from "./preview";
import { PROFILES_CHANGED, PROFILES_COMMAND, type ProfilesApi } from "./profiles";
import { createSessionRpcClient, timeoutForCommand } from "./rpc-client";
import type { AgentSessionEvent, RpcCommand, RpcResponse, SubagentFrame } from "./rpc-types";
import { SCHEDULES_COMMAND, SCHEDULES_LOG, SCHEDULES_STATE } from "./schedule-channels";
import { SIDEBAR_PROJECTS_COMMAND, SIDEBAR_PROJECTS_STATE } from "./sidebar-projects";
import { SSH_TOOLS_AGENT, SSH_TOOLS_COMMAND, SSH_TOOLS_PROMPT, SSH_TOOLS_PROMPTS, SSH_TOOLS_STATE } from "./ssh-tools";
import { ToolOutputRestorer } from "./tool-output-delta";
import { TRACKERS_ACCOUNTS, TRACKERS_COMMAND } from "./tracker-channels";
import type { TrackersApi } from "./trackers";
import { TRANSCRIPTION_TARGET_COMMAND, type TranscriptionTargetApi } from "./transcription-target";
import { USAGE_HISTORY, USAGE_OVERVIEW, USAGE_REFRESH } from "./usage-overview";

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
		(preview.deleteFolder !== undefined &&
			(typeof preview.deleteFolder !== "string" || !preview.deleteFolder.trim())) ||
		typeof preview.digest !== "string" ||
		!/^[a-f0-9]{64}$/.test(preview.digest)
	)
		throw new Error("The bot's computer did not return a valid deletion preview.");
	const { chats, workers, kept, digest, deleteFolder } = preview;
	return { chats, workers, kept, digest, ...(deleteFolder && { deleteFolder }) };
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
export type TransportOmpApi = Omit<OmpApi, "fs"> & {
	fs: Omit<OmpApi["fs"], "pathForFile">;
	events: {
		onTabSubagentBatch(callback: (frames: SubagentFrame[], tabId: string) => void): () => void;
	};
};

export function createOmpApi(transport: OmpTransport, native?: OmpApi["windowChrome"]["native"]): TransportOmpApi {
	const invoke = transport.invoke.bind(transport);
	const rpcCommand = (cmd: RpcCommand, timeoutMs?: number): Promise<RpcResponse> =>
		invoke(IPC_COMMANDS.RPC_COMMAND, {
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

	const call =
		(channel: string) =>
		(...args: unknown[]): Promise<never> =>
			invoke<never>(channel, ...args);
	const callVoid =
		(channel: string) =>
		async (...args: unknown[]): Promise<void> => {
			await invoke(channel, ...args);
		};
	const emit =
		(channel: string) =>
		(...args: unknown[]): void =>
			transport.send(channel, ...args);
	const on =
		(channel: string) =>
		<T>(callback: (data: T) => void): (() => void) =>
			subscribe<T>(channel, callback);
	const onVoid =
		(channel: string) =>
		(callback: () => void): (() => void) =>
			subscribe<undefined>(channel, () => callback());
	const onActiveTab =
		(channel: string) =>
		<T>(callback: (data: T) => void): (() => void) =>
			subscribe<IpcActiveTabEnvelope<T>>(channel, envelope => {
				if (activeTabId === null || envelope.tabId === activeTabId) callback(envelope.payload);
			});
	const onTab =
		(channel: string) =>
		<T>(callback: (data: T, tabId: string) => void): (() => void) =>
			subscribe<IpcActiveTabEnvelope<T>>(channel, envelope => callback(envelope.payload, envelope.tabId));
	const onTabSubagentBatch = onTab(IPC_EVENTS.SUBAGENT_FRAMES)<SubagentFrame[]>;
	/**
	 * A tab's event batches with each running call's output whole again (`tool-output-delta.ts`): every batch is
	 * rebuilt once, before any listener filters it, and each listener of the same push gets that one result.
	 */
	const toolOutputs = new ToolOutputRestorer();
	/**
	 * What the page holds of a tab's running output goes with the tab: one this window closed or left (`tabs.close`),
	 * one main's list for the window no longer names (its owner closed it, it went with its session). Nothing is held
	 * before a batch listener, so the list is followed from the first one on, for the window's life: a listener that
	 * resubscribes (an effect run again) must not find the outputs it held gone.
	 */
	let followingTabs = false;
	const onEvents = <T>(callback: (events: T, tabId: string) => void): (() => void) => {
		if (!followingTabs) {
			followingTabs = true;
			subscribe<IpcTabListChangedPayload>(IPC_EVENTS.TAB_LIST_CHANGED, list => {
				if (Array.isArray(list?.tabs)) toolOutputs.retain(list.tabs.map(tab => tab.tabId));
			});
		}
		return subscribe<IpcActiveTabEnvelope<T>>(IPC_EVENTS.EVENTS_BATCH, envelope =>
			callback(toolOutputs.restore(envelope.tabId, envelope.payload), envelope.tabId),
		);
	};

	function accountTarget(device?: string): ReturnType<NonNullable<OmpApi["accountTarget"]>> {
		const invokeAccount = (channel: string, ...args: unknown[]): Promise<never> =>
			device === undefined
				? invoke<never>(channel, ...args)
				: invoke<never>(REMOTE_ACCOUNTS, { device, channel, args });
		const targetCall =
			(channel: string) =>
			(...args: unknown[]): Promise<never> =>
				invokeAccount(channel, ...args);
		return {
			usageOverview: sort => invokeAccount(USAGE_OVERVIEW, sort ? { sort } : {}),
			usageRefresh: request => invokeAccount(USAGE_REFRESH, request ?? {}),
			usageHistory: targetCall(USAGE_HISTORY),
			accounts: {
				list: revalidateModels =>
					revalidateModels ? invokeAccount(ACCOUNTS_LIST, true) : invokeAccount(ACCOUNTS_LIST),
				probeHost: targetCall(ACCOUNTS_PROBE_HOST),
				addCliStart: targetCall(ACCOUNTS_ADD_CLI_START),
				addCliCancel: targetCall(ACCOUNTS_ADD_CLI_CANCEL),
				cliLoginStatus: targetCall(ACCOUNTS_CLI_LOGIN_STATUS),
				addApi: targetCall(ACCOUNTS_ADD_API),
				addOmp: targetCall(ACCOUNTS_ADD_OMP),
				update: targetCall(ACCOUNTS_UPDATE),
				verify: targetCall(ACCOUNTS_VERIFY),
				remove: targetCall(ACCOUNTS_REMOVE),
				// Paired hosts send only a device id via events.onRemoteAccountsChanged.
				onChanged: device ? undefined : on(ACCOUNTS_CHANGED),
			},
			orchestration: {
				get: targetCall(ORCHESTRATION_GET),
				update: targetCall(ORCHESTRATION_UPDATE),
				onChanged: device ? undefined : on(ORCHESTRATION_CHANGED),
			},
			serviceAccounts: {
				connectors: () => invokeAccount(BOT_CONNECTORS_COMMAND, { action: "list" }),
				trackers: () => invokeAccount(TRACKERS_COMMAND, { action: "state" }),
				mail: () => invokeAccount(MAIL_ACCOUNTS_COMMAND, { action: "list" }),
			},
		};
	}

	return {
		terminal: {
			request: call("terminal:request"),
			shells: call("terminal:shells"),
		},
		notebook: {
			request: call("notebook:request"),
		},
		preview: {
			command: call(PREVIEW_COMMAND),
			savePdf: call(PREVIEW_SAVE_PDF),
			onState: on(PREVIEW_STATE),
			page: call(PREVIEW_PAGE),
			visuals: call(PREVIEW_VISUALS),
			history: call(PREVIEW_HISTORY),
			openFile: call(PREVIEW_OPEN_FILE),
			hostPort: call(PREVIEW_HOST_PORT),
			device: call(PREVIEW_DEVICE),
			profiles: call(PREVIEW_PROFILES),
			...(native && { vault: call(PREVIEW_VAULT) }),
			onVisual: on(PREVIEW_VISUAL),
			stream: {
				poll: call(PREVIEW_STREAM_POLL),
				input: emit(PREVIEW_STREAM_INPUT),
				answerDialog: (id, answer) => invoke(PREVIEW_STREAM_DIALOG, { id, ...answer }),
				selectedText: call(PREVIEW_STREAM_COPY),
				pdf: call(PREVIEW_STREAM_PDF),
			},
		},
		bots: {
			folders: {
				pick: dropped => invoke(BOTS_COMMAND, { action: "folderPick", ...(dropped !== undefined && { dropped }) }),
				scan: request => invoke(BOTS_COMMAND, { action: "folderScan", request }),
				start: request => invoke(BOTS_COMMAND, { action: "folderStart", request }),
				status: id => invoke(BOTS_COMMAND, { action: "folderStatus", id }),
				cancel: id => invoke(BOTS_COMMAND, { action: "folderCancel", id }),
				list: () => invoke(BOTS_COMMAND, { action: "folderList" }),
				remove: key => invoke(BOTS_COMMAND, { action: "folderRemove", key }),
			},
			decisionTrace: (after = 0) => invoke(BOTS_COMMAND, { action: "decisionTrace", after }),
			startDecisionTrace: () => invoke(BOTS_COMMAND, { action: "startDecisionTrace" }),
			itemsV2: call(ITEMS_V2_QUERY),
			itemChange: call(ITEMS_V2_CHANGE),
			onItemsV2Changed: on(ITEMS_V2_CHANGED),
			watchRoom: (id, device) => invoke(BOTS_COMMAND, { action: "roomWatch", id, ...(device && { device }) }),
			onRoomLive: on(ROOM_LIVE),
			roomSeen: request => invoke(BOTS_COMMAND, { ...request, roomSeenDelta: true }),
			command: async request => {
				if (request.action !== "delete") return invoke<BotsState>(BOTS_COMMAND, request);
				const state = await invoke<BotsState>(BOTS_COMMAND, {
					...request,
					expected: deletionPreview(request.expected),
				});
				const invalidList = (list: Pick<BotsState, "bots" | "items">, device: string | null) =>
					!Array.isArray(list?.bots) ||
					!Array.isArray(list.items) ||
					list.items.some(item => typeof item?.id !== "string") ||
					list.bots.some(
						bot =>
							typeof bot?.id !== "string" ||
							((request.device === undefined || request.device === device) &&
								!("deleteChanged" in state) &&
								bot.id === request.id),
					);
				if (
					invalidList(state, null) ||
					"refused" in state ||
					("remote" in state &&
						(!Array.isArray(state.remote) ||
							state.remote.some(host => !host?.device || invalidList(host, host.device)))) ||
					(request.device && !state.remote?.some(host => host.device === request.device))
				)
					throw new Error("The bot's computer did not confirm deletion.");
				if ("deleteChanged" in state) return { ...state, deleteChanged: deletionPreview(state.deleteChanged) };
				return { ...state, deleted: deletedSessions(state.deleted) };
			},
			deletePreview: async ({ id, device }) =>
				deletionPreview(await invoke<BotDeletePreview>(BOTS_COMMAND, { action: "deletePreview", id, device })),
			access: (id, device) => invoke(BOTS_COMMAND, { action: "access", id, device }),
			artifacts: call(BOTS_COMMAND),
			createFolder: (name, device) => invoke(BOTS_COMMAND, { action: "createFolder", name, device }),
			createModels: device => invoke(BOTS_COMMAND, { action: "createModels", device }),
			file: request => invoke(BOTS_COMMAND, { ...request, action: "file" }),
			learning: (id, device, request) => invoke(BOTS_COMMAND, { action: "learning", id, device, request }),
			memoryHistory: (id, device) => invoke(BOTS_COMMAND, { action: "memoryHistory", id, device }),
			importSources: device => invoke(BOTS_COMMAND, { action: "importSources", ...(device ? { device } : {}) }),
			pickPackage: typeLabel => invoke(BOTS_COMMAND, { action: "pickPackage", typeLabel }),
			exportPackage: request => invoke(BOTS_COMMAND, { ...request, action: "export" }),
			onState: on(BOTS_STATE),
		},
		schedules: {
			command: call(SCHEDULES_COMMAND),
			readLog: call(SCHEDULES_LOG),
			onState: on(SCHEDULES_STATE),
			onHostState: callback =>
				subscribe<IpcHostSchedules>(IPC_EVENTS.HOST_SCHEDULES_STATE, update =>
					callback(update.device, update.state),
				),
		},
		botConnectors: {
			command: request => invoke(BOT_CONNECTORS_COMMAND, request),
			importOn: (device, request) => invoke(BOT_CONNECTORS_COMMAND, request, device),
		} satisfies BotConnectorsApi,
		mailAccounts: {
			command: call(MAIL_ACCOUNTS_COMMAND),
			test: id => invoke(MAIL_ACCOUNTS_COMMAND, { action: "test", id }),
		} satisfies MailAccountsApi,
		trackers: {
			command: call(TRACKERS_COMMAND),
			accounts: call(TRACKERS_ACCOUNTS),
		} satisfies TrackersApi,
		transcriptionTarget: {
			command: call(TRANSCRIPTION_TARGET_COMMAND),
		} satisfies TranscriptionTargetApi,
		wslHost: {
			get: call(IPC_COMMANDS.WSL_PROJECT_GET),
			set: call(IPC_COMMANDS.WSL_PROJECT_SET),
		},
		sidebarProjects: {
			command: call(SIDEBAR_PROJECTS_COMMAND),
			onState: on(SIDEBAR_PROJECTS_STATE),
		},
		profiles: {
			command: call(PROFILES_COMMAND) as ProfilesApi["command"],
			onChanged: on(PROFILES_CHANGED),
		},
		vms: {
			command: call(VMS_COMMAND) as VmsApi["command"],
			onChanged: on(VMS_CHANGED),
		},
		mobileWeb: {
			getState: call(MOBILE_WEB_GET_STATE),
			command: call(MOBILE_WEB_COMMAND),
			onState: on(MOBILE_WEB_STATE),
			devices: {
				list: call(WEB_DEVICES_LIST),
				revoke: call(WEB_DEVICES_REVOKE),
				blocked: call(WEB_BLOCKS_LIST),
				unblock: call(WEB_BLOCKS_REMOVE),
				rename: call(WEB_DEVICES_RENAME),
				setGrants: call(WEB_DEVICES_SET_GRANTS),
				setLimits: call(WEB_DEVICES_SET_LIMITS),
				onChanged: on(WEB_DEVICES_CHANGED),
				onConnected: on(WEB_DEVICE_CONNECTED),
			},
			pairing: {
				onRequest: on(WEB_PAIRING_REQUEST),
				respond: call(WEB_PAIRING_RESPOND),
			},
		},
		sshTools: {
			command: call(SSH_TOOLS_COMMAND),
			agent: call(SSH_TOOLS_AGENT),
			prompts: call(SSH_TOOLS_PROMPTS),
			onState: on(SSH_TOOLS_STATE),
			onPrompt: on(SSH_TOOLS_PROMPT),
		},
		runtime: {
			report: emit(IPC_COMMANDS.RUNTIME_ERROR_REPORT),
			logPath: call(IPC_COMMANDS.RUNTIME_LOG_PATH),
			logSnapshot: call(IPC_COMMANDS.LOG_SNAPSHOT),
			logTail: call(IPC_COMMANDS.RUNTIME_LOG_TAIL),
			diagnostics: call(IPC_COMMANDS.DIAGNOSTICS_BUILD),
			startupMark: emit(IPC_COMMANDS.RUNTIME_STARTUP_MARK),
		},
		app: {
			// Fire-and-forget: the guard may show a modal, and the renderer has nothing to learn from the outcome.
			quit: emit(IPC_COMMANDS.APP_QUIT),
			removeFromComputer: call(IPC_COMMANDS.APP_REMOVE),
		},

		rpc: {
			...createSessionRpcClient(rpcCommand),
			commandForTab: (tabId, cmd, timeoutMs) =>
				invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
					tabId,
					command: cmd,
					timeoutMs: timeoutMs ?? timeoutForCommand(cmd),
				}),
		},

		events: {
			onBatch: callback =>
				onEvents<AgentSessionEvent[]>((events, tabId) => {
					if (activeTabId === null || tabId === activeTabId) callback(events);
				}),
			onTabStatus: on(IPC_EVENTS.TAB_STATUS),
			onExtensionUi: callback =>
				subscribe<IpcExtensionUiPayload>(IPC_EVENTS.EXTENSION_UI, data =>
					callback(data.request, data.tabId, data.signIn, data.resent === true, data.answeredElsewhere === true),
				),
			onSignInEnded: on(IPC_EVENTS.SIGN_IN_ENDED),
			onSignInRelay: on(IPC_EVENTS.SIGN_IN_RELAY),
			onLiveFrame: onActiveTab(IPC_EVENTS.LIVE_FRAME),
			onBtwFrame: onActiveTab(IPC_EVENTS.BTW_FRAME),
			onConfigUpdate: onActiveTab(IPC_EVENTS.CONFIG_UPDATE),
			onSessionsChanged: callback =>
				subscribe<IpcSessionsChanged | undefined>(IPC_EVENTS.SESSIONS_CHANGED, change => callback(change ?? {})),
			onSummariesChanged: on(IPC_EVENTS.SESSION_SUMMARIES_CHANGED),
			onRemoteOpenedChanged: on(IPC_EVENTS.REMOTE_OPENED_TABS_CHANGED),
			onRemoteAccountsChanged: on(IPC_EVENTS.REMOTE_ACCOUNTS_CHANGED),
			onHeldSessionsChanged: on(IPC_EVENTS.SESSIONS_HELD_CHANGED),
			onSessionLinksChanged: callback =>
				subscribe<IpcSessionLinksChanged | undefined>(IPC_EVENTS.SESSION_LINKS_CHANGED, change =>
					callback(change ?? {}),
				),
			onLogBatch: on(IPC_EVENTS.LOG_LINE),
			onWorktreeWait: on(IPC_EVENTS.WORKTREE_WAIT),
			onTabBatch: onEvents,
			onTabSidecarStatus: onTab(IPC_EVENTS.SIDECAR_STATUS),
			onTabSubagentBatch,
			onTabSubagentFrame: callback =>
				onTabSubagentBatch((frames, tabId) => {
					for (const frame of frames) callback(frame, tabId);
				}),
			onTabModelCatalogUpdate: onTab(IPC_EVENTS.MODEL_CATALOG_UPDATE),
			onTabCommandsUpdate: onTab(IPC_EVENTS.COMMANDS_UPDATE),
			onTabConfigUpdate: onTab(IPC_EVENTS.CONFIG_UPDATE),
			onTabPromptResult: onTab(IPC_EVENTS.PROMPT_RESULT),
			onTabCommandOutput: onTab(IPC_EVENTS.COMMAND_OUTPUT),
			onTabSessionInfoUpdate: onTab(IPC_EVENTS.SESSION_INFO_UPDATE),
			onTabExtensionError: onTab(IPC_EVENTS.EXTENSION_ERROR),
			onMenuAction: callback =>
				subscribe<{ action: MenuAction }>(IPC_EVENTS.MENU_ACTION, data => callback(data.action)),
			onDeepLink: on(IPC_EVENTS.DEEP_LINK),
			onUpdaterStatus: on(IPC_EVENTS.UPDATER_STATUS),
			onBridgeHealth: onVoid(IPC_EVENTS.BRIDGE_HEALTH),
			onDiskFull: on(IPC_EVENTS.DISK_FULL),
			onTabListChanged: on(IPC_EVENTS.TAB_LIST_CHANGED),
			onAgentControlView: on(AGENT_CONTROL_VIEW),
			onAgentControlApp: on(AGENT_CONTROL_APP),
			onAgentControlReview: on(AGENT_CONTROL_REVIEW),
		},

		updater: {
			check: call(IPC_COMMANDS.UPDATER_CHECK),
			download: call(IPC_COMMANDS.UPDATER_DOWNLOAD),
			apply: call(IPC_COMMANDS.UPDATER_APPLY),
			postpone: call(IPC_COMMANDS.UPDATER_POSTPONE),
			installMode: call(IPC_COMMANDS.UPDATER_INSTALL_MODE),
			getStatus: call(IPC_COMMANDS.UPDATER_GET_STATUS),
			version: call(IPC_COMMANDS.UPDATER_VERSION),
			authInfo: call(IPC_COMMANDS.UPDATER_AUTH_INFO),
			testAuth: call(IPC_COMMANDS.UPDATER_AUTH_TEST),
			saveAuth: call(IPC_COMMANDS.UPDATER_AUTH_SAVE),
			clearAuth: call(IPC_COMMANDS.UPDATER_AUTH_CLEAR),
			localBuild: call(IPC_COMMANDS.UPDATER_LOCAL_BUILD),
		},

		bridgeHealth: { take: call(IPC_COMMANDS.BRIDGE_HEALTH_TAKE) },
		diskFull: { get: call(IPC_COMMANDS.DISK_FULL_GET) },
		controlSocket: { failure: call(IPC_COMMANDS.CONTROL_SOCKET_FAILURE) },

		resume: {
			cancelWait: call(IPC_COMMANDS.RESUME_CANCEL_WAIT),
			stop: call(IPC_COMMANDS.RESUME_STOP),
			continueCut: call(IPC_COMMANDS.RESUME_CONTINUE),
			dismissCut: call(IPC_COMMANDS.RESUME_DISMISS),
			reportOnline: emit(IPC_COMMANDS.CONNECTIVITY_REPORT),
		},

		setup: {
			getState: call(IPC_COMMANDS.SETUP_GET_STATE),
			retry: call(IPC_COMMANDS.SETUP_RETRY),
			cancel: call(IPC_COMMANDS.SETUP_CANCEL),
			gitAslr: call(IPC_COMMANDS.SETUP_GIT_ASLR),
			onState: on(IPC_EVENTS.SETUP_STATE),
		},

		cliUpdate: {
			getState: call(IPC_COMMANDS.CLI_UPDATE_GET_STATE),
			now: call(IPC_COMMANDS.CLI_UPDATE_NOW),
			onState: on(IPC_EVENTS.CLI_UPDATE_STATE),
		},

		cliTools: {
			getState: call(IPC_COMMANDS.CLI_TOOLS_GET_STATE),
			install: call(IPC_COMMANDS.CLI_TOOLS_INSTALL),
			check: call(IPC_COMMANDS.CLI_TOOLS_CHECK),
			update: call(IPC_COMMANDS.CLI_TOOLS_UPDATE),
			onState: on(IPC_EVENTS.CLI_TOOLS_STATE),
		},

		aiMemory: {
			getState: call(IPC_COMMANDS.AI_MEMORY_GET_STATE),
			retry: call(IPC_COMMANDS.AI_MEMORY_RETRY),
			purge: call(IPC_COMMANDS.AI_MEMORY_PURGE),
			setTerminal: call(IPC_COMMANDS.AI_MEMORY_SET_TERMINAL),
			openWeb: call(IPC_COMMANDS.AI_MEMORY_OPEN_WEB),
			copyWebPassword: call(IPC_COMMANDS.AI_MEMORY_COPY_WEB_PASSWORD),
			revealData: call(IPC_COMMANDS.AI_MEMORY_REVEAL_DATA),
			projects: call(IPC_COMMANDS.AI_MEMORY_PROJECTS),
			search: call(IPC_COMMANDS.AI_MEMORY_SEARCH),
			recent: call(IPC_COMMANDS.AI_MEMORY_RECENT),
			handoffs: call(IPC_COMMANDS.AI_MEMORY_HANDOFFS),
			readPage: call(IPC_COMMANDS.AI_MEMORY_READ_PAGE),
			overview: call(IPC_COMMANDS.AI_MEMORY_OVERVIEW),
			pages: call(IPC_COMMANDS.AI_MEMORY_PAGES),
			sessions: call(IPC_COMMANDS.AI_MEMORY_SESSIONS),
			observations: call(IPC_COMMANDS.AI_MEMORY_OBSERVATIONS),
			profile: call(IPC_COMMANDS.AI_MEMORY_PROFILE),
			lint: call(IPC_COMMANDS.AI_MEMORY_LINT),
			sweep: call(IPC_COMMANDS.AI_MEMORY_SWEEP),
			writePage: call(IPC_COMMANDS.AI_MEMORY_WRITE_PAGE),
			deletePage: call(IPC_COMMANDS.AI_MEMORY_DELETE_PAGE),
			restorePage: call(IPC_COMMANDS.AI_MEMORY_RESTORE_PAGE),
			feedback: call(IPC_COMMANDS.AI_MEMORY_FEEDBACK),
			cancelHandoff: call(IPC_COMMANDS.AI_MEMORY_CANCEL_HANDOFF),
			care: call(IPC_COMMANDS.AI_MEMORY_CARE),
			undoCare: call(IPC_COMMANDS.AI_MEMORY_CARE_UNDO),
			onState: on(IPC_EVENTS.AI_MEMORY_STATE),
		},

		extensionUpdate: {
			getState: call(IPC_COMMANDS.EXTENSION_UPDATE_GET_STATE),
			now: call(IPC_COMMANDS.EXTENSION_UPDATE_NOW),
			onState: on(IPC_EVENTS.EXTENSION_UPDATE_STATE),
		},

		ompUpdate: {
			getState: call(IPC_COMMANDS.OMP_UPDATE_GET_STATE),
			now: call(IPC_COMMANDS.OMP_UPDATE_NOW),
			onState: on(IPC_EVENTS.OMP_UPDATE_STATE),
			onUpdated: on(IPC_EVENTS.OMP_UPDATED),
		},

		modelWait: {
			onTogether: on(IPC_EVENTS.MODEL_WAIT_TOGETHER),
		},

		hostOmpUpdate: {
			get: call(IPC_COMMANDS.HOST_OMP_UPDATE_GET),
			now: call(IPC_COMMANDS.HOST_OMP_UPDATE_NOW),
			onState: on(IPC_EVENTS.HOST_OMP_UPDATE_STATE),
		},

		diskCare: {
			getState: call(IPC_COMMANDS.DISK_CARE_GET_STATE),
			run: call(IPC_COMMANDS.DISK_CARE_RUN),
			onState: on(IPC_EVENTS.DISK_CARE_STATE),
		},

		keepAwake: {
			getState: call(IPC_COMMANDS.KEEP_AWAKE_GET_STATE),
			setManualHold: hold => invoke(IPC_COMMANDS.KEEP_AWAKE_SET_MANUAL_HOLD, hold === true),
			onState: on(IPC_EVENTS.KEEP_AWAKE_STATE),
		},

		homeRepo: {
			read: call(IPC_COMMANDS.HOME_REPO_READ),
			manage: call(IPC_COMMANDS.HOME_REPO_MANAGE),
			save: call(IPC_COMMANDS.HOME_REPO_SAVE),
			onChanged: on(IPC_EVENTS.HOME_REPO_CHANGED),
		},

		githubAuth: {
			refresh: force => invoke(IPC_COMMANDS.GITHUB_AUTH_REFRESH, force === true),
			startLogin: call(IPC_COMMANDS.GITHUB_AUTH_LOGIN_START),
			openLogin: call(IPC_COMMANDS.GITHUB_AUTH_LOGIN_OPEN),
			cancelLogin: call(IPC_COMMANDS.GITHUB_AUTH_LOGIN_CANCEL),
			logout: call(IPC_COMMANDS.GITHUB_AUTH_LOGOUT),
			switchAccount: call(IPC_COMMANDS.GITHUB_AUTH_SWITCH),
			fillIdentity: call(IPC_COMMANDS.GITHUB_AUTH_FILL_IDENTITY),
			productStar: call(IPC_COMMANDS.GITHUB_PRODUCT_STAR),
			onState: on(IPC_EVENTS.GITHUB_AUTH_STATE),
		},

		ui: {
			respondExtensionUi: (response, tabId) => invoke(IPC_COMMANDS.EXTENSION_UI_RESPOND, { response, tabId }),
			submitWorkQuestion: (response, tabId) => invoke(IPC_COMMANDS.WORK_QUESTION_SUBMIT, { response, tabId }),
			openRequests: call(IPC_COMMANDS.EXTENSION_UI_OPEN),
			shownState: call(IPC_COMMANDS.EXTENSION_UI_STATE),
		},

		sessions: {
			list: (scope, device) => invoke(IPC_COMMANDS.SESSIONS_LIST, { scope, device }),
			listShared: device => invoke(IPC_COMMANDS.SESSIONS_LIST, { scope: "global", device, versioned: true }),
			delete: (sessionPath, device, target) =>
				invoke(IPC_COMMANDS.SESSIONS_DELETE, {
					sessionPath,
					device,
					...(target?.backend ? { backend: target.backend } : {}),
					...(target?.resumeHandle !== undefined ? { resumeHandle: target.resumeHandle } : {}),
				}),
			/** Stop every turn on the session (on `device` when given) and resolve once they have ended. */
			stop: (sessionPath, device) => invoke(IPC_COMMANDS.SESSIONS_STOP, { sessionPath, device }),
			rename: (sessionPath, name, device) => invoke(IPC_COMMANDS.SESSIONS_RENAME, { sessionPath, name, device }),
			search: (query, scope, device) => invoke(IPC_COMMANDS.SESSIONS_SEARCH, { query, scope, device }),
			messages: (sessionPath, device) => invoke(IPC_COMMANDS.SESSIONS_MESSAGES, { sessionPath, device }),
			tail: (sessionPath, device, botId) =>
				invoke(IPC_COMMANDS.SESSIONS_TAIL, { sessionPath, device, ...(botId ? { botId } : {}) }),
			move: (sessionPath, cwd, device) => invoke(IPC_COMMANDS.SESSIONS_MOVE, { sessionPath, cwd, device }),
			/** Hand this computer's stored session to the paired computer `device` (id or name): where it lives now. */
			handOff: (sessionPath, device) => invoke(IPC_COMMANDS.SESSIONS_HAND_OFF, { sessionPath, device }),
			/** What each row's session works in (`session-target.ts`), read on the computer that runs it. */
			targets: (sessions, device) => invoke(IPC_COMMANDS.SESSIONS_TARGETS, { sessions, device }),
			/** Repository images by root; resolves once each was looked up (bounded, cached on that computer). */
			artwork: (roots, device) => invoke(IPC_COMMANDS.SESSIONS_ARTWORK, { roots, device }),
			/** The pull request of a row's branch, read in its repository root on that computer (null: none). */
			pullRequest: (root, branch, device) => invoke(IPC_COMMANDS.SESSIONS_PULL_REQUEST, { root, branch, device }),
			links: (command, device) => invoke(IPC_COMMANDS.SESSIONS_LINKS, { command, device }),
			saveDiagnosticBundle: call(IPC_COMMANDS.SESSIONS_DUMP_BUNDLE),
			openInNewWindow: call(IPC_COMMANDS.SESSION_OPEN_NEW_WINDOW),
			/** A new window that opens on the all-sessions board (false on a phone's page: a page is one window). */
			openBoardWindow: call(IPC_COMMANDS.BOARD_OPEN_WINDOW),
			// One channel for every resources read: no view = each session (All sessions › Resources), else the status
			// bar's views (`"workspaces"`, `{ space, scan }`), so the popover adds no channel to the first screen.
			use: call(IPC_COMMANDS.RESOURCES_READ) as OmpApi["sessions"]["use"],
			act: call(IPC_COMMANDS.RESOURCES_ACT),
			endProcess: (ompPid, pid, startedMs) => invoke(IPC_COMMANDS.RESOURCES_END_PROCESS, { ompPid, pid, startedMs }),
			giveBack: call(IPC_COMMANDS.RESOURCES_GIVE_BACK),
			consumePendingOpen: call(IPC_COMMANDS.SESSION_CONSUME_PENDING),
			summaries: call(IPC_COMMANDS.SESSION_SUMMARIES),
			remoteOpened: call(IPC_COMMANDS.REMOTE_OPENED_TABS),
			held: call(IPC_COMMANDS.SESSIONS_HELD),
		},

		tabs: {
			list: call(IPC_COMMANDS.GET_TABS),
			seenSinceRun: call(IPC_COMMANDS.TABS_SEEN_SINCE_RUN),
			// A caller with the old arguments must ask even an older host for the one Home.
			spawn: payload =>
				invoke(
					IPC_COMMANDS.SPAWN_TAB,
					payload.botHome ? { ...payload, botHome: { id: payload.botHome.id, rotate: false } } : payload,
				),
			worktreeOn: call(IPC_COMMANDS.WORKTREE_ON),
			openBotChat: (botId, sessionPath, home, tabId) =>
				invoke(IPC_COMMANDS.OPEN_BOT_CHAT, {
					botId,
					sessionPath,
					...((home || !sessionPath) && { home: "home" }),
					...(tabId && { tabId }),
				}),
			close: async (tabId, expectedTurn, options) => {
				const closed = await invoke<boolean>(
					IPC_COMMANDS.CLOSE_TAB,
					expectedTurn === undefined && !options?.rejectIfBusy
						? { tabId }
						: {
								tabId,
								...(expectedTurn === undefined ? {} : { expectedTurn }),
								...(options?.rejectIfBusy ? { rejectIfBusy: true } : {}),
							},
				);
				if (closed) toolOutputs.forget(tabId);
				return closed;
			},
			setActive: async tabId => {
				const switched = await invoke<boolean>(IPC_COMMANDS.SET_ACTIVE_TAB, { tabId });
				if (switched) activeTabId = tabId;
				return switched;
			},
			setSelection: call(TABS_SET_SELECTION),
			syncWindowVisibility: windowVisible => invoke(IPC_COMMANDS.SET_TAB_VIEW, { windowVisible }),
			setView: async (focusedTabId, visibleTabIds, split, rememberedSplits) => {
				const switched = await invoke<boolean>(IPC_COMMANDS.SET_TAB_VIEW, {
					focusedTabId,
					visibleTabIds,
					split,
					rememberedSplits,
				});
				if (switched) activeTabId = focusedTabId;
				return switched;
			},
			reorder: tabIds => invoke(IPC_COMMANDS.REORDER_TABS, { tabIds }),
			reportFileEdits: async dirtyTabId => {
				await invoke(IPC_COMMANDS.FILE_EDIT_REPORT, { dirtyTabId } satisfies IpcFileEditReportPayload);
			},
			answerAgentClose: callVoid(IPC_COMMANDS.AGENT_CLOSE_ANSWER),
			getSessionOwner: (sessionPath, device) => invoke(IPC_COMMANDS.GET_SESSION_OWNER, { sessionPath, device }),
		},

		remote: {
			getState: call(IPC_COMMANDS.REMOTE_GET_STATE),
			setDeviceSectionOrder: callVoid(IPC_COMMANDS.REMOTE_SET_DEVICE_SECTION_ORDER),
			setHostEnabled: call(IPC_COMMANDS.REMOTE_SET_HOST_ENABLED),
			setDeviceName: call(IPC_COMMANDS.REMOTE_SET_DEVICE_NAME),
			revokePeer: call(IPC_COMMANDS.REMOTE_REVOKE_PEER),
			blockPeer: call(IPC_COMMANDS.REMOTE_BLOCK_PEER),
			setPeerLimits: (deviceId, limits) => invoke(IPC_COMMANDS.REMOTE_SET_PEER_LIMITS, { deviceId, limits }),
			renameHost: (deviceId, name) => invoke(IPC_COMMANDS.REMOTE_RENAME_HOST, { deviceId, name }),
			renamePeer: (deviceId, name) => invoke(IPC_COMMANDS.REMOTE_RENAME_PEER, { deviceId, name }),
			watchTailnet: call(IPC_COMMANDS.REMOTE_WATCH_TAILNET),
			connect: call(IPC_COMMANDS.REMOTE_CONNECT),
			tailscaleAction: call(IPC_COMMANDS.REMOTE_TAILSCALE_ACTION),
			dismissForgotten: call(IPC_COMMANDS.REMOTE_DISMISS_FORGOTTEN),
			removeHost: call(IPC_COMMANDS.REMOTE_REMOVE_HOST),
			listDirs: (deviceId, path, query) => invoke(IPC_COMMANDS.REMOTE_LIST_DIRS, { deviceId, path, query }),
			onState: on(IPC_EVENTS.REMOTE_STATE),
			onTailnet: on(IPC_EVENTS.REMOTE_TAILNET),
		},

		stats: {
			fetch: (path, params, device) => invoke(IPC_COMMANDS.STATS_FETCH, { path, params, device }),
		},

		bench: {
			run: call(IPC_COMMANDS.BENCH_RUN),
			abort: call(IPC_COMMANDS.BENCH_ABORT),
		},

		modelSetup: {
			run: call(IPC_COMMANDS.MODEL_SETUP_RUN),
			status: call(IPC_COMMANDS.MODEL_SETUP_STATUS),
			abort: call(IPC_COMMANDS.MODEL_SETUP_ABORT),
			researchPick: call(IPC_COMMANDS.MODEL_SETUP_PICK_GET),
			setResearchPick: call(IPC_COMMANDS.MODEL_SETUP_PICK_SET),
		},

		system: {
			info: call(IPC_COMMANDS.SYSTEM_INFO),
			openExternal: call(IPC_COMMANDS.SYSTEM_OPEN_EXTERNAL),
			openPath: call(IPC_COMMANDS.SYSTEM_OPEN_PATH),
			revealPath: call(IPC_COMMANDS.SYSTEM_REVEAL_PATH),
			showSaveDialog: call(IPC_COMMANDS.SYSTEM_SAVE_DIALOG),
			saveImage: call(IPC_COMMANDS.SYSTEM_SAVE_IMAGE),
			showOpenDialog: call(IPC_COMMANDS.SYSTEM_OPEN_DIALOG),
		},

		prefs: {
			get: key => invoke(IPC_COMMANDS.PREFS_GET, { key }),
			set: (key: string, value: unknown, device?: string) =>
				invoke(IPC_COMMANDS.PREFS_SET, device === undefined ? { key, value } : { key, value, device }),
			getLaunchProfile: (cwd, device) => invoke(IPC_COMMANDS.PREFS_GET_LAUNCH_PROFILE, { cwd, device }),
			defaultBrowserStatus: call(IPC_COMMANDS.DEFAULT_BROWSER_STATUS),
			installBrowserRelay: browser =>
				invoke(IPC_COMMANDS.DEFAULT_BROWSER_INSTALL_RELAY, {
					browser,
				} satisfies IpcInstallBrowserRelayPayload),
			macPermissionsStatus: device => invoke(IPC_COMMANDS.MAC_PERMISSIONS_STATUS, { device }),
			requestMacPermission: (permission, options) =>
				invoke(IPC_COMMANDS.MAC_PERMISSIONS_REQUEST, { permission, ...options }),
			updateLaunchProfile: (cwd, patch, device) =>
				invoke(IPC_COMMANDS.PREFS_UPDATE_LAUNCH_PROFILE, { cwd, patch, device }),
			updateSidebar: call(IPC_COMMANDS.PREFS_UPDATE_SIDEBAR),
			onChanged: on(IPC_EVENTS.PREFS_CHANGED),
		},

		sidecar: {
			restart: call(IPC_COMMANDS.SIDECAR_RESTART),
			selectProject: call(IPC_COMMANDS.SIDECAR_SELECT_PROJECT),
			setProject: cwd => invoke(IPC_COMMANDS.SIDECAR_SET_PROJECT, { cwd }),
			defaultWorkspace: call(IPC_COMMANDS.SIDECAR_DEFAULT_WORKSPACE),
			getStatus: call(IPC_COMMANDS.SIDECAR_STATUS_GET),
		},

		tray: { pushState: emit(IPC_EVENTS.TRAY_STATE_PUSH) },
		progress: { set: emit(IPC_EVENTS.PROGRESS_SET) },
		windowChrome: { native },

		models: {
			listProviders: call(IPC_COMMANDS.MODELS_PROVIDERS_LIST),
			signedIn: call(IPC_COMMANDS.MODELS_SIGNED_IN),
			upsertProvider: call(IPC_COMMANDS.MODELS_PROVIDER_UPSERT),
			deleteProvider: call(IPC_COMMANDS.MODELS_PROVIDER_DELETE),
			setModelOverride: call(IPC_COMMANDS.MODELS_OVERRIDE_SET),
		},

		accountRotation: {
			get: call(IPC_COMMANDS.ACCOUNT_ROTATION_GET),
			set: call(IPC_COMMANDS.ACCOUNT_ROTATION_SET),
		},
		creditSpend: {
			get: call(IPC_COMMANDS.CREDIT_SPEND_GET),
			set: call(IPC_COMMANDS.CREDIT_SPEND_SET),
		},
		hostDesktop: {
			get: call(IPC_COMMANDS.HOST_DESKTOP_GET),
			update: call(IPC_COMMANDS.HOST_DESKTOP_UPDATE),
		},

		fs: {
			list: (path, maxDepth, maxEntries, tabId, filters) =>
				invoke(IPC_COMMANDS.FS_LIST, { path, maxDepth, maxEntries, tabId, filters }),
			read: (path, maxBytes, tabId) => invoke(IPC_COMMANDS.FS_READ, { path, maxBytes, tabId }),
			stat: (path, tabId) => invoke(IPC_COMMANDS.FS_STAT, { path, tabId }),
			mutate: (mutation, tabId) => invoke(IPC_COMMANDS.FS_MUTATE, { mutation, tabId, origin: fsOrigin }),
			onChanged: callback =>
				subscribe<IpcFsChanged>(IPC_EVENTS.FS_CHANGED, change => {
					if (change.origin !== fsOrigin) callback(change);
				}),
			format: (request, tabId) => invoke(IPC_COMMANDS.FS_FORMAT, { request, tabId }),
			search: (request, tabId) => invoke(IPC_COMMANDS.FS_SEARCH, { request, tabId }),
			readImage: (path, tabId, shown) => invoke(IPC_COMMANDS.FS_READ_IMAGE, { path, tabId, shown }),
			readBinary: (path, maxBytes, tabId) => invoke(IPC_COMMANDS.FS_READ_BINARY, { path, maxBytes, tabId }),
			filePreview: (path, tabId) =>
				invoke(IPC_COMMANDS.FS_FILE_PREVIEW, { path, tabId } satisfies IpcFsFilePreviewPayload),
			mediaStream: (path, tabId) => invoke(IPC_COMMANDS.FS_MEDIA_STREAM, { path, tabId }),
			releaseMediaStream: emit(IPC_COMMANDS.FS_MEDIA_RELEASE),
			uploadToHost: async (tabId, file, options) => {
				const send = async (from: number, to: number, part?: IpcFsUploadPart) =>
					invoke<IpcFsUploadToHostResult>(IPC_COMMANDS.FS_UPLOAD_TO_HOST, {
						tabId,
						name: file.name,
						data: new Uint8Array(await file.slice(from, to).arrayBuffer()),
						...(part && { part }),
					});
				if (file.size <= UPLOAD_PART_BYTES) return send(0, file.size);
				const upload = crypto.randomUUID();
				for (let index = 0; ; index++) {
					options?.signal?.throwIfAborted();
					const from = index * UPLOAD_PART_BYTES;
					const to = Math.min(from + UPLOAD_PART_BYTES, file.size);
					const last = to === file.size;
					const answer = await send(from, to, { upload, index, last });
					if (!answer.ok || last) return answer;
					options?.onProgress?.(to / file.size);
				}
			},
			/** A picture in a format models refuse, as the one stock's image path makes of it (PNG or JPEG). */
			imageToModel: call(IPC_COMMANDS.IMAGE_TO_MODEL),
			revealCopy: call(IPC_COMMANDS.FS_REVEAL_COPY),
			saveCopy: (path, tabId) => invoke(IPC_COMMANDS.FS_SAVE_COPY, { path, tabId } satisfies IpcFsSaveCopyPayload),
		},
		draftPictures: {
			put: callVoid(IPC_COMMANDS.DRAFT_PICTURES_PUT),
			read: call(IPC_COMMANDS.DRAFT_PICTURES_READ),
			remove: callVoid(IPC_COMMANDS.DRAFT_PICTURES_REMOVE),
		},

		editor: {
			openExternal: content => invoke(IPC_COMMANDS.EDITOR_OPEN_EXTERNAL, { content }),
		},

		worktreeLifecycle: {
			prompts: call(IPC_COMMANDS.WORKTREE_PROMPTS_GET),
			answer: async (id, accept) => {
				await invoke(IPC_COMMANDS.WORKTREE_PROMPT_ANSWER, {
					id,
					accept,
				} satisfies IpcWorktreePromptAnswer);
			},
			onPrompts: on(IPC_EVENTS.WORKTREE_PROMPTS),
			onNotice: on(IPC_EVENTS.WORKTREE_NOTICE),
		},

		projectOrigins: { get: call(IPC_COMMANDS.PROJECT_ORIGINS_GET) },

		...accountTarget(),
		accountTarget,
		/** The registered accounts' usage, served by the core (`crates/agent/src/usage`). */
		usage: {
			overview: sort => invoke(USAGE_OVERVIEW, sort ? { sort } : {}),
			history: request => invoke(USAGE_HISTORY, request ?? {}),
			/** Reads every CLI account's usage with its own sign-in (no tab needed), then answers the overview. */
			refresh: request => invoke(USAGE_REFRESH, request ?? {}),
		},
	};
}
