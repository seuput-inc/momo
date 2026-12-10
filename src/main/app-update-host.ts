/** Main's adapters for the appUpdate hub: localized release responses, sealed token access, confirmation,
 * and ordered shell effects at an approved quit. The hub owns the status, check, and install admission.
 */
import * as fs from "node:fs";
import { homedir } from "node:os";

import * as path from "node:path";
import { app, BrowserWindow } from "electron";
import appCompatibility from "../shared/app-compatibility.json";
import type {
	LocalBuildCandidate,
	LocalBuildOutcome,
	LocalBuildRequest,
	LocalBuildState,
	UpdateAuthInfo,
	UpdateInstallMode,
	UpdateReleaseInfo,
	UpdateStatus,
} from "../shared/ipc-types";

import { publishedReleaseSummary } from "../shared/release-summary";
import { confirmUpdateRestart, logQuitAsked, onQuitForcedExit, requestQuit } from "./app-quit";
import { writeFileAtomic } from "./atomic-file";
import { type BackgroundWork, NO_BACKGROUND_WORK } from "./background-work";
import { type HubItem, hub } from "./core/hub";
import { CoreError, core } from "./core/process";
import { markMainStep } from "./hang-watchdog";
import { mainT } from "./i18n";
import type { MainTextKey } from "./i18n-text";
import { ghRunner } from "./local/git/exec";
import { inspectLocalBuild, LOCAL_BUILD_COPY, prepareLocalBuild, removeStagedFolder } from "./local-build";
import { dataFormatOf, type LocalBuildPlatform } from "./local-build-core";
import { writeRuntimeLog } from "./runtime-log";
import type { InstallTrigger, UpdateLogDetails, WindowPresence } from "./shell-host/shell-calls";
import { systemIdleSeconds, updateHost } from "./shell-host/shell-calls";
import {
	isSwappableBundleLocation,
	macBundlePath,
	StageBundleError,
	stageBundleFromDmg,
} from "./shell-host/update-bundle";
import { executableName } from "./spawn";
import { clearUpdateToken, storedToken, storeUpdateToken, updateAuthInfo } from "./update-auth";
import { scrubUpdateText } from "./update-redaction";
import {
	checkRepoAccess,
	downloadInstaller,
	GITHUB_API_REPO,
	lookupRelease,
	type PlatformRelease,
	ReleaseFeedError,
	setUpdateNetwork,
	UPDATE_ASSETS,
	UPDATE_METADATA_ERROR,
	UPDATE_PLATFORM_ERROR,
} from "./update-release";

/** The host reads the checkout's or packaged app's package.json, including for a pinned snapshot. */
export function appVersion(): string {
	return app.getVersion();
}

/** Current status, replayed to any window that asks (renderer boot/refresh). */
let current: UpdateStatus = { state: "idle" };
let installMode: UpdateInstallMode = "automatic";
type OfferedRelease = { readonly installer: PlatformRelease; readonly info: UpdateReleaseInfo };

/** The verified installer: the Windows setup in electron-updater's old cache folder, or the manual DMG in Downloads. */
let downloadedInstallerPath: string | undefined;
/** Running bundle the relaunch mode replaces (`/Applications/Momo.app`). */
let ownBundle: string | undefined;
/** Verified new bundle waiting for the swap (relaunch mode), and the version it must report once it starts. */
let staged: { app: string; version: string } | undefined;
/** The approved quit came from "Restart & install": reopen after the swap. */
let relaunchAfterSwap = false;
/** The relaunch swap helper was started; a forced exit after `will-quit` must not start a second one. */
let swapLaunched = false;
/** Dev/test seam (`OMP_DEV_UPDATE_STAGED` on Windows, unpackaged): a pretend NSIS update whose install only quits. */
let devDryInstall = false;
let owner: number | undefined;
let probe: AutoInstallProbe | undefined;
let localCleanup: Promise<void> = Promise.resolve();
let platform = process.platform;

function call<T>(method: string, params?: unknown): T {
	if (owner === undefined) throw new Error("App updater is not connected");
	return hub().call<T>(owner, method, params);
}
function later<T>(method: string, params?: unknown): Promise<T> {
	if (owner === undefined) return Promise.reject(new Error("App updater is not connected"));
	return hub().callLater<T>(owner, method, params);
}

