/**
 * Every IPC channel, classified for the paired web client: its direction, the permission a call needs
 * (`WebPermission`), and how a web page gets it. `IPC_POLICY` is typed over the whole channel union, so a
 * new channel does not compile until it is classified here, and a `web` or `transform`/`client` entry has
 * to say what the web side does instead (`web`). ipc-policy.test.ts checks the table against the handlers
 * main registers and the push channels the renderer listens to.
 *
 * Modes, renderer → main: `pass` = the handler serves a web caller as it is; `web` = the page gets a web
 * counterpart; `boundary` = refused for a web device. Main → renderer: `pass` = the payload goes out
 * unchanged; `transform` = the host rewrites it for a web page; `client` = the page makes it itself.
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
} from "../../shared/account-channels";
import {
	AGENT_DETECT_BACKENDS,
	AGENT_HEALTH_CHECK,
	AGENT_LIST_BACKENDS,
	AGENT_RESOLVE_BACKEND,
} from "../../shared/agent-backend-channels";
import { AGENT_CONTROL_APP, AGENT_CONTROL_REVIEW, AGENT_CONTROL_VIEW } from "../../shared/agent-control";
import { BOT_CONNECTORS_COMMAND } from "../../shared/bot-connector-channels";
import { BOTS_COMMAND, BOTS_STATE, ITEMS_V2_CHANGE, ITEMS_V2_CHANGED, ITEMS_V2_QUERY } from "../../shared/bots";
import { BRIDGE_HEALTH_GET } from "../../shared/bridge-health";
import { VMS_CHANGED, VMS_COMMAND } from "../../shared/ephemeral-vms";
import { IPC_COMMANDS, IPC_EVENTS } from "../../shared/ipc-types";
import { MAIL_ACCOUNTS_COMMAND } from "../../shared/mail-accounts";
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
} from "../../shared/mobile-web";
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
} from "../../shared/preview";
import { PROFILES_CHANGED, PROFILES_COMMAND } from "../../shared/profiles";
import type { RpcCommand } from "../../shared/rpc-types";
import { SCHEDULES_COMMAND, SCHEDULES_LOG, SCHEDULES_STATE } from "../../shared/schedule-channels";
import { SIDEBAR_PROJECTS_COMMAND, SIDEBAR_PROJECTS_STATE } from "../../shared/sidebar-projects";
import {
	SSH_TOOLS_AGENT,
	SSH_TOOLS_COMMAND,
	SSH_TOOLS_PROMPT,
	SSH_TOOLS_PROMPTS,
	SSH_TOOLS_STATE,
} from "../../shared/ssh-tools";
import { TRACKERS_ACCOUNTS, TRACKERS_COMMAND } from "../../shared/tracker-channels";
import { TRANSCRIPTION_TARGET_COMMAND } from "../../shared/transcription-target";
import { USAGE_HISTORY, USAGE_OVERVIEW, USAGE_REFRESH } from "../../shared/usage-overview";
import type { WebPermission } from "../../shared/web-protocol";

/** Every channel between a page and main. */
export type IpcChannel =
	| (typeof IPC_COMMANDS)[keyof typeof IPC_COMMANDS]
	| (typeof IPC_EVENTS)[keyof typeof IPC_EVENTS]
	| typeof PREVIEW_COMMAND
	| typeof PREVIEW_SAVE_PDF
	| typeof PREVIEW_PAGE
	| typeof PREVIEW_VISUALS
	| typeof PREVIEW_HISTORY
	| typeof PREVIEW_OPEN_FILE
	| typeof PREVIEW_HOST_PORT
	| typeof PREVIEW_DEVICE
	| typeof PREVIEW_PROFILES
	| typeof PREVIEW_STREAM_POLL
	| typeof PREVIEW_STREAM_INPUT
	| typeof PREVIEW_STREAM_DIALOG
	| typeof PREVIEW_STREAM_COPY
	| typeof PREVIEW_STREAM_PDF
	| typeof PREVIEW_STATE
	| typeof PREVIEW_VISUAL
	| typeof SCHEDULES_COMMAND
	| typeof MAIL_ACCOUNTS_COMMAND
	| typeof TRACKERS_COMMAND
	| typeof TRACKERS_ACCOUNTS
	| typeof TRANSCRIPTION_TARGET_COMMAND
	| typeof SCHEDULES_LOG
	| typeof SCHEDULES_STATE
	| typeof BOTS_COMMAND
	| typeof BOT_CONNECTORS_COMMAND
	| typeof BOTS_STATE
	| typeof ITEMS_V2_QUERY
	| typeof ITEMS_V2_CHANGE
	| typeof ITEMS_V2_CHANGED
	| typeof SIDEBAR_PROJECTS_COMMAND
	| typeof SIDEBAR_PROJECTS_STATE
	| typeof PROFILES_COMMAND
	| typeof PROFILES_CHANGED
	| typeof VMS_COMMAND
	| typeof VMS_CHANGED
	| typeof BRIDGE_HEALTH_GET
	| typeof SSH_TOOLS_COMMAND
	| typeof SSH_TOOLS_AGENT
	| typeof SSH_TOOLS_PROMPTS
	| typeof SSH_TOOLS_STATE
	| typeof SSH_TOOLS_PROMPT
	| typeof MOBILE_WEB_GET_STATE
	| typeof MOBILE_WEB_COMMAND
	| typeof MOBILE_WEB_STATE
	| typeof WEB_DEVICES_LIST
	| typeof WEB_DEVICES_REVOKE
	| typeof WEB_DEVICES_RENAME
	| typeof WEB_DEVICES_SET_GRANTS
	| typeof WEB_DEVICES_SET_LIMITS
	| typeof WEB_BLOCKS_LIST
	| typeof WEB_BLOCKS_REMOVE
	| typeof WEB_DEVICES_CHANGED
	| typeof WEB_DEVICE_CONNECTED
	| typeof WEB_PAIRING_REQUEST
	| typeof WEB_PAIRING_RESPOND
	| "terminal:shells"
	| "terminal:request"
	| "notebook:request"
	| typeof AGENT_CONTROL_VIEW
	| typeof AGENT_CONTROL_APP
	| typeof AGENT_CONTROL_REVIEW
	| typeof AGENT_LIST_BACKENDS
	| typeof AGENT_DETECT_BACKENDS
	| typeof AGENT_RESOLVE_BACKEND
	| typeof AGENT_HEALTH_CHECK
	| typeof ACCOUNTS_LIST
	| typeof ACCOUNTS_PROBE_HOST
	| typeof ACCOUNTS_ADD_CLI_START
	| typeof ACCOUNTS_ADD_CLI_CANCEL
	| typeof ACCOUNTS_CLI_LOGIN_STATUS
	| typeof REMOTE_ACCOUNTS
	| typeof ACCOUNTS_ADD_API
	| typeof ACCOUNTS_ADD_OMP
	| typeof ACCOUNTS_UPDATE
	| typeof ACCOUNTS_VERIFY
	| typeof ACCOUNTS_REMOVE
	| typeof ORCHESTRATION_GET
	| typeof ORCHESTRATION_UPDATE
	| typeof TABS_SET_SELECTION
	| typeof ACCOUNTS_CHANGED
	| typeof ORCHESTRATION_CHANGED
	| typeof USAGE_OVERVIEW
	| typeof USAGE_HISTORY
	| typeof USAGE_REFRESH;

