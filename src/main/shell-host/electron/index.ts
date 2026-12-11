/**
 * The `electron` module main and electron-store import (the main bundle aliases `electron` to this
 * file). Importing it connects to the shell (`MOMO_SHELL_SOCKET`, `MOMO_SHELL_TOKEN`), says `hello` and waits
 * for the facts before any main code runs, so Electron's synchronous `app.getPath()` and friends work at module top
 * level, as they do there.
 */
import type { MacPermission } from "../../../shared/mac-permissions";
import type { UiLanguage } from "../../../shared/ui-language";
import { bindAgentPaths } from "../../agent-paths";
import { core } from "../../core/process";
import type { WatchdogSignal } from "../../hang-watchdog";
import { bindMomoPaths } from "../../momo-paths";
import type { AdmitNotification } from "../../notify-triage";
import { exitReport } from "../../quit-log";
import { appendRuntimeLogAtPath, type RuntimeLogReport, runtimeLogFile } from "../../runtime-log-core";
import type { IpcShell } from "../../web/ipc-registry";
import { ShellClient } from "../client";
import type { HostFacts } from "../facts";
import type { MacPermissionsHost, PreviewProfileHost, PreviewStreamHost, UpdateHost } from "../shell-calls";
import { decodeBin, encodeBin } from "./binary-json";
import type { BrowserWindowOptions, DesktopWindowRequest } from "./browser-window";
import { createElectron } from "./create";

const socketPath = process.env.MOMO_SHELL_SOCKET;
const token = process.env.MOMO_SHELL_TOKEN;
if (!socketPath || !token) {
	throw new Error("Momo's main runs under momo-shell: MOMO_SHELL_SOCKET and MOMO_SHELL_TOKEN are not set");
}

const client = await ShellClient.connect(socketPath);
const hello = await client.call<{ protocol: number; facts: HostFacts }>("hello", {
	token,
	pid: process.pid,
	protocol: 1,
});
if (hello.protocol !== 1) throw new Error(`The shell speaks host protocol ${hello.protocol}, this main speaks 1`);

bindAgentPaths(hello.facts);
bindMomoPaths(hello.facts);

export const appIconPath = hello.facts.appIcon.path;

/** The shell, as the diagnostics name it (`momo-shell 0.1.0`): where `process.versions.electron` used to answer. */
export const shellEngine = hello.facts.versions.engine;

export function consumeHangReports(): Promise<RuntimeLogReport[]> {
	return client.call<RuntimeLogReport[]>("app.consumeHangReports").catch((error: unknown) => {
		console.warn("[hang-watchdog]", error);
		return [];
	});
}

export function postWatchdog(signal: WatchdogSignal): void {
	void client.call("app.watchdog", signal).catch((error: unknown) => console.warn("[hang-watchdog]", error));
}

export function publishDiskFull(files: readonly string[]): void {
	void client.event("diskFull.state", { files });
}

export function onPairedPagePush(
	listener: (push: { connId: string; channel: string; payload: unknown }) => void,
): void {
	client.on("page.push", listener);
}

/** The shim owns the reserved ids and withdraws the window if the core or its tab declines. */
export async function createDesktopWindow(
	options: BrowserWindowOptions,
	create: (request: DesktopWindowRequest) => Promise<boolean>,
	attach: (id: number) => boolean,
): Promise<number | null> {
	const win = await BrowserWindow.createDesktop(options, create, handle => attach(handle.id));
	return win?.id ?? null;
}

/** The shell has matched the folder against the pool and needs a new tab or a restored layout. */
export function serveSessions(sessions: {
	spawnWindow(cwd?: string): Promise<number | null>;
	restoreWindowCwds(windows: number[]): Promise<(string | null)[] | null>;
}): void {
	client.handle("session.restoreWindowCwds", ({ windows }: { windows: number[] }) =>
		sessions.restoreWindowCwds(windows),
	);
	client.handle("session.spawnWindow", async ({ cwd }: { cwd?: unknown }) => {
		const win = await sessions.spawnWindow(typeof cwd === "string" ? cwd : undefined);
		return win === null ? null : { win };
	});
	void client.event("session.ready");
}

/** Main's UI language, which the shell's app menu and tray speak (`app.language`): at start and on every change. */
export function publishLanguage(language: UiLanguage): void {
	void client.event("app.language", { language });
}