/** The probe's background-work ask, for a click on "Restart & install"; null before `setupUpdater`. */
let askBackgroundWork: (() => Promise<BackgroundWork>) | null = null;
/** Each tick's look at the facts; a dev run shortens the countdown with OMP_DEV_UPDATE_AUTO_COUNTDOWN_MS. */

/** What the auto-install decision reads from the app (index.ts owns prefs and the tab pool). */
export interface AutoInstallProbe {
	/** A test can drive this core instance on its clock, simulating either installer on the real host. */
	platform?: NodeJS.Platform;
	manualClock?: boolean;
	windows?: () => number[];

	/** Pref `appAutoUpdate`. */
	enabled?: () => boolean;
	/** Continue interrupted work after relaunch is on. */
	resumes?: () => boolean;
	/** A tab runs a turn or compacts, or an ask is open (this computer's tabs and the ones it hosts). */
	busy: () => boolean;
	/** An ask or an approval waits on the person (a subset of `busy`; the log names it as the reason). */
	asking: () => boolean;
	/** A tab compacts its context: a resume-on restart waits for it (a cut compaction does not resume). */
	compacting: () => boolean;
	/** An agent is opening a session that has not taken its first message yet: a restart now would lose the message. */
	opening?: () => boolean;
	openingUntil?: () => number;
	/** Running background subagents and jobs of every tab on this computer, asked fresh (`background-work.ts`). */
	backgroundWork: () => Promise<BackgroundWork>;
	/** The proxy `proxy.resolve` picks; the release lookup and the installer download go through it. */
	proxy: () => Promise<string | undefined>;
}

/** The trigger of the install in progress; unset until one starts, so an approved quit with an update staged counts as `quit`. */
let installTrigger: InstallTrigger | undefined;

/**
 * One decision line in `gui-runtime.jsonl` (source `app-update`, info level). The caller never passes a token or
 * a URL: raw error text goes through `failureReason`.
 */
function logUpdate(message: "check" | "download" | "scheduler" | "swap", details: UpdateLogDetails): void {
	writeRuntimeLog({ source: "app-update", message, details: { level: "info", ...details } });
}

/** A failure's raw text for the log: without the update token or any URL (a signed asset URL carries credentials). */
function failureReason(error: unknown, token?: string): string {
	return scrubUpdateText(error instanceof Error ? error.message : String(error), [token]);
}

export function readRelaunchPresence(): Promise<WindowPresence | null> {
	return updateHost()
		.updateReceipt<WindowPresence | null>({ action: "presence" })
		.catch(() => null);
}

function noteInstallHelper(trigger: InstallTrigger): void {
	if (current.state !== "downloaded") return;
	void updateHost()
		.updateReceipt<UpdateLogDetails>({
			action: "record",
			mode: "nsis",
			trigger,
			version: current.version,
			local: !!current.local,
		})
		.then(
			details => logUpdate("swap", details),
			error => logUpdate("swap", { event: "install-marker-failed", reason: failureReason(error) }),
		);
}

/** An approved quit with an update staged installs it, though nothing asked: the quit is the trigger. */
function quitInstallTrigger(): InstallTrigger | undefined {
	if (installTrigger === undefined && owner !== undefined) call("begin", { trigger: "quit" });
	return installTrigger;
}

let startNoted = false;

export async function noteAppStarted(): Promise<void> {
	if (startNoted) return;
	startNoted = true;
	pruneStartedCache();
	try {
		const result = await updateHost().updateReceipt<{
			logs: UpdateLogDetails[];
			local: LocalBuildOutcome | null;
			held: string | null;
		}>({
			action: "started",
		});
		for (const details of result.logs) {
			if (typeof details.reason === "string") details.reason = failureReason(details.reason);
			logUpdate("swap", details);
		}
		if (owner !== undefined) call("started", { held: result.held, local: result.local });
	} catch (error) {
		logUpdate("swap", { event: "start-mark-failed", reason: failureReason(error) });
	}
}

