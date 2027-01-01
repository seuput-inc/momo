/**
 * IPC channel definitions shared between main, preload, and renderer.
 * Type-safe contract for the contextBridge API.
 */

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
import type { AgentAppEvent, AgentCloseAnswer, AgentControlViewEvent, AgentReviewEvent } from "./agent-control";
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
import type { AutoCleanupAction, AutoCleanupReport } from "./auto-cleanup";
import type { BotConnectorsApi, BotConnectorsState } from "./bot-connectors";
import type { BotsApi } from "./bots";
import type { CliToolKind, CliToolsState } from "./cli-tools";
import type { CliToolId, CliUpdateState } from "./cli-update";
import type { CreditSpendState } from "./credit-spend";
import type { AgentBrowserStatus, ChromiumBrowserId } from "./default-browser";
import type { DiagnosticBundleRequest, DiagnosticBundleResult } from "./diagnostic-bundle";
import type { DiskCareState } from "./disk-care";
import type { VmsApi } from "./ephemeral-vms";
import type { ExtensionUpdateState } from "./extension-update";
import type { GithubBranchPr } from "./github";
import type { GithubAuthState, GithubStarState } from "./github-auth";
import type { HomeRepoApi } from "./home-repo";
import type { IpcErrorCode } from "./ipc-error-codes";
import type { LaunchProfile } from "./launch-profile";
import type { MacPermission, MacPermissionStatus } from "./mac-permissions";
import type { MailAccountsApi, MailAccountsState } from "./mail-accounts";
import type { MobileWebApi } from "./mobile-web";
import type { ModelSetupPlan, ModelSetupRequest, ModelSetupResearchPick, ModelSetupStatus } from "./model-setup";
import type { NotebookApi } from "./notebook-types";
import type { OmpUpdatedNotice, OmpUpdateState } from "./omp-update";
import type {
	OrchestrationGetResponse,
	OrchestrationRoleKey,
	OrchestrationUpdateRequest,
	OrchestrationUpdateResponse,
	WorkerRoute,
} from "./orchestration";
import type { PreviewApi } from "./preview";
import type { ProfilesApi } from "./profiles";
import type { ProjectOrigin } from "./project-origin";
import type { SessionRpcClient } from "./rpc-client";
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
	RpcWorktreeCreateResult,
	SessionInfoUpdateFrame,
	SidecarRestartProgress,
	SidecarStatus,
	SidecarStatusPayload,
	SubagentFrame,
	WorktreeWaitFrame,
} from "./rpc-types";
import type { SchedulesApi, SchedulesState } from "./schedules";
import type { SessionLinksCommand } from "./session-links";
import type { SessionListDelta, VersionedSessionList } from "./session-list-delta";
import type { SummariesChanged, VersionedSummaries } from "./session-summary";
import type { SessionArtworks, SessionTargetQuery, SessionTargets } from "./session-target";
import type { GitAslrAction, GitAslrResult, SetupItemId, SetupState } from "./setup";
import type { SidebarChange } from "./sidebar-prefs";
import type { SidebarProjectsApi } from "./sidebar-projects";
import type { SplitLayout } from "./split-layout";
import type { SshToolsApi } from "./ssh-tools";
import type { StartupMark } from "./startup-timing";
import type { TerminalApi } from "./terminal-types";
import type { TrackersApi, TrackersState } from "./trackers";
import type { TranscriptionTargetApi } from "./transcription-target";
import type { UiLanguage } from "./ui-language";
import type {
	UsageHistory,
	UsageHistoryRequest,
	UsageOverview,
	UsageRefreshRequest,
	UsageSort,
} from "./usage-overview";

// ============================================================================
// IPC Channels (main → renderer events)
// ============================================================================

/** A paired host's `OmpUpdateState`, as its own OmpUpdater last reported it. */
export interface IpcHostOmpUpdate {
	device: string;
	state: OmpUpdateState;
}

/**
 * Sessions that wait on the same provider together (the core's pool/model_wait.rs): per tab id, how many sessions of
 * the computer whose account the tab uses (itself included) have waited out a model request; absent = alone. The
 * whole map, pushed whenever it changes; the working cue names it (`lib/model-wait.ts`).
 */
export interface IpcModelWaitTogether {
	tabs: Record<string, number>;
}

/** A paired host's `SchedulesState`, pushed by the host whenever its scheduled runs change. */
export interface IpcHostSchedules {
	device: string;
	state: SchedulesState;
}

/**
 * This computer's keep-awake (the core's `hub/desktop/awake.rs`), as `KEEP_AWAKE_GET_STATE` answers and
 * `KEEP_AWAKE_STATE` pushes it whenever a field changes.
 */
export interface KeepAwakeState {
	/** General's "Keep this computer awake while it is used" (`keepAwakeWhileWorking`): held while a tab runs a turn. */
	workingEnabled: boolean;
	/** The person's pin: awake now, idle or not, until cleared or the app quits (never saved). */
	manualHold: boolean;
	/** The OS sleep blocker is held right now (work, the manual hold or paired devices using this computer). */
	blocking: boolean;
	/** A charging laptop's lid close is kept from sleeping it (macOS `caffeinate -s`, Windows' AC lid action). */
	lidBlocking: boolean;
}

export const IPC_EVENTS = {
	/** Batched agent session events (16ms cadence) */
	EVENTS_BATCH: "rpc:events",
	WORKTREE_WAIT: "worktree:wait",
	/** Sidecar connection status change */
	SIDECAR_STATUS: "sidecar:status",
	/** Per-tab sidecar status push (every tab of the window, foreground or background) */
	TAB_STATUS: "tab:status",
	/**
	 * The tabs a window shows changed because another window joined or left one of them, or its owner closed
	 * it (multi-viewer, src/main/sidecar-pool.ts); payload is IpcTabListChangedPayload, the window's whole list.
	 */
	TAB_LIST_CHANGED: "tab:list-changed",
	/** Extension UI request from agent */
	EXTENSION_UI: "extension-ui:request",
	/** A tab's last in-flight provider sign-in answered */
	SIGN_IN_ENDED: "sign-in:ended",
	/** This computer's stand-in for a paired host tab's sign-in callback started, could not, or ended */
	SIGN_IN_RELAY: "sign-in:relay",
	/** Subagent frames, in order, as one batch per presentation frame (the core's pool/page.rs) */
	SUBAGENT_FRAMES: "subagent:frames",
	/** Available commands updated */
	COMMANDS_UPDATE: "commands:update",
	/** Agent config changed (set_setting, slash-command config edits) */
	CONFIG_UPDATE: "config:update",
	/** Deferred result for locally handled extension slash commands */
	PROMPT_RESULT: "prompt:result",
	/** Text emitted by text-mode slash commands */
	COMMAND_OUTPUT: "command:output",
	/** Current session title/id changed */
	SESSION_INFO_UPDATE: "session-info:update",
	/** Extension runtime hook failed */
	EXTENSION_ERROR: "extension:error",
	/** Realtime voice session state/levels/transcript update. */
	LIVE_FRAME: "live:frame",
	/** `/btw` side-question answer delta or record update. */
	BTW_FRAME: "btw:frame",
	/** Model/provider discovery completed after a bounded listing response. */
	MODEL_CATALOG_UPDATE: "model-catalog:update",
	/** Session list changed */
	SESSIONS_CHANGED: "sessions:changed",
	/**
	 * One computer's session summaries changed (`SummariesChanged`): this computer's (no `device`) or a paired host's.
	 * Every row reads its run state, prompt and subagents from them (`shared/session-summary.ts`).
	 */
	SESSION_SUMMARIES_CHANGED: "sessions:summaries-changed",
	/** The tabs this computer's sessions opened on paired devices changed (`RemoteOpenedTab[]`, `REMOTE_OPENED_TABS`) */
	REMOTE_OPENED_TABS_CHANGED: "sessions:remote-opened-changed",
	/** The session files this computer's windows' tabs hold changed (`string[]`, `SESSIONS_HELD`) */
	SESSIONS_HELD_CHANGED: "sessions:held-changed",
	/**
	 * A computer's session links changed (`IpcSessionLinksChanged`: this computer's, or a paired host's `device`): a
	 * window or page showing its rows reads them again.
	 */
	SESSION_LINKS_CHANGED: "sessions:links-changed",
	/** Log line appended */
	LOG_LINE: "log:line",
	/** Native application menu action */
	MENU_ACTION: "menu:action",
	/** momo:// deep link (new session / switch session) */
	DEEP_LINK: "deep-link",
	/** Renderer → main fire-and-forget tray-state snapshot */
	TRAY_STATE_PUSH: "tray:state-push",
	/** Renderer → main fire-and-forget run-progress state (dock badge + progress bar) */
	PROGRESS_SET: "progress:set",
	/** Auto-update status machine push (idle/checking/available/downloading/downloaded/not-available/error) */
	UPDATER_STATUS: "updater:status",
	/** New gui-bridge compatibility warnings are waiting; the renderer takes them with BRIDGE_HEALTH_TAKE. */
	BRIDGE_HEALTH: "bridge-health:changed",
	/** The files main could not save for lack of space changed; payload is the whole DiskFullState. */
	DISK_FULL: "disk-full:state",
	/** A Files panel write (`fs:mutate`) changed a project folder's entries; payload is IpcFsChanged. */
	FS_CHANGED: "fs:changed",
	/** Remote devices state changed (host role and paired hosts); payload is the whole RemoteState. */
	REMOTE_STATE: "remote:state",
	/** A paired host's account registry changed. Only its device id travels in this push. */
	REMOTE_ACCOUNTS_CHANGED: "remote:accounts-changed",
	/** The tailnet's computers changed while a window watches them; payload is the whole TailnetComputer[]. */
	REMOTE_TAILNET: "remote:tailnet",
	/** The window's open worktree-lifecycle questions changed; payload is the whole IpcWorktreePrompt[]. */
	WORKTREE_PROMPTS: "worktree-lifecycle:prompts",
	/** A worktree-lifecycle step the user should hear about (IpcWorktreeNotice). */
	WORKTREE_NOTICE: "worktree-lifecycle:notice",
	/** This machine's automatic setup changed (src/main/setup/); payload is the whole SetupState. */
	SETUP_STATE: "setup:state",
	/** omp's automatic update changed (the core's `tools/omp`); payload is the whole OmpUpdateState. */
	OMP_UPDATE_STATE: "omp-update:state",
	/** omp was just updated on its own; payload is an OmpUpdatedNotice, sent to one window (one quiet toast). */
	OMP_UPDATED: "omp-update:updated",
	/** Sessions waiting on one provider together changed (the core's pool/model_wait.rs); payload is an IpcModelWaitTogether. */
	MODEL_WAIT_TOGETHER: "model-wait:together",
	/** A paired host's omp update changed (pushed by the host over the link); payload is an IpcHostOmpUpdate. */
	HOST_OMP_UPDATE_STATE: "host-omp-update:state",
	/** Disk care ran, measured or started (src/main/disk/); payload is the whole DiskCareState. */
	DISK_CARE_STATE: "disk-care:state",
	/** This computer's keep-awake changed (the core's `hub/desktop/awake.rs`); payload is the whole KeepAwakeState. */
	KEEP_AWAKE_STATE: "keep-awake:state",
	/** A paired host's scheduled runs changed (pushed by the host over the link); payload is an IpcHostSchedules. */
	HOST_SCHEDULES_STATE: "host-schedules:state",
	/** The tool CLIs' automatic updates changed (the core's `tools/cli`); payload is the whole CliUpdateState. */
	CLI_UPDATE_STATE: "cli-update:state",
	/** The provider CLIs' install and update state changed (the core's `agent/cli_manager`); payload is a CliToolsState. */
	CLI_TOOLS_STATE: "cli-tools:state",
	/** ai-memory's state changed (src/main/ai-memory/); payload is the whole AiMemoryState. */
	AI_MEMORY_STATE: "ai-memory:state",
	/** The extensions' automatic updates changed (the core's `tools/ext.rs`); payload is the whole ExtensionUpdateState. */
	EXTENSION_UPDATE_STATE: "extension-update:state",
	/** This machine's GitHub CLI sign-in changed (src/main/github-auth/); payload is the whole GithubAuthState. */
	GITHUB_AUTH_STATE: "github-auth:state",
	HOME_REPO_CHANGED: "home-repo:changed",
	/** Another window wrote a preference (`PREFS_SET`); payload is IpcPrefsChangedPayload. */
	PREFS_CHANGED: "prefs:changed",
} as const;

// ============================================================================
// IPC Channels (renderer → main invoke)
// ============================================================================