type RequestDirection = "invoke" | "send";

export type ChannelPolicy =
	| { dir: RequestDirection; permission: WebPermission; mode: "pass" }
	| { dir: RequestDirection; permission: WebPermission; mode: "web"; web: string }
	| {
			dir: RequestDirection;
			permission: "pairing-admin" | "workspace" | "accounts-admin" | "host-admin";
			mode: "boundary";
	  }
	/** The core's router answers it for a page itself (main registers no handler). */
	| { dir: RequestDirection; permission: WebPermission; mode: "core" }
	/** `permission`: the core's router pushes it only to a device holding that grant. */
	| { dir: "push"; mode: "pass"; permission?: WebPermission }
	| { dir: "push"; mode: "transform" | "client"; web: string };

const C = IPC_COMMANDS;
const E = IPC_EVENTS;

export const IPC_POLICY: Record<IpcChannel, ChannelPolicy> = {
	// Runtime, logs, app.
	[C.RUNTIME_ERROR_REPORT]: { dir: "send", permission: "workspace", mode: "pass" },
	[C.RUNTIME_LOG_PATH]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RUNTIME_LOG_TAIL]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DIAGNOSTICS_BUILD]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.RUNTIME_STARTUP_MARK]: { dir: "send", permission: "workspace", mode: "pass" },
	[C.LOG_SNAPSHOT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.APP_QUIT]: {
		dir: "send",
		permission: "host-admin",
		mode: "web",
		web: "Restart or quit from a confirmation sheet that counts the running turns",
	},
	[C.APP_REMOVE]: {
		dir: "invoke",
		permission: "host-admin",
		mode: "web",
		web: "Never asked: a phone never removes Momo from its host (the row shows on a desktop window only; the shim refuses)",
	},
	[C.BRIDGE_HEALTH_TAKE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[BRIDGE_HEALTH_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DISK_FULL_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.CONTROL_SOCKET_FAILURE]: { dir: "invoke", permission: "host-admin", mode: "pass" },

	// Sessions and their tabs.
	[C.RPC_COMMAND]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RPC_COMMAND_FOR_TAB]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.EXTENSION_UI_RESPOND]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.WORK_QUESTION_SUBMIT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.EXTENSION_UI_OPEN]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.EXTENSION_UI_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_LIST]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_DELETE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_STOP]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_RENAME]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_SEARCH]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_MESSAGES]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_MOVE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_HAND_OFF]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_TARGETS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_ARTWORK]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_PULL_REQUEST]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_LINKS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_DUMP_BUNDLE]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "The save sheet's folder browser picks where on the computer the zip goes; the computer writes it there",
	},
	[C.SESSION_OPEN_NEW_WINDOW]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Open as a new tab on this device (a web page is one window)",
	},
	[C.BOARD_OPEN_WINDOW]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "A page is one window: the board shows no such button there, and the page answers false",
	},
	[C.RESOURCES_READ]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESOURCES_END_PROCESS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESOURCES_GIVE_BACK]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESOURCES_ACT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSION_CONSUME_PENDING]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "The session a link or notification named rides the page's own URL",
	},
	[C.SPAWN_TAB]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.OPEN_BOT_CHAT]: { dir: "invoke", permission: "workspace", mode: "boundary" },
	[C.CLOSE_TAB]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// The core's web router keeps each connection's report (`crates/remote/src/web/file_edits.rs`); only a paired page
	// reports (a desktop window closes its own tabs and guards its own edits).
	[C.FILE_EDIT_REPORT]: { dir: "invoke", permission: "workspace", mode: "core" },
	[C.AGENT_CLOSE_ANSWER]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SET_ACTIVE_TAB]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SET_TAB_BACKEND]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SET_TAB_VIEW]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.REORDER_TABS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.GET_TABS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.TABS_SEEN_SINCE_RUN]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.GET_SESSION_OWNER]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSION_SUMMARIES]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.REMOTE_OPENED_TABS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SESSIONS_HELD]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.WORKTREE_PROMPTS_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.WORKTREE_PROMPT_ANSWER]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.PROJECT_ORIGINS_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESUME_CANCEL_WAIT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESUME_STOP]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESUME_CONTINUE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.RESUME_DISMISS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.CONNECTIVITY_REPORT]: {
		dir: "send",
		permission: "workspace",
		mode: "web",
		web: "Not sent: the phone's link is not the host's; the page shows its own reconnect banner",
	},

	// Usage, benchmarks, model setup.
	[C.STATS_FETCH]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.BENCH_RUN]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.BENCH_ABORT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODEL_SETUP_RUN]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODEL_SETUP_STATUS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODEL_SETUP_ABORT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// Which model the research runs on: whoever may run it may choose it.
	[C.MODEL_SETUP_PICK_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODEL_SETUP_PICK_SET]: { dir: "invoke", permission: "workspace", mode: "pass" },

	// The host's own desktop.
	[C.SYSTEM_INFO]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SYSTEM_OPEN_EXTERNAL]: {
		dir: "invoke",
		permission: "desktop-control",
		mode: "web",
		web: "Open on the phone; 'Open on computer' calls this handler",
	},
	[C.SYSTEM_OPEN_PATH]: {
		dir: "invoke",
		permission: "desktop-control",
		mode: "web",
		web: "Action sheet: view on the phone, download, or open on the computer through this handler",
	},
	[C.SYSTEM_REVEAL_PATH]: {
		dir: "invoke",
		permission: "desktop-control",
		mode: "web",
		web: "Go to the file in the Files panel; 'Show on computer' calls this handler",
	},
	[C.SYSTEM_SAVE_DIALOG]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Save to the phone, or pick a host folder in the in-app browser",
	},
	[C.SYSTEM_SAVE_IMAGE]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Save or share on the phone, or pick a host folder in the in-app browser",
	},
	[C.SYSTEM_OPEN_DIALOG]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "In-app host folder and file browser; files from the phone upload",
	},
	[C.SYSTEM_NOTIFY]: {
		dir: "invoke",
		permission: "device-self",
		mode: "web",
		web: "In-page toast or the service worker's notification; the host's OS notification only on request",
	},
	[C.SYSTEM_DESKTOP_AWAY]: {
		dir: "invoke",
		permission: "device-self",
		mode: "web",
		web: "Never asked: a page's own visibility is its presence (the shim answers null)",
	},
	[C.SYSTEM_NOTIFY_TEST]: {
		dir: "invoke",
		permission: "device-self",
		mode: "web",
		web: "Never asked: a page tests its own push (WEB_PUSH_TEST); the shim answers unsupported",
	},
	[C.SYSTEM_NOTIFY_SETTINGS]: {
		dir: "invoke",
		permission: "device-self",
		mode: "web",
		web: "Never asked: the host's system settings are not the phone's (the shim does nothing)",
	},
	[C.WEB_PUSH_TEST]: { dir: "invoke", permission: "device-self", mode: "pass" },
	[E.TRAY_STATE_PUSH]: {
		dir: "send",
		permission: "device-self",
		mode: "web",
		web: "App badge and document title",
	},
	[E.PROGRESS_SET]: { dir: "send", permission: "device-self", mode: "web", web: "Top progress bar and app badge" },
	[C.EDITOR_OPEN_EXTERNAL]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Full-screen in-app editor; 'Edit on computer' calls this handler",
	},

	// Preferences and models.
	[C.PREFS_GET]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Secret keys removed; the page's shim reads this device's appearance and layout keys (shared/device-prefs.ts) from web:device.uiPrefs.get instead of the host's and overlays them",
	},
	[C.PREFS_SET]: {
		dir: "invoke",
		permission: "settings-write",
		mode: "web",
		web: "Appearance and layout keys (shared/device-prefs.ts) are written by the page's shim to web:device.uiPrefs.set and never reach here; other keys write here and push PREFS_CHANGED, except `sidebar`, which only PREFS_UPDATE_SIDEBAR changes",
	},
	[C.PREFS_UPDATE_SIDEBAR]: {
		dir: "invoke",
		permission: "settings-write",
		mode: "web",
		web: "The page keeps session sort and Hide sleeping in this device's uiPrefs; manual order, pins and other sidebar changes still go to the host",
	},
	[C.PREFS_GET_LAUNCH_PROFILE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DEFAULT_BROWSER_STATUS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DEFAULT_BROWSER_INSTALL_RELAY]: { dir: "invoke", permission: "desktop-control", mode: "pass" },
	[C.MAC_PERMISSIONS_STATUS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MAC_PERMISSIONS_REQUEST]: { dir: "invoke", permission: "desktop-control", mode: "pass" },
	[C.PREFS_UPDATE_LAUNCH_PROFILE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODELS_PROVIDERS_LIST]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODELS_SIGNED_IN]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.MODELS_PROVIDER_UPSERT]: { dir: "invoke", permission: "settings-write", mode: "pass" },
	[C.MODELS_PROVIDER_DELETE]: { dir: "invoke", permission: "settings-write", mode: "pass" },
	[C.MODELS_OVERRIDE_SET]: { dir: "invoke", permission: "settings-write", mode: "pass" },
	[C.MODELS_CONFIG_OPEN]: {
		dir: "invoke",
		permission: "settings-write",
		mode: "web",
		web: "In-app YAML editor checked by the models.yml parser; 'Open on computer' calls this handler",
	},
	[C.ACCOUNT_ROTATION_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.ACCOUNT_ROTATION_SET]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.LOCAL_ENGINES_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.LOCAL_ENGINES_SET]: { dir: "invoke", permission: "settings-write", mode: "pass" },
	[C.CREDIT_SPEND_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.CREDIT_SPEND_SET]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },

	// The tab's project and files.
	[C.SIDECAR_RESTART]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SIDECAR_STATUS_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SIDECAR_SELECT_PROJECT]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "In-app host folder browser, then SIDECAR_SET_PROJECT",
	},
	[C.SIDECAR_SET_PROJECT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.WSL_PROJECT_GET]: { dir: "invoke", permission: "pairing-admin", mode: "boundary" },
	[C.WSL_PROJECT_SET]: { dir: "invoke", permission: "pairing-admin", mode: "boundary" },
	[C.SIDECAR_DEFAULT_WORKSPACE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_LIST]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_READ]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_STAT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_MUTATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_FORMAT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_SEARCH]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_READ_IMAGE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_READ_BINARY]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Large files come over a /blob URL with range requests",
	},
	[C.FS_MEDIA_STREAM]: { dir: "invoke", permission: "workspace", mode: "web", web: "A /blob URL with range requests" },
	[C.FS_MEDIA_RELEASE]: { dir: "send", permission: "workspace", mode: "web", web: "Releases the /blob URL" },
	[C.FS_UPLOAD_TO_HOST]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "The page uploads the file to this computer first (POST /upload); the router reads it back and sends it on",
	},
	// A paired page keeps a draft's pictures in the page (pageSafeMoment holds a reload while it has any); it files none here.
	[C.DRAFT_PICTURES_PUT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DRAFT_PICTURES_READ]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DRAFT_PICTURES_REMOVE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.IMAGE_TO_MODEL]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.FS_REVEAL_COPY]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Nothing to show: the phone's copy is in its own browser's downloads",
	},
	[C.FS_SAVE_COPY]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "A web window gets the file's bytes (a paired host's in parts, up to 100 MB) behind a /blob URL; the phone's browser saves or shares them",
	},
	"terminal:shells": { dir: "invoke", permission: "workspace", mode: "pass" },
	"terminal:request": {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Long-polled output with the mobile key bar and a size lease",
	},
	"notebook:request": { dir: "invoke", permission: "workspace", mode: "pass" },
	[PREVIEW_COMMAND]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "An offscreen page streamed as frames, with touch and keyboard input",
	},
	[PREVIEW_SAVE_PDF]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Save to the phone, or pick a host folder in the in-app browser",
	},
	[PREVIEW_PAGE]: { dir: "invoke", permission: "workspace", mode: "web", web: "Runs on the streamed offscreen page" },
	[PREVIEW_VISUALS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[PREVIEW_HISTORY]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[PREVIEW_OPEN_FILE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[PREVIEW_HOST_PORT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// Watching a device's screen is `workspace`; a tap, key or text drives a device on this computer, which the core
	// (`crates/core/src/emulator.rs` `may_drive`) also refuses a paired device without `desktop-control`.
	[PREVIEW_DEVICE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// Persistent profiles keep the person's sign-ins and run their extensions: no paired device or web page makes,
	// deletes or reads one, adds or revokes an extension (main's host policy refuses any caller but this computer's own
	// app window as well).
	[PREVIEW_PROFILES]: { dir: "invoke", permission: "workspace", mode: "boundary" },
	[PREVIEW_STREAM_POLL]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "Acknowledges the last JPEG frame and waits for the next; nothing is sent before the ack, at most 12 a second",
	},
	[PREVIEW_STREAM_INPUT]: {
		dir: "send",
		permission: "workspace",
		mode: "web",
		web: "Taps, scrolls, drags, pinch, keys and committed text become mouse, wheel and key events on the offscreen page",
	},
	[PREVIEW_STREAM_DIALOG]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "The phone answers the page's alert, confirm or prompt",
	},
	[PREVIEW_STREAM_COPY]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "The page's selected text for the phone's own clipboard",
	},
	[PREVIEW_STREAM_PDF]: {
		dir: "invoke",
		permission: "workspace",
		mode: "web",
		web: "The page as a PDF for the phone to keep",
	},

	// Updates and setup of the host.
	[C.UPDATER_CHECK]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.UPDATER_DOWNLOAD]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.UPDATER_APPLY]: {
		dir: "invoke",
		permission: "host-admin",
		mode: "web",
		web: "Confirmation sheet on the phone, then a reconnect after the restart",
	},
	[C.UPDATER_POSTPONE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.UPDATER_INSTALL_MODE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.UPDATER_GET_STATUS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.UPDATER_VERSION]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.UPDATER_AUTH_INFO]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.UPDATER_AUTH_TEST]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.UPDATER_AUTH_SAVE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.UPDATER_AUTH_CLEAR]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	// A developer's own test build on this computer: never from a paired page (the core refuses it), nor a paired
	// computer (no host action reaches it), nor an agent (`momo_app` lists it under `Risk::Never`).
	[C.UPDATER_LOCAL_BUILD]: { dir: "invoke", permission: "host-admin", mode: "boundary" },
	[C.SETUP_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.SETUP_RETRY]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.SETUP_CANCEL]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.SETUP_GIT_ASLR]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.OMP_UPDATE_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.OMP_UPDATE_NOW]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.HOST_OMP_UPDATE_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.HOST_OMP_UPDATE_NOW]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.DISK_CARE_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.DISK_CARE_RUN]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.HOST_DESKTOP_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.HOST_DESKTOP_UPDATE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.CLI_UPDATE_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.CLI_UPDATE_NOW]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.CLI_TOOLS_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.CLI_TOOLS_INSTALL]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.CLI_TOOLS_CHECK]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.CLI_TOOLS_UPDATE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_RETRY]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_PURGE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_SET_TERMINAL]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_OPEN_WEB]: { dir: "invoke", permission: "desktop-control", mode: "pass" },
	[C.AI_MEMORY_COPY_WEB_PASSWORD]: { dir: "invoke", permission: "desktop-control", mode: "pass" },
	[C.AI_MEMORY_REVEAL_DATA]: { dir: "invoke", permission: "desktop-control", mode: "pass" },
	[C.AI_MEMORY_PROJECTS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_SEARCH]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_RECENT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_HANDOFFS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_READ_PAGE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_OVERVIEW]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_PAGES]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_SESSIONS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_OBSERVATIONS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_PROFILE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_LINT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_SWEEP]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_WRITE_PAGE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_DELETE_PAGE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_RESTORE_PAGE]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_CARE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.AI_MEMORY_CARE_UNDO]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_FEEDBACK]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.AI_MEMORY_CANCEL_HANDOFF]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.EXTENSION_UPDATE_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.EXTENSION_UPDATE_NOW]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	[SCHEDULES_COMMAND]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	// The owner's Bots page: this computer's bots and their items.
	[BOTS_COMMAND]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	[ITEMS_V2_QUERY]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	[ITEMS_V2_CHANGE]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	// Paired callers can list account metadata. The connector handler requires a native window for mutations.
	[BOT_CONNECTORS_COMMAND]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	// Mail accounts for email routines: a password is sent to main only, never read back.
	[MAIL_ACCOUNTS_COMMAND]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	// Linear and Jira: a paired page reads the host's lists (its token stays on the host); connecting is an account's.
	[TRACKERS_COMMAND]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[TRACKERS_ACCOUNTS]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	// Dictation's transcription service: its API key is sent to main only, never read back.
	[TRANSCRIPTION_TARGET_COMMAND]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[SCHEDULES_LOG]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[SIDEBAR_PROJECTS_COMMAND]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// This computer's local profiles and project transfers: its own windows only (the core refuses a paired caller too).
	[PROFILES_COMMAND]: { dir: "invoke", permission: "workspace", mode: "boundary" },
	// Local VM recipes run commands on this computer: its own windows only (the core refuses a paired caller too).
	[VMS_COMMAND]: { dir: "invoke", permission: "workspace", mode: "boundary" },
	[SSH_TOOLS_COMMAND]: { dir: "invoke", permission: "extensions-admin", mode: "pass" },
	[SSH_TOOLS_AGENT]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[SSH_TOOLS_PROMPTS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[MOBILE_WEB_GET_STATE]: { dir: "invoke", permission: "device-self", mode: "pass" },
	// Pairing administration: a paired device holds `pairing-admin` by default (item 216, the owner's rule).
	[MOBILE_WEB_COMMAND]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_DEVICES_LIST]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_DEVICES_REVOKE]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_DEVICES_RENAME]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_DEVICES_SET_GRANTS]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_DEVICES_SET_LIMITS]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_BLOCKS_LIST]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_BLOCKS_REMOVE]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },
	[WEB_PAIRING_RESPOND]: { dir: "invoke", permission: "pairing-admin", mode: "pass" },

	// GitHub sign-in on the host.
	[C.GITHUB_AUTH_REFRESH]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.GITHUB_AUTH_LOGIN_START]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.GITHUB_AUTH_LOGIN_OPEN]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.GITHUB_AUTH_LOGIN_CANCEL]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.GITHUB_AUTH_LOGOUT]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.GITHUB_AUTH_SWITCH]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.GITHUB_AUTH_FILL_IDENTITY]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[C.GITHUB_PRODUCT_STAR]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },

	// Desktop-to-desktop remote devices.
	[C.REMOTE_GET_STATE]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[C.REMOTE_SET_DEVICE_SECTION_ORDER]: { dir: "invoke", permission: "settings-write", mode: "pass" },
	[C.REMOTE_SET_HOST_ENABLED]: {
		dir: "invoke",
		permission: "host-admin",
		mode: "web",
		web: "Turning it on waits for a confirmation on the computer",
	},
	[C.REMOTE_SET_DEVICE_NAME]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_REVOKE_PEER]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_BLOCK_PEER]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_SET_PEER_LIMITS]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_RENAME_HOST]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_RENAME_PEER]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_WATCH_TAILNET]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_CONNECT]: {
		dir: "invoke",
		permission: "host-admin",
		mode: "web",
		web: "Waits for a confirmation on the computer",
	},
	[C.REMOTE_TAILSCALE_ACTION]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_DISMISS_FORGOTTEN]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_REMOVE_HOST]: { dir: "invoke", permission: "host-admin", mode: "pass" },
	[C.REMOTE_LIST_DIRS]: { dir: "invoke", permission: "workspace", mode: "pass" },

	// Main → renderer.
	[E.EVENTS_BATCH]: { dir: "push", mode: "pass" },
	[E.WORKTREE_WAIT]: { dir: "push", mode: "pass" },
	[E.SIDECAR_STATUS]: { dir: "push", mode: "pass" },
	[E.TAB_STATUS]: { dir: "push", mode: "pass" },
	[E.TAB_LIST_CHANGED]: { dir: "push", mode: "pass" },
	[E.EXTENSION_UI]: { dir: "push", mode: "pass" },
	[E.SIGN_IN_ENDED]: { dir: "push", mode: "pass" },
	[E.SIGN_IN_RELAY]: { dir: "push", mode: "pass" },
	[E.SUBAGENT_FRAMES]: { dir: "push", mode: "pass" },
	[E.COMMANDS_UPDATE]: { dir: "push", mode: "pass" },
	[E.CONFIG_UPDATE]: { dir: "push", mode: "pass" },
	[E.PROMPT_RESULT]: { dir: "push", mode: "pass" },
	[E.COMMAND_OUTPUT]: { dir: "push", mode: "pass" },
	[E.SESSION_INFO_UPDATE]: { dir: "push", mode: "pass" },
	[E.EXTENSION_ERROR]: { dir: "push", mode: "pass" },
	[E.LIVE_FRAME]: { dir: "push", mode: "pass" },
	[E.BTW_FRAME]: { dir: "push", mode: "pass" },
	[E.MODEL_CATALOG_UPDATE]: { dir: "push", mode: "pass" },
	[E.MODELS_CONFIG_CHANGED]: { dir: "push", mode: "pass" },
	[E.SESSIONS_CHANGED]: { dir: "push", mode: "pass" },
	[E.SESSION_SUMMARIES_CHANGED]: { dir: "push", mode: "pass" },
	[E.REMOTE_OPENED_TABS_CHANGED]: { dir: "push", mode: "pass" },
	[E.SESSIONS_HELD_CHANGED]: { dir: "push", mode: "pass" },
	[E.SESSION_LINKS_CHANGED]: { dir: "push", mode: "pass" },
	[E.LOG_LINE]: { dir: "push", mode: "pass" },
	[E.MENU_ACTION]: {
		dir: "push",
		mode: "client",
		web: "The More sheet and the command palette raise the same actions on the page",
	},
	[E.DEEP_LINK]: { dir: "push", mode: "client", web: "momo:// links and the page's #/open URL route on the page" },
	[E.NOTIFICATION_CLICK]: {
		dir: "push",
		mode: "client",
		web: "The service worker's notification click opens the page at the tab",
	},
	[E.UPDATER_STATUS]: { dir: "push", mode: "pass" },
	[E.BRIDGE_HEALTH]: { dir: "push", mode: "pass" },
	[E.DISK_FULL]: { dir: "push", mode: "pass" },
	// Its folder and the paths that left: only a device that may read the files (`FS_LIST`) hears of them.
	[E.FS_CHANGED]: { dir: "push", permission: "workspace", mode: "pass" },
	[E.REMOTE_STATE]: { dir: "push", mode: "pass" },
	[E.REMOTE_TAILNET]: { dir: "push", mode: "pass" },
	[E.WORKTREE_PROMPTS]: { dir: "push", mode: "pass" },
	[E.WORKTREE_NOTICE]: { dir: "push", mode: "pass" },
	[E.SETUP_STATE]: { dir: "push", mode: "pass" },
	[E.MODEL_WAIT_TOGETHER]: { dir: "push", mode: "pass" },
	[E.OMP_UPDATE_STATE]: { dir: "push", mode: "pass" },
	[E.OMP_UPDATED]: { dir: "push", mode: "pass" },
	[E.HOST_OMP_UPDATE_STATE]: { dir: "push", mode: "pass" },
	[E.DISK_CARE_STATE]: { dir: "push", mode: "pass" },
	[E.HOST_SCHEDULES_STATE]: { dir: "push", mode: "pass" },
	[SIDEBAR_PROJECTS_STATE]: { dir: "push", mode: "pass" },
	// Sent to desktop windows only: a paired page has no profile channel to act on.
	[PROFILES_CHANGED]: { dir: "push", mode: "pass" },
	// Sent to desktop windows only: a paired page has no VM channel to act on.
	[VMS_CHANGED]: { dir: "push", mode: "pass" },
	[E.CLI_UPDATE_STATE]: { dir: "push", mode: "pass" },
	// The same grant as reading it (`CLI_TOOLS_GET_STATE`): a device without `workspace` hears no progress.
	[E.CLI_TOOLS_STATE]: { dir: "push", permission: "workspace", mode: "pass" },
	[E.AI_MEMORY_STATE]: { dir: "push", mode: "pass" },
	[E.EXTENSION_UPDATE_STATE]: { dir: "push", mode: "pass" },
	[E.GITHUB_AUTH_STATE]: { dir: "push", mode: "pass" },
	[E.PREFS_CHANGED]: {
		dir: "push",
		mode: "transform",
		web: "The page's shim drops the keys this device keeps for itself (shared/device-prefs.ts)",
	},
	[PREVIEW_STATE]: { dir: "push", mode: "transform", web: "The streamed page's state for this device" },
	[PREVIEW_VISUAL]: { dir: "push", mode: "pass" },
	// A webhook routine's key rides in the state: only a device that may run schedules gets it.
	[SCHEDULES_STATE]: { dir: "push", mode: "pass", permission: "extensions-admin" },
	[BOTS_STATE]: { dir: "push", permission: "extensions-admin", mode: "pass" },
	[ITEMS_V2_CHANGED]: { dir: "push", permission: "extensions-admin", mode: "pass" },
	[SSH_TOOLS_STATE]: { dir: "push", mode: "pass" },
	[SSH_TOOLS_PROMPT]: { dir: "push", mode: "pass" },
	[MOBILE_WEB_STATE]: { dir: "push", mode: "pass" },
	[WEB_DEVICES_CHANGED]: { dir: "push", mode: "transform", web: "Sent to desktop windows only" },
	[WEB_DEVICE_CONNECTED]: { dir: "push", mode: "transform", web: "Sent to desktop windows only" },
	[WEB_PAIRING_REQUEST]: { dir: "push", mode: "transform", web: "Sent to desktop windows only" },
	[AGENT_CONTROL_VIEW]: { dir: "push", mode: "pass" },
	[AGENT_CONTROL_APP]: { dir: "push", mode: "pass" },
	[AGENT_CONTROL_REVIEW]: { dir: "push", mode: "pass" },
	// 3-backend multi-agent runtime discovery, resolution, and health checks (direct Route::Core).
	[AGENT_LIST_BACKENDS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[AGENT_DETECT_BACKENDS]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[AGENT_RESOLVE_BACKEND]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[AGENT_HEALTH_CHECK]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// Account-First multi-account registry, orchestration, and atomic per-tab selection.
	[REMOTE_ACCOUNTS]: { dir: "invoke", permission: "accounts-admin", mode: "boundary" },
	[ACCOUNTS_LIST]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[ACCOUNTS_PROBE_HOST]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[ACCOUNTS_ADD_CLI_START]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ACCOUNTS_ADD_CLI_CANCEL]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	// Same `accounts-admin` permission as `accounts:add-cli-start`, plus caller-owner scoping inside Rust Core
	// so paired admins can poll late (>1.2s) OAuth URLs for their own `loginId` while workspace-only pages are refused.
	[ACCOUNTS_CLI_LOGIN_STATUS]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ACCOUNTS_ADD_API]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ACCOUNTS_ADD_OMP]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ACCOUNTS_UPDATE]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ACCOUNTS_VERIFY]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ACCOUNTS_REMOVE]: { dir: "invoke", permission: "accounts-admin", mode: "pass" },
	[ORCHESTRATION_GET]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[ORCHESTRATION_UPDATE]: { dir: "invoke", permission: "settings-write", mode: "pass" },
	[TABS_SET_SELECTION]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// Same workspace authorization as `accounts:list` / `orchestration:get` so unauthorized web pages never receive account or orchestration snapshots.
	[ACCOUNTS_CHANGED]: { dir: "push", permission: "workspace", mode: "pass" },
	[ORCHESTRATION_CHANGED]: { dir: "push", permission: "workspace", mode: "pass" },
	// The registered accounts' usage (core `usage/ipc.rs`): read with the same authorization as `accounts:list`.
	[USAGE_OVERVIEW]: { dir: "invoke", permission: "workspace", mode: "pass" },
	[USAGE_HISTORY]: { dir: "invoke", permission: "workspace", mode: "pass" },
	// The core's own read of every CLI account's usage (core `usage/active`): same authorization as the overview.
	[USAGE_REFRESH]: { dir: "invoke", permission: "workspace", mode: "pass" },
};

