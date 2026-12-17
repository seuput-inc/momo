// Run with Bun after changing the paired page's channel policy. A packaged core
// has no TypeScript loader. Do not infer permission from the desktop manifest.

import { REMOTE_ACCOUNTS } from "../../../../../../src/shared/account-channels";
import { BOTS_COMMAND, ITEMS_V2_QUERY } from "../../../../../../src/shared/bots";
import { IPC_COMMANDS as c, IPC_EVENTS as e } from "../../../../../../src/shared/ipc-types";
import {
	WEB_DEVICE_CONNECTED,
	WEB_DEVICES_CHANGED,
	WEB_GRANT_PRESETS,
	WEB_PAIRING_REQUEST,
} from "../../../../../../src/shared/mobile-web";
import { SCHEDULES_COMMAND } from "../../../../../../src/shared/schedule-channels";
import { SIDEBAR_PROJECTS_COMMAND, SIDEBAR_PROJECTS_STATE } from "../../../../../../src/shared/sidebar-projects";
import { WEB_DEVICE_CHANNELS as device, WEB_HOST_CHANNELS as host } from "../../../../../../src/shared/web-host";
import { WEB_BUILD_META, WEB_PROTOCOL_VERSION } from "../../../../../../src/shared/web-protocol";

// The explicit grants and command classifications now live in the packaged
// JSON itself. Refresh only fields owned by shared code. A new channel must
// be classified there deliberately (ipc-contract.test.ts).
const file = Bun.file(`${import.meta.dir}/desktop-policy.json`);
const { policy, rpcPermissions, hostOnly, modelCommands, freeCommands } = await file.json();
const config = {
	host,
	device,
	webChannels: {
		[host.LIST_DIRS]: { dir: "invoke", permission: "workspace", heavy: true },
		[host.SAVE]: { dir: "invoke", permission: "workspace" },
		[host.OPEN]: { dir: "invoke", permission: "desktop-control" },
		[host.REVEAL]: { dir: "invoke", permission: "desktop-control" },
		[host.OPEN_EXTERNAL]: { dir: "invoke", permission: "desktop-control" },
		[host.BLOB_OPEN]: { dir: "invoke", permission: "workspace" },
		[host.BLOB_RELEASE]: { dir: "send", permission: "workspace" },
		[host.MODELS_CONFIG_READ]: { dir: "invoke", permission: "settings-write" },
		[host.MODELS_CONFIG_WRITE]: { dir: "invoke", permission: "settings-write" },
		[device.UI_PREFS_GET]: { dir: "invoke", permission: "device-self" },
		[device.UI_PREFS_SET]: { dir: "invoke", permission: "device-self" },
	},
	channels: {
		botsCommand: BOTS_COMMAND,
		remoteAccounts: REMOTE_ACCOUNTS,
		itemsQuery: ITEMS_V2_QUERY,
		schedulesCommand: SCHEDULES_COMMAND,
		batch: e.EVENTS_BATCH,
		diskFull: e.DISK_FULL,
		streams: [e.EVENTS_BATCH, e.SUBAGENT_FRAMES, e.LIVE_FRAME, e.BTW_FRAME, e.LOG_LINE, e.COMMAND_OUTPUT],
		heavy: [c.FS_SEARCH, c.FS_READ_BINARY, c.FS_LIST, c.REMOTE_LIST_DIRS],
		prefsSet: c.PREFS_SET,
		spawnTab: c.SPAWN_TAB,
		sidebarCommand: SIDEBAR_PROJECTS_COMMAND,
		sectionOrder: c.REMOTE_SET_DEVICE_SECTION_ORDER,
		rpc: [c.RPC_COMMAND, c.RPC_COMMAND_FOR_TAB],
		fileEditReport: c.FILE_EDIT_REPORT,
		desktopOnly: [WEB_DEVICES_CHANGED, WEB_DEVICE_CONNECTED, WEB_PAIRING_REQUEST],
		workspaceOnly: [SIDEBAR_PROJECTS_STATE, e.REMOTE_STATE],
		tabList: e.TAB_LIST_CHANGED,
		pictures: [e.EVENTS_BATCH, e.SUBAGENT_FRAMES],
	},
	rpcPermissions,
	hostOnly,
	protocol: WEB_PROTOCOL_VERSION,
	features: { preview: true, upload: true, passkey: false },
	policy,
	buildMeta: WEB_BUILD_META,
	presets: WEB_GRANT_PRESETS,
	modelCommands,
	freeCommands,
	ipc: {
		BENCH_RUN: c.BENCH_RUN,
		MODEL_SETUP_RUN: c.MODEL_SETUP_RUN,
		FS_MEDIA_RELEASE: c.FS_MEDIA_RELEASE,
		FS_MEDIA_STREAM: c.FS_MEDIA_STREAM,
		FS_READ_BINARY: c.FS_READ_BINARY,
		FS_SAVE_COPY: c.FS_SAVE_COPY,
		FS_UPLOAD_TO_HOST: c.FS_UPLOAD_TO_HOST,
		PREFS_GET: c.PREFS_GET,
		SESSIONS_MESSAGES: c.SESSIONS_MESSAGES,
	},
};
const contents = `${JSON.stringify(config, null, "\t")}\n`;
if (Bun.argv.includes("--check")) {
	// The document policy and the host header both apply to the 3D decoder.
	// A JavaScript eval grant would also contain the substring "unsafe-eval".
	for (const path of [
		"../../../../../../src/renderer/index.html",
		"../../../../../../src/renderer/web.html",
		"../../../tauri-shell/tauri.conf.json",
		"../../../tauri-shell/src/assets.rs",
		"server.rs",
	]) {
		const source = (await Bun.file(new URL(path, import.meta.url)).text()).split("#[cfg(test)]")[0] ?? "";
		const scripts = source.match(/script-src 'self'[^;"]*/g) ?? [];
		if (!scripts.some(rule => rule.includes("'wasm-unsafe-eval'")) || scripts.some(rule => rule.includes("'unsafe-eval'")))
			throw new Error(`Expected a WebAssembly-only eval grant in ${path}`);
	}
	if ((await file.text()) !== contents) throw new Error("Run bun native/momo/crates/remote/src/web/desktop-policy.ts");
} else await Bun.write(file, contents);