export const IPC_COMMANDS = {
	/** Persist a renderer runtime failure in the main-process crash log */
	RUNTIME_ERROR_REPORT: "runtime:error-report",
	/** Absolute path to the main-process crash log */
	RUNTIME_LOG_PATH: "runtime:log-path",
	RUNTIME_LOG_TAIL: "runtime:log-tail",
	/** The redacted diagnostics report of this computer (src/main/diagnostics.ts); nothing is uploaded. */
	DIAGNOSTICS_BUILD: "diagnostics:build",
	/** A renderer launch timing mark (`RENDERER_STARTUP_MARKS`), stamped on main's clock. */
	RUNTIME_STARTUP_MARK: "runtime:startup-mark",
	LOG_SNAPSHOT: "log:snapshot",
	/** Quit the app through the main-process guard, which confirms while sessions work. */
	APP_QUIT: "app:quit",
	/**
	 * "Remove Momo from this computer" (Settings › Updates & about): the `momo` launchers go, the app is shown
	 * in Finder or its Windows uninstaller starts, and the app quits (IpcRemoveFromComputerResult).
	 */
	APP_REMOVE: "app:remove-from-computer",
	/** Send an RPC command, get response */
	RPC_COMMAND: "rpc:command",
	/** Send an RPC command to a specific tab's sidecar (IpcRpcCommandForTabPayload). */
	RPC_COMMAND_FOR_TAB: "rpc:command-for-tab",
	/** Respond to extension UI request */
	EXTENSION_UI_RESPOND: "extension-ui:respond",
	WORK_QUESTION_SUBMIT: "extension-ui:submit-work-question",
	/** The asks and approvals this window's tabs still wait on (a page that reloaded missed their events) */
	EXTENSION_UI_OPEN: "extension-ui:open",
	/** The status texts, widgets and title this window's tabs show (no later frame repeats them for a page that loaded late) */
	EXTENSION_UI_STATE: "extension-ui:state",
	/** Get session list */
	SESSIONS_LIST: "sessions:list",
	/**
	 * One computer's session summaries at a version (`VersionedSummaries`; arg: a paired host's device id, absent for this
	 * computer's): a view reads them when it starts, after a reconnect, and whenever a change does not apply on its copy.
	 * Null for a host whose summaries are not known (offline, or an older Momo).
	 */
	SESSION_SUMMARIES: "sessions:summaries",
	/**
	 * The tabs of any of this computer's windows that run on a paired device and that one of this computer's sessions
	 * opened (`RemoteOpenedTab[]`, what a paired device hears as `host.remoteOpened`): every view of this computer's
	 * sessions nests each under its opener, as the window holding the tab does.
	 */
	REMOTE_OPENED_TABS: "sessions:remote-opened",
	/**
	 * The session files held by a tab of any of this computer's windows (a phone page's included), idle ones too
	 * (`string[]`, what a paired device's list says as `heldOnHost`): a window's sidebar keeps a row another window's
	 * tab holds, as a device's section of this computer does.
	 */
	SESSIONS_HELD: "sessions:held",
	/** Delete a session file */
	SESSIONS_DELETE: "sessions:delete",
	/** Stop every turn on a session file and answer once they ended ("Stop and delete" of a refused delete) */
	SESSIONS_STOP: "sessions:stop",
	/** Rename a saved session without switching the active tab */
	SESSIONS_RENAME: "sessions:rename",
	/** Full-content search over session files; returns matching paths with an excerpt */
	SESSIONS_SEARCH: "sessions:search",
	/** One stored session's messages along its persisted leaf, read without an omp (the missing-folder sheet's transcript) */
	SESSIONS_MESSAGES: "sessions:messages",
	/** The newest rows of one stored session, read without an omp: what a tab shows while its agent still starts */
	SESSIONS_TAIL: "sessions:tail",
	/** Move a stored session (no tab holds it) to another project folder */
	SESSIONS_MOVE: "sessions:move",
	/** Hand a stored session of this computer to a paired computer (`IpcSessionsHandOffPayload` → its path there) */
	SESSIONS_HAND_OFF: "sessions:hand-off",
	/** What each listed session works in: repository, HEAD, cached image (`SessionTargetQuery[]` → `SessionTargets`) */
	SESSIONS_TARGETS: "sessions:targets",
	/** Repository images by root, looked up when not cached (`string[]` → `SessionArtworks`) */
	SESSIONS_ARTWORK: "sessions:artwork",
	/** The pull request of a row's branch, read in its repository root (`{root, branch}` → `GithubBranchPr | null`) */
	SESSIONS_PULL_REQUEST: "sessions:pull-request",
	/** Read or change a computer's session links (`IpcSessionLinksPayload`; the answer of `answerSessionLinks`) */
	SESSIONS_LINKS: "sessions:links",
	/** Save one open session's diagnostic bundle: stock's `/dump all|anon` zip plus Momo's diagnostics text (`DiagnosticBundleRequest` → `DiagnosticBundleResult`) */
	SESSIONS_DUMP_BUNDLE: "sessions:dump-bundle",
	/** Fetch stats endpoint */
	STATS_FETCH: "stats:fetch",
	/** Run/cancel an isolated bundled `omp bench --json` process. */
	BENCH_RUN: "bench:run",
	BENCH_ABORT: "bench:abort",
	/** Run/poll/cancel the model setup assistant's research job. */
	MODEL_SETUP_RUN: "model-setup:run",
	MODEL_SETUP_STATUS: "model-setup:status",
	MODEL_SETUP_ABORT: "model-setup:abort",
	/** The model "Find more evidence" researches with, kept on the machine it runs on. */
	MODEL_SETUP_PICK_GET: "model-setup:pick-get",
	MODEL_SETUP_PICK_SET: "model-setup:pick-set",
	/** Open external URL */
	SYSTEM_INFO: "system:info",
	SYSTEM_OPEN_EXTERNAL: "system:open-external",
	/** Open a file path in the system editor (relative resolves against the workspace) */
	SYSTEM_OPEN_PATH: "system:open-path",
	/** Reveal a file in the file manager (Finder / Explorer); relative paths resolve in the tab's workspace */
	SYSTEM_REVEAL_PATH: "system:reveal-path",
	/** Show save dialog */
	SYSTEM_SAVE_DIALOG: "system:save-dialog",
	/** Ask where to save an image the renderer holds, then write it there */
	SYSTEM_SAVE_IMAGE: "system:save-image",
	/** Show open dialog */
	SYSTEM_OPEN_DIALOG: "system:open-dialog",
	/** Get GUI preferences */
	PREFS_GET: "prefs:get",
	/** Set GUI preferences */
	PREFS_SET: "prefs:set",
	/** Apply one change (`SidebarChange`) to the stored `sidebar` prefs in main, then push PREFS_CHANGED to every other window and page */
	PREFS_UPDATE_SIDEBAR: "prefs:update-sidebar",
	PREFS_UPDATE_LAUNCH_PROFILE: "prefs:update-launch-profile",
	/** One workspace's launch profile, from the machine that spawns its omp */
	PREFS_GET_LAUNCH_PROFILE: "prefs:get-launch-profile",
	/** What the machine that spawns the agents has for the Default browser setting (ego-browser, Chromium browsers) */
	DEFAULT_BROWSER_STATUS: "prefs:default-browser-status",
	/** Install the omp Browser Relay extension for a Chromium browser and open its extensions page */
	DEFAULT_BROWSER_INSTALL_RELAY: "prefs:default-browser-install-relay",
	/** Whether macOS grants Momo Accessibility and Screen Recording for computer use, read afresh (null off macOS) */
	MAC_PERMISSIONS_STATUS: "prefs:mac-permissions-status",
	/** Ask macOS for one of them (it lists Momo and prompts once) and open its pane of System Settings */
	MAC_PERMISSIONS_REQUEST: "prefs:mac-permissions-request",
	/** Restart sidecar */
	SIDECAR_RESTART: "sidecar:restart",
	/** Get sidecar status */
	SIDECAR_STATUS_GET: "sidecar:status-get",
	/** Choose a project directory and restart the sidecar there */
	SIDECAR_SELECT_PROJECT: "sidecar:select-project",
	SIDECAR_SET_PROJECT: "sidecar:set-project",
	WSL_PROJECT_GET: "wsl-host:project-get",
	WSL_PROJECT_SET: "wsl-host:project-set",
	/** Resolve and create the GUI-owned Work-mode workspace. */
	SIDECAR_DEFAULT_WORKSPACE: "sidecar:default-workspace",
	/** List custom models.yml providers */
	MODELS_PROVIDERS_LIST: "models:providers-list",
	/** Whether this computer's omp holds any credential (stock store or env key); null when it cannot tell. */
	MODELS_SIGNED_IN: "models:signed-in",
	/** Upsert a custom provider into models.yml */
	MODELS_PROVIDER_UPSERT: "models:provider-upsert",
	/** Delete a custom provider from models.yml */
	MODELS_PROVIDER_DELETE: "models:provider-delete",
	MODELS_OVERRIDE_SET: "models:override-set",
	/** Open the agent's models.yml in the system editor (created when missing; falls back to revealing it in the file manager) */
	/** The account-rotation pref of a machine (a paired host, or this device) and whether its omp supports even mode */
	ACCOUNT_ROTATION_GET: "account-rotation:get",
	/** Store the account-rotation pref there; its live sessions follow from their next prompt */
	ACCOUNT_ROTATION_SET: "account-rotation:set",
	/** Whether a spent plan on the focused tab's machine may run on credits and extra usage (`CreditSpendState`); `device` absent = this computer */
	CREDIT_SPEND_GET: "credit-spend:get",
	/** Switch credit use on or off there; its live sessions follow from their next request */
	CREDIT_SPEND_SET: "credit-spend:set",
	/** Momo on the focused tab's machine (HostDesktopState); `device` absent = this computer */
	HOST_DESKTOP_GET: "host-desktop:get",
	/** Drive that machine's updater (HostUpdateAction) */
	HOST_DESKTOP_UPDATE: "host-desktop:update",
	/** List workspace files as a tree (main-process readdir, no sidecar needed) */
	FS_LIST: "fs:list",
	/** Read a workspace file with a byte cap */
	FS_READ: "fs:read",
	/** A path's mtime and size (the viewer's disk watch) */
	FS_STAT: "fs:stat",
	/** Files panel writes: new file/folder, rename, move to the trash */
	FS_MUTATE: "fs:mutate",
	FS_FORMAT: "fs:format",
	/** Text search across the project's files (stock pi-natives grep, .gitignore-aware) */
	FS_SEARCH: "fs:search",
	/** Read an image file as a data URL for markdown <img> rendering (sniffed mime, size cap) */
	FS_READ_IMAGE: "fs:read-image",
	/** Read a file's bytes for the file viewer (sniffed mime, local/remote size caps) */
	FS_READ_BINARY: "fs:read-binary",
	/** An attachment card's picture and facts, read where the file is without copying it (IpcFsFilePreviewResult) */
	FS_FILE_PREVIEW: "fs:file-preview",
	/** A stream URL for an audio, video or picture file on the tab's computer (range requests) */
	FS_MEDIA_STREAM: "fs:media-stream",
	/** Forget a stream URL the renderer no longer plays (send, no reply) */
	FS_MEDIA_RELEASE: "fs:media-release",
	FS_UPLOAD_TO_HOST: "fs:upload-to-host",
	/** A picture in a format models refuse (HEIC, TIFF, BMP, ...) made model-safe with stock's image path. */
	IMAGE_TO_MODEL: "image:to-model",
	FS_SAVE_COPY: "fs:save-copy",
	/** A composer draft's picture kept on this device's computer until the draft drops it (main/draft-pictures.ts). */
	DRAFT_PICTURES_PUT: "draft-pictures:put",
	/** A kept draft picture's bytes as base64; null when it is not kept. A web page may get `{blobUrl}` (shim.ts). */
	DRAFT_PICTURES_READ: "draft-pictures:read",
	DRAFT_PICTURES_REMOVE: "draft-pictures:remove",
	FS_REVEAL_COPY: "fs:reveal-copy",
	/** Open a session (or a fresh window) in a new parallel window with its own sidecar */
	SESSION_OPEN_NEW_WINDOW: "session:open-new-window",
	/** A new window that opens on the all-sessions board (its tab is the usual empty start tab) */
	BOARD_OPEN_WINDOW: "board:open-window",
	/** What each live session holds (processes, bytes), its Stop per process, and giving a quiet tab's omp back */
	RESOURCES_READ: "resources:read",
	RESOURCES_END_PROCESS: "resources:end-process",
	RESOURCES_GIVE_BACK: "resources:give-back",
	/** The person's Remove, Sleep workspace, End and Ignore, each behind its confirm (`ResourcesAction`). */
	RESOURCES_ACT: "resources:act",
	/** Fresh window pulls the session it was opened for (one-shot) */
	SESSION_CONSUME_PENDING: "session:consume-pending",
	/** Spawn a tab (own sidecar) bound to the calling window */
	SPAWN_TAB: "tab:spawn",
	WORKTREE_ON: "tab:worktree-on",
	/** A bot's page on this computer requests Home or a registered transcript, never a launch identity. */
	OPEN_BOT_CHAT: "tab:open-bot-chat",
	/** Close a tab: release its sidecar; last tab leaves the window tab-less */
	CLOSE_TAB: "tab:close",
	/** A paired web page says which of its tabs holds unsaved Files edits (`IpcFileEditReportPayload`); main closes a tab for an agent only while that page says it is clean. */
	FILE_EDIT_REPORT: "tab:file-edit-report",
	/** A window answers an agent's close (`AgentCloseAnswer`): what it did, so the agent hears the window's own reason or that it did not answer. */
	AGENT_CLOSE_ANSWER: "tab:agent-close-answer",
	/** Move full event forwarding to the window's active tab */
	SET_ACTIVE_TAB: "tab:set-active",
	/** Switch a tab's execution backend (OMP, Provider CLI, or Direct LLM API) and persist it per tab */
	/** Atomically set the focused tab and the one or two tabs receiving full event streams. */
	SET_TAB_VIEW: "tab:set-view",
	/** Reorder the calling window's tabs (tab overview drag); the saved layout follows */
	REORDER_TABS: "tab:reorder",
	/** List the calling window's tabs (boot reconciliation) */
	GET_TABS: "tab:get-all",
	/** The tabs a person looked at after their last run ended (the core pool's tab entries), for a page restoring its done marks */
	TABS_SEEN_SINCE_RUN: "tab:seen-since-run",
	/** Look up the tab/window currently attached to a session file (F-OWN double-attach guard) */
	GET_SESSION_OWNER: "tab:get-session-owner",
	/** Round-trip a draft through the user's $VISUAL/$EDITOR (temp file, exit-0 read-back) */
	EDITOR_OPEN_EXTERNAL: "editor:open-external",
	/** Manual update check */
	UPDATER_CHECK: "updater:check",
	/** Download the updater-selected payload or architecture-matched macOS installer */
	UPDATER_DOWNLOAD: "updater:download",
	/** Apply an automatic update or reopen a downloaded manual installer */
	UPDATER_APPLY: "updater:apply",
	/** "Later" on the automatic-install notice: postpone to the next idle window */
	UPDATER_POSTPONE: "updater:postpone",
	/** How this copy installs updates (`manual` cannot install by itself) */
	UPDATER_INSTALL_MODE: "updater:installMode",
	/** Current updater status (replay for renderer boot) */
	UPDATER_GET_STATUS: "updater:getStatus",
	/** Current app version (settings → updates row) */
	UPDATER_VERSION: "updater:version",
	/** Which GitHub token, if any, the updater would add to its requests (updates work without one) */
	UPDATER_AUTH_INFO: "updater:authInfo",
	/** Probe release-repo access with a pasted token, or the resolved one when omitted */
	UPDATER_AUTH_TEST: "updater:authTest",
	/** Test a pasted token and store it (safeStorage-encrypted) only when it has access */
	UPDATER_AUTH_SAVE: "updater:authSave",
	/** Forget the stored token */
	UPDATER_AUTH_CLEAR: "updater:authClear",
	/** Developer test of a local build: inspect a picked package, stage it for a start-checked switch, or drop it (this computer only) */
	UPDATER_LOCAL_BUILD: "updater:localBuild",
	/** Pending gui-bridge compatibility warnings, handed to exactly one caller */
	BRIDGE_HEALTH_TAKE: "bridge-health:take",
	/** The files waiting for space (payload: none; answer: DiskFullState) */
	DISK_FULL_GET: "disk-full:get",
	/** Why the control socket the `momo` command reaches did not start (payload: none; answer: string or null) */
	CONTROL_SOCKET_FAILURE: "control-socket:failure",
	/** Cancel a tab's wait for the internet connection (payload: tab id) */
	RESUME_CANCEL_WAIT: "resume:cancel-wait",
	/** Stop what this launch resumed on one tab (the resuming row's Stop; payload: tab id) */
	RESUME_STOP: "resume:stop",
	/** Continue a tab's cut-off turn (the cut-off row's Continue; payload: tab id) */
	RESUME_CONTINUE: "resume:continue",
	/** Let a tab's cut-off turn stay as it is (the cut-off row's Dismiss; payload: tab id) */
	RESUME_DISMISS: "resume:dismiss",
	/** Renderer → main fire-and-forget: the window's `online`/`offline` event (payload: boolean) */
	CONNECTIVITY_REPORT: "connectivity:report",
	/** This machine's automatic setup (src/main/setup/): whole SetupState snapshot */
	SETUP_GET_STATE: "setup:get-state",
	/** Retry one setup item by id (a SetupItemId; anything else is refused). Never takes a command. */
	SETUP_RETRY: "setup:retry",
	/** Cancel the running setup install (kills its process tree) */
	SETUP_CANCEL: "setup:cancel",
	/** Git for Windows' Mandatory ASLR override for its MSYS executables ("fix" | "undo"; anything else is refused). Elevated: a UAC prompt. */
	SETUP_GIT_ASLR: "setup:git-aslr",
	/** omp's automatic update (the core's `tools/omp`): whole OmpUpdateState snapshot */
	OMP_UPDATE_GET_STATE: "omp-update:get-state",
	/** Check npm and update omp now, whatever the pref says (runs in the background) */
	OMP_UPDATE_NOW: "omp-update:now",
	/** A paired host's omp update state (OmpUpdateState); `device` names the host */
	HOST_OMP_UPDATE_GET: "host-omp-update:get",
	/** Update the paired host's omp now, whatever its pref says (runs on the host in the background) */
	HOST_OMP_UPDATE_NOW: "host-omp-update:now",
	/** Disk care (src/main/disk/): whole DiskCareState snapshot */
	DISK_CARE_GET_STATE: "disk-care:get-state",
	/** Run disk care now (joins a run already going); resolves when it ends */
	DISK_CARE_RUN: "disk-care:run",
	/** This computer's keep-awake: whole KeepAwakeState snapshot */
	KEEP_AWAKE_GET_STATE: "keep-awake:get-state",
	/** Pin (true) or let go of (false) the manual keep-awake hold; answers the KeepAwakeState after it */
	KEEP_AWAKE_SET_MANUAL_HOLD: "keep-awake:set-manual-hold",
	/** The tool CLIs' automatic updates (the core's `tools/cli`): whole CliUpdateState snapshot */
	CLI_UPDATE_GET_STATE: "cli-update:get-state",
	/** Check and update one tool (a CliToolId) or all now, whatever the pref says (runs in the background) */
	CLI_UPDATE_NOW: "cli-update:now",
	/**
	 * The provider CLIs (the core's `agent/cli_manager`): whole CliToolsState snapshot. These four take a paired
	 * computer's device id last (`[device]`, `[cli, device]`): main asks that computer over the link.
	 */
	CLI_TOOLS_GET_STATE: "cli-tools:get-state",
	/** Install one CLI (a CliToolKind) when it is missing; progress arrives through CLI_TOOLS_STATE */
	CLI_TOOLS_INSTALL: "cli-tools:install",
	/** Check one CLI (or all) for a newer version now, without applying it */
	CLI_TOOLS_CHECK: "cli-tools:check",
	/** Check and update one CLI now (waits for its running sessions when its own updater would replace files) */
	CLI_TOOLS_UPDATE: "cli-tools:update",
	/** ai-memory (src/main/ai-memory/): whole AiMemoryState snapshot */
	AI_MEMORY_GET_STATE: "ai-memory:get-state",
	AI_MEMORY_RETRY: "ai-memory:retry",
	AI_MEMORY_PURGE: "ai-memory:purge",
	AI_MEMORY_SET_TERMINAL: "ai-memory:set-terminal",
	AI_MEMORY_OPEN_WEB: "ai-memory:open-web",
	AI_MEMORY_COPY_WEB_PASSWORD: "ai-memory:copy-web-password",
	AI_MEMORY_REVEAL_DATA: "ai-memory:reveal-data",
	AI_MEMORY_PROJECTS: "ai-memory:projects",
	AI_MEMORY_SEARCH: "ai-memory:search",
	AI_MEMORY_RECENT: "ai-memory:recent",
	AI_MEMORY_HANDOFFS: "ai-memory:handoffs",
	AI_MEMORY_READ_PAGE: "ai-memory:read-page",
	AI_MEMORY_OVERVIEW: "ai-memory:overview",
	AI_MEMORY_PAGES: "ai-memory:pages",
	AI_MEMORY_SESSIONS: "ai-memory:sessions",
	AI_MEMORY_OBSERVATIONS: "ai-memory:observations",
	AI_MEMORY_PROFILE: "ai-memory:profile",
	AI_MEMORY_LINT: "ai-memory:lint",
	AI_MEMORY_SWEEP: "ai-memory:sweep",
	AI_MEMORY_WRITE_PAGE: "ai-memory:write-page",
	AI_MEMORY_DELETE_PAGE: "ai-memory:delete-page",
	AI_MEMORY_RESTORE_PAGE: "ai-memory:restore-page",
	AI_MEMORY_FEEDBACK: "ai-memory:feedback",
	/** What memory's own upkeep changed in the last week (AiMemoryCareSummary | null), and its undo */
	AI_MEMORY_CARE: "ai-memory:care",
	AI_MEMORY_CARE_UNDO: "ai-memory:care-undo",
	AI_MEMORY_CANCEL_HANDOFF: "ai-memory:cancel-handoff",
	/** The extensions' automatic updates (the core's `tools/ext.rs`): whole ExtensionUpdateState snapshot */
	EXTENSION_UPDATE_GET_STATE: "extension-update:get-state",
	/** Check and update one row (an ExtensionRow key) or all now, whatever the pref says (runs in the background) */
	EXTENSION_UPDATE_NOW: "extension-update:now",
	/** GitHub sign-in on this machine: whole GithubAuthState, re-checked when stale (`force` re-checks now) */
	GITHUB_AUTH_REFRESH: "github-auth:refresh",
	/** Start `gh auth login --web` (ends any live sign-in) */
	GITHUB_AUTH_LOGIN_START: "github-auth:login-start",
	/** The user opened the GitHub page: release gh's "Press Enter to open" pause */
	GITHUB_AUTH_LOGIN_OPEN: "github-auth:login-open",
	GITHUB_AUTH_LOGIN_CANCEL: "github-auth:login-cancel",
	GITHUB_AUTH_LOGOUT: "github-auth:logout",
	/** Make another signed-in account active; only a login `otherAccounts` lists is accepted */
	GITHUB_AUTH_SWITCH: "github-auth:switch",
	/** Fill empty git user.name / user.email from the signed-in account */
	GITHUB_AUTH_FILL_IDENTITY: "github-auth:fill-identity",
	/** The signed-in account's star on Momo's repository: read (`false`) or star it (`true`) */
	GITHUB_PRODUCT_STAR: "github-auth:product-star",
	HOME_REPO_READ: "home-repo:read",
	HOME_REPO_MANAGE: "home-repo:manage",
	HOME_REPO_SAVE: "home-repo:save",
	/** Remote devices: whole RemoteState snapshot */
	REMOTE_GET_STATE: "remote:get-state",
	REMOTE_SET_DEVICE_SECTION_ORDER: "remote:set-device-section-order",
	/** Turn the host role (other devices may use this computer) on or off; persisted in prefs */
	REMOTE_SET_HOST_ENABLED: "remote:set-host-enabled",
	REMOTE_SET_DEVICE_NAME: "remote:set-device-name",
	/** Forget a device that uses this computer and close its live connections (it may come back while allowed) */
	REMOTE_REVOKE_PEER: "remote:revoke-peer",
	/** Keep a device that uses this computer out: block its Tailscale node, forget it, close its connections */
	REMOTE_BLOCK_PEER: "remote:block-peer",
	/** Set a paired client device's daily model-use limits ({deviceId, limits}) */
	REMOTE_SET_PEER_LIMITS: "remote:set-peer-limits",
	/** Rename a paired host ({deviceId, name}): the host sets its own device name */
	REMOTE_RENAME_HOST: "remote:rename-host",
	/** Rename a connected device that uses this computer ({deviceId, name}): it renames itself */
	REMOTE_RENAME_PEER: "remote:rename-peer",
	/** Watch the tailnet's computers (`true` while a view shows them; pushes REMOTE_TAILNET) */
	REMOTE_WATCH_TAILNET: "remote:watch-tailnet",
	/** Connect to a computer of the tailnet by its Tailscale node id */
	REMOTE_CONNECT: "remote:connect",
	/** Get Tailscale going for sharing: install it, or start the app (where the user also signs in) */
	REMOTE_TAILSCALE_ACTION: "remote:tailscale-action",
	/** The user read the notice about forgotten code-paired computers */
	REMOTE_DISMISS_FORGOTTEN: "remote:dismiss-forgotten",
	/** Forget a paired host and close its link */
	REMOTE_REMOVE_HOST: "remote:remove-host",
	/** Browse a paired host's directories (remote folder picker) */
	REMOTE_LIST_DIRS: "remote:list-dirs",
	/** The calling window's open worktree-lifecycle questions (IpcWorktreePrompt[]). */
	WORKTREE_PROMPTS_GET: "worktree-lifecycle:prompts-get",
	/** Answer one worktree-lifecycle question (IpcWorktreePromptAnswer). */
	WORKTREE_PROMPT_ANSWER: "worktree-lifecycle:answer",
	/** The project each folder belongs to, from git (`string[]` → `Record<string, ProjectOrigin | null>`). */
	PROJECT_ORIGINS_GET: "project-origin:get",
} as const;

