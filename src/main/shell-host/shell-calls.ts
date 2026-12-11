/**
 * The few Electron calls that are synchronous there and cannot be under the shell (it answers them from a process
 * of its own): each has an asynchronous form on the `electron` shim, and main calls these instead of the original.
 * What each one changed is in INVENTORY.md.
 */
import * as electron from "electron";
import type { MacPermission, MacPermissionStatus } from "../../shared/mac-permissions";
import type { PreviewProfile } from "../../shared/preview-profiles";
import type { InspectBundleReply, StageBundleReply, StageBundleRequest } from "./update-bundle";

export type UpdateSweep = { area: "downloads"; asset?: string } | { area: "updates"; asset: string };
export type WindowPresence = "hidden" | "minimized" | "behind";
export type InstallTrigger = "auto" | "user click" | "quit";
export type UpdateLogDetails = Record<string, string | number | boolean>;
export type UpdateReceipt =
	| { action: "capture" | "started" | "presence" }
	| { action: "record"; mode: "nsis" | "relaunch"; trigger: InstallTrigger; version: string; local: boolean };
export interface UpdateSwap {
	app: string;
	version: string;
	relaunch: boolean;
	trigger: InstallTrigger;
	local: boolean;
}

export interface UpdateHost {
	updateReceipt<T>(request: UpdateReceipt): Promise<T>;
	startUpdateSwap(request: UpdateSwap): Promise<UpdateLogDetails>;
	openUpdateImage(file: string): Promise<void>;
	restartWithSetup(request: { file: string; silent: boolean; retryFailed: boolean }): Promise<void>;
	installSetupAtExit(file: string): void;
	startUninstaller(): Promise<void>;
	stageUpdateBundle(request: StageBundleRequest): Promise<StageBundleReply>;
	/** macOS: a local build's image in `<userData>/updates`, mounted read-only and read (the local build switch). */
	inspectUpdateBundle(request: { dmgPath: string }): Promise<InspectBundleReply>;
	updateDestination(asset: string): Promise<string>;
	sweepUpdateFiles(request: UpdateSweep): Promise<void>;
	readUpdateTokenCiphertext(): Promise<Buffer | null>;
	updateTokenFileStatus(): Promise<{ hasStoredToken: boolean; droppedReason: string | null }>;
	saveUpdateTokenCiphertext(bytes: Buffer): Promise<void>;
	dropUpdateTokenFile(): Promise<void>;
	clearUpdateTokenFiles(): Promise<void>;
}

interface AsyncForms {
	updateHost: UpdateHost;
	clipboard: { readTextAsync(): Promise<string> };
	powerMonitor: {
		getSystemIdleTimeAsync(): Promise<number>;
		desktopAway(): boolean | undefined;
		on(event: "desktop-away", listener: (away: boolean | undefined) => void): unknown;
	};
	systemPreferences: {
		getAnimationSettingsAsync(): Promise<{ prefersReducedMotion: boolean }>;
	};
}

// The shim's asynchronous forms are not in Electron's own typings: one named view of them, read when a call is made
// (a test that replaces `electron` without them must still load this module).
const shim = (): AsyncForms => electron as unknown as AsyncForms;

export function updateHost(): UpdateHost {
	return shim().updateHost;
}

/**
 * The shell's opt-in persistent Preview profiles (`previewProfile.*`, crates/shell/PROTOCOL.md §6a): it owns their
 * folders, their browsers and the checks on an extension. Main asks only a `delete` (its Preview pages close first)
 * and the list that answers it; the core asks every other change on the shell's port (`ipc/preview.rs`).
 */
export interface PreviewProfileHost {
	list(): Promise<{ profiles: PreviewProfile[] }>;
	/** Answers once the profile's pages closed, its browser ended and its folder is gone. */
	delete(id: string): Promise<{ deleted: string }>;
}

/**
 * A paired viewer's page stream, which the shell runs (`previewStream.*`, `tauri-shell/src/preview/stream.rs`, B3-48
 * #436). The app's viewers reach it through the core's `preview:stream-*` channels; only the standalone stream e2e
 * fixture, which has no core, asks it from main. `page` is the offscreen page's contents id.
 */
export interface PreviewStreamHost {
	poll(page: number, request: unknown): Promise<unknown>;
	input(page: number, batch: unknown): Promise<unknown>;
	dialog(page: number, answer: unknown): Promise<unknown>;
}

/**
 * The shell's logical Preview tab table (`previewTabs.*`, `tauri-shell/src/preview/tabs`, B3-50 #439). The app's
 * windows and viewers reach it through the core's `preview:*` channels; main calls it for Memory Saver's policy and
 * clock, `gui_visualize`'s visuals, the agent relay's word, and (the stream e2e fixture, which has no core) commands.
 * It asks main back for the agent relay (`previewAgent.start`/`stop`), a paired tab's port stand-ins
 * (`previewTabs.tunnelled`), and, without a core, to deliver a viewer's state (`previewTabs.viewerState`).
 */