export const admitNotification: AdmitNotification = report => client.call("app.admitNotification", report);

/**
 * Whether the system refused the last banner the shell showed (`app.bannersFailing`, notification_popup): every
 * banner's `show` or `failed` decides it, main's and the shell's own. Unreadable reads as not refused.
 */
export function bannersFailing(): Promise<boolean> {
	return client.call<boolean>("app.bannersFailing").catch(() => false);
}

/** The shell closes the desktop banners still up about `tabId` (`notification.closeTab`, notification.rs). */
export function closeTabBanners(tabId: string): void {
	client.call("notification.closeTab", { tab: tabId }).catch(() => undefined);
}

/**
 * Starts the shell's watch of the folder dialogs macOS shows on Momo's account (`system.watchFolderPrompts`, tauri-shell
 * folder_prompts.rs). The shell itself shows the one Full Disk Access notice at the first, records it and stops the
 * watch (native_sink.rs); the returned function stops it sooner.
 */
export function watchFolderPrompts(): () => void {
	client.call("system.watchFolderPrompts").catch(() => undefined);
	return () => void client.call("system.unwatchFolderPrompts").catch(() => undefined);
}

export const updateHost: UpdateHost = {
	updateReceipt: request => client.call("app.updateReceipt", request),
	startUpdateSwap: request => client.call("app.startUpdateSwap", request),
	openUpdateImage: file => client.call("app.openUpdateImage", { file }),
	restartWithSetup: request => client.call("app.restartWithSetup", request),
	installSetupAtExit: file => electron.app.installSetupAtExit(file),
	startUninstaller: () => client.call("app.startUninstaller"),
	stageUpdateBundle: request => client.call("app.stageUpdateBundle", request),
	inspectUpdateBundle: request => client.call("app.inspectUpdateBundle", request),
	updateDestination: asset => client.call("app.updateDestination", { asset }),
	async sweepUpdateFiles(request) {
		await client.call("app.sweepUpdateFiles", request);
	},
	async readUpdateTokenCiphertext() {
		const { result: present, bin } = await client.request<boolean>("updateAuth.read");
		return present ? (bin ?? Buffer.alloc(0)) : null;
	},
	updateTokenFileStatus: () => client.call("updateAuth.status"),
	saveUpdateTokenCiphertext: bytes => client.call("updateAuth.save", {}, { bin: bytes }),
	dropUpdateTokenFile: () => client.call("updateAuth.drop"),
	clearUpdateTokenFiles: () => client.call("updateAuth.clear"),
};

/** The macOS grants the shell reads and asks for (`macPermissions.*`, tauri-shell mac_permissions.rs). */
export const macPermissionsHost: MacPermissionsHost = {
	status: agentDesktop => client.call("macPermissions.status", { agentDesktop }),
	request: (permission, paneOnly, agentDesktop) =>
		client.call("macPermissions.request", { permission, paneOnly, agentDesktop }),
	askMissing: async agentDesktop =>
		(await client.call<{ asked: MacPermission[] }>("macPermissions.askMissing", { agentDesktop })).asked,
};

export const previewProfileHost: PreviewProfileHost = {
	list: () => client.call("previewProfile.list"),
	delete: id => client.call("previewProfile.delete", { id }),
};

export const previewStreamHost: PreviewStreamHost = {
	poll: (page, request) => client.call("previewStream.poll", { page, request }),
	input: (page, batch) => client.call("previewStream.input", { page, batch }),
	dialog: (page, answer) => client.call("previewStream.dialog", { page, answer }),
};

export function openPageExternal(url: string): Promise<void> {
	return electron.shell.openExternal(url, "page");
}

/** The page channels the shell serves itself; main's own callers (paired pages, agents) reach them through `ipc.call`. */
export const shellIpc: IpcShell = {
	channels: hello.facts.nativeIpc,
	routes: main => client.call("ipc.routes", main),
	call: async params =>
		decodeBin((await client.call<{ value: unknown }>("ipc.call", { ...params, args: encodeBin(params.args) })).value),
};