export type RuntimeErrorSource =
	| "react-render"
	| "react-uncaught"
	| "react-recoverable"
	| "window-error"
	| "unhandled-rejection"
	| "renderer-console"
	| "renderer-load"
	| "preload"
	| "renderer-process"
	| "renderer-unresponsive"
	| "application-resources"
	| "child-process"
	| "main-uncaught"
	| "main-unhandled-rejection"
	/** An error toast the user saw (title + raw cause), so a report can be traced afterwards. */
	| "error-toast"
	/** A background task failed without interrupting the user (e.g. saving prompt history). */
	| "background-task"
	/**
	 * A call that reached the core after the quit or the shell's end shut it down (src/main/main-failures.ts): nothing
	 * was left for it to do. `stack` names the caller; repeats of one caller fold into a count line.
	 */
	| "core-shutdown"
	/** A launch timing mark (src/main/startup-timing.ts): `message` names it, `details.sinceLaunchMs` is when. */
	| "startup-timing"
	/** A relaunch's resume decision (src/main/turn-resume.ts `log`): `message` is launch, marker or continue. */
	| "turn-resume"
	/** Main's blocked waits on the core's hub, one line a minute (`MOMO_HUB_STATS=1`, `takeHubMinute`). */
	| "hub"
	/**
	 * The core process's loss and each tab's way back (src/main/core/process.ts `report`, sidecar.ts `reportRecovery`):
	 * `message` names the step: abandoned, ended, rest; lane-lost, resolve-slow, resolved, launch, spawned, ready, stuck
	 * (not ready `RECOVERY_NOTICE_MS` after the loss: the person and the tab's opener are told once).
	 */
	| "core-loss"
	/**
	 * The launch's restore of saved tabs (src/main/index.ts `logLayoutRestore`): counts restored and, by reason, left
	 * out (folder gone, session deleted, a duplicate) or started fresh (its session file missing).
	 */
	| "tab-layout"
	/**
	 * An app update's decisions (src/main/updater.ts, `AutoInstallScheduler`; info level, `details.level: "info"`):
	 * `message` is check, download, scheduler or swap and `details.event` the step (never a token or a URL).
	 */
	| "app-update"
	/**
	 * Every omp install Momo makes (the core's `tools/omp`, and machine setup's own omp install): `message` is
	 * checked (`details.installed`, `latest`, `tested`), held (`version`, `reason`), started (`from`, `target`),
	 * finished (`version`), failed (`reason`, `detail`) or skipped (`reason`); `details.path` says who started it:
	 * launch, scheduled, repair, manual or setup.
	 */
	| "omp-update"
	/** ai-memory's service (src/main/ai-memory/service.ts `log`): `message` is launch, binary, phase or failed. */
	| "ai-memory"
	/**
	 * Disk care (src/main/disk/care.ts): `message` is run (a summary), artifacts, worktree-landed, worktree-saved,
	 * kept (`details.reason`), http-cache, bun-cache, bun-transpiler-cache, npm-cache, scratch or failed; `details` names the
	 * path and the bytes it took.
	 */
	| "disk-care"
	/** A previous run's main-thread stall (src/main/hang-watchdog.ts): `details.unresponsiveMs`, `selfRecovered`. */
	| "main-thread-hang"
	/**
	 * A paired web page reloaded itself, or was about to (src/renderer/web/reload-reason.ts): `message` is the reason
	 * (`update`, `outdated`, `resync-failed`, `chunk-load-failed`, `error-boundary`, …), sent on the next connect.
	 */
	| "web-reload"
	/**
	 * A tab on a paired host coming up (the core's remote/devices/tab.rs): `message` is open, start, ready, stalled or
	 * failed, `details` the device, rtab, `ms` since the bring-up began and, when it stalled or failed, the `step`.
	 */
	| "remote-tab"
	/**
	 * One stored-session delete (src/main/session-mutations.ts `recordSessionDelete`): `message` is deleted, refused
	 * or failed; `details` the machine the file is on (`device`, `local`), the device that asked (`by`), the file's
	 * name (`session`) and a refusal's code or a failure's message (`reason`).
	 */
	| "session-delete"
	/**
	 * One hand-over of this computer's session to a paired computer (src/main/session-mutations.ts `handOffSession`):
	 * `message` is moved, refused, pending or failed; `details` the computer (`device`), the file's name (`session`)
	 * and a refusal's code or a failure's message (`reason`).
	 */
	| "session-handoff"
	/**
	 * One Stop that reached an omp (src/main/turn-stop-log.ts): `message` is who asked (`window`, `web-device`,
	 * `desktop-device`, `agent-control`, `desktop-slot`, `quit`, `turn-resume`); `details` the command,
	 * `tab`, the session file's name and whatever names the asker (`surface`, `window`, `device`, `caller`, `host`,
	 * `channel`). No message text.
	 */
	| "turn-stop"
	/** Settings › Credit use changed on this computer (src/main/index.ts): `message` is `on` or `off`. */
	| "credit-spend"
	/**
	 * A host link's transitions (src/main/remote/client.ts, host-server.ts): `message` is `down` (`reason`,
	 * `wasOnlineMs`), `attempt` (`n`, `delayMs`, `trigger`), `up` (`outageMs`, `attempts`) on the client, `open` and
	 * `closed` (`reason`, `ms`) on the host; `details.deviceId` names the other computer.
	 */
	| "remote-link"
	/** The GPU fallback (src/main/gpu-fallback.ts): software rendering, a relaunch or why none, a hardware trial. */
	| "gpu-fallback"
	/** The crash-loop guard (src/main/launch-guard.ts): this launch starts in safe mode. */
	| "launch-guard"
	/**
	 * Why the app ends or relaunches (src/main/quit-log.ts): who asked to quit or relaunch, the exit itself
	 * (`details.end: true`), and at start a previous run that left no end line (killed, crashed, power lost).
	 */
	| "app-quit"
	/** The pre-rename profile moved or was copied into userData. */
	| "user-data-migration"
	/**
	 * Machine setup (the core's `tools/setup.rs`, `tools/setup/detect.rs`): `message` names the finding or the Git Mandatory ASLR
	 * override and its outcome; `details.level` is `warn` or `info`.
	 */
	| "setup"
	/** The lid-awake hold (src/main/keep-awake, wired in index.ts): `message` is held, released, skipped, recovered or failed. */
	| "keep-awake"
	/** A paired-host event outside the link and tab sources (src/main/remote/devices.ts `log`): `message` is the event. */
	| "remote"
	/** Memory shared between paired computers (src/main/ai-memory/sync.ts): `message` is conflict, round or failed. */
	| "memory-sync"
	/** A turn that ended but still reads running (the core pool's settle_watch.rs): `message` is "still settling", `details` stock's state. */
	| "settle-watch"
	/** An omp sidecar that exited and is restarting (src/main/sidecar-factory.ts): `message` is the reason, `details` the attempt and stderr. */
	| "sidecar-restart"
	/** A tab's omp that has not answered its first `get_state` after `START_SLOW_MS` and is still waited for (src/main/sidecar.ts `SlowStartReport`): `details.stderr` and `details.ompLog` (its own log) are its tails, `details.ready` whether it printed `ready`, `details.unanswered` the stock commands it holds. */
	| "omp-slow-start"
	/** An input a tab's omp start went on without after `START_INPUT_MS` (src/main/sidecar.ts `#onResolve`): `message` names it (omp, proxyEnv, defaultBrowser, egoBrowserDir; the spawn environment is the lane's own read), `details` the lane and session. */
	| "omp-start-input"
	/** The core could not lower the omp child's CPU priority. Logged once; `message` says why. */
	| "process-priority"
	/**
	 * Omps an earlier launch left running, stopped before this launch's tabs start (src/main/omp-processes.ts):
	 * `details.pids`. A reap the core could not answer also lands here (`level: "warn"`): `phase`, `cause` (`timeout`,
	 * `error`), `error`.
	 */
	| "omp-reap"
	/**
	 * What a closed session, or one the last launch did not bring back, left running and Momo ended
	 * (src/main/session-processes.ts): `message` is `ended`, `details` why (`closed`, `relaunch`), the session's folder,
	 * file name and device, how many processes, how many had to be killed, their MB and names. `not ended` and
	 * `refused…` (`level: "warn"`) say why nothing was ended.
	 */
	| "session-processes"
	/**
	 * A start that waited for another live omp to let go of its session (src/main/session-free.ts): `message` says
	 * whether it was let go or the wait ran out, `details` the session file's name and the wait.
	 */
	| "session-owner"
	/**
	 * The bridge's compatibility self-check of an omp this computer runs (src/main/bridge-health.ts), one line per omp
	 * version and launch, never per tab: `message` is `probed` (details `ompVersion`, `ok`, `unavailable` with each
	 * capability's missing labels) or `unreachable` (the bridge never connected; details `reason`).
	 */
	| "bridge-health"
	/** A goal's time-limit update that failed (src/main/sidecar-factory.ts): `message` is the error. */
	| "goal-time-limit"
	/**
	 * A model call that waited long for its first output, or ended aborted or errored with none (the bridge's
	 * turn-stages.ts through src/main/sidecar-factory.ts): `message` says where the wait went, `details` is each stage's
	 * ms since the prompt (`at.<stage>`), the last stage reached and whether a provider request was sent.
	 */
	| "turn-stages"
	/**
	 * A serial chain's step that ran past its bound and was stopped so the next could run (src/main/serial-chain.ts):
	 * `details` has the chain, the step and the bound in ms.
	 */
	| "chain-stall"
	/**
	 * A console window that opened on Windows (src/main/console-window-watch.ts): `details` is the window's class and
	 * title, its process (`pid`, `exe`, `cmd`, `ageMs`), `ours` (it descends from Momo or carries a session's tag),
	 * `via` (the Momo process that started it), `chain` (it and its ancestors) and `recent` (the processes Momo
	 * started just before, for a window another program hosts).
	 */
	| "console-window"
	/**
	 * A step that was slow (src/main/slow-steps.ts): `details.kind` is `loop` (main's thread was blocked), `ipc` (a
	 * handler), `hub` (main waited on the core), `stock` (a stock helper request) or `tab-open` (an omp's start),
	 * `name` which one, `ms` how long; `again` and `worstMs` count what the rate limit kept out since the line before.
	 */
	| "slow-step"
	/**
	 * A tab that has waited long without a step (src/main/turn-wait-watch.ts), again at doubling intervals: `details.on`
	 * is what it waits on (ask, connection, limit, retry, stock-retry, resuming, background, turn), `waitedMs` how long,
	 * `tools` the tool calls still running, and what its omp answered (`omp`, `streaming`, `queued`).
	 */
	| "turn-wait"
	/**
	 * How the computer and Momo's own processes stood around a stall (src/main/machine-state.ts): `details.trigger`
	 * is `core-loss`, `loop`, `hub` or `hang`, `when` the sample (`before`, `after`, or `during` a hang), then memory
	 * (`availMB`, `commitPct`, `swapMB`, `pressure`), the processors (`cpuBusyPct`, `runQueue`, `load1`), the disks
	 * (`diskQueue`, `diskBusyPct`) and Momo's own share (`appCpuPct` and one per kind of process, `appMB`).
	 */
	| "machine-state"
	/**
	 * A routine's trigger (src/main/routines): a source that could not read what it watches (GitHub through `gh`, a
	 * path that does not exist, a branch or repository git cannot read). Told once per distinct failure; `message`
	 * names the routine and the source.
	 */
	| "routines"
	/**
	 * This computer short of memory. `memory release`: a quiet session's omp given back (src/main/idle-release.ts).
	 * `memory short`: who uses the memory, as it turns short and every five minutes while it stays so
	 * (src/main/memory-record.ts): `details.top` the largest processes (name, pid, MB, age, whose) and
	 * `details.sessions` the sessions that hold the most, both JSON text.
	 */
	| "memory"
	/**
	 * The sidebar, info level (`details.level: "info"`): a change to what it remembers (src/main/sidebar-prefs.ts):
	 * `message` is the op (set-session-order, set-group-order, set-sessions-archived, set-session-pinned,
	 * set-group-pinned), `details` the list's key (never a path beyond it), how many rows and `from` (window or web
	 * page); or a session the person picked (`layout/sidebar/row-selection.ts` `logSelection`): `message` select,
	 * `details` the list (local or device), focus/reroot/open, whether it was archived and whether a tab held it.
	 */
	| "sidebar"
	/**
	 * A known session's pane shown with no rows, info level (src/renderer/hooks/session-hydration.ts
	 * `reportEmptyTranscript`): `key` the transcript snapshot key looked up and whether the cache has it (`found`,
	 * `foundAgeMs`), the key the tab was seeded under (`seeded`, `seededFound`, `seededAgoMs`) and the one its snapshot
	 * was last written under (`written`, `writtenAgoMs`); a path key carries the file's name only.
	 */
	| "transcript-seed"
	| "unknown";

/** Bounded, serializable renderer/main failure payload written as JSONL. */
export interface RuntimeErrorReport {
	source: RuntimeErrorSource;
	message: string;
	stack?: string;
	componentStack?: string;
	url?: string;
	line?: number;
	column?: number;
	details?: Record<string, string | number | boolean | null>;
}

// Update status machine (electron-updater/manual macOS installer → renderer)
// ============================================================================

/**
 * `automatic`: electron-updater/Squirrel (signed macOS, Windows NSIS).
 * `relaunch`: ad-hoc macOS build in a writable location — the verified ZIP is
 * staged in the background and swapped in place on restart or quit.
 * `manual`: ad-hoc build the app cannot replace itself (read-only location) —
 * the verified DMG opens in Finder.
 */
export type UpdateInstallMode = "automatic" | "relaunch" | "manual";

/** One compatible release. The summary comes from this exact version's published notes, if available. */
export interface UpdateReleaseInfo {
	readonly version: string;
	readonly mode: UpdateInstallMode;
	readonly summary?: { readonly en: string; readonly ko: string };
}

export type UpdateStatus =
	| { state: "idle" }
	| { state: "checking" }
	| ({ state: "available" } & UpdateReleaseInfo)
	| ({ state: "downloading"; percent: number } & UpdateReleaseInfo)
	/**
	 * `restartAt` (epoch ms): the app installs by itself then (Install updates automatically); "later" postpones it.
	 * `installing`: the install is under way (the installer starts, then the app quits); the notice says so, and
	 * "Restart & install" does nothing meanwhile.
	 */
	| ({
			state: "downloaded";
			restartAt?: number;
			installing?: true;
			/** A local build a developer staged (Settings › Updates & about): only a click on this computer installs it. */
			local?: true;
	  } & UpdateReleaseInfo)
	/** `unsupportedSystem`: a newer release exists that this Mac's macOS cannot run (the macOS notice names it). */
	| { state: "not-available"; version: string; unsupportedSystem?: UnsupportedSystemUpdate }
	/** `message` is user-facing copy in the UI language; `detail` keeps the raw
	 * technical cause (network/updater error text) for a secondary line or tooltip. */
	| { state: "error"; message: string; detail?: string; showInBanner?: boolean }
	/** The release repo refused an anonymous request, or the token cannot read it (it is private again). Settings-only, never a banner. */
	| { state: "auth-required"; reason: "missing" | "invalid" | "denied" };

/** What Settings asks of the local build switch (`updater:localBuild`); `inspect` takes a path the person picked. */
export type LocalBuildRequest =
	{ action: "state" } | { action: "inspect"; path: string } | { action: "switch" } | { action: "cancel" };

/** Why a local build cannot be switched to; each has its own sentence in Settings (`updates.localBuild.refused.*`). */
export type LocalBuildRefusal =
	| "path"
	| "malformed"
	| "identity"
	| "platform"
	| "arch"
	| "system"
	| "same-version"
	| "data-format"
	| "busy"
	| "unsupported";

/** A package that passed every check, as Settings shows it before the switch. */
export interface LocalBuildCandidate {
	version: string;
	platform: "mac" | "windows";
	arch: string;
	/** The picked file's name (never its folder). */
	file: string;
}

/** How the last switch to a local build ended, reported by the launch after it (absent: none since this launch). */
export interface LocalBuildOutcome {
	version: string;
	result: "started" | "rolled back";
}

export type LocalBuildState =
	| { state: "none"; last?: LocalBuildOutcome }
	| { state: "ready"; candidate: LocalBuildCandidate }
	| { state: "refused"; reason: LocalBuildRefusal; detail?: string }
	| { state: "staged"; candidate: LocalBuildCandidate };

/** A release the updater withheld because this Mac runs a macOS below the one it needs. */
export interface UnsupportedSystemUpdate {
	version: string;
	/** The major macOS version the release needs, e.g. "15". */
	minimumMacOS: string;
}

/**
 * Momo itself on the machine a tab runs on (Settings on a paired host's
 * tab): its version and updater state (B26), and its theme and UI language
 * for "Use the host's theme and language" (B16).
 */
export interface HostDesktopState {
	version: string;
	update: UpdateStatus;
	/** The host's prefs `themeName` (unvalidated name) and `language`; null when unset. */
	appearance: { themeName: string | null; language: string | null };
}

/**
 * What a device asks a host's updater to do. `install` restarts the host into the update and is refused while work
 * runs there; `restart-now` is the notice's "Restart now" (the person saw the work it interrupts), and `postpone` its
 * "Later".
 */
export const HOST_UPDATE_ACTIONS = ["check", "download", "install", "restart-now", "postpone"] as const;
export type HostUpdateAction = (typeof HOST_UPDATE_ACTIONS)[number];

/** Where the updater's GitHub token came from, in precedence order. */
export type UpdateTokenSource = "env" | "gh" | "stored";

/** Result of probing the release repo with a token. */
export type UpdateAccess = "ok" | "missing" | "invalid" | "denied" | "network";

export interface UpdateAuthInfo {
	/** Source of the token the next check will use; null when none resolves. */
	source: UpdateTokenSource | null;
	hasStoredToken: boolean;
	/** False when the OS cannot encrypt secrets (safeStorage unavailable): pasting is disabled. */
	canStore: boolean;
	/**
	 * Why a stored token was removed: the macOS keychain would have asked for the login password to read it
	 * (`KEYCHAIN_WOULD_ASK`), so main dropped the file instead (native-rust › S › The keychain on macOS). Null when none was.
	 */
	droppedReason: string | null;
	/**
	 * The saved token is still there but this computer could not read it on the last try (the OS key store had no key
	 * for it, or it did not decrypt): it is kept as it is, never replaced by nothing, until a new one is saved or it is
	 * removed. Absent from an older host.
	 */
	unreadable?: boolean;
}

export interface UpdateAuthTestResult {
	access: UpdateAccess;
	source: UpdateTokenSource | null;
}

/**
 * A gui-bridge compatibility problem found at sidecar startup (src/main/bridge-health.ts).
 * `features` are the bridge's capability ids, one action each (resources/gui-bridge/capabilities.ts `FEATURES`).
 * `unsupported`: a core one is among them and Momo repairs omp; `unsupportedOptional`: only optional actions,
 * reported and nothing more. The kind is the renderer's message key (`bridgeHealth.<kind>`).
 */
export type BridgeHealthWarning =
	| { kind: "unsupported" | "unsupportedOptional"; ompVersion: string; features: string[] }
	| { kind: "unavailable"; ompVersion: string; reason: string };

/** One omp version's latest bridge self-check on a computer (`BRIDGE_HEALTH_GET`, `host.bridgeHealth.get`). */
export interface BridgeHealthResult {
	ompVersion: string;
	/** When the check answered (ms). */
	at: number;
	/** Every capability is present and the bridge connected. */
	ok: boolean;
	/** omps of this version that run on that computer now; 0 = none any more. */
	running: number;
	/** Capability ids it lacks, each with the missing omp internals as `capabilities` labels them. */
	unavailable: Array<{ feature: string; missing: string[] }>;
	/** Why the bridge never connected; absent when it answered. */
	unreachable?: string;
}

/** The latest result per omp version checked in this launch: running versions first, then the newest. */
export interface BridgeHealthReport {
	results: BridgeHealthResult[];
	/**
	 * A newer omp that computer's updater keeps back (OmpUpdateState `held`), with the omp it runs, so `momo_app`
	 * `omp.bridge_health` says why an old omp still runs there. Absent while nothing is held, and from older hosts.
	 */
	held?: { version: string; reason: string; since?: string; installed: string | null };
}

/** What main could not save because the disk is full (the core's crates/base/src/disk/full.rs): file names, never paths. */
export interface DiskFullState {
	files: string[];
}

export type MenuAction =
	| "new-session"
	| "new-tab"
	| "new-chat-tab"
	| "close-tab"
	| "open-project"
	| "toggle-sidebar"
	| "toggle-panel"
	| "open-settings"
	| "check-updates"
	| "open-usage"
	| "open-command-center"
	| "open-context-report"
	| "open-jobs"
	| "open-stats"
	| "open-feedback"
	| "open-hotkeys"
	| "open-session-info"
	| "open-share-session"
	| "open-import"
	| "open-branch-picker"
	| "open-session-tree"
	| "open-capabilities"
	| "open-model-picker"
	| "open-git"
	| "restart-sidecar"
	| "open-workspace-dirs"
	| "open-agent-hub"
	| "open-modes"
	| "open-providers"
	| "open-model-roles"
	| "open-extensions"
	| "open-inventory"
	| "open-pr-center"
	| "open-debug"
	| "export-html"
	| "handoff";

/** Action forwarded to the renderer for an momo:// deep link. */
export type DeepLinkPayload = { action: "new-session" } | { action: "switch-session"; sessionId: string };

/** Run-progress state pushed by the renderer (terminal.showProgress): dock badge + window progress bar. */
export type RunProgressState = "working" | "waiting" | "idle";

export type IpcBenchmarkProfile = "mix" | "chat" | "prefill" | "generation";

export interface IpcBenchmarkRunOptions {
	models: string[];
	profile: IpcBenchmarkProfile;
	runs: number;
	parallel: number;
	maxTokens?: number;
}

export interface IpcBenchmarkMetricStats {
	mean: number;
	min: number;
	p50: number;
	p95: number;
	max: number;
}

export interface IpcBenchmarkStats {
	ttftMs: IpcBenchmarkMetricStats;
	durationMs: IpcBenchmarkMetricStats;
	tokensPerSecond: IpcBenchmarkMetricStats;
	generationTps: IpcBenchmarkMetricStats;
	prefillTps: IpcBenchmarkMetricStats;
	inputTokens: number;
	outputTokens: number;
	cost: number;
}

export interface IpcBenchmarkModelReport {
	selector: string;
	model: string;
	stats: IpcBenchmarkStats | null;
	byChallenge: Partial<Record<Exclude<IpcBenchmarkProfile, "mix">, IpcBenchmarkStats>>;
	results: Array<{ ok: boolean; error?: string }>;
}

export interface IpcBenchmarkSummary {
	runs: number;
	profile?: IpcBenchmarkProfile;
	models: IpcBenchmarkModelReport[];
	failures: number;
}

export type IpcBenchmarkRunResult =
	| { success: true; summary: IpcBenchmarkSummary; exitCode: number | null; stderr?: string }
	| { success: false; error: string; stderr?: string; code?: IpcErrorCode };

export type IpcModelSetupRunResult =
	| { success: true; plan: ModelSetupPlan; dropped: string[] }
	| {
			success: false;
			error: string;
			code?: IpcErrorCode;
			stderr?: string;
			/** The research reply when it held no valid plan. */
			reply?: string;
			cancelled?: boolean;
	  };

/** What the renderer pushes to main for the tray's hover text and the menu's language. */
export interface TrayState {
	/** What the focused session needs from the person (the renderer's `sessionAttention` kinds), else its run state. */
	status: "idle" | "streaming" | "question" | "approval" | "childWaiting" | "error";
	language: UiLanguage;
	projectName: string;
}

// ============================================================================
// IPC Payload Types
// ============================================================================

/**
 * RPC addressed at a SPECIFIC tab's sidecar (default RPC_COMMAND resolves the
 * window's ACTIVE tab). Needed by flows that act on a background tab — the
 * worktree close prompt queries/removes on the tab being closed without
 * yanking the user onto it (plan/20).
 */
export interface IpcRpcCommandForTabPayload {
	tabId: string;
	command: RpcCommand;
	timeoutMs?: number;
}

/** The sidecar's `status` event forwarded verbatim (the pool re-stamps `cwd`). */
export type IpcSidecarStatusPayload = SidecarStatusPayload;

/**
 * Marks a request as a provider sign-in's own (`isSignInRequest` while its `login` ran): the login
 * panel's, never a chat card. `active`: that `login` is still in flight, so the panel shows it again;
 * otherwise the request is a leftover (stock's code paste is never closed) and is answered `cancelled`.
 * `link` is the browser page the sign-in opened, which the panel acknowledged and dropped. `relay`: this
 * computer stands in for a paired host's loopback callback (`IpcSignInRelay`).
 */
export interface IpcSignIn {
	active: boolean;
	providerId: string | null;
	link?: Extract<ExtensionUIRequest, { method: "open_url" }>;
	relay?: IpcSignInRelay;
}

/**
 * A paired host's browser sign-in, as this computer's browser comes back from it (the core's remotebytes/signin.rs):
 * main listens on the host's callback port on this computer's loopback and hands the callback over (`listening`),
 * or that port is taken here, so the address the browser ends on has to be pasted (`port`).
 */
export type IpcSignInRelay = { listening: true } | { listening: false; port: number };

/** `SIGN_IN_RELAY` event payload: the tab's relay changed; null once it ended. */
export interface IpcSignInRelayPayload {
	tabId: string;
	relay: IpcSignInRelay | null;
}

/** `EXTENSION_UI` event payload. */
export interface IpcExtensionUiPayload {
	tabId: string;
	request: ExtensionUIRequest;
	signIn?: IpcSignIn;
	/** A paired host's re-attach sent again an ask this window already showed. */
	resent?: true;
	/** A synthetic `cancel`: another window that shows the tab answered the request first. */
	answeredElsewhere?: true;
}

/** `TAB_LIST_CHANGED` event payload: the window's tabs, as GET_TABS lists them. */
export interface IpcTabListChangedPayload {
	tabs: IpcTabInfo[];
	/** This window's own tabs main closed because their session was deleted; the window drops them. */
	closed?: string[];
	/** A tab main closed because another tab already shows its session: where the window shows or tells it instead. */
	shown?: IpcShownElsewhere;
}

/**
 * A paired host refused a duplicate open. Switch to `tabId` when this window shows it. Only `holder` identifies
 * the device showing the session. Keep the retry target even if the refusal arrives before the spawn reply.
 */