function windowsUpdaterCache(): string {
	return path.join(process.env.LOCALAPPDATA || path.join(homedir(), "AppData", "Local"), "momo-updater");
}

function windowsSetup(): string {
	return path.join(windowsUpdaterCache(), "pending", UPDATE_ASSETS.windows);
}

function pruneStartedCache(): void {
	if (owner !== undefined && platform === "win32" && app.isPackaged)
		void later("pruneCache", { root: windowsUpdaterCache() }).catch(error =>
			logUpdate("download", { event: "cache-prune-failed", reason: failureReason(error) }),
		);
}

/**
 * Windows: an approved quit (exit code 0) installs a downloaded update silently and starts nothing after it. Only a
 * quit that is the install's own trigger does (`will-quit` made it so): never after a restart already started the
 * setup, and never for a version whose start failed before, which only "Restart & install" installs, with its start
 * check.
 */
function installAtQuit(exitCode: number): void {
	if (installMode !== "automatic" || devDryInstall || exitCode !== 0) return;
	if (installTrigger !== "quit" || !downloadedInstallerPath) return;
	updateHost().installSetupAtExit(downloadedInstallerPath);
}

function isWritable(target: string): boolean {
	try {
		fs.accessSync(target, fs.constants.W_OK);
		return true;
	} catch {
		return false;
	}
}

/** Relaunch needs a bundle we may replace; anything else gets the Finder DMG. */
function swappableBundle(bundle: string | undefined): string | undefined {
	if (bundle && isSwappableBundleLocation(bundle) && isWritable(bundle) && isWritable(path.dirname(bundle))) {
		return bundle;
	}
	return undefined;
}

function detectInstallMode(): UpdateInstallMode {
	if (platform !== "darwin") return "automatic";

	// Test seams for unpackaged preview builds; never override a release bundle.
	// Relaunch needs a writable stand-in bundle to replace (OMP_DEV_UPDATE_BUNDLE).
	if (!app.isPackaged) {
		const override = process.env.OMP_DEV_UPDATE_MODE;
		if (override === "relaunch") {
			ownBundle = swappableBundle(process.env.OMP_DEV_UPDATE_BUNDLE);
			return ownBundle ? "relaunch" : "manual";
		}
		if (override === "manual") return "manual";
	}

	// Ad-hoc or certificate-signed alike: the release ships a DMG, not the ZIP Squirrel needs.
	ownBundle = swappableBundle(app.isPackaged ? macBundlePath(app.getPath("exe")) : undefined);
	return ownBundle ? "relaunch" : "manual";
}

function updatesDirectory(): string {
	return path.join(app.getPath("userData"), "updates");
}

/** Copy the app out of the verified DMG and prove it is this app at `version`, intact. */
async function stageBundle(dmgPath: string, version: string): Promise<string> {
	if (!ownBundle) throw new Error(mainT("updates.installerMissing"));
	try {
		return await stageBundleFromDmg({ dmgPath, version, ownBundle }, request =>
			updateHost().stageUpdateBundle(request),
		);
	} catch (error) {
		if (!(error instanceof StageBundleError)) throw error;
		if (error.reason === "missing") throw new Error(mainT("updates.installerMissing"));
		if (error.reason === "verify") throw new Error(mainT("updates.hashMismatch"));
		throw new Error(`${mainT("updates.downloadFailed")} (${error.reason})`);
	}
}

/** The shell starts the helper before it reads the next quit-hook answer or forced exit request. */
function launchSwap(update: { app: string; version: string }, relaunch: boolean, trigger: InstallTrigger): void {
	void updateHost()
		.startUpdateSwap({ ...update, relaunch, trigger, local: localStaged() })
		.then(
			details => logUpdate("swap", { ...details, relaunch }),
			error => logUpdate("swap", { event: "swap-start-failed", reason: failureReason(error) }),
		);
}

async function openManualInstaller(filePath: string): Promise<void> {
	try {
		await updateHost().openUpdateImage(filePath);
	} catch {
		throw new Error(mainT("updates.openInstallerFailed"));
	}
}