let stopping = false;
/** Main's app once made: its log line names the profile and the version. */
let electronApp: { getPath(name: "userData"): string; getVersion(): string } | null = null;
/** `app.exit` wrote the run's end line: the shell's stdin ending after it is the exit's own. */
let ended = false;
function endMain(reason: string): void {
	if (stopping) return;
	stopping = true;
	console.error(`[shell-host] ${reason}; exiting`);
	if (electronApp && !ended) {
		appendRuntimeLogAtPath(runtimeLogFile(electronApp.getPath("userData")), exitReport(1, reason), {
			appVersion: electronApp.getVersion(),
			platform: process.platform,
			pid: process.pid,
		});
	}
	// The cores are the shell's: main's exit closes its owner connection, which ends them and what they run. Main only
	// refuses new work and asks for their stop; it does not wait for it.
	core()
		.shutdown()
		.catch(() => undefined);
	process.exit(1);
}
client.onClose(reason => endMain(`the shell connection ended${reason ? `: ${reason.message}` : ""}`));
process.stdin.once("end", () => endMain("the shell's stdin ended"));
process.stdin.resume();

const electron = createElectron(client, hello.facts, { patchProcess: true });
// The shell spawns the cores main asks for and reports their end (`crates/core/src/owner.rs`), over a connection of
// its own that a worker thread holds (`ownerLink`).
core().ownBy({ connect: hello.facts.coreOwner, token });
electronApp = electron.app;
if (hello.facts.legacyUserDataMigration) {
	appendRuntimeLogAtPath(
		runtimeLogFile(electron.app.getPath("userData")),
		{ source: "user-data-migration", message: hello.facts.legacyUserDataMigration },
		{ appVersion: electron.app.getVersion(), platform: process.platform, pid: process.pid },
	);
}
electron.app.once("quit", () => {
	ended = true;
});

export function readPreviousRunEnd(): Promise<RuntimeLogReport | null> {
	return client
		.call<RuntimeLogReport | null>("app.previousRunEnd", { ownPid: process.pid })
		.catch((error: unknown) => {
			console.warn("[app-quit]", error);
			return null;
		});
}

// The e2e harness (MOMO_TEST_NODE_INSPECT=1: main runs under `--inspect`) evaluates specs' functions against this
// object through the inspector, where Electron's `app.evaluate` handed them the module. `__momoMenus.click` chooses
// an item of the shell's app menu or tray menu by its label, as a person does (`menu.testClick`, app_menu.rs):
// scripts/mac-menu-quit.ts quits from both, e2e/desktop.e2e.ts checks for updates.
if (process.env.MOMO_TEST_NODE_INSPECT === "1") {
	Object.defineProperty(globalThis, "__momoElectron", { value: { ...electron, updateHost }, configurable: true });
	Object.defineProperty(globalThis, "__momoMenus", {
		configurable: true,
		value: { click: (menu: "app" | "tray", label: string) => client.call("menu.testClick", { menu, label }) },
	});
}

export const {
	app,
	BrowserWindow,
	WebContentsView,
	webContents,
	session,
	protocol,
	ipcMain,
	Menu,
	dialog,
	clipboard,
	shell,
	Notification,
	screen,
	nativeTheme,
	systemPreferences,
	powerMonitor,
	powerSaveBlocker,
	net,
	nativeImage,
	safeStorage,
} = electron;

export default electron;

/** The shell's Preview tab table (`previewTabs.*`) and what it asks main back (`shell-calls.ts` `PreviewTabsHost`). */
export const previewTabsHost: import("../shell-calls").PreviewTabsHost = {
	call: (method, params) => client.call(`previewTabs.${method}`, params),
	adopt: (wc, partition) => electron.previewPages.adopt(wc, partition) as unknown as Electron.WebContents,
	release: page =>
		electron.previewPages.release(page as unknown as Parameters<typeof electron.previewPages.release>[0]),
	serve(handlers) {
		client.handle("previewAgent.start", request => handlers.agentStart(request));
		client.on("previewAgent.stop", ({ link }: { link: number }) => handlers.agentStop(link));
		client.handle("previewTabs.tunnelled", ({ url }: { url: string }) => handlers.tunnelled(url));
		const viewerState = handlers.viewerState;
		if (viewerState)
			client.on("previewTabs.viewerState", ({ win, state }: { win: number; state: unknown }) =>
				viewerState(win, state),
			);
	},
};