export type IpcShownElsewhere =
	/** `joined`: this refusal made the window's view of the tab. One it had before is not the refused open's to end. */
	{ tabId: string; joined?: true } | { host: string; holder?: string; sessionPath?: string; kind?: SessionKind };

/** `PREFS_CHANGED` event payload: the preference key another window wrote. */
export interface IpcPrefsChangedPayload {
	key: string;
}

/** `DEFAULT_BROWSER_INSTALL_RELAY` payload. */
export interface IpcInstallBrowserRelayPayload {
	browser: ChromiumBrowserId;
}

/** `DEFAULT_BROWSER_INSTALL_RELAY` answer: the folder the person loads as an unpacked extension. */
export interface IpcInstallBrowserRelayResult {
	dir: string;
}

/**
 * `SIGN_IN_ENDED` event payload: a tab's last in-flight `login` answered. `error`: null = connected,
 * a message = failed, absent = the outcome went unseen (a paired host's login ended while the link was down).
 */
export interface IpcSignInEndedPayload {
	tabId: string;
	providerId: string | null;
	error?: string | null;
}

/** A blocking extension request still open on a tab (`EXTENSION_UI_OPEN`), or a status, widget or title it shows (`EXTENSION_UI_STATE`). */
export interface IpcOpenExtensionRequest {
	tabId: string;
	request: ExtensionUIRequest;
	signIn?: IpcSignIn;
}

/** DTO types only. Installed stock ModelsConfigSchema supplies all runtime vocabularies. */
export type CustomProviderApi =
	| "openai-completions"
	| "openai-responses"
	| "openai-codex-responses"
	| "azure-openai-responses"
	| "anthropic-messages"
	| "bedrock-converse-stream"
	| "google-generative-ai"
	| "google-gemini-cli"
	| "google-vertex"
	| "openrouter-decisions"
	| "typesafe";

export type CustomModelEffort = "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

export interface CustomProviderOptions {
	loginProviders?: { id: string; name: string }[];
	anthropicModels?: CustomProviderModelInput[];
	apis: string[];
	auth: string[];
	discovery: string[];
	thinkingModes: string[];
	efforts: string[];
}

export interface CustomProvidersConfig {
	providers: CustomProviderView[];
	options: CustomProviderOptions;
}

export type CustomModelThinkingMode =
	"effort" | "budget" | "google-level" | "anthropic-adaptive" | "anthropic-budget-effort";

/** Thinking configuration of a model (ModelThinkingSchema, canonical efforts form). */
export interface CustomProviderModelThinking {
	mode: CustomModelThinkingMode;
	efforts: CustomModelEffort[];
	defaultLevel?: CustomModelEffort;
	supportsDisplay?: boolean;
}

/** Per-model pricing in USD per million tokens (all four required when cost is set). */
export interface CustomProviderModelCost {
	input?: number;
	output?: number;
	cacheRead?: number;
	cacheWrite?: number;
}

export type CustomProviderDiscoveryType =
	"ollama" | "llama.cpp" | "lm-studio" | "openai-models-list" | "proxy" | "litellm" | "apple-foundation-models";

export interface CustomProviderDiscovery {
	type: CustomProviderDiscoveryType;
	timeoutMs?: number;
}

export interface CustomProviderModelInput {
	id: string;
	name?: string;
	/** Per-model protocol override (falls back to the provider's api). */
	api?: CustomProviderApi;
	/** Per-model endpoint override. */
	baseUrl?: string;
	reasoning?: boolean;
	/** Structured thinking config; required `efforts` when present. */
	thinking?: CustomProviderModelThinking;
	/** Input modalities the model accepts. */
	input?: ("text" | "image")[];
	supportsTools?: boolean;
	cost?: CustomProviderModelCost;
	premiumMultiplier?: number;
	contextWindow?: number;
	maxTokens?: number;
	omitMaxOutputTokens?: boolean;
	headers?: Record<string, string>;
}

export interface CustomProviderInput {
	id: string;
	/** Refuse to replace an entry another window saved after this form opened. Not part of models.yml. */
	onlyIfAbsent?: true;
	api: CustomProviderApi;
	baseUrl: string;
	apiKey?: string;
	/** Erase the stored key. Blank `apiKey` alone cannot mean "delete": the field
	 * is masked, so an untouched edit submits empty and must keep the secret. */
	clearApiKey?: boolean;
	auth?: "apiKey" | "none" | "oauth";
	/** Send the key in an Authorization header instead of the provider default. */
	authHeader?: boolean;
	headers?: Record<string, string>;
	discovery?: CustomProviderDiscovery;
	disableStrictTools?: boolean;
	/** Route every model through the auth-gateway's /v1/pi/stream endpoint. */
	transport?: "pi-native";
	/** compat.extraBody — extra request-body parameters merged into every call. */
	extraBody?: Record<string, unknown>;
	models: CustomProviderModelInput[];
}

/** A provider entry as shown in the GUI (apiKey masked, never the real value). */
export interface CustomProviderView {
	id: string;
	api: string;
	baseUrl: string;
	hasApiKey: boolean;
	apiKeyPreview?: string;
	auth?: "apiKey" | "none" | "oauth";
	authHeader?: boolean;
	headers?: Record<string, string>;
	discovery?: CustomProviderDiscovery;
	disableStrictTools?: boolean;
	transport?: "pi-native";
	extraBody?: Record<string, unknown>;
	models: CustomProviderModelInput[];
	builtin: boolean;
	/** `modelOverrides` by model id: changes to models this provider already has (B43). */
	modelOverrides?: Record<string, ModelOverrideInput>;
}

/**
 * One models.yml `providers.<provider>.modelOverrides.<modelId>` entry as the
 * GUI edits it (stock ModelOverrideSchema; a field left out inherits the
 * model's own value). Keys the GUI does not render survive an edit.
 */
export interface ModelOverrideInput {
	name?: string;
	/** Wire format (stock `api`). */
	api?: CustomProviderApi;
	reasoning?: boolean;
	/** Reasoning levels and, per level, the value sent on the wire (`thinking.effortMap`). */
	thinking?: {
		mode: CustomModelThinkingMode;
		efforts: CustomModelEffort[];
		effortMap?: Partial<Record<CustomModelEffort, string>>;
	};
	contextWindow?: number;
	maxTokens?: number;
	/** Send earlier reasoning back with tool calls (`compat.requiresReasoningContentForToolCalls`). */
	replayReasoning?: boolean;
}

export interface IpcSessionsListPayload {
	scope: "local" | "global";
	/** Paired host deviceId; absent = this device. */
	device?: string;
	/** The whole list with its version (`VersionedSessionList`, the global scope): what a `list` change applies to. */
	versioned?: true;
}

export interface IpcSessionsHandOffPayload {
	/** A stored session of this computer. */
	sessionPath: string;
	/** The paired computer it goes to, by id or by its name. */
	device: string;
}

/** Where a handed session lives now: its computer's id, its path and its folder there. */
export interface IpcSessionHandOffResult {
	device: string;
	sessionPath: string;
	cwd: string;
	/** Null when the transfer committed but its remote view could not open. */
	tabId: string | null;
}

export interface IpcSessionsTargetsPayload {
	/** At most `SESSION_TARGET_BATCH` rows. */
	sessions: SessionTargetQuery[];
	device?: string;
}

export interface IpcSessionsArtworkPayload {
	/** Repository roots (`SessionTargetRepository.root`), at most `SESSION_TARGET_BATCH`. */
	roots: string[];
	device?: string;
}

/** One full-content session search hit: the session file and the conversation text around the match. */
export interface SessionContentMatch {
	path: string;
	snippet?: string;
}

export interface IpcStatsFetchPayload {
	path: string;
	params?: Record<string, string>;
	/** Paired host deviceId whose stats server answers; absent = this device. */
	device?: string;
}

/**
 * What "Remove Momo from this computer" did: the launcher files it removed, memory's terminal wiring (`none`: was
 * not on), and how the app itself leaves (`finder`: shown in Finder to move to the Bin; `uninstaller`: Windows'
 * uninstaller started; `none`: an unpackaged run, or no uninstaller found). The app quits after answering.
 */
export interface IpcRemoveFromComputerResult {
	removed: string[];
	terminal: "removed" | "failed" | "none";
	app: "finder" | "uninstaller" | "none";
}

export interface IpcPrefsSetPayload {
	key: string;
	value: unknown;
	/** Only the toolsAutoUpdate switch can target a paired computer. */
	device?: string;
}

// ============================================================================
// Workspace Filesystem Types
// ============================================================================

export interface ExplorerFilters {
	hideDotfiles: boolean;
	showIgnored: boolean;
}

/** The most files one fs:list walk returns; a larger `maxEntries` is cut to it. The `@` list asks for all of it. */
export const FS_LIST_MAX_ENTRIES = 20_000;

export interface FsTreeEntry {
	name: string;
	/** Workspace-relative path using POSIX separators. */
	path: string;
	kind: "file" | "dir";
	/**
	 * The entry's identity where its computer gives one (device, inode and birth on POSIX; the file id on Windows):
	 * another entry made later at this path has another, so the Files panel never carries a row's selection over to it.
	 */
	id?: string;
	/** Directories only; omitted or empty beyond the depth cap. */
	children?: FsTreeEntry[];
}

export interface IpcFsListResult {
	ok: boolean;
	entries: FsTreeEntry[];
	/** True when the file cap stopped the walk early. */
	truncated: boolean;
	error?: string;
	/** Stable failure code for the renderer's localized message (shared/ipc-error-codes). */
	code?: IpcErrorCode;
}

export interface IpcFsReadResult {
	ok: boolean;
	content: string;
	/** File exceeded maxBytes; content is a prefix. */
	truncated: boolean;
	/** NUL byte found in the read region; content is empty. */
	binary: boolean;
	/** Total file size in bytes. */
	size: number;
	error?: string;
	/** Stable failure code for the renderer's localized message (shared/ipc-error-codes). */
	code?: IpcErrorCode;
	/** SHA-256 of the whole file when the read holds all of it: what a save of an edit expects (`expectedVersion`). */
	version?: string;
	/**
	 * The whole file was read but is not UTF-8: `content` decoded it with U+FFFD, so saving it would replace those bytes.
	 * The editor keeps such a file read-only (F01).
	 */
	lossy?: boolean;
}

export interface IpcFsStatResult {
	ok: boolean;
	mtimeMs: number;
	size: number;
	/** The path is a folder (composer and reply file cards). */
	directory?: boolean;
	error?: string;
	/** `file_not_found` once the path is gone. */
	code?: IpcErrorCode;
}

/** A Files panel write; paths are workspace-relative, `name` is one path segment. */
export type IpcFsMutation =
	| { op: "createFile" | "createFolder"; parent: string; name: string }
	| { op: "rename"; path: string; name: string }
	| { op: "trash"; path: string }
	/**
	 * Move each entry into its folder `parent`, keeping its name (F02: the Files panel's drag of a selection and its
	 * undo). Each item is answered on its own in `moves`, in order; one that fails never stops the rest. `opId`, the
	 * caller's own id for this move, lets it ask with `moveResult` what became of a move whose answer was lost.
	 */
	| { op: "move"; items: IpcFsMoveItem[]; opId?: string }
	/**
	 * What became of the `move` with this `opId` (its answer was lost on a dropped link or a timeout): its answer as
	 * it was given, `operation_pending` while it still runs, or `operation_unknown` when it never arrived, after which
	 * it is refused should it still arrive.
	 */
	| { op: "moveResult"; opId: string }
	/**
	 * Replace an existing text file's contents (C2, the viewer's Edit). `expectedMtimeMs` is the
	 * modification time the editor loaded; a different one on disk is `changed_on_disk` unless `force`.
	 */
	| {
			op: "write";
			path: string;
			content: string;
			expectedMtimeMs: number;
			/**
			 * SHA-256 of the bytes the editor read or last wrote (`IpcFsReadResult.version`): the core writes only while
			 * the file still holds them, so two writers of one version never both win.
			 */
			expectedVersion?: string;
			force?: boolean;
	  };

/** The most a viewer edit may save (UTF-8 bytes); main's text read cap, so an edited file was read whole. */
export const FS_WRITE_MAX_BYTES = 2_000_000;

/** Files panel content search; `query` is plain text unless `regex`. */
export interface IpcFsSearchRequest {
	query: string;
	matchCase: boolean;
	wholeWord: boolean;
	regex: boolean;
	/** Filename glob such as `*.ts`; empty searches every file. */
	glob: string;
}

export interface IpcFsSearchMatch {
	/** Workspace-relative POSIX path. */
	path: string;
	/** 1-based line. */
	line: number;
	/** The line (cut around the match when long). */
	text: string;
}

export interface IpcFsSearchResult {
	ok: boolean;
	matches: IpcFsSearchMatch[];
	/** Files with a match. */
	files: number;
	/** The match cap stopped the search; there are more. */
	limited: boolean;
	error?: string;
	code?: IpcErrorCode;
}

export interface IpcFsMoveItem {
	/** The entry, workspace-relative. */
	path: string;
	/** The folder it moves into, workspace-relative ("" for the project folder). */
	parent: string;
	/** An undo's entry as it moved (`IpcFsMoved.id`): refused `entry_changed` when another entry is there now. */
	id?: string;
	/** An undo's folder the entry left (`IpcFsMoved.parentId`): refused `folder_changed` when `parent` is another one now. */
	parentId?: string;
}

/** One item of a `move`: where it went (`to`; the same path when it was already there), or why it stayed. */
export interface IpcFsMoved {
	path: string;
	to?: string;
	/** The moved entry's identity, which its undo names (absent where the OS gives none). */
	id?: string;
	/** The identity of the folder the entry left, which its undo names (absent where the OS gives none). */
	parentId?: string;
	code?: IpcErrorCode;
	error?: string;
}

/**
 * The `fs:changed` push: a Files panel write in some window or page changed the entries of the project folder `cwd`
 * on `device` (absent: this computer). Every other Files panel showing that folder lets go of `gone` (and what is
 * inside), entries moved, renamed or trashed from where they were, and reads the folder again.
 */
export interface IpcFsChanged {
	device?: string;
	cwd: string;
	gone: string[];
	/** The window or page that wrote, so its own panel (which already knows) is not told again. */
	origin?: string;
}

export interface IpcFsMutateResult {
	ok: boolean;
	/** The created, renamed, trashed or written entry's workspace-relative path. */
	path?: string;
	/** After `move`: each item's outcome, in the request's order. */
	moves?: IpcFsMoved[];
	/** After `write`: the file's new modification time. */
	mtimeMs?: number;
	/** After `write`: SHA-256 of the bytes now on disk, which the next save expects. */
	version?: string;
	error?: string;
	code?: IpcErrorCode;
	/**
	 * The answer was lost on the way (a paired host's link dropped or timed out): the host may or may not have done
	 * it. A `move` with an `opId` is then asked about with `moveResult`.
	 */
	uncertain?: boolean;
}

/**
 * The Files editor's formatter (#77 unit 11, F05): the command the workspace's `.momo/formatters.json` names for the
 * file, run by the core on the editor's text only after the person allowed that exact config in that folder.
 * `inspect` says which command applies and whether it is allowed, `trust` records the person's allowance of the
 * config they were shown (`digest`), `format` returns the formatted text; nothing here writes the file.
 */
export type IpcFsFormatRequest =
	| { action: "inspect"; path: string }
	| { action: "trust"; path: string; digest: string }
	| { action: "format"; path: string; digest: string; content: string };

/** Why a formatter did not run or gave no text; nothing changed either way. */
export type IpcFsFormatFailure =
	| "invalid"
	| "remote"
	| "no_workspace"
	| "bad_config"
	| "not_configured"
	| "untrusted"
	| "changed"
	| "path_refused"
	| "spawn_failed"
	| "timeout"
	| "failed"
	| "bad_output"
	| "too_large";

export type IpcFsFormatResult =
	| {
			ok: true;
			action: "inspect";
			configured: boolean;
			/** The program and its arguments, as the config names them (`{file}` is the file's workspace path). */
			command?: string[];
			/** SHA-256 of the config the person is asked to allow. */
			digest?: string;
			trusted: boolean;
			/** The config asks to format before every save. */
			onSave: boolean;
	  }
	| { ok: true; action: "trust" }
	| { ok: true; action: "format"; content: string; changed: boolean; formatter: string }
	| { ok: false; code: IpcFsFormatFailure; error: string };

/**
 * `system.openPath` / `revealPath`'s tab for a path of this computer's own lists (a project folder, a saved session
 * file), from this computer's own app window: resolved on this computer whichever tab is active, even one on a paired
 * host; paths absolute as written only. From a paired page it names no tab (the active tab's rules hold).
 */
export const THIS_COMPUTER_PATH_TAB = "~this-computer";

/**
 * The tab that names the files of this computer's bot groups (`RoomFile.path`) to `window.omp.fs`, whatever tab is
 * active: read only. An upload sent to it lands in this computer's upload store, where a post takes it from.
 */
export const ROOM_FILES_TAB = "~rooms";

/** The same for the groups the paired computer `device` keeps: read from it, and an upload lands in its store. */
export const roomFilesTab = (device?: string): string => (device ? `${ROOM_FILES_TAB}:${device}` : ROOM_FILES_TAB);

/** Whether `tabId` names files of bot groups, on whichever computer. */
export const isRoomFilesTab = (tabId: string | null | undefined): boolean =>
	tabId === ROOM_FILES_TAB || Boolean(tabId?.startsWith(`${ROOM_FILES_TAB}:`));

const BOT_FILES_TAB = "~bots:";

/**
 * The tab that names the files the bot `bot` wrote of to `window.omp.fs`, whatever tab is active: read only, on the
 * computer the bot is on (the paired one `device`; none: this one), as in a chat in the bot's folder.
 */
export const botFilesTab = (bot: string, device?: string): string => `${BOT_FILES_TAB}${device ?? ""}:${bot}`;

/** Whether `tabId` names the files of a bot, on whichever computer. */
export const isBotFilesTab = (tabId: string | null | undefined): boolean => Boolean(tabId?.startsWith(BOT_FILES_TAB));

/** The paired computer whose files `tabId` names, when it names a group's or a bot's; none: this one's, or a real tab. */
export function filesTabDevice(tabId: string | null | undefined): string | undefined {
	const prefix = isBotFilesTab(tabId) ? BOT_FILES_TAB : isRoomFilesTab(tabId) ? `${ROOM_FILES_TAB}:` : undefined;
	return prefix ? tabId?.slice(prefix.length).split(":")[0] || undefined : undefined;
}

export interface IpcOpenPathResult {
	ok: boolean;
	error?: string;
	/** Stable failure code for the renderer's localized message (shared/ipc-error-codes). */
	code?: IpcErrorCode;
}

export interface IpcFsReadImagePayload {
	/** Visible tab whose workspace resolves relative paths. */
	tabId?: string;
	/**
	 * Image path from a markdown `![alt](src)` in model output. Relative paths
	 * resolve against the session workspace; absolute paths (and `~`) are read
	 * as-is — the bytes only ever reach a local <img>, so there is no exfil
	 * channel, but the file must sniff as a real image type.
	 */
	path: string;
	/**
	 * The file as the caller last read it (a paired device's `RemoteImageReads`): while it still has this mtime and
	 * size the answer is `unchanged`, with no bytes.
	 */
	known?: { mtimeMs: number; size: number };
	/** A large picture as a small copy, enough to draw it in a reply or a card. */
	shown?: boolean;
}

export interface IpcFsReadImageResult {
	ok: boolean;
	/** `data:<mime>;base64,…` ready for <img src>; null with `unchanged`. */
	dataUrl: string | null;
	mime: string | null;
	/** Total file size in bytes. */
	size: number;
	/** The file's mtime when it was read, the validator a later `known` names. Absent from an older host. */
	mtimeMs?: number;
	/** The file still has the `known` mtime and size: the caller's copy is current, and no bytes came. */
	unchanged?: true;
	/** `dataUrl` is a small copy of the file (`shown`), whose own pixels are `width` by `height`. */
	reduced?: boolean;
	width?: number;
	height?: number;
	error?: string;
	/** Stable failure code for the renderer's localized message (shared/ipc-error-codes). */
	code?: IpcErrorCode;
}

export interface IpcFsFilePreviewPayload {
	/** Visible tab whose workspace resolves a relative path (and whose computer reads the file). */
	tabId?: string;
	/** The file, relative to the tab's folder or absolute on the tab's computer; never a UNC path. */
	path: string;
}

/** What `IpcFsFilePreviewResult.count` counts. HWPX records no page count, so a Hangul document counts sections. */
export type IpcFsFilePreviewCountKind = "slides" | "sheets" | "pages" | "sections" | "files";

/**
 * `fs:file-preview`: an attachment card for a file of any size, read where the file is (this computer or the tab's
 * paired host, cached there per path by mtime and size). A ZIP-based document (PPTX, DOCX, XLSX, HWPX, ODT/ODS/ODP,
 * Keynote/Pages/Numbers) or archive is opened by its central directory and only the entries the card needs are read;
 * a PNG, JPEG or WebP file is drawn small. Every field past `ok`, `size` and `mtimeMs` is optional: a file that holds
 * none of them (a legacy `.ppt`/`.doc`/`.xls`/`.hwp`, a damaged archive) answers `ok` with its type only.
 */