/** A failed download in the words a person reads; anything else keeps the core's text (shown as the detail). */
function downloadError(error: unknown): unknown {
	if (!(error instanceof CoreError)) return error;
	if (error.code === "cache_locked" || error.code === "cache_unsafe") {
		logUpdate("download", { event: "cache-unavailable", reason: error.message });
		return new Error(`${mainT("updates.downloadFailed")} (${error.message})`);
	}
	if (error.code === "update_status") return new Error(`${mainT("updates.downloadFailed")} (${error.message})`);
	if (error.code === "update_hash") return new Error(mainT("updates.hashMismatch"));
	return new Error(error.message);
}

/** The file the installer is downloaded to. The core prepares and locks the Windows cache. */
async function installerDestination(update: PlatformRelease, mode: UpdateInstallMode): Promise<string> {
	if (mode === "automatic") return windowsSetup();
	if (update.minimumSystemVersion === undefined) throw new Error(mainT("updates.installerMissing"));
	// Manual installers land in Downloads for Finder; relaunch DMGs are private staging.
	if (mode === "relaunch") await fs.promises.mkdir(updatesDirectory(), { recursive: true });
	const destination =
		mode === "manual"
			? await updateHost().updateDestination(update.macDownloadName)
			: path.join(updatesDirectory(), update.macDownloadName);
	// Partials of releases this one superseded can never be continued.
	await updateHost().sweepUpdateFiles({
		area: mode === "manual" ? "downloads" : "updates",
		asset: path.basename(destination),
	});
	return destination;
}

async function downloadAsset({ installer, info }: OfferedRelease, token: string | undefined): Promise<void> {
	const { version, mode } = info;
	const asset = installer.file;
	const destination = await installerDestination(installer, mode);
	try {
		await downloadInstaller({
			url: installer.assetUrl,
			...(token ? { token } : {}),
			file: destination,
			...(mode === "automatic" ? { cache: { current: appVersion(), target: version } } : {}),
			size: asset.size,
			sha512: asset.sha512,
			onProgress: received =>
				call("progress", {
					version,
					percent: asset.size > 0 ? Math.min(100, Math.round((received / asset.size) * 100)) : 0,
				}),
		});
	} catch (error) {
		throw downloadError(error);
	}
	if (mode === "relaunch") {
		staged = { app: await stageBundle(destination, version), version };
		await fs.promises.rm(destination, { force: true });
		return;
	}
	downloadedInstallerPath = destination;
	// e2e/headless runs verify the download but never put Finder on screen.
	if (mode === "manual" && process.env.MOMO_HEADLESS !== "1") await openManualInstaller(destination);
}

const statusListeners = new Set<(status: UpdateStatus) => void>();

/** Main-process subscribers to every status change; returns the unsubscribe. */
export function onUpdateStatus(listener: (status: UpdateStatus) => void): () => void {
	statusListeners.add(listener);
	return () => statusListeners.delete(listener);
}

/** A click at the tray, in Settings or on a paired device follows the same core admission. */
export function applyUpdate(from: "here" | "device" = "here"): Promise<void> {
	return later("apply", { device: from === "device" });
}

/** Failure copy this module already localized when it threw (installer download/verify/open). */
const OWN_FAILURE_KEYS: readonly MainTextKey[] = [
	"updates.downloadFailed",
	"updates.hashMismatch",
	"updates.installerMissing",
	"updates.openInstallerFailed",
];

/**
 * Error status for an updater failure. Our own throws already carry localized
 * copy; anything else (electron-updater, network stack) becomes the localized
 * `fallback` headline with the raw text kept as `detail`.
 */
function failureStatus(error: unknown, fallback: MainTextKey, showInBanner: boolean): UpdateStatus {
	const raw = error instanceof Error ? error.message : String(error);
	if (OWN_FAILURE_KEYS.some(key => raw.startsWith(mainT(key)))) return { state: "error", message: raw, showInBanner };
	return { state: "error", message: mainT(fallback), detail: raw, showInBanner };
}