export interface PreviewTabsHost {
	call<T = unknown>(method: string, params: Record<string, unknown>): Promise<T>;
	/** A Preview page the table made, as main's `WebContents` while the agent relay holds it. */
	adopt(wc: number, partition: string): electron.WebContents;
	release(page: electron.WebContents): void;
	serve(handlers: {
		agentStart(request: unknown): Promise<void>;
		agentStop(link: number): void;
		tunnelled(url: string): boolean;
		viewerState?(win: number, state: unknown): void;
	}): void;
}

/** The shell's Preview tab table; null under a host without it (a test's fake `electron`). */
export function previewTabsHost(): PreviewTabsHost | null {
	return (electron as unknown as { previewTabsHost?: PreviewTabsHost }).previewTabsHost ?? null;
}

/** The shell's page streams; null under a host without them (a test's fake `electron`). */
export function previewStreamHost(): PreviewStreamHost | null {
	return (electron as unknown as { previewStreamHost?: PreviewStreamHost }).previewStreamHost ?? null;
}

/** The shell's profiles; null under a host without them (a test's fake `electron`). */
export function previewProfileHost(): PreviewProfileHost | null {
	return (electron as unknown as { previewProfileHost?: PreviewProfileHost }).previewProfileHost ?? null;
}

/**
 * Why `safeStorage` cannot encrypt, in the shell's words (`KEYCHAIN_WOULD_ASK` when the macOS keychain would have shown
 * a dialog); null while it can. Asking settles the key (the shell reads it once, and a refusal stays for the run).
 */
export function safeStorageUnavailableReason(): string | null {
	const storage = (electron as unknown as { safeStorage: { getUnavailableReason?: () => string | null } }).safeStorage;
	return storage.getUnavailableReason?.() ?? null;
}

/**
 * The folder of the default session's HTTP cache, as the shell keeps it (`<userData>/shell-webview/Default/Cache`); null
 * when it is not told (Electron has no such call: its cache is `<userData>/Cache`).
 */
export function defaultSessionCachePath(): string | null {
	const session = electron.session.defaultSession as unknown as { getCachePath?: () => string | null };
	return session.getCachePath?.() ?? null;
}

/** `clipboard.readText()`. */
export function readClipboardText(): Promise<string> {
	return shim().clipboard.readTextAsync();
}

/** `systemPreferences.getAnimationSettings().prefersReducedMotion`: the shell's read of the OS (`theme.facts`). */
export async function prefersReducedMotion(): Promise<boolean> {
	return (await shim().systemPreferences.getAnimationSettingsAsync()).prefersReducedMotion;
}

/** `powerMonitor.getSystemIdleTime()`, in seconds; a failure of any kind is a rejection, never a throw. */
export async function systemIdleSeconds(): Promise<number> {
	return shim().powerMonitor.getSystemIdleTimeAsync();
}

/**
 * Whether the person is away from this computer: the shell's read (`power.desktopAway`, power.rs: the screen locked,
 * or no keyboard or mouse input for 3 minutes); undefined until it said, which never silences a phone.
 */
export function desktopAway(): boolean | undefined {
	// A test launch says it (e2e/fixture/shell-launch.ts: "0", present): a runner nobody touches reads away.
	const forced = process.env.MOMO_TEST_DESKTOP_AWAY;
	if (forced === "0" || forced === "1") return forced === "1";
	return shim().powerMonitor.desktopAway();
}

/** Each change of `desktopAway()`. */
export function onDesktopAwayChange(listener: (away: boolean | undefined) => void): void {
	shim().powerMonitor.on("desktop-away", listener);
}

/**
 * The shell's macOS grants (`macPermissions.*`, tauri-shell mac_permissions.rs): it reads and asks them as the signed
 * app and remembers its own asks (pref `macPermissionsRequested`). `agentDesktop` is the executable sessions run, or
 * null; the shell runs it for Screen Recording's state and ask.
 */
export interface MacPermissionsHost {
	status(agentDesktop: string | null): Promise<MacPermissionStatus | null>;
	request(
		permission: MacPermission,
		paneOnly: boolean,
		agentDesktop: string | null,
	): Promise<MacPermissionStatus | null>;
	askMissing(agentDesktop: string | null): Promise<MacPermission[]>;
}

/** What Settings, a paired device and the launch's automatic asks call (`status`/`request` on this machine). */
export interface MacPermissions {
	status(): Promise<MacPermissionStatus | null>;
	request(permission: MacPermission, paneOnly?: boolean): Promise<MacPermissionStatus | null>;
	/** Asks macOS for a missing computer-use grant Momo never asked for; what it asked. */
	askMissing(): Promise<MacPermission[]>;
}

/** The shell's grants, each call naming the agent-desktop a session started now runs (none under a test's fake). */
export function macPermissions(agentDesktop: () => Promise<string | null>): MacPermissions {
	const host = (electron as unknown as { macPermissionsHost?: MacPermissionsHost }).macPermissionsHost;
	const executable = () => agentDesktop().catch(() => null);
	return {
		status: async () => (host ? host.status(await executable()) : null),
		request: async (permission, paneOnly = false) =>
			host ? host.request(permission, paneOnly, await executable()) : null,
		askMissing: async () => (host ? host.askMissing(await executable()) : []),
	};
}