export interface IpcFsFilePreviewResult {
	ok: boolean;
	/** `data:image/jpeg;base64,…` that fits 480×300 (never enlarged), tens of kilobytes. */
	thumbnailDataUrl?: string;
	/** A deck's first slide title (its title placeholder, else its first line). */
	title?: string;
	/** Up to five lines of text: a document's first paragraphs, a deck's lines after the title, an archive's top names. */
	lines?: string[];
	/** A workbook's first sheet: up to 4×4 cells from its first column with a value, as text. */
	tableRows?: string[][];
	count?: number;
	countKind?: IpcFsFilePreviewCountKind;
	/** A picture's or a video's own pixels, and how long a video runs. */
	width?: number;
	height?: number;
	durationMs?: number;
	/** Sniffed MIME (signature first, then suffix), as `fs:read-binary` answers it. */
	mime?: string;
	/** Total file size in bytes (0 on failure). */
	size: number;
	/** The file's mtime when it was read (0 on failure). */
	mtimeMs: number;
	/** A paired host's answer to a cached card's validator: nothing changed. The renderer never sees it. */
	unchanged?: true;
	error?: string;
	/** Stable failure code for the renderer's localized message (shared/ipc-error-codes). */
	code?: IpcErrorCode;
}

export interface IpcFsReadBinaryResult {
	ok: boolean;
	/** File bytes (structured-clone Uint8Array over IPC). Empty on failure. */
	data: Uint8Array;
	/** Sniffed/derived MIME (magic numbers first, then extension); "application/octet-stream" when unknown. */
	mime: string;
	/** Total file size in bytes. */
	size: number;
	/** File exceeded an explicit small `maxBytes`; data is a prefix (hex view only — media/pdf/office treat it as too large). */
	truncated: boolean;
	error?: string;
	/** Stable failure code for the renderer's localized message (shared/ipc-error-codes); `file_too_large` over the cap. */
	code?: IpcErrorCode;
}

/** One part of a file a window attaches (`fs:upload-to-host`): the page holds this much of it at a time, not the file. */
export const UPLOAD_PART_BYTES = 4 * 1024 * 1024;

/** One part of a file: parts of one `upload` go in order, each after the answer to the one before. */
export interface IpcFsUploadPart {
	/** The sender's name for the file, unguessable (`crypto.randomUUID()`). */
	upload: string;
	index: number;
	last: boolean;
}

export interface UploadToHostOptions {
	/** Stops the parts not sent yet; the computer drops what it has. */
	signal?: AbortSignal;
	/** The share of the file that has landed, 0 to 1 (only a file sent in parts). */
	onProgress?: (share: number) => void;
}

/** Save a copy of a file the transcript names, read on the computer its tab runs on, where this window picks. */
export interface IpcFsSaveCopyPayload {
	path: string;
	tabId?: string;
}

export interface IpcFsSaveCopyResult {
	ok: boolean;
	/** The person closed the save dialog: nothing written, nothing to say. */
	cancelled?: boolean;
	/** Where the copy went on this computer (absent on a phone, whose browser saves it). */
	savedTo?: string;
	error?: string;
	/** `file_not_found`, `not_a_file`, `file_too_large` (past 1 GiB from a paired host), `unsupported` (an older host past one frame). */
	code?: IpcErrorCode;
}

export interface IpcFsUploadToHostResult {
	ok: boolean;
	/** The file's path on the host, for an `@` mention there; absent after a part that is not the last. */
	path?: string;
	/** The bytes so far, after a part that is not the last. */
	received?: number;
	error?: string;
	/** `disk_full`, `upload_refused` (too many at once), `file_too_large` or `unsupported` (an older host). */
	code?: IpcErrorCode;
}

/**
 * `url` streams the file with range requests until released, from this computer or, part by part, from the paired
 * host the tab runs on. Fails `unsupported` for anything that does not sniff as audio, video or a picture, and
 * `remote_path_native` for a host too old to read a range, whose file the renderer reads with `readBinary` instead.
 */
export type IpcFsMediaStreamResult =
	{ ok: true; url: string; mime: string; size: number } | { ok: false; error: string; code?: IpcErrorCode };

// ============================================================================
// Session Index Types
// ============================================================================

/**
 * Open a session (or a fresh project window) in a new parallel window.
 * `sessionPath` opens that specific session; `cwd` chooses the project for a
 * fresh window. Both optional — omit both for a fresh window in the caller's cwd.
 */
export interface IpcSessionOpenNewWindowPayload {
	sessionPath?: string;
	cwd?: string;
	/** Paired host deviceId the session/cwd lives on; absent = this device. */
	device?: string;
	/**
	 * The row's kind, for a paired host's native session id (no file there to read one from); a stored file's own kind
	 * always wins.
	 */
	kind?: SessionKind;
}

// ============================================================================
// Session Tab Types (in-window parallel sessions, one sidecar per tab)
// ============================================================================

/**
 * Tab chip status: the sidecar's connection status plus a main-synthesized
 * "running" (connection ready + agent run in flight, from the event stream).
 */
export type TabStatus = SidecarStatus | "running";

/**
 * Session kind: "agent" (a session in a project folder) or "chat" (the same
 * full agent outside any project, in the GUI's default workspace). Both run
 * omp's full tool set; the kind only decides where the session is listed.
 */
export type SessionKind = "agent" | "chat";

/**
 * A tab's git-worktree binding (tab × worktree, plan/20). Immutable, set at
 * spawn like `kind` (or, for `worktree.onStart`, before the tab's first
 * session reports ready); main-held so it survives renderer reloads. `name` is
 * the user-facing slug (chip label for untitled tabs), `branch` the created
 * momo/<name> (or omp's wt/<timestamp>) ref, `baseCwd` the repo checkout the
 * worktree forked from, `path` the checkout itself — the one directory the
 * close prompt may remove (the tab's cwd follows session switches).
 */
export interface IpcTabWorktree {
	name: string;
	branch: string;
	baseCwd: string;
	path: string;
	/**
	 * Created by omp's `worktree.onStart` for this tab's fresh session during
	 * this launch (src/main/worktree-lifecycle.ts): closing the tab applies
	 * `worktree.onExit` instead of the close prompt. Never persisted; a restored
	 * tab is an ordinary worktree tab, as stock owns only the worktrees its own
	 * launch created.
	 */
	lifecycle?: true;
}

/**
 * A question omp's per-session worktree lifecycle needs answered
 * (src/main/worktree-lifecycle.ts). `start`: `worktree.onStart` = `ask` for a
 * new tab in `cwd`. `exit`: `worktree.onExit` asks before removing the
 * worktree a closed tab created; the flags are what removing it would lose.
 */
export type IpcWorktreePrompt =
	| { id: string; kind: "start"; cwd: string }
	| {
			id: string;
			kind: "exit";
			path: string;
			branch: string;
			/** Uncommitted or untracked changes. */
			dirty: boolean;
			/** The branch has new commits; it is kept either way. */
			moved: boolean;
			/** HEAD is not the branch tip, so commits only HEAD reaches are lost. */
			offBranch: boolean;
	  };

export interface IpcWorktreePromptAnswer {
	id: string;
	accept: boolean;
}

/** A lifecycle step that ended differently than planned. */
export type IpcWorktreeNotice =
	| { kind: "create-failed"; cwd: string; message: string }
	| { kind: "kept-changed"; path: string }
	/** The tab's omp did not exit in time, so it may still be writing into the worktree. */
	| { kind: "kept-running"; path: string }
	| { kind: "remove-failed"; path: string; message: string };

/**
 * Why a tab's cut-off turn waits for the person instead of going on by itself (turn-resume.ts): `off` Settings ›
 * Continue interrupted work is off, `crash-loop` its omp died three times in five minutes, `failed` its continuation
 * failed three times.
 */
export type IpcCutOff = "off" | "crash-loop" | "failed";

/**
 * A retry main scheduled for a tab's failed turn (turn-resume.ts): when it fires (epoch ms) and which attempt it is;
 * never "of how many", the chain has no end.
 */
export interface IpcScheduledRetry {
	at: number;
	attempt: number;
	/**
	 * The turn waits for a provider's limit: `at` is when the limit is expected gone, and main tries sooner once it
	 * reads the limit lifted. Absent: the backoff retry of a transient failure.
	 */
	limit?: true;
}

/**
 * Stock's auto-retry saga a tab's turn is in (`auto_retry_start` until `auto_retry_end`): its latest attempt. The
 * failed attempt it retries is no outcome while it lasts.
 */
export interface IpcRetrySaga {
	attempt: number;
	maxAttempts: number;
	/** The backoff before the attempt's request. */
	delayMs: number;
	/** The failure the attempt retries. */
	errorMessage: string;
	/** When the attempt's `auto_retry_start` came (epoch ms, the clock of the computer that reports it). */
	startedAt: number;
}

/** The host's omp incarnation and its own count of finished turns, not the proxy's local count. */
export interface HostCloseTurn {
	omp: string;
	turn: number;
}

/** The pool opening, tab entry and finished turn observed by an automatic close. Zero means no turn has finished. */
export interface AutoCloseTurn {
	pool: number;
	entry: number;
	turn: number;
	host?: HostCloseTurn;
}

/** Wire representation of a tab's execution backend (`crates/agent/src/agent/types.rs` `BackendId`). */
export type IpcAgentBackendId =
	| { kind: "omp" }
	| { kind: "provider_cli"; provider: "claude_code" | "codex" | "antigravity" | "generic_pty" }
	| { kind: "direct_api"; provider: "anthropic" | "open_ai" | "google" | "open_router" | "open_ai_compatible" };

/** One tab of a window: its sidecar's cwd, last status, and cached session meta. */
export interface IpcTabInfo {
	/** Opaque snowflake id minted by main at acquire. */
	tabId: string;
	closeTurn?: AutoCloseTurn;
	cwd: string;
	status: TabStatus;
	/** Execution backend bound to this tab; absent defaults to stock OMP. */
	backend?: IpcAgentBackendId;
	/** The host answers child-session reads itself, including on sessions without a bridge. */
	agentControlReview?: true;
	/** Backend-neutral resume handle the core holds for this tab (`ResumeHandle`); Reopen Closed Tab hands it back. */
	resumeHandle?: unknown;
	/** Registered account id currently bound to this tab, when selected via accounts. */
	accountId?: string;
	/** The pool's bound selection, available before a session answers get_state. */
	modelId?: string;
	subProvider?: string;
	/** Present on GET_TABS for the tab main currently routes as active. */
	active?: boolean;
	/** Present on GET_TABS for the one or two tabs whose full stream is visible. */
	visible?: boolean;
	/** Restored split geometry for this visible tab. */
	split?: SplitLayout;
	/** GET_TABS: the remembered (off-screen) split this tab belongs to; one tab per split carries the same geometry. */
	rememberedSplit?: SplitLayout;
	/** GET_TABS: another window owns the tab and this one views it (multi-viewer); closing it here only leaves it. */
	shared?: true;
	/** Authoritative bot id when main acquired this tab as a dedicated bot chat lane. */
	botChatId?: string;
	/** GET_TABS: how many windows besides the owner view the tab; absent when none does. */
	viewerCount?: number;
	/** True while automatic transcript compaction is mutating this session. */
	compacting?: boolean;
	/** Immutable session kind, fixed when the tab's sidecar was spawned. */
	kind: SessionKind;
	/** Disposable untargeted startup tab. Cleared permanently when its first run starts. */
	placeholder?: boolean;
	/**
	 * A new session nobody has written to yet: a fresh tab, or one a `new_session` just reset. It has no sidebar
	 * row until its first run starts (the user's rule: opening a new session creates nothing they did not type).
	 */
	unstarted?: boolean;
	/** Present when the tab was spawned bound to a git worktree. */
	worktree?: IpcTabWorktree;
	/** Authoritative transcript attached to this tab, available before session_info_update; null clears it. */
	sessionPath?: string | null;
	/** Present once the tab's sidecar reported session_info_update. */
	sessionId?: string;
	/** This conversation's provisional CLI id, when the host confirmed it during restore. */
	previousPendingId?: string;
	/** The previous id when the provider continued this same live transcript in a new conversation. */
	continuedFromId?: string;
	/** Null explicitly clears the previous session's cached title. */
	title?: string | null;
	/**
	 * The session's latest automatic title while its title is one the person set (`SessionInfo.autoTitle`'s rule), as
	 * the tab's omp reports it; null clears it (the title became automatic again, another session took the tab).
	 */
	autoTitle?: string | null;
	/** What another session's agent opened the tab for (`agentTaskTitle`); shown until the session has a title. */
	task?: string;
	/** The tab whose agent opened this one (`momo_session_open`); the sidebar nests the session under it. */
	openedBy?: string;
	/** The opener's session file: a relaunch gives every tab a new id, the file is what finds the opener again. */
	openedBySession?: string;
	/** Device owning the opener's file, not the device running this tab. */
	openedByDevice?: string;
	/**
	 * An agent or a rule opened the tab, not the person: `momo_session_open`, a view joined to reach a session another
	 * tab holds (which nests under nobody), a woken or relaunch-revived session, a paired host's kept tab adopted on
	 * link-up. It stays off the top tab strip until the person shows it, like a tab with an opener.
	 */
	agentOpened?: boolean;
	/** Opened for background work. A display hint only, including for ordinary saved chats with no worker role. */
	background?: boolean;
	/** How the tab's last finished run ended; absent while a run is in flight or before the first one ends. */
	lastRun?: IpcTabRunOutcome;
	/** Paired host deviceId the tab's omp runs on; absent = this device. */
	device?: string;
	/** The tab's turn waits for the internet connection and continues once it is back (resume, src/main/turn-resume.ts). */
	awaitingConnection?: boolean;
	/**
	 * With `status` `error`: another live omp still holds the tab's session, and the tab opens it by itself once that
	 * omp lets go. A wait, never shown as a failure (sidebar row, pane header, an opener's child row).
	 */
	sessionHeld?: true;
	/** The tab needs an enabled account before its session can start. */
	needsAccount?: true;
	/**
	 * With `status` `error`, `exited` or `restarting`: why, as the tab's omp (or its paired host) said it, and the restart
	 * attempts so far; with `slow`, the omp's stderr tail. Every window's banner for the tab reads them from here.
	 */
	message?: string;
	restart?: SidecarRestartProgress;
	/** With `status` `starting`: its omp has not answered yet and is still waited for (`SidecarStatusPayload.slow`). */
	slow?: true;
	/** With `status` `starting`: it waits its turn in the start queue (`SidecarStatusPayload.queued`). */
	queued?: true;
	/** A relaunch continues the tab's interrupted work and its turn has not started yet (resume, src/main/turn-resume.ts). */
	resuming?: boolean;
	/**
	 * The tab's cut-off turn waits for the person's Continue or Dismiss instead of going on by itself (resume,
	 * src/main/turn-resume.ts): automatic continuation is off, its omp kept dying, or its continuation kept failing.
	 */
	cutOff?: IpcCutOff;
	/** The tab's failed turn retries by itself at `at` (resume, src/main/turn-resume.ts). */
	scheduledRetry?: IpcScheduledRetry;
	/**
	 * While `status` is `running`: stock's auto-retry saga the turn is in. Rides the status because a tab that was not
	 * shown when the saga started (a background tab, a view that joined later) never heard its `auto_retry_start`.
	 */
	retrySaga?: IpcRetrySaga;
	/**
	 * `status` is `running` only because stock's background work (subagents, async jobs) keeps the session unsettled
	 * after its turn ended (`prompt_result.sessionSettled: false` until `session_settled`): the session cards show the
	 * `background` light, not the turn's. Resume, Stop and the quit guard still read `running`.
	 */
	settling?: true;
	/**
	 * While `status` is `running`: when its turn started (epoch ms, this computer's clock; a paired host's turn is
	 * placed by the host's own elapsed time). The work board's clock for a session another one opened.
	 */
	runningSince?: number;
}

/**
 * Outcome of a finished agent run, from its terminal agent_end (or the failed
 * auto_retry_end closing a retry saga). Rides TAB_STATUS so a background tab,
 * whose full event stream is not forwarded, can still be told apart: done,
 * failed, or aborted.
 */
export interface IpcTabRunOutcome {
	/** Monotonic outcome serial assigned by the pool. */
	id?: number;
	/** The last assistant message's stop reason ("stop", "error", "aborted", …). */
	stopReason: string;
	errorMessage?: string;
	/** The provider may already have started a paid response; automatic recovery must not resend it. */
	retryBlocked?: boolean;
	/**
	 * The start of the last assistant reply's text (at most 4000 characters, sidecar-pool.ts), so
	 * a background tab's completion banner reads its opening prose like a visible tab's does.
	 */
	reply?: string;
}

/** TAB_STATUS push payload — a full tab snapshot from any tab, active or background. */
export type IpcTabStatusPayload = IpcTabInfo;

/** Full sidecar event tagged with the tab that emitted it. The preload drops
 * envelopes from a previously active tab after SET_ACTIVE_TAB resolves. */
export interface IpcActiveTabEnvelope<T> {
	tabId: string;
	payload: T;
}

/** Spawn a tab bound to the calling window. Defaults: caller's cwd, fresh session. */
export interface IpcSpawnTabPayload {
	/** A fresh local background chat for this isolated OMP profile. The core selects its model. */
	ompSignInAccountId?: string;
	/** The id the window already shows the tab under (16 lowercase hex digits); a taken one gets another in the answer. */
	tabId?: string;
	workerRoute?: WorkerRoute;
	role?: OrchestrationRoleKey;
	/** Ask the host for Home. Keep the rotation flag for older hosts. */
	botHome?: { id: string; rotate: false };
	cwd?: string;
	sessionPath?: string;
	/** Session kind for the new tab; omitted = "agent". Immutable once spawned.
	 * A chat tab always runs in the default workspace (its `cwd` is ignored). */
	kind?: SessionKind;
	/** Spawn a full agent in the GUI-owned default Work workspace. */
	defaultWorkspace?: boolean;
	/** The empty start tab (`IpcTabInfo.placeholder`); only without `sessionPath`. */
	placeholder?: boolean;
	/**
	 * Worktree binding minted by a prior worktree_create RPC: cwd is the
	 * worktree path and the tab carries the binding for chip rendering and
	 * the close-time cleanup prompt.
	 */
	worktree?: IpcTabWorktree;
	/** Paired host deviceId to run the tab on; absent = this device. */
	device?: string;
	/** What another session's agent opened the tab for (`IpcTabInfo.task`): set before any window hears of the tab. */
	task?: string;
	/** Optional execution backend for the new tab; omitted defaults to the saved preference / OMP. */
	backend?: IpcAgentBackendId;
	/**
	 * The closed tab's resume handle (`IpcTabInfo.resumeHandle`), with its `backend`: a non-OMP session reopens on its
	 * own conversation or journal (an Antigravity tab whose first message never reached agy has only a Momo journal id).
	 */
	resumeHandle?: unknown;
	/**
	 * A stored session whose folder is gone and was saved by disk care: restore that worktree first, then open the
	 * session in it (the Restore a `folder-missing` refusal offers).
	 */
	restoreSaved?: true;
	/**
	 * Keep this session off the desktop strip until the person shows it (`IpcTabInfo.background`).
	 * Also used for the session that runs an OMP account's sign-in while the add-account dialog is open.
	 */
	background?: true;
}

/** A worktree disk care saved before removing it (`SavedWorktree`), as a `folder-missing` refusal names it. */
export interface IpcSavedFolder {
	id: string;
	branch: string | null;
	removedAt: number;
}

/** Owner of a session file: the tab (and its window) currently attached to it. */
export interface IpcSessionOwner {
	tabId: string;
	/** Owner window's webContents.id. */
	winId: number;
	/**
	 * A paired device's tab on this computer runs the session (no window here owns it; `tabId` is that tab's
	 * resume id, `winId` 0): opening it here (`tabs.spawn`) views that tab instead of switching onto the file.
	 */
	hosted?: true;
}

export interface IpcSpawnTabResult {
	/**
	 * Minted tab id. Null when the requested sessionPath is already attached
	 * to a tab — the renderer switches to/focuses the owner instead of
	 * spawning a second sidecar for the same file (F-OWN).
	 */
	tabId: string | null;
	/** The Home resolved on its owning host, including when its working folder is missing. */
	sessionPath?: string;
	/** Resolved cwd when main selected the default workspace (Work or chat tab). */
	cwd?: string;
	/** Present iff tabId is null: the tab/window owning the requested sessionPath. */
	ownerTabId?: string;
	ownerWinId?: number;
	/**
	 * Why the spawn was refused (tabId null). `owned` = the session file is
	 * already attached elsewhere (F-OWN); `kind-mismatch` = the requested kind
	 * disagrees with the target session file's stamped kind; `folder-missing` =
	 * the folder the session file records (`folder`) no longer exists.
	 */
	refusal?: "owned" | "kind-mismatch" | "folder-missing" | "bot-chat-occupied";
	/** With `folder-missing`: the folder the session belongs in. */
	folder?: string;
	/** With `folder-missing`: disk care saved that folder before removing it; `restoreSaved` puts it back. */
	saved?: IpcSavedFolder;
	/** The session was already open in another window's tab, and this window now views that tab (`tabId`). */
	attached?: true;
	/** With `attached`: this open made the window's view, which an open called off meanwhile lets go of again. */
	joined?: true;
}

export interface IpcFileEditReportPayload {
	/** The tab whose Files editor holds unsaved edits; null when no editor does. */
	dirtyTabId: string | null;
}

export interface IpcSetTabViewPayload {
	focusedTabId: string;
	visibleTabIds: string[];
	split?: SplitLayout;
	/**
	 * Splits remembered but not on screen. Absent = main keeps what it has
	 * (a plain focus switch); present (even empty) replaces it.
	 */
	rememberedSplits?: SplitLayout[];
}

export interface IpcSidecarRestartPayload {
	/** Omitted for manual active-tab restarts; plugin activation always supplies the origin tab. */
	tabId?: string;
	sessionPath?: string;
}