/** Main supplies the localized failure copy and the release summary shared with the renderer. */
async function lookup(token: string | undefined) {
	if (!app.isPackaged && process.env.OMP_DEV_UPDATE_CHECK !== "1")
		return { skipped: true, message: mainT("updates.noResult") };
	try {
		const installer = await lookupRelease({
			apiRepo: GITHUB_API_REPO,
			platform: platform === "win32" ? "windows" : "mac",
			allowPrerelease: !app.isPackaged && process.env.OMP_DEV_UPDATE_PRERELEASE === "1",
			...(token ? { token } : {}),
		});
		const summary = publishedReleaseSummary(installer.notes);
		const info = { version: installer.version, mode: installMode, ...(summary.en || summary.ko ? { summary } : {}) };
		return {
			installer,
			info,
			...(installMode !== "automatic" && process.arch !== "arm64"
				? { unsupportedArchitecture: mainT("updates.unsupportedArchitecture") }
				: {}),
		};
	} catch (error) {
		const code = error instanceof Error && "code" in error ? error.code : undefined;
		const message = mainT(
			code === UPDATE_METADATA_ERROR
				? "updates.releaseInvalid"
				: code === UPDATE_PLATFORM_ERROR
					? "updates.installerMissing"
					: "updates.checkFailed",
		);
		return {
			error: {
				code,
				message,
				detail: error instanceof Error ? error.message : String(error),
				unsupported: error instanceof ReleaseFeedError ? error.unsupportedSystem : undefined,
			},
		};
	}
}
/** The updater's current state (also what a paired device sees for this computer). */
export function updateStatus(): UpdateStatus {
	return current;
}

/**
 * A user-started check; a macOS transfer in flight keeps its state, and so does a downloaded update: it is the answer.
 * Settings › Updates checks as it opens, and a "checking" status in between made the automatic install give up its
 * round (the countdown or the waiting notice went, the max wait started over).
 */
export function checkForUpdate(manual = true): Promise<UpdateStatus> {
	return later("check", { manual });
}

export function downloadUpdate(): Promise<UpdateStatus> {
	return later("download");
}

/** The status offers a local build (only a click on this computer installs it). */
export function localStaged(): boolean {
	return current.state === "downloaded" && current.local === true;
}

function localPlatform(): LocalBuildPlatform | undefined {
	return platform === "darwin" ? "mac" : platform === "win32" ? "windows" : undefined;
}

/**
 * Stages the checked local build as the update this computer installs: the same staging (macOS: mounted, copied out,
 * signature, bundle id and version checked) and the same "Restart & install", whose start check puts the previous
 * build back when the new one does not start. It replaces a release staged meanwhile.
 */
async function switchLocalBuild(candidate: LocalBuildCandidate) {
	const copy = path.join(updatesDirectory(), LOCAL_BUILD_COPY[candidate.platform]);
	const previous = staged;
	try {
		if (candidate.platform === "mac") {
			staged = { app: await stageBundle(copy, candidate.version), version: candidate.version };
			await fs.promises.rm(copy, { force: true });
			// A quit that does not switch leaves the staged bundle: the next launch removes it by this record.
			await writeFileAtomic(localStagedRecord(), path.basename(path.dirname(staged.app)));
			// One staged bundle at a time: the release this replaces goes.
			if (previous && previous.app !== staged.app) await removeStagedFolder(updatesDirectory(), previous.app);
		} else {
			downloadedInstallerPath = copy;
		}
	} catch (error) {
		await fs.promises.rm(copy, { force: true }).catch(() => {});
		staged = previous;
		return { reason: "malformed", detail: failureReason(error) };
	}
	return null;
}

/** Drops a checked or staged local build and its files; a check then looks for releases again. */
async function cancelLocalBuild(pick: LocalBuildCandidate | null, dropStaged: boolean) {
	if (pick)
		await fs.promises
			.rm(path.join(updatesDirectory(), LOCAL_BUILD_COPY[pick.platform]), { force: true })
			.catch(() => {});
	if (dropStaged) {
		if (staged) await removeStagedFolder(updatesDirectory(), staged.app).catch(() => {});
		await fs.promises.rm(localStagedRecord(), { force: true }).catch(() => {});
		if (downloadedInstallerPath && path.dirname(downloadedInstallerPath) === updatesDirectory())
			await fs.promises.rm(downloadedInstallerPath, { force: true }).catch(() => {});
		staged = undefined;
		downloadedInstallerPath = undefined;
	}
	return null;
}

