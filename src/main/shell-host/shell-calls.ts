/**
 * The few Electron calls that are synchronous there and cannot be under the shell (it answers them from a process
 * of its own): each has an asynchronous form on the `electron` shim, and main calls these instead of the original.
 * What each one changed is in INVENTORY.md.
 */
import * as electron from "electron";
import type { PreviewExtension, PreviewExtensionReview, PreviewProfile } from "../../shared/preview-profiles";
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
		isTrustedAccessibilityClientAsync(prompt: boolean): Promise<boolean>;
		getMediaAccessStatusAsync(mediaType: string): Promise<string>;
		nativeMacPermission(permission: string, request: boolean): Promise<boolean | null>;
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
 * folders, their browsers and the checks on an extension. Main calls it only for its own app window's person.
 */
export interface PreviewProfileHost {
	list(): Promise<{ profiles: PreviewProfile[] }>;
	create(name: string): Promise<{ profile: PreviewProfile }>;
	/** Answers once the profile's pages closed, its browser ended and its folder is gone. */
	delete(id: string): Promise<{ deleted: string }>;
	stageExtension(profile: string, path: string): Promise<{ review: PreviewExtensionReview }>;
	commitExtension(profile: string, token: string, consent: boolean): Promise<{ extension: PreviewExtension }>;
	discardExtension(profile: string, token: string): Promise<unknown>;
	revokeExtension(profile: string, key: string): Promise<unknown>;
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

/** `systemPreferences.isTrustedAccessibilityClient(prompt)` (macOS). */
export function accessibilityTrusted(prompt: boolean): Promise<boolean> {
	return shim().systemPreferences.isTrustedAccessibilityClientAsync(prompt);
}

/** `systemPreferences.getMediaAccessStatus("screen") === "granted"` (macOS). */
export async function screenRecordingGranted(): Promise<boolean> {
	return (await shim().systemPreferences.getMediaAccessStatusAsync("screen")) === "granted";
}

export function nativeMacPermission(
	permission: "microphone" | "notifications",
	request: boolean,
): Promise<boolean | null> {
	return shim().systemPreferences.nativeMacPermission(permission, request);
}