export interface SessionInfo {
	ownerDeviceId?: string;
	sessionRef?: string;
	ownerStatus?: string;
	liveRef?: string;
	ownerTabId?: string;
	viewPath?: string;
	backendKind?: string;
	catalogHistory?: boolean;
	historyOnly?: boolean;
	botChatId?: string;
	botId?: string;
	isBot?: boolean;
	path: string;
	id: string;
	title: string | null;
	/**
	 * The session's latest automatic title, present only while `title` is one the person set and the automatic one
	 * differs from it (the bridge keeps generating automatic titles after a rename, journaled as `momo.auto-title`;
	 * `auto-title-core.ts` `shownAutoTitle`). Every surface shows `<title> · <autoTitle>` then.
	 */
	autoTitle?: string;
	cwd: string;
	created: string;
	/**
	 * When the session last did something: its newest conversation message's time, else the file's mtime.
	 * Relaunch records alone do not change it.
	 */
	modified: string;
	messageCount: number;
	size: number;
	status: "complete" | "interrupted" | "aborted" | "error" | "pending" | "unknown";
	/** Session kind read from the file header; absent = agent (legacy sessions). */
	kind?: "chat";
	firstMessage: string;
	/** Stock's `parentSessionPath`: the session this one was forked from (its file path, or its id). */
	parentSessionPath?: string;
	/** Paired host deviceId the session file lives on; absent = this device. */
	device?: string;
	/**
	 * The paired device the session's first prompt came from (its agent opened the session on this computer); absent
	 * when it was typed here. Read by the stock helper only for a first prompt that is an agent brief.
	 */
	promptOriginDevice?: string;
	/**
	 * The opening session's path on this computer. A local row can name the opener of a person-closed child.
	 * A paired host also supplies openers from its tabs and closed-child records; `null` means it knows none.
	 * Older hosts omit this field.
	 */
	openedBySession?: string | null;
	/** Display only: a held tab's local parent recovered on restore, or null when none was recovered. */
	restoredFamily?: string | null;
	/** Display evidence only: this saved child was closed by the person, not held or active again since. */
	personClosedChild?: true;
	/** Owner's latest close record confirms a delivered, successful worker with no later edits. */
	autoClosedChild?: boolean;
	/**
	 * A paired host's row of a session an agent opened there whose last turn failed, or whose finished work has not
	 * landed, as that host's review list says (`reviewUnmerged`): a device viewing the host lists it as the host does,
	 * though no tab of the device holds its opener. Absent when neither, and from an older host.
	 */
	childProblem?: "failed" | "unmerged";
	/**
	 * A paired host's row that a tab on that host holds (one of its windows', or one it runs for a device): the host's
	 * own sidebar keeps such a session a row whatever its family says, so a viewing device does too. Absent otherwise,
	 * and from an older host.
	 */
	heldOnHost?: true;
}

/** One process a session's tab started (or its omp), as the All sessions page's Resources view lists it. */
export interface SessionUseProcess {
	pid: number;
	name: string;
	/** Resident bytes. */
	bytes: number;
	/** When it started (ms since the epoch); the person's Stop names it with the pid. */
	startedMs?: number;
	/** The session's omp itself, which has no Stop. */
	omp: boolean;
}

/** What one live session holds on this computer (`RESOURCES_READ`, `SessionProcesses.use`). */
export interface SessionUse {
	/** Its tab's omp now: what the person's Stop and Give back name the session by. */
	ompPid?: number;
	/** Its tab here, and whether that tab may give its omp back now (quiet, nothing it started still runs). */
	tabId?: string;
	quiet?: boolean;
	cwd: string;
	sessionPath?: string;
	/** The paired device this computer runs it for. */
	device?: string;
	bytes: number;
	processes: SessionUseProcess[];
}

/** One process of a workspace read (`procs.workspaceFootprints`). */
export interface ResourceProcess {
	cpuPercent?: number | null;
	pid: number;
	ppid: number;
	name: string;
	bytes: number;
	cpuMs?: number;
	startedMs?: number;
	/** The session's omp itself. */
	omp: boolean;
	/** A stock shared worker (or under one). */
	stock?: boolean;
}

/** One live session of a workspace read: its processes' total, the largest of them, and its last readings. */
export interface ResourceSession {
	rootOnly?: boolean;
	/** Its tab runs no turn now (`SidecarPool.memoryTabs`): only then can its agent be given back. */
	quiet?: boolean;
	cpuPercent?: number | null;
	backend?: IpcAgentBackendId | null;
	botId?: string | null;
	tag: string;
	tabId?: string;
	sessionPath?: string;
	cwd?: string;
	label?: string;
	ompPid?: number;
	totalBytes: number;
	ompBytes: number;
	childrenBytes: number;
	stockWorkerBytes: number;
	totalCpuMs: number;
	processCount: number;
	childCount: number;
	stockWorkerCount: number;
	hasBlockingChildren: boolean;
	overBudget: boolean;
	topProcesses: ResourceProcess[];
	/** Bytes at each of the last reads, oldest first (an in-memory ring in the core). */
	history: number[];
}

/** A workspace (a worktree or project folder) and the sessions whose cwd it holds. */
export interface ResourceWorkspace {
	terminals?: number[];
	cpuPercent?: number | null;
	botId?: string | null;
	path: string;
	name: string;
	repo?: string;
	repoName?: string;
	/** Named by this computer's projects or worktrees; false: a session's cwd in none of them. */
	known: boolean;
	bytes: number;
	cpuMs: number;
	processCount: number;
	sessions: ResourceSession[];
	history: number[];
}

/** `RESOURCES_READ` with `"workspaces"`: what this computer's sessions, the app and closed sessions hold now. */
export interface ResourcePty {
	id: string;
	incarnation: string;
	ownerLabel?: string | null;
	workspace?: string | null;
	owner: string;
	session: string | null;
	pid: number;
	title: string;
	shell: string;
	cwd: string;
	attached: boolean;
	cpuPercent: number | null;
	bytes: number;
}
export interface ResourceUsage {
	/** This computer's physical RAM; null when the OS reading failed. */
	systemBytes: number | null;
	/**
	 * The machine's memory not in use (the summary bar's free part): its total less what its own monitor counts in use,
	 * never more than the total less `totalBytes`. Null when unknown.
	 */
	availableBytes?: number | null;
	/** The machine's logical processors: a `cpuPercent` is of one; absent from an older host. */
	cpuCores?: number | null;
	agentBytes: number;
	terminalBytes: number;
	ptys: ResourcePty[];
	groups: Array<{
		key: string;
		name: string;
		bots: boolean;
		cpuPercent: number | null;
		bytes: number;
		workspaces: number[];
	}>;

	sampledAtMs: number;
	totalBytes: number;
	workspaces: ResourceWorkspace[];
	/** The app's own processes: the shell or main and what it started that carries no session's tag. */
	app: {
		cpuPercent?: number | null;
		pid?: number;
		bytes: number;
		processCount: number;
		topProcesses: ResourceProcess[];
		history: number[];
	};
	/** Processes carrying a tag no live session holds: what closed sessions left running. */
	closed: {
		cpuPercent?: number | null;
		bytes: number;
		processCount: number;
		groups: Array<{
			tag: string;
			totalBytes: number;
			totalCpuMs: number;
			processCount: number;
			topProcesses: ResourceProcess[];
		}>;
		history: number[];
	};
	history: number[];
	/** The core's scan and attribution time. */
	ms: number;
}

/**
 * `RESOURCES_READ`'s view for one computer at a glance: this computer's, or with `device` a paired host's
 * (`host.resources.get`). `detail` adds the whole reading (the computer whose list the popover shows).
 */
export interface ResourcesMachineView {
	machine: true;
	device?: string;
	detail?: boolean;
}

/** One computer's resources now (`shared/machine-resources.ts`): the Resources popover's row per computer. */
export interface MachineResources {
	sampledAtMs: number;
	/** Momo's processor use; null before two readings exist. */
	cpuPercent: number | null;
	/** What Momo's processes hold (the app, its agents and its terminals). */
	momoBytes: number;
	/** The computer's physical RAM; null when its OS reading failed. */
	systemBytes: number | null;
	/** Its memory not in use; null when unknown. */
	availableBytes: number | null;
	/** Its logical processors; null from an older host. */
	cpuCores: number | null;
	/** Its live sessions. */
	sessions: number;
	/** The whole reading, when asked with `detail`. */
	usage?: ResourceUsage;
}

export type SpaceStatus = "ok" | "missing" | "permission-denied" | "unavailable" | "error";

/** One top-level entry of a worktree (`Other` folds the rest past 48). */
export interface SpaceItem {
	name: string;
	path: string;
	kind: "directory" | "file" | "symlink" | "other";
	sizeBytes: number;
}

/** One worktree measured (`disk.spaceScan`). */
export interface SpaceWorktree {
	id: string;
	path: string;
	repo?: string;
	repoName?: string;
	name?: string;
	branch?: string;
	/** A main checkout or plain folder: never reclaimable. */
	main: boolean;
	status: SpaceStatus;
	error?: string;
	scannedAt: number;
	sizeBytes: number;
	/** What removing it would free: its size, 0 for a main checkout. */
	reclaimableBytes: number;
	skippedEntryCount: number;
	topLevelItems: SpaceItem[];
	omittedTopLevelItemCount: number;
	omittedTopLevelSizeBytes: number;
	ms: number;
}

export interface SpaceRepo {
	repo: string;
	name: string;
	worktreeCount: number;
	scannedWorktreeCount: number;
	unavailableWorktreeCount: number;
	totalBytes: number;
	reclaimableBytes: number;
}

export interface SpaceAnalysis {
	scannedAt: number;
	totalBytes: number;
	reclaimableBytes: number;
	worktreeCount: number;
	scannedWorktreeCount: number;
	unavailableWorktreeCount: number;
	repos: SpaceRepo[];
	worktrees: SpaceWorktree[];
	ms: number;
}

/** The agents' own history on this computer (`disk.historyUsage`). */
export interface HistoryUsage {
	measuredAt: number;
	totalBytes: number;
	rows: Array<{
		source: "omp" | "direct-api" | "claude" | "codex" | "gemini";
		paths: string[];
		status: "ok" | "missing";
		bytes: number;
	}>;
	ms: number;
}

/** What `space.json` keeps: the last measurement. */
export interface SpaceSnapshot {
	version: number;
	analysis: SpaceAnalysis;
	history?: HistoryUsage;
}

/** What keeps a workspace (`disk.cleanupScan`): Orca's sixteen protections by their names, then Momo's four. */
export type CleanupBlocker =
	| "main-worktree"
	| "folder-repo"
	| "pinned"
	| "active-workspace"
	| "running-terminal"
	| "terminal-liveness-unknown"
	| "dirty-editor-buffer"
	| "recent-visible-context"
	| "live-agent"
	| "host-disconnected"
	| "git-status-error"
	| "dirty-files"
	| "ignored-files"
	| "unpushed-commits"
	| "unknown-base"
	| "dismissed"
	| "open-tab"
	| "process-inside"
	| "operation-in-progress"
	| "locked"
	| "submodules"
	| "process-unknown"
	| "sessions-unknown"
	| "archive-hook"
	| "saved-ref";

/** Who a workspace is, read in one go (`disk/removal.rs` `Identity`): a removal refuses anything else. */
export interface RemovalIdentity {
	path: string;
	primary: string;
	admin: string;
	head: string;
	branch?: string;
	tip?: string;
}

/** One file of the work a removal would lose, as the person saw it (`Mark`). */
export interface RemovalMark {
	path: string;
	size?: number;
	modifiedMs?: number;
	/** A folder git lists as one entry (a repository cloned inside): every file under it, hashed (`folder_digest`). */
	digest?: string;
	/** What the index holds for it (`<mode> <blob> <stage>`): a staged draft changed on its own changes it. */
	staged?: string;
}

/** The work a removal would lose, read now (`disk/removal.rs` `Work`). */
export interface RemovalWork {
	dirty: RemovalMark[];
	ignored: RemovalMark[];
	ignoredComplete: boolean;
	commits: string[];
	submodules: boolean;
	operation?: string;
	locked: boolean;
}

/** One workspace as the cleanup scan reads it: why it could go and everything that keeps it. */
export interface CleanupCandidate {
	path: string;
	repo?: string;
	repoName?: string;
	branch?: string;
	main: boolean;
	reasons: Array<"merged" | "unchanged">;
	blockers: CleanupBlocker[];
	removable: boolean;
	dirtyFileCount: number;
	unpushedCount?: number;
	atRiskFiles: string[];
	atRiskCount: number;
	/** Whether this computer can tell which programs work in a folder (not on Windows). */
	processesKnown: boolean;
}

export interface CleanupScan {
	scannedAt: number;
	candidates: CleanupCandidate[];
	ms: number;
}

/** `RESOURCES_READ`'s view for the cleanup scan, with what this window knows. */
export interface ResourcesCleanupView {
	cleanup: true;
	/** Folders of the tabs this window shows. */
	visible?: string[];
	/** Folders whose files this window's editor holds unsaved. */
	dirtyEditors?: string[];
	/** Keep a workspace holding ignored files no tool makes again (on unless the person turns it off). */
	keepIgnored?: boolean;
}

/** The person's manual actions (`RESOURCES_ACT`), each behind its confirm. */
export type ResourcesAction =
	| {
			kind: "remove";
			path: string;
			visible?: string[];
			dirtyEditors?: string[];
			keepIgnored?: boolean;
			/** The protections the person approved deleting past (`NEEDS_FORCE_APPROVAL`) in the second confirm. */
			approved?: CleanupBlocker[];
			/** Exactly the work the second confirm listed: the removal goes only while that is all there is. */
			approvedWork?: RemovalWork;
			/** Who the workspace was when that work was read: one that changed since (another branch) is kept. */
			approvedIdentity?: RemovalIdentity;
	  }
	| { kind: "sleep"; path: string }
	| { kind: "endSession"; tag: string; picked: boolean; ompPid?: number }
	| { kind: "closePty"; id: string; incarnation: string }
	| { kind: "endAll" }
	| { kind: "dismiss"; path: string; dismissed: boolean }
	| AutoCleanupAction;

/** What an action did. */
export type ResourcesActionResult =
	| { kind: "ptyClosed" }
	| { kind: "removed"; path: string; branch: string | null; branchDeleted: boolean }
	/** A cleanup setting changed or Run rules now ran: the report after it. */
	| { kind: "autoCleanup"; report: AutoCleanupReport }
	| {
			kind: "kept";
			path: string;
			blockers: CleanupBlocker[];
			reason?: string;
			/** Removable once the person approves these in a second confirm. */
			needsApproval?: CleanupBlocker[];
			/** The exact work the second confirm lists and approves (files, commits). */
			work?: RemovalWork;
			/** Who the workspace was when `work` was read: the second confirm sends it back. */
			identity?: RemovalIdentity;
			/** The branch stays when it goes (so its commits are kept). */
			branchKept?: boolean;
	  }
	| {
			kind: "slept";
			slept: Array<{ tabId: string; label: string }>;
			kept: Array<{ tabId: string; label: string; reason: string }>;
	  }
	| {
			kind: "ended";
			ended: Array<{ pid: number; name: string; bytes: number; forced: boolean }>;
			left: Array<{ pid: number; name: string }>;
	  }
	| { kind: "dismissed"; path: string; dismissed: boolean }
	| { kind: "failed"; message: string };

/** `RESOURCES_READ`'s view for disk space: the kept measurement, and with `scan` a new one started. */
export interface ResourcesSpaceView {
	space: true;
	scan?: boolean;
}

/** `RESOURCES_READ` with a `ResourcesSpaceView`: the kept measurement and whether one runs now. */
export interface SpaceState {
	snapshot: SpaceSnapshot | null;
	scanning: boolean;
	/** The last measurement failed with this. */
	error?: string;
}

// ============================================================================
// Remote Devices Types
// ============================================================================

/** Link state of a paired host (A role). */
export type RemoteLinkState = "connecting" | "online" | "offline";

/** A paired host this device can run sessions on. */
export interface HostView {
	deviceId: string;
	name: string;
	state: RemoteLinkState;
	/** From the host's hello (`process.platform`); absent until the first connection. */
	platform?: string;
	/** Host home directory (folder picker start); absent until the first connection. */
	home?: string;
	/** The host's Momo version, from its hello; absent while it is not connected. */
	appVersion?: string;
	/**
	 * The host's own Mobile web address while it serves phones (`https://<MagicDNS name>:<port>`): a phone viewing this
	 * computer's page can go to the host's page directly. Only while connected, from a host that answers it.
	 */
	webUrl?: string;
	/**
	 * The tabs the host's windows hold on a paired device that a session of the host opened (`host.remoteOpened`): its
	 * section nests each under its opener as the host's own window does. `here` marks one that runs on this computer.
	 * Only while connected, from a host that pushes it.
	 */
	remoteOpened?: RemoteOpenedTab[];
}

/** `sessions.tail`: the names a tab may hold the conversation read by (its file or journal, its native id), and its rows. */
export interface IpcStoredTail {
	sessionPaths: string[];
	messages: AgentMessage[];
}

/** `sessions.delete`: every name the deleted conversation went by (its file or journal, its native ids). */
export interface IpcSessionDeleted {
	sessionPaths: string[];
}

/**
 * The `sessions:changed` push: whose session list changed. `device` absent = this computer's own; a paired host's id
 * otherwise. Each list reads again only for its own machine: both computers of a pair write their journals all the
 * time, and a change of one made every list on the other re-read too (a device asked its host for the list 21 times
 * a minute while only its own sessions ran).
 */
export interface IpcSessionsChanged {
	device?: string;
	/** What changed (`session-list-delta.ts`): a feed holding `list.base` applies it; any other reads the list again. */
	list?: SessionListDelta;
}

/** The `sessions:links-changed` push: whose links changed, absent for this computer's own. */
export interface IpcSessionLinksChanged {
	device?: string;
}

export interface IpcSessionLinksPayload {
	command: SessionLinksCommand;
	/** The paired host whose session it is; absent for this computer's. */
	device?: string;
}

/**
 * A tab of a computer's window that runs on a paired device (`device`) and that a session of that computer opened
 * (`momo_session_open {device}`), as the computer's other views see it: the facts the window holding it draws its
 * family row from (`remoteOpenedChildren` and the host row rule), without the tab.
 */
export interface RemoteOpenedTab {
	tabId: string;
	/** The paired device it runs on. */
	device: string;
	/** The tab runs on the computer that reads this (a paired device's view of the host that opened it). */
	here?: true;
	sessionPath: string;
	cwd: string;
	kind: SessionKind;
	/** The opener's session file: its tab's current one while that tab is open, else the one recorded. */
	openedBySession: string;
	status: TabStatus;
	title?: string;
	task?: string;
	compacting?: boolean;
	worktree?: IpcTabWorktree;
	lastRun?: IpcTabRunOutcome;
}

/** A device that uses this computer (B role); recorded the first time Tailscale let it in. */
export interface PeerView {
	deviceId: string;
	name: string;
	/** The Tailscale login of the node it connects from; null for a device paired by code and not seen since. */
	login: string | null;
	online: boolean;
	/** The Momo version of its live connection; null while it is not connected. */
	appVersion: string | null;
	/** Epoch ms of the last live connection; null when it never connected after pairing. */
	lastSeenAt: number | null;
	/** Daily limits on this computer's models for the device; empty = unlimited. */
	limits: PeerLimits;
	/** What the device used today (local date). */
	usage: PeerUsageView;
}

/** Per-device daily model-use limits on a host (D65). An absent field has no limit. */
export interface PeerLimits {
	/** Model requests: prompts, steers, follow-ups, compactions, retries… */
	requestsPerDay?: number;
	tokensPerDay?: number;
}

export interface PeerUsageView {
	requests: number;
	tokens: number;
}

/** Where sharing stands on this computer's Tailscale side. */
export type RemoteTailnetPhase = "not-installed" | "not-running" | "needs-login" | "ready";

/** Host role of this computer. `port` is null while not listening. */
export interface RemoteHostState {
	enabled: boolean;
	name: string;
	port: number | null;
	/** `ip:port` tailnet addresses it listens on. */
	addresses: string[];
	/** Every port it may use is taken by another program: it listens nowhere until one is free. */
	listenError: { code: "port_in_use"; ports: number[] } | null;
	peers: PeerView[];
	/** General's "keep awake" switch (`KEEP_AWAKE_WORKING_PREF`, default on) also keeps it awake while a device uses it. */
	keepAwake: boolean;
	/** The sleep blocker is held now: a device uses this computer, or did within the last minute. */
	keepingAwake: boolean;
	/** Names of devices connected now or with a turn still running here. */
	usedBy: string[];
}

export interface RemoteState {
	/** This computer's Tailscale: sharing in either direction needs it up and signed in. */
	tailnet: RemoteTailnetPhase;
	host: RemoteHostState;
	hosts: HostView[];
	/** Ranked sections on this sidebar only; `local` means its serving computer. */
	deviceSectionOrder?: string[];
	/** Computers paired by code with an older release that could not be found on the tailnet and were forgotten. */
	forgotten: string[];
	/** This computer's Momo version, beside which each connected computer's reads as older or newer. */
	appVersion?: string;
}

/** A computer of the tailnet, as this device sees it (Settings › Devices & connections). */
export interface TailnetComputer {
	/** Tailscale stable node ID. */
	nodeId: string;
	/** The host's own name once it answered, else the node's. */
	name: string;
	/** The node's Tailscale login; null for a tagged node. */
	login: string | null;
	/**
	 * - `available`: Momo shares it and lets this device in;
	 * - `refused`: Momo shares it but refuses this device (`refusal` says why);
	 * - `absent`: nothing answers (Momo not running or not shared, or the node is offline).
	 */
	state: "available" | "refused" | "absent";
	/** `not_allowed`, `blocked`, `key_mismatch`… (protocol.ts `REFUSAL_CODES`). */
	refusal: string | null;
	/** The host's device id once it answered. */
	deviceId: string | null;
	/** This device already uses it (it is one of `RemoteState.hosts`). */
	connected: boolean;
}

export interface RemoteDirEntry {
	name: string;
	/** Absolute path on the host. */
	path: string;
}