/** `updater:localBuild`: Settings' developer switch, on this computer only (`IPC_POLICY` refuses a paired page). */
export async function localBuildRequest(request: LocalBuildRequest, from: "here" | "device"): Promise<LocalBuildState> {
	return later("localBuild", { ...request, device: from === "device" });
}

/** `<updates>/local-build-staged`: the version folder a local build was staged in (macOS), until it goes. */
function localStagedRecord(): string {
	return path.join(updatesDirectory(), "local-build-staged");
}

/**
 * What a local build left at the last quit: a pick never switched to, a Windows setup that already ran, and a macOS
 * bundle staged but never installed (or the empty folder the swap left). Nothing of it outlives the next launch.
 */
async function sweepLocalBuildLeftovers(): Promise<void> {
	const updates = updatesDirectory();
	for (const name of Object.values(LOCAL_BUILD_COPY)) await fs.promises.rm(path.join(updates, name), { force: true });
	const folder = (await fs.promises.readFile(localStagedRecord(), "utf8").catch(() => "")).trim();
	if (/^\d[0-9A-Za-z.+-]*$/.test(folder)) await removeStagedFolder(updates, path.join(updates, folder, "Momo.app"));
	await fs.promises.rm(localStagedRecord(), { force: true });
}

/**
 * Whether `restartIntoUpdate` can install what is downloaded: relaunch or
 * automatic mode with its files in place. The manual DMG needs someone at the
 * Mac to drag the app, so it never qualifies.
 */
export function restartableUpdate(): boolean {
	if (current.state !== "downloaded") return false;
	if (current.mode === "relaunch") return staged !== undefined && ownBundle !== undefined;
	return current.mode === "automatic";
}

/**
 * Quit into the downloaded update and reopen (relaunch: the swap helper;
 * automatic: the NSIS setup). Callers have already confirmed
 * the quit; it stops every tab this computer runs.
 */
export function restartIntoUpdate(trigger: InstallTrigger): void {
	if (owner !== undefined) call("begin", { trigger });
}

function startApprovedInstall(trigger: InstallTrigger, retryFailed: boolean): void {
	if (current.state !== "downloaded") return;
	installTrigger = trigger;
	void updateHost()
		.updateReceipt({ action: "capture" })
		.catch(() => {});
	if (trigger === "quit") return;
	if (current.mode === "relaunch") {
		markMainStep("update", "relaunch-swap: quit");
		relaunchAfterSwap = true;
		requestQuit("update", { relaunch: true, detail: trigger });
		return;
	}
	// The setup starts off the main thread and holds the quit until that start reports; its receipt lets the shell run
	// the update teardown and the quit (quit_chain.rs).
	if (current.mode === "automatic") {
		markMainStep("update", "quit-and-install");
		if (devDryInstall) {
			requestQuit("update", { detail: `${trigger}, dry run` });
			return;
		}
		noteInstallHelper(trigger);
		logQuitAsked("update", { relaunch: true, detail: `${trigger}, installer` });
		void updateHost()
			.restartWithSetup({
				file: downloadedInstallerPath ?? windowsSetup(),
				silent: false,
				retryFailed,
			})
			.catch(error => logUpdate("swap", { event: "installer-start-failed", reason: failureReason(error) }));
	}
}

/** Pref `appAutoUpdate` changed: look at once instead of at the next tick; settles once the scheduler looked. */
export function appAutoUpdatePrefChanged(): Promise<void> {
	if (!probe || owner === undefined) return Promise.resolve();
	if (probe.manualClock) return tickTestClock(probe);
	return later("tick");
}

/** The automatic install's "Later" (the notice here, a paired page's or a paired computer's). */
export function postponeUpdate(): void {
	if (owner !== undefined) call("postpone", { now: Date.now() });
}