/**
 * RPC commands that need a grant beyond `workspace` (the permission of `RPC_COMMAND`/`RPC_COMMAND_FOR_TAB` above) from
 * a paired page: installing, turning on or approving plugins and the panels and editors they bring puts code and UI
 * on this computer, which is the owner's (`extensions-admin`). `ws-router.ts` refuses such a command from a device
 * without the grant before it runs; a paired computer's `plugin_ui_consent` is refused on the host
 * (`remote/host-services.ts`). `marketplace_action list_available` only reads.
 */
export const RPC_COMMAND_PERMISSIONS = {
	marketplace_action: "extensions-admin",
	set_plugin_enabled: "extensions-admin",
	set_plugin_features: "extensions-admin",
	plugin_ui_consent: "extensions-admin",
} as const satisfies Partial<Record<RpcCommand["type"], WebPermission>>;

/** The grant `command` needs beyond `workspace`, if any. */
export function rpcCommandPermission(command: { type: string; action?: unknown }): WebPermission | undefined {
	if (command.type === "marketplace_action" && command.action === "list_available") return undefined;
	return Object.hasOwn(RPC_COMMAND_PERMISSIONS, command.type)
		? RPC_COMMAND_PERMISSIONS[command.type as keyof typeof RPC_COMMAND_PERMISSIONS]
		: undefined;
}