/** One directory level of a host's disk (remote folder picker). */
export interface RemoteDirListing {
	/** Absolute path listed (the host's home when none was asked). */
	path: string;
	/** Parent directory; null at a filesystem root. */
	parent: string | null;
	/** Subdirectories, sorted by name (only those matching the asked name filter). */
	entries: RemoteDirEntry[];
	/** More subdirectories matched than `entries` holds (the host's per-level bound); a filter narrows them. */
	truncated?: boolean;
}

// ============================================================================
// Preload API Shape (what window.omp exposes)
// ============================================================================

export interface LogBatch {
	lines: string[];
	nextSequence: number;
}

/** Versions/environment: the feedback dialog attaches them to bug reports; Settings shows the device language. */
export interface SystemInfo {
	appVersion: string;
	platform: string;
	arch: string;
	/** Device language subtag (`ko`, `zh-Hant`) the agent replies in on `auto` (src/shared/reply-language.ts); null when unknown. */
	deviceLanguage: string | null;
	osRelease: string;
	electron: string;
	chrome: string;
	node: string;
}

export interface WslProjectHost {
	selected: string | null;
	distributions: Array<{ id: string; name: string; version: number; isDefault: boolean }>;
}

export interface NativeWindowState {
	maximized: boolean;
	fullscreen: boolean;
}

export interface NativeWindowChrome {
	getState(): Promise<NativeWindowState>;
	onStateChanged(listener: (state: NativeWindowState) => void): () => void;
	minimize(): Promise<void>;
	toggleMaximize(): Promise<void>;
	close(): Promise<void>;
	showMenu(x: number, y: number): Promise<void>;
}