export function setupUpdater(options: AutoInstallProbe): void {
	probe = options;
	platform = options.platform ?? process.platform;
	installMode = detectInstallMode();
	askBackgroundWork = probe.backgroundWork;

	localCleanup = sweepLocalBuildLeftovers().catch(error =>
		logUpdate("download", { event: "local-cleanup-failed", reason: failureReason(error) }),
	);
	setUpdateNetwork({
		proxy: probe.proxy,
		// A test's stand-in for GitHub (`http://127.0.0.1:<port>`, every host's path under it: `setup::net::routed`).
		...(process.env.MOMO_TEST_UPDATE_MIRROR ? { mirror: process.env.MOMO_TEST_UPDATE_MIRROR } : {}),
	});
	openOwner(options);
	const off = core().on("ready", () => {
		if (owner === undefined && !core().shuttingDown) openOwner(options);
	});
	app.on("will-quit", off);
	// Installs interrupted by older builds keyed the partial by process id, which
	// nothing could ever continue — those orphans are the only debris a startup
	// sweep can identify for sure.
	if (platform === "darwin") {
		void updateHost()
			.sweepUpdateFiles({ area: "downloads" })
			.catch(error => {
				logUpdate("download", { event: "cleanup-failed", reason: failureReason(error) });
			});
	}
	// Updates download in the background as soon as a check finds one (Claude/Codex
	// style); the only prompt is "Restart & install". Manual DMGs still wait for a click.
	// Relaunch mode: any approved quit installs the staged bundle; "Restart"
	// additionally reopens it. `will-quit` only fires once the quit guard agreed; the quit watchdog's
	// forced `app.exit` skips it, so it starts the swap through the same once-only call.
	if (installMode === "relaunch") {
		const launchStagedSwap = (): void => {
			if (swapLaunched || !staged || !ownBundle) return;
			swapLaunched = true;
			const trigger = quitInstallTrigger();
			if (trigger) launchSwap(staged, relaunchAfterSwap, trigger);
		};
		app.on("will-quit", launchStagedSwap);
		onQuitForcedExit(launchStagedSwap);
	}
	// Windows: an approved quit installs a downloaded update silently (`installAtQuit`, at the process's `quit`, after
	// `will-quit` wrote the install marker).
	if (installMode === "automatic") {
		const offCacheLog = core().on("updateFeed.cachePruned", details =>
			logUpdate("download", details as UpdateLogDetails),
		);
		app.on("will-quit", () => {
			offCacheLog();
			if (owner !== undefined) call("stopPruning");
		});
		app.on("will-quit", () => {
			if (installTrigger === undefined && current.state === "downloaded" && quitInstallTrigger() === "quit")
				noteInstallHelper("quit");
		});
		app.on("quit", (_event: unknown, exitCode: number) => installAtQuit(exitCode));
	}

	// Dev/test seam (unpackaged only): pretend this staged bundle was downloaded and verified, so the
	// automatic install can be exercised without a release (relaunch mode with OMP_DEV_UPDATE_BUNDLE). On Windows the
	// update is a pretend NSIS one whose install only quits (`devDryInstall`): the decisions before it run as shipped.
	const devStaged = app.isPackaged ? undefined : process.env.OMP_DEV_UPDATE_STAGED;
	const devVersion = process.env.OMP_DEV_UPDATE_STAGED_VERSION ?? "0.0.0-dev";
	if (devStaged && installMode === "relaunch" && ownBundle) {
		staged = { app: devStaged, version: devVersion };
		call("stage", { state: "downloaded", version: devVersion, mode: "relaunch" });
	} else if (devStaged && installMode === "automatic") {
		devDryInstall = true;
		call("stage", { state: "downloaded", version: devVersion, mode: "automatic" });
	}
}

function hostFacts(options: AutoInstallProbe) {
	return {
		busy: options.busy(),
		asking: options.asking(),
		compacting: options.compacting(),
		opening: options.opening?.() ?? false,
		openingUntil: options.openingUntil?.() ?? 0,
		focused: BrowserWindow.getAllWindows().some(win => win.isFocused()),
		windows:
			options.windows?.() ??
			BrowserWindow.getAllWindows()
				.map(win => win.id)
				.filter(Number.isInteger),
	};
}

let sentFacts = "";
let localSnapshot: unknown;
export function updateHostFacts(): void {
	if (!probe || owner === undefined) return;
	const facts = hostFacts(probe);
	const text = JSON.stringify(facts);
	if (text === sentFacts) return;
	call("facts", facts);
	sentFacts = text;
}