export interface OmpApi {
	terminal: TerminalApi;
	/** The Files panel's notebook kernels (unit 5; src/shared/notebook-types.ts). */
	notebook: NotebookApi;
	preview: PreviewApi;
	/** Scheduled `omp -p` runs on this machine (Settings › Schedules). */
	schedules: SchedulesApi;
	/** This computer's bots and their items (a bot's tab; src/shared/bots.ts). */
	bots: BotsApi;
	/** Bots' Slack apps for their connectors (a bot's page › Connectors); tokens go one way. */
	botConnectors: BotConnectorsApi;
	/** This computer's mail accounts for email routines (Settings › Schedules › Email accounts); passwords go one way. */
	mailAccounts: MailAccountsApi;
	/** This computer's Linear and Jira connections and their work items (Agents › GitHub's source bar); tokens go one way. */
	trackers: TrackersApi;
	/** Where this computer transcribes dictation (Settings › Dictation); the service's key goes one way. */
	transcriptionTarget: TranscriptionTargetApi;
	/** The sidebar's project list of this computer or a paired host (src/main/sidebar-projects.ts). */
	sidebarProjects: SidebarProjectsApi;
	/** This computer's local profiles and moving a project between them (src/shared/profiles.ts); never a paired page's. */
	profiles: ProfilesApi;
	/** This computer's local VM recipes and the VMs they own (src/shared/ephemeral-vms.ts); never a paired page's. */
	vms: VmsApi;
	wslHost: {
		get(cwd: string): Promise<WslProjectHost>;
		set(cwd: string, id: string | null): Promise<void>;
	};
	/** Momo's own ssh on this computer: port forwards, port watch, agent state, prompts (Settings › SSH). */
	sshTools: SshToolsApi;
	/** Mobile web over Tailscale: the switch and its state, the paired phones, pairing (Settings › Mobile web). */
	mobileWeb: MobileWebApi;
	runtime: {
		/** Best-effort fire-and-forget reporting so fatal render paths never wait on IPC. */
		report(error: RuntimeErrorReport): void;
		logPath(): Promise<string>;
		/**
		 * The latest omp log lines. `follow: true` also sends this window the live lines (`onLogBatch`) from now on,
		 * `follow: false` stops them and answers an empty batch.
		 */
		logSnapshot(options?: { follow?: boolean }): Promise<LogBatch>;
		/** Last `maxLines` runtime-error lines for the feedback dialog's opt-in diagnostics. */
		logTail(maxLines: number): Promise<string[]>;
		/** The redacted diagnostics text Settings › Updates & about previews and copies: versions, machine setup, last runtime-log lines. */
		diagnostics(): Promise<string>;
		/** Records a launch timing mark once (src/shared/startup-timing.ts). */
		startupMark(mark: StartupMark): void;
	};
	app: {
		/**
		 * Quit the whole app through the main-process guard, which confirms while
		 * any session is still working. `window.close()` is NOT a quit: it only
		 * shuts the focused window and leaves the rest of the session behind.
		 */
		quit(): void;
		/**
		 * "Remove Momo from this computer": the running-work guard asks first (null: kept working, nothing removed);
		 * then the launchers go, the app leaves as its platform allows, and it quits.
		 */
		removeFromComputer(): Promise<IpcRemoveFromComputerResult | null>;
	};
	rpc: SessionRpcClient & {
		commandForTab(tabId: string, cmd: RpcCommand, timeoutMs?: number): Promise<RpcResponse>;
	};
	events: {
		onBatch(callback: (events: AgentSessionEvent[]) => void): () => void;
		onTabStatus(callback: (payload: IpcTabStatusPayload) => void): () => void;
		/**
		 * `resent`: a paired host's re-attach sent the request again (`IpcExtensionUiPayload.resent`).
		 * `answeredElsewhere`: a synthetic `cancel` — another window that shows the tab answered first.
		 */
		onExtensionUi(
			callback: (
				request: ExtensionUIRequest,
				tabId: string,
				signIn?: IpcSignIn,
				resent?: boolean,
				answeredElsewhere?: boolean,
			) => void,
		): () => void;
		/** A tab's provider sign-in finished while a reloaded page was showing it (`IpcSignIn.active`). */
		onSignInEnded(callback: (payload: IpcSignInEndedPayload) => void): () => void;
		/** This computer's stand-in for a paired host tab's sign-in callback changed (`IpcSignInRelay`). */
		onSignInRelay(callback: (payload: IpcSignInRelayPayload) => void): () => void;
		onLiveFrame(callback: (frame: RpcLiveFrame) => void): () => void;
		onBtwFrame(callback: (frame: RpcBtwFrame) => void): () => void;
		onConfigUpdate(callback: (payload: ConfigUpdateFrame) => void): () => void;
		onWorktreeWait(callback: (frame: WorktreeWaitFrame) => void): () => void;
		/** Full-stream variants keep the originating visible tab id. */
		onTabBatch(callback: (events: AgentSessionEvent[], tabId: string) => void): () => void;
		onTabSidecarStatus(callback: (status: IpcSidecarStatusPayload, tabId: string) => void): () => void;
		/** Called once per frame; a batch's frames are delivered in one task (one React commit). */
		onTabSubagentFrame(callback: (frame: SubagentFrame, tabId: string) => void): () => void;
		onTabModelCatalogUpdate(callback: (frame: ModelCatalogUpdateFrame, tabId: string) => void): () => void;
		onTabCommandsUpdate(callback: (commands: AvailableCommand[], tabId: string) => void): () => void;
		onTabConfigUpdate(callback: (payload: ConfigUpdateFrame, tabId: string) => void): () => void;
		onTabPromptResult(callback: (frame: PromptResultFrame, tabId: string) => void): () => void;
		onTabCommandOutput(callback: (frame: CommandOutputFrame, tabId: string) => void): () => void;
		onTabSessionInfoUpdate(callback: (frame: SessionInfoUpdateFrame, tabId: string) => void): () => void;
		onTabExtensionError(callback: (frame: ExtensionErrorFrame, tabId: string) => void): () => void;
		/** A machine's session list changed: this computer's (`device` absent) or a paired host's. */
		onSessionsChanged(callback: (change: IpcSessionsChanged) => void): () => void;
		/** One computer's session summaries changed: this computer's (`device` absent) or a paired host's. */
		onSummariesChanged(callback: (change: SummariesChanged) => void): () => void;
		/** The tabs this computer's sessions opened on paired devices changed (the whole list, `REMOTE_OPENED_TABS`). */
		onRemoteOpenedChanged(callback: (tabs: RemoteOpenedTab[]) => void): () => void;
		onRemoteAccountsChanged(callback: (change: { device: string }) => void): () => void;
		/** The session files this computer's windows' tabs hold changed (the whole list, `SESSIONS_HELD`). */
		onHeldSessionsChanged(callback: (files: string[]) => void): () => void;
		/** A computer's session links changed (`SESSION_LINKS_CHANGED`): read that computer's again. */
		onSessionLinksChanged(callback: (change: IpcSessionLinksChanged) => void): () => void;
		onLogBatch(callback: (batch: LogBatch) => void): () => void;
		onMenuAction(callback: (action: MenuAction) => void): () => void;
		onDeepLink(callback: (link: DeepLinkPayload) => void): () => void;
		onUpdaterStatus(callback: (status: UpdateStatus) => void): () => void;
		/** Fires when gui-bridge compatibility warnings are pending; take them with `bridgeHealth.take()`. */
		onBridgeHealth(callback: () => void): () => void;
		/** Fires with the files main could not save for lack of space; an empty list means all are saved. */
		onDiskFull(callback: (state: DiskFullState) => void): () => void;
		/** The window's tab list changed because another window joined or left one of its tabs, or closed it. */
		onTabListChanged(callback: (payload: IpcTabListChangedPayload) => void): () => void;
		/** The calling agent asks this window to show (or, once the person approved it, close) a session's tab. */
		onAgentControlView(callback: (event: AgentControlViewEvent) => void): () => void;
		/** What an agent's `momo_app` call changed or asked the window to show (settings applied live, a panel, a toast with undo). */
		onAgentControlApp(callback: (event: AgentAppEvent) => void): () => void;
		/** The agent's review queue changed: every session this window's tab opened, for its work board. */
		onAgentControlReview(callback: (event: AgentReviewEvent) => void): () => void;
	};
	updater: {
		check(): Promise<UpdateStatus>;
		download(): Promise<UpdateStatus>;
		apply(): Promise<void>;
		/** "Later" on the automatic-install notice. */
		postpone(): Promise<void>;
		/** How this copy installs updates; `manual` (read-only location) cannot auto-install. */
		installMode(): Promise<UpdateInstallMode>;
		getStatus(): Promise<UpdateStatus>;
		version(): Promise<string>;
		authInfo(): Promise<UpdateAuthInfo>;
		testAuth(token?: string): Promise<UpdateAuthTestResult>;
		saveAuth(token: string): Promise<UpdateAuthTestResult>;
		clearAuth(): Promise<UpdateAuthInfo>;
		/** Settings' local build switch (this computer only; a paired page is refused). */
		localBuild(request: LocalBuildRequest): Promise<LocalBuildState>;
	};
	bridgeHealth: {
		/** Pending warnings; each is handed to one window only. */
		take(): Promise<BridgeHealthWarning[]>;
	};
	diskFull: {
		/** The files main could not save for lack of space right now (empty once all are saved). */
		get(): Promise<DiskFullState>;
	};
	controlSocket: {
		/** Why the control socket did not start this launch (errno and what to do), or null while it runs. */
		failure(): Promise<string | null>;
	};
	/** Turns that continue by themselves: after the connection returns, and after a relaunch. */
	resume: {
		/** Cancel one tab's wait for the connection; its failure shows as it would have. */
		cancelWait(tabId: string): Promise<void>;
		/** Stop what the last launch resumed on one tab (the resuming row's Stop). */
		stop(tabId: string): Promise<void>;
		/** Continue one tab's cut-off turn (the cut-off row's Continue). */
		continueCut(tabId: string): Promise<void>;
		/** Leave one tab's cut-off turn as it is (the cut-off row's Dismiss). */
		dismissCut(tabId: string): Promise<void>;
		/** The window's `online`/`offline` event, for main's connectivity state. */
		reportOnline(online: boolean): void;
	};
	/** This machine's automatic setup; remote tabs never use it (their host sets itself up). */
	setup: {
		getState(): Promise<SetupState>;
		/** Retry `item` now (a required item retries every missing required item in order). Rejects an unknown id. */
		retry(item: SetupItemId): Promise<void>;
		/** Cancel the running install; false when nothing runs. */
		cancel(): Promise<boolean>;
		/** Set ("fix") or remove ("undo") the Git item's Mandatory ASLR override, then detect again; one UAC prompt. */
		gitAslr(action: GitAslrAction): Promise<GitAslrResult>;
		onState(callback: (state: SetupState) => void): () => void;
	};
	/** omp's automatic update on this computer (a paired host updates its own omp under its own pref). */
	ompUpdate: {
		getState(): Promise<OmpUpdateState>;
		/** Check npm and update omp now, whatever the pref says; progress arrives through `onState`. */
		now(): Promise<void>;
		onState(callback: (state: OmpUpdateState) => void): () => void;
		/** omp updated itself (one window only): show "omp updated to X". */
		onUpdated(callback: (notice: OmpUpdatedNotice) => void): () => void;
	};
	/** Which sessions wait on the model together (the host's count for a tab a paired host runs). */
	modelWait: {
		onTogether(callback: (together: IpcModelWaitTogether) => void): () => void;
	};
	/** omp's automatic update on a paired host (`device`), driven by that host's own OmpUpdater: the same state the local row shows. */
	hostOmpUpdate: {
		get(device: string): Promise<OmpUpdateState>;
		/** Check and update the host's omp now, whatever its pref says; progress arrives through `onState`. */
		now(device: string): Promise<OmpUpdateState>;
		onState(callback: (update: IpcHostOmpUpdate) => void): () => void;
	};
	/** This computer's disk care: what Momo uses on disk, the last cleanup, and a run now. */
	diskCare: {
		getState(): Promise<DiskCareState>;
		run(): Promise<DiskCareState>;
		onState(callback: (state: DiskCareState) => void): () => void;
	};
	/** This computer's keep-awake: the work switch, the person's manual hold, and whether the OS blocker and the lid hold. */
	keepAwake: {
		getState(): Promise<KeepAwakeState>;
		/** Keep this computer awake now, idle or not (true), or go back to General's switch (false). */
		setManualHold(hold: boolean): Promise<KeepAwakeState>;
		onState(callback: (state: KeepAwakeState) => void): () => void;
	};
	/** This computer's tool CLIs (Claude Code, Codex, Gemini, Cursor Agent, gh, Node…), kept current by its own updater. */
	cliUpdate: {
		getState(): Promise<CliUpdateState>;
		/** Check and update `tool` (or every listed tool) now, whatever the pref says; progress arrives through `onState`. */
		now(tool?: CliToolId): Promise<void>;
		onState(callback: (state: CliUpdateState) => void): () => void;
	};
	/** The provider CLIs Momo's CLI accounts run: installed when missing, kept current (the core's `agent/cli_manager`). */
	cliTools: {
		/** `device`: a paired computer's CLIs (asked over the link); absent = this computer's. */
		getState(device?: string): Promise<CliToolsState>;
		/**
		 * Each answers the state at once; the work runs on and reports through `onState` (this computer's) or the next
		 * `getState(device)` (a paired computer's).
		 */
		install(cli: CliToolKind, device?: string): Promise<CliToolsState>;
		check(cli?: CliToolKind | null, device?: string): Promise<CliToolsState>;
		update(cli: CliToolKind, device?: string): Promise<CliToolsState>;
		onState(callback: (state: CliToolsState) => void): () => void;
	};
	/** ai-memory, Momo's memory (src/main/ai-memory/): state and read-only browsing of what it holds. Always on: no switch. */
	aiMemory: {
		getState(): Promise<AiMemoryState>;
		/** Stage and set up again after a failure. */
		retry(): Promise<void>;
		/** Delete everything it remembers (wiki, database, raw events, token) and set it up again. */
		purge(): Promise<void>;
		/** "Also use in the terminal omp": ai-memory's own `setup --agent omp` (true), or remove just that omp wiring (false). */
		setTerminal(enabled: boolean): Promise<void>;
		/** Open the server's /web console in the default browser. */
		openWeb(): Promise<void>;
		/** Copy the /web console's password (the root token, never shown) to the clipboard. */
		copyWebPassword(): Promise<void>;
		/** Reveal the data directory in the file manager. */
		revealData(): Promise<void>;
		projects(): Promise<AiMemoryProject[]>;
		search(query: string, project?: AiMemoryProjectRef): Promise<AiMemoryPageRef[]>;
		/** One project's recent pages, or (no project) the recent pages of the most recently updated projects, merged. */
		recent(project?: AiMemoryProjectRef): Promise<AiMemoryPageRef[]>;
		handoffs(project?: AiMemoryProjectRef): Promise<AiMemoryHandoff[]>;
		readPage(ref: AiMemoryProjectRef & { path: string }): Promise<AiMemoryPage>;
		overview(project: AiMemoryProjectRef): Promise<AiMemoryOverview>;
		pages(project: AiMemoryProjectRef): Promise<AiMemoryPageRef[]>;
		sessions(project: AiMemoryProjectRef): Promise<AiMemorySession[]>;
		/** One session's raw observations, read-only, 50 from `offset`. */
		observations(project: AiMemoryProjectRef, sessionId: string, offset?: number): Promise<AiMemoryObservations>;
		/** The cross-project profile every session starts with. */
		profile(): Promise<AiMemoryProfile>;
		/** Rule-based audit of a project; writes no report page. */
		lint(project: AiMemoryProjectRef): Promise<AiMemoryLintFinding[]>;
		/** The retention sweep; \`dryRun\` changes nothing. */
		sweep(project: AiMemoryProjectRef, dryRun: boolean): Promise<AiMemorySweep>;
		/** Saves a page through the server's write path (a new version). */
		writePage(input: AiMemoryWriteInput): Promise<void>;
		/** Deletes a page; the result is what \`restorePage\` needs. */
		deletePage(ref: AiMemoryProjectRef & { path: string; title?: string }): Promise<AiMemoryDeleted>;
		restorePage(ref: AiMemoryProjectRef & { path: string }, rev: string): Promise<void>;
		feedback(ref: AiMemoryProjectRef & { path: string }, signal: AiMemoryFeedback): Promise<void>;
		cancelHandoff(project: AiMemoryProjectRef, id: string): Promise<void>;
		/** What memory's own care changed in the last week (Maintenance's line), null when nothing. */
		care(): Promise<AiMemoryCareSummary | null>;
		/** Puts those pages back as they were; they are left alone from then on. Resolves how many came back. */
		undoCare(): Promise<number>;
		onState(callback: (state: AiMemoryState) => void): () => void;
	};
	/** This computer's marketplaces, plugins, skills and MCP servers, kept current by its own updater. */
	extensionUpdate: {
		getState(): Promise<ExtensionUpdateState>;
		/** Check and update the row `key` (or every row) now, whatever the pref says; progress arrives through `onState`. */
		now(key?: string): Promise<void>;
		onState(callback: (state: ExtensionUpdateState) => void): () => void;
	};
	homeRepo: HomeRepoApi;
	/** This machine's GitHub CLI sign-in; remote tabs never use it (their host signs in on its own). */
	githubAuth: {
		refresh(force?: boolean): Promise<GithubAuthState>;
		/** `scopes: "project"` adds the project scope to the sign-in there is (Agents › GitHub › Projects). */
		startLogin(scopes?: "project"): Promise<GithubAuthState>;
		openLogin(): Promise<GithubAuthState>;
		cancelLogin(): Promise<GithubAuthState>;
		logout(): Promise<GithubAuthState>;
		switchAccount(login: string): Promise<GithubAuthState>;
		fillIdentity(): Promise<GithubAuthState>;
		productStar(star: boolean): Promise<GithubStarState>;
		onState(callback: (state: GithubAuthState) => void): () => void;
	};
	ui: {
		/** Rejects with `remote_offline` when a paired host's tab cannot take the answer now: the card stays open. */
		respondExtensionUi(response: ExtensionUIResponse, tabId?: string): Promise<void>;
		submitWorkQuestion(response: ExtensionUIResponse, tabId: string): Promise<void>;
		/** The asks and approvals this window's tabs wait on: a page that reloaded missed the events that raised them. */
		openRequests(): Promise<IpcOpenExtensionRequest[]>;
		/** The status texts, widgets and title this window's tabs show: no later frame repeats them for a late page. */
		shownState(): Promise<IpcOpenExtensionRequest[]>;
	};
	sessions: {
		/** `device` = paired host deviceId; absent = this device. Remote results carry `device`. */
		list(scope: "local" | "global", device?: string): Promise<SessionInfo[]>;
		/**
		 * The global list with the version a SESSIONS_CHANGED `list` change applies to: the feed's read, answered from the
		 * one copy main keeps per computer (`SessionListShare`).
		 */
		listShared(device?: string): Promise<VersionedSessionList>;
		delete(
			sessionPath: string,
			device?: string,
			target?: import("./native-session").NativeSessionDeleteTarget,
		): Promise<IpcSessionDeleted | null>;
		/** Stop every turn on the session (on `device` when given) and resolve once they have ended ("Stop and delete"). */
		stop(sessionPath: string, device?: string): Promise<void>;
		rename(sessionPath: string, name: string, device?: string): Promise<void>;
		search(query: string, scope: "local" | "global", device?: string): Promise<SessionContentMatch[]>;
		/** One stored session's messages along its persisted leaf, read with no omp (this computer's journal, or `device`'s). */
		messages(sessionPath: string, device?: string): Promise<AgentMessage[]>;
		/**
		 * The newest rows of `messages`, bounded in rows and bytes and without picture bytes: a guess to paint, never a
		 * page. A bot's chat is read only for that bot's own chat list (`botId`).
		 */
		tail(sessionPath: string, device?: string, botId?: string): Promise<IpcStoredTail>;
		/** Move a stored session to `cwd`; resolves with its new path. */
		move(sessionPath: string, cwd: string, device?: string): Promise<string>;
		/**
		 * Hand this computer's stored session to the paired computer `device` (id or name); resolves with where it lives
		 * now. Refused while it runs or when that computer has no folder of its project (`handoff_project_missing`).
		 */
		handOff(sessionPath: string, device: string): Promise<IpcSessionHandOffResult>;
		/**
		 * What each listed session works in (`session-target.ts`), resolved on the computer that runs it (`device`),
		 * keyed by session file. Answers from cached facts: an image not looked up yet is left absent.
		 */
		targets(sessions: SessionTargetQuery[], device?: string): Promise<SessionTargets>;
		/** Repository images by root, looked up where missing (bounded and cached there); null where none. */
		artwork(roots: string[], device?: string): Promise<SessionArtworks>;
		/** The pull request of a row's branch, read in its repository root on that computer; null: it has none. */
		pullRequest(root: string, branch: string, device?: string): Promise<GithubBranchPr | null>;
		/**
		 * Read or change session links on the computer that runs the session (`device`, else this one): `session_links`
		 * answers path → `SessionLink[]`, an add the `SessionLink` kept, a remove the session's links left.
		 */
		links(command: SessionLinksCommand, device?: string): Promise<unknown>;
		/**
		 * Save an open session's diagnostic bundle: the save dialog (on a paired web page, the computer's save sheet),
		 * then stock's dump zip of the tab's omp plus `momo-diagnostics.txt`. Failures resolve as results.
		 */
		saveDiagnosticBundle(request: DiagnosticBundleRequest): Promise<DiagnosticBundleResult>;
		/**
		 * Open a session (or a fresh project window) in a new parallel window.
		 * False when its sidecar cannot be created. When `sessionPath` is already attached to a tab,
		 * the owner window is focused instead of spawning (F-OWN) and the
		 * call resolves true — the session is foregrounded either way.
		 */
		openInNewWindow(payload: IpcSessionOpenNewWindowPayload): Promise<boolean>;
		/** A new window that opens on the all-sessions board; false on a phone's page (a page is one window). */
		openBoardWindow(): Promise<boolean>;
		/** What each live session holds on this computer now; null when the processes cannot be listed in time. */
		use(): Promise<SessionUse[] | null>;
		/** The status bar's Resources (read only): memory per workspace and chat; null when the core cannot answer. */
		use(view: "workspaces"): Promise<ResourceUsage | null>;
		/** One computer at a glance, a paired host's with `device`; null when it cannot answer (an older host). */
		use(view: ResourcesMachineView): Promise<MachineResources | null>;
		/** Disk space per workspace and the agents' history; `scan` starts a new measurement. */
		use(view: ResourcesSpaceView): Promise<SpaceState>;
		/** Which workspaces could go and what keeps each (reads only). */
		use(view: ResourcesCleanupView): Promise<CleanupScan | null>;
		/** Automatic cleanup: its rules, overrides and runs (Settings › This computer). */
		use(view: { autoCleanup: true }): Promise<AutoCleanupReport | null>;
		/** One manual action the person confirmed, on `device` when given (sleep and the end actions only). */
		act(action: ResourcesAction, device?: string): Promise<ResourcesActionResult>;
		/** End one process a session started (never its omp); true when it ended. */
		endProcess(ompPid: number, pid: number, startedMs: number): Promise<boolean>;
		/** Give a quiet tab's omp back now; `busy` when something in it still runs. */
		giveBack(tabId: string, device?: string): Promise<"released" | "busy">;
		/** One-shot: the session this window was opened to display, if any. */
		consumePendingOpen(): Promise<string | null>;
		/** One computer's session summaries: this computer's, or a paired host's (null while not known). */
		summaries(device?: string): Promise<VersionedSummaries | null>;
		/** The tabs this computer's sessions opened on paired devices, as its windows hold them (`REMOTE_OPENED_TABS`). */
		remoteOpened(): Promise<RemoteOpenedTab[]>;
		/** The session files this computer's windows' tabs hold, idle or not (`SESSIONS_HELD`): the rows another window keeps. */
		held(): Promise<string[]>;
	};
	tabs: {
		/** The calling window's tabs in acquisition order (boot reconciliation). */
		list(): Promise<IpcTabInfo[]>;
		/** A worktree of a paired computer's project, made and prepared there, for a session to open in. */
		worktreeOn(
			device: string,
			request: {
				baseCwd: string;
				name: string;
				baseRef: string;
				branchPrefix: string;
				branch?: { name: string; mode: "reuse" };
				requestId: string;
			},
		): Promise<RpcWorktreeCreateResult>;
		/** The tabs a person looked at after their last run ended (the core pool's `seenSinceRun`). */
		seenSinceRun(): Promise<string[]>;
		/**
		 * Spawn a background tab bound to this window. Null when its sidecar cannot be created.
		 * When `sessionPath` is already attached to a tab, resolves with
		 * `{ tabId: null, ownerTabId, ownerWinId }` instead of spawning (F-OWN).
		 */
		spawn(payload: IpcSpawnTabPayload): Promise<IpcSpawnTabResult | null>;
		/** Home when no path is given. `tabId` is the id the window already shows for this open. */
		openBotChat(
			botId: string,
			sessionPath: string | null,
			home?: "home",
			tabId?: string,
		): Promise<IpcSpawnTabResult | null>;
		/** Release a tab's sidecar. False when the tab is unknown or foreign. */
		close(tabId: string, expectedTurn?: AutoCloseTurn, options?: { rejectIfBusy?: boolean }): Promise<boolean>;
		/** Move full event forwarding to this tab. False when unknown or foreign. */
		setActive(tabId: string): Promise<boolean>;
		/** Switch this tab's execution backend and persist it in the window's tab layout. */
		/** Atomically switch a tab's registered account + coordinator model (`error: "busy"` while streaming). */
		setSelection(request: AccountsTabSelectionRequest): Promise<AccountsTabSelectionResponse>;
		/** Desktop only. The pool also checks the native window before resuming its streams. */
		syncWindowVisibility(visible: boolean): Promise<"visible" | "hidden" | "restored">;
		/** Set the focused tab plus up to four tabs rendered by the window. */
		setView(
			focusedTabId: string,
			visibleTabIds: string[],
			split?: IpcSetTabViewPayload["split"],
			rememberedSplits?: IpcSetTabViewPayload["rememberedSplits"],
		): Promise<boolean>;
		/** Put the window's tabs in this order (every tab id once). */
		reorder(tabIds: string[]): Promise<boolean>;
		/** Say which tab's Files editor holds unsaved edits (null: none). A web page only; main closes a tab for an agent only while this says it is clean. */
		reportFileEdits(dirtyTabId: string | null): Promise<void>;
		/** Answer an agent's close (`AgentControlViewEvent.closeId`) with what this window did. */
		answerAgentClose(answer: AgentCloseAnswer): Promise<void>;
		/** The tab/window currently attached to a session file on `device` (absent = this device), if any (F-OWN). */
		getSessionOwner(sessionPath: string, device?: string): Promise<IpcSessionOwner | null>;
	};
	remote: {
		getState(): Promise<RemoteState>;
		setDeviceSectionOrder(order: readonly string[]): Promise<void>;
		setHostEnabled(enabled: boolean): Promise<RemoteState>;
		setDeviceName(name: string): Promise<RemoteState>;
		/** Forget a device that uses this computer; it may connect again while its account is allowed. */
		revokePeer(deviceId: string): Promise<RemoteState>;
		/** Block the device's Tailscale node (shared with Mobile web's blocks) and forget the device. */
		blockPeer(deviceId: string): Promise<RemoteState>;
		/** Daily model-use limits for a paired device; `{}` removes them. */
		setPeerLimits(deviceId: string, limits: PeerLimits): Promise<RemoteState>;
		/** Rename a paired host (it sets its own name). Throws `remote_offline` while it is unreachable. */
		renameHost(deviceId: string, name: string): Promise<RemoteState>;
		/** Ask a connected device that uses this computer to rename itself. Throws `remote_offline` when not connected. */
		renamePeer(deviceId: string, name: string): Promise<RemoteState>;
		/** Watch (`true`) or stop watching the tailnet's computers; resolves with what is known now. */
		watchTailnet(on: boolean): Promise<TailnetComputer[]>;
		/**
		 * Connect to a computer of the tailnet. Throws IpcError `remote_unreachable`, `remote_not_allowed`,
		 * `remote_blocked`, `remote_declined`, `remote_key_mismatch`, `remote_no_identity`, `remote_protocol`.
		 */
		connect(nodeId: string): Promise<HostView>;
		/** Install Tailscale, or start its app (where the user signs in). */
		tailscaleAction(action: "install" | "start-app"): Promise<RemoteState>;
		dismissForgotten(): Promise<RemoteState>;
		removeHost(deviceId: string): Promise<RemoteState>;
		/** One directory level on the host; `path` absent = the host's home, `query` filters by name. */
		listDirs(deviceId: string, path?: string, query?: string): Promise<RemoteDirListing>;
		onState(callback: (state: RemoteState) => void): () => void;
		onTailnet(callback: (computers: TailnetComputer[]) => void): () => void;
	};
	stats: {
		/** `device` = the paired host whose stats server answers; absent = this device. */
		fetch(path: string, params?: Record<string, string>, device?: string): Promise<unknown>;
	};
	bench: {
		/** `omp bench` on `device` (the paired host; absent = this device), one per window. */
		run(options: IpcBenchmarkRunOptions, device?: string): Promise<IpcBenchmarkRunResult>;
		abort(device?: string): Promise<boolean>;
	};
	modelSetup: {
		/** The model setup research on `device` (the paired host; absent = this device), one per window. */
		run(request: ModelSetupRequest, device?: string): Promise<IpcModelSetupRunResult>;
		status(device?: string): Promise<ModelSetupStatus>;
		abort(device?: string): Promise<boolean>;
		/** The research model picked on `device`'s machine (one value for every view of it); null = the default role's. */
		researchPick(device?: string): Promise<ModelSetupResearchPick>;
		setResearchPick(pick: string | null, device?: string): Promise<ModelSetupResearchPick>;
	};
	system: {
		info(): Promise<SystemInfo>;
		openExternal(url: string): Promise<void>;
		/**
		 * Open a file in the system editor; relative paths resolve against the
		 * workspace of `tabId` (default: the active tab). A tab on a paired host
		 * fails with code `remote_path_native`; `THIS_COMPUTER_PATH_TAB` opens a
		 * path of this computer's own lists whichever tab is active.
		 */
		openPath(path: string, tabId?: string): Promise<IpcOpenPathResult>;
		/** Reveal a path in the file manager (relative paths resolve like `openPath`); fails when the file is missing, or `remote_path_native` for a paired host's tab. */
		revealPath(path: string, tabId?: string): Promise<IpcOpenPathResult>;
		showSaveDialog(defaultPath?: string, filters?: { name: string; extensions: string[] }[]): Promise<string | null>;
		/** Save dialog, then write the image (`data` base64) there; `saved` is false when the user cancelled. */
		saveImage(defaultName: string, mimeType: string, data: string): Promise<{ saved: boolean; error?: string }>;
		showOpenDialog(
			filters?: { name: string; extensions: string[] }[],
			options?: { directory?: boolean; title?: string; buttonLabel?: string },
		): Promise<string[] | null>;
	};
	prefs: {
		get(key?: string): Promise<unknown>;
		set(key: string, value: unknown): Promise<void>;
		set(key: "toolsAutoUpdate", value: boolean, device: string): Promise<void>;
		/** `device` = the paired host whose profile it is; absent = this device. */
		getLaunchProfile(cwd: string, device?: string): Promise<LaunchProfile>;
		updateLaunchProfile(cwd: string, patch: Partial<LaunchProfile>, device?: string): Promise<LaunchProfile>;
		/** One change to the saved sidebar order, pins, aliases or archive, applied by main to what is stored now (never a whole blob). */
		updateSidebar(change: SidebarChange): Promise<void>;
		/** What this computer has for the Default browser setting: ego-browser, and each Chromium browser with its relay state. Probes again. */
		defaultBrowserStatus(): Promise<AgentBrowserStatus>;
		/** Write the omp Browser Relay extension to disk, open the browser's extensions page and show the folder. */
		installBrowserRelay(browser: ChromiumBrowserId): Promise<IpcInstallBrowserRelayResult>;
		/** Grants on this computer or the selected paired host. Null off macOS. */
		macPermissionsStatus(device?: string): Promise<MacPermissionStatus | null>;
		/** Request access or just open its System Settings pane, then read the target’s state again. */
		requestMacPermission(
			permission: MacPermission,
			options?: { device?: string; paneOnly?: boolean },
		): Promise<MacPermissionStatus | null>;
		/** Another window wrote a preference. */
		onChanged(callback: (payload: IpcPrefsChangedPayload) => void): () => void;
	};
	sidecar: {
		restart(payload?: IpcSidecarRestartPayload): Promise<void>;
		selectProject(): Promise<string | null>;
		setProject(cwd: string): Promise<boolean>;
		/** The no-project workspace of this computer, or of the paired host `device` (its sessions there sit in Chat). */
		defaultWorkspace(device?: string): Promise<string>;
		getStatus(): Promise<IpcSidecarStatusPayload>;
	};
	tray: {
		pushState(state: TrayState): void;
	};
	progress: {
		set(state: RunProgressState): void;
	};
	windowChrome: {
		/** Local desktop window only; never routed through a paired device. */
		native?: NativeWindowChrome;
		/** The paired browser's theme-color. */
		setThemeColor?(color: string): void;
	};
	/** The agent’s models.yml on the selected device. An account id scopes access to its profile. */
	models: {
		listProviders(device?: string, scope?: string | { rosterOnly: true }): Promise<CustomProvidersConfig>;
		/**
		 * This computer's omp holds a credential (stored, or an API key in the environment it gets); null when
		 * it cannot tell yet. Read without a session, so a true first run is known before omp boots.
		 */
		signedIn(): Promise<boolean | null>;
		upsertProvider(input: CustomProviderInput, device?: string, accountId?: string): Promise<void>;
		deleteProvider(id: string, device?: string, accountId?: string): Promise<void>;
		/** Write (or with `null`, remove) one model's `modelOverrides` entry under `provider` (B43). */
		setModelOverride(
			provider: string,
			modelId: string,
			override: ModelOverrideInput | null,
			device?: string,
			accountId?: string,
		): Promise<void>;
		/** Opens this device's file only; a paired host's fails with code `remote_path_native`. */
	};
	/** How omp spreads sessions over a provider's accounts on `device` (a paired host; absent = this device). */
	accountRotation: {
		get(device?: string): Promise<AccountRotationState>;
		set(mode: AccountRotationMode, device?: string): Promise<AccountRotationState>;
	};
	/** Credit use (credits, extra usage past the plan) of the machine that runs the focused session. */
	creditSpend: {
		get(device?: string): Promise<CreditSpendState>;
		set(enabled: boolean, device?: string): Promise<CreditSpendState>;
	};
	/** Momo on a paired host (`device`), or this computer when absent. */
	hostDesktop: {
		get(device?: string): Promise<HostDesktopState>;
		/** Throws IpcError `host_busy|update_not_ready` for an install the host refuses. */
		update(action: HostUpdateAction, device?: string): Promise<HostDesktopState>;
	};
	fs: {
		list(
			path?: string,
			maxDepth?: number,
			maxEntries?: number,
			tabId?: string,
			filters?: ExplorerFilters,
		): Promise<IpcFsListResult>;
		read(path: string, maxBytes?: number, tabId?: string): Promise<IpcFsReadResult>;
		stat(path: string, tabId?: string): Promise<IpcFsStatResult>;
		mutate(mutation: IpcFsMutation, tabId?: string): Promise<IpcFsMutateResult>;
		/** Another window's or page's Files panel write changed a project folder's entries (`fs:changed`). */
		onChanged(callback: (change: IpcFsChanged) => void): () => void;
		format(request: IpcFsFormatRequest, tabId?: string): Promise<IpcFsFormatResult>;
		search(request: IpcFsSearchRequest, tabId?: string): Promise<IpcFsSearchResult>;
		/** `shown`: a large picture comes as a small copy to draw (`reduced`); the file streams by `mediaStream`. */
		readImage(path: string, tabId?: string, shown?: boolean): Promise<IpcFsReadImageResult>;
		/** File bytes for the viewer: 100 MB cap on this device, 11 MB for a paired host's tab. */
		readBinary(path: string, maxBytes?: number, tabId?: string): Promise<IpcFsReadBinaryResult>;
		/** An attachment card's picture and facts for a file of any size, read on the tab's computer (no bytes copied). */
		filePreview(path: string, tabId?: string): Promise<IpcFsFilePreviewResult>;
		/** A seekable URL for an audio, video or picture file on the tab's computer; release it when done. */
		mediaStream(path: string, tabId?: string): Promise<IpcFsMediaStreamResult>;
		releaseMediaStream(url: string): void;
		/** Sends a file attached to a prompt to the computer the tab runs on (a paired host, or this one for a pathless file); answers its path there. */
		uploadToHost(tabId: string, file: File, options?: UploadToHostOptions): Promise<IpcFsUploadToHostResult>;
		/** A picture in a format models refuse, as the one stock's image path makes of it (PNG or JPEG). */
		imageToModel(image: { data: string; mimeType: string }): Promise<{ data: string; mimeType: string }>;
		/** Save a copy of `path` (read for the tab's computer) where this device picks: a save dialog here, the phone's download. */
		saveCopy(path: string, tabId?: string): Promise<IpcFsSaveCopyResult>;
		/** Show a copy `saveCopy` wrote on this computer in Finder/Explorer (only a path it wrote, whatever tab is in front). */
		revealCopy(savedTo: string): Promise<IpcOpenPathResult>;
		/**
		 * The absolute path of a dropped, pasted or picked `File` on the computer the tab runs on; "" when it has none.
		 * Electron answers at once (`webUtils.getPathForFile`); a web page uploads the file to the host first.
		 */
		pathForFile(file: File): string | Promise<string>;
	};
	/**
	 * A composer draft's pictures, kept per device on the computer this window belongs to (main/draft-pictures.ts), so a
	 * draft in `localStorage` keeps its pictures across a relaunch. `id` is a `crypto.randomUUID()` the renderer made;
	 * one picture's calls take effect in the order they were made.
	 */
	draftPictures: {
		put(id: string, content: ImageContent): Promise<void>;
		/** The picture's bytes as base64; null only when it is not kept. */
		read(id: string): Promise<string | null>;
		remove(id: string): Promise<void>;
	};
	editor: {
		openExternal(content: string): Promise<{
			ok: boolean;
			unavailable: boolean;
			text: string | null;
			error?: string;
			/** Stable failure code for the renderer's localized message (shared/ipc-error-codes). */
			code?: IpcErrorCode;
		}>;
	};
	/** omp's per-session worktree lifecycle (`worktree.onStart` / `worktree.onExit`, omp 18.8.6+). */
	worktreeLifecycle: {
		/** This window's open questions, oldest first. */
		prompts(): Promise<IpcWorktreePrompt[]>;
		answer(id: string, accept: boolean): Promise<void>;
		onPrompts(callback: (prompts: IpcWorktreePrompt[]) => void): () => void;
		onNotice(callback: (notice: IpcWorktreeNotice) => void): () => void;
	};
	/** The project each folder belongs to (the main checkout a linked worktree was cut from), read from git on this computer. */
	projectOrigins: {
		get(cwds: string[]): Promise<Record<string, ProjectOrigin | null>>;
	};
	/** Account-First 1:N multi-account registry (direct `Route::Core` after Rust merge). */
	accountTarget?(device: string): Pick<OmpApi, "accounts" | "orchestration"> & {
		usageOverview(sort?: UsageSort): Promise<UsageOverview>;
		usageRefresh(request?: UsageRefreshRequest): Promise<UsageOverview>;
		/** That computer's usage history (its own book's samples), never this one's. */
		usageHistory(request?: UsageHistoryRequest): Promise<UsageHistory>;
		/** The accounts its bots and schedules use, listed only (`botConnectors.importOn` adds one). */
		serviceAccounts: {
			connectors(): Promise<BotConnectorsState>;
			trackers(): Promise<TrackersState>;
			mail(): Promise<MailAccountsState>;
		};
	};
	accounts: {
		list(revalidateModels?: boolean): Promise<AccountsListResponse>;
		probeHost(options?: { probeVersions?: boolean }): Promise<AccountsProbeHostResponse>;
		addCliStart(request: AccountsAddCliStartRequest): Promise<AccountsAddCliStartResponse>;
		addCliCancel(request: AccountsAddCliCancelRequest): Promise<AccountsAddCliCancelResponse>;
		cliLoginStatus(request: AccountsCliLoginStatusRequest): Promise<AccountsCliLoginStatusResponse>;
		addApi(request: AccountsAddApiRequest): Promise<AccountMutationResponse>;
		addOmp(request: AccountsAddOmpRequest): Promise<AccountMutationResponse>;
		update(request: AccountsUpdateRequest): Promise<AccountMutationResponse>;
		verify(request: AccountsVerifyRequest): Promise<AccountMutationResponse>;
		remove(request: AccountsRemoveRequest): Promise<AccountsRemoveResponse>;
		/** Cross-window sync push when accounts change in any window. */
		onChanged?(callback: (payload: AccountsListResponse) => void): () => void;
	};
	/** Multi-account orchestration role assignments & failover chains (direct `Route::Core` after Rust merge). */
	orchestration: {
		get(): Promise<OrchestrationGetResponse>;
		update(request: OrchestrationUpdateRequest): Promise<OrchestrationUpdateResponse>;
		/** Cross-window sync push when orchestration config changes in any window. */
		onChanged?(callback: (payload: OrchestrationGetResponse) => void): () => void;
	};
	/** The registered accounts' usage, served by the core (`crates/agent/src/usage`). */
	usage: {
		overview(sort?: UsageSort): Promise<UsageOverview>;
		history(request?: UsageHistoryRequest): Promise<UsageHistory>;
		refresh(request?: UsageRefreshRequest): Promise<UsageOverview>;
	};
}