async function tickTestClock(options: AutoInstallProbe): Promise<void> {
	const idleMs = (await systemIdleSeconds().catch(() => 0)) * 1000;
	call("tick", {
		now: Date.now(),
		facts: {
			...hostFacts(options),
			enabled: options.enabled?.() !== false,
			resumes: options.resumes?.() !== false,
			idleMs,
		},
	});
}

function openOwner(options: AutoInstallProbe): void {
	const id = hub().nextId();
	hub().open(
		id,
		"appUpdate",
		{
			version: appVersion(),
			mode: installMode,
			checkEnabled: app.isPackaged || process.env.OMP_DEV_UPDATE_CHECK === "1",
			userData: app.getPath("userData"),
			local: localSnapshot,
			ownFormat: dataFormatOf(appVersion(), appCompatibility.dataFormats) ?? Number.MAX_SAFE_INTEGER,
			manual: options.manualClock,
			countdownMs: Number(process.env.OMP_DEV_UPDATE_AUTO_COUNTDOWN_MS) || undefined,
			maxWaitMs: (!app.isPackaged && Number(process.env.OMP_DEV_UPDATE_AUTO_MAX_WAIT_MS)) || undefined,
		},
		{
			item(item) {
				if (item.k === "status") {
					current = item.status as UpdateStatus;
					for (const listener of statusListeners) listener(current);
				} else if (item.k === "local") localSnapshot = item.snapshot;
				else if (item.k === "install")
					startApprovedInstall(item.trigger as InstallTrigger, item.retryFailed === true);
				else if (item.k === "log")
					logUpdate(item.area as Parameters<typeof logUpdate>[0], item.details as UpdateLogDetails);
			},
			ask: answerUpdateHost,
			lost() {
				if (owner === id) owner = undefined;
			},
		},
	);
	owner = id;
	if (startNoted) pruneStartedCache();
	sentFacts = "";
	updateHostFacts();
	// Shell staging survives a core restart. An unfinished transfer can be resumed by the next check.
	if (current.state === "downloaded") call("stage", current);
	else current = { state: "idle" };
}

async function answerUpdateHost(question: string, item: HubItem): Promise<unknown> {
	const token = typeof item.token === "string" ? item.token : undefined;
	switch (question) {
		case "prepareLocal":
			await localCleanup;
			return prepareLocalBuild(item.path, localPlatform(), updatesDirectory(), installMode);
		case "inspectLocal":
			return inspectLocalBuild(item, appVersion());
		case "stageLocal":
			return switchLocalBuild(item.candidate as LocalBuildCandidate);
		case "dropLocal":
			return cancelLocalBuild(item.pick as LocalBuildCandidate | null, item.staged === true);
		case "ghRunner":
			return ghRunner(executableName("gh", process.platform));
		case "clearToken":
			await clearUpdateToken();
			return null;
		case "saveToken":
			await storeUpdateToken(String(item.token));
			return null;
		case "tokenInfo":
			return updateAuthInfo(item.source as UpdateAuthInfo["source"]);
		case "storedToken":
			return (await storedToken()) ?? null;
		case "lookup":
			return lookup(token);
		case "access":
			return checkRepoAccess(token);
		case "scrub":
			return scrubUpdateText(String(item.detail), item.secrets as string[]);
		case "confirm":
			return confirmUpdateRestart(askBackgroundWork ?? (async () => NO_BACKGROUND_WORK));
		case "openImage":
			try {
				if (!downloadedInstallerPath) throw new Error(mainT("updates.installerMissing"));
				await openManualInstaller(downloadedInstallerPath);
				return null;
			} catch (error) {
				return failureStatus(error, "updates.openInstallerFailed", true);
			}
		case "transfer":
			downloadedInstallerPath = undefined;
			staged = undefined;
			try {
				await downloadAsset(item.offer as OfferedRelease, token);
				return null;
			} catch (error) {
				return {
					failure: failureStatus(error, "updates.downloadFailed", item.manual === true),
					reason: failureReason(error, token),
				};
			}
		default:
			throw new Error(`Unknown update request ${question}`);
	}
}
