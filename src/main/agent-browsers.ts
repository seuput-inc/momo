/**
 * The browsers the Default browser setting can point agents at, as this computer has them: ego-browser (ego lite;
 * looked up on the spawn PATH like `resolveBin`, plus `~/.local/bin`, where ego's installer puts it) and the Chromium
 * browsers in their standard install places, for which the row can install the omp Browser Relay extension (stock's
 * `omp browser-relay install` writes it; Chrome forbids installing it for the user).
 *
 * The core owns the status snapshot and automatic choice and reads its own spawn PATH for the ego-browser lookup.
 */
import { homedir } from "node:os";
import { join } from "node:path";
import {
	type AgentBrowserStatus,
	CHROMIUM_BROWSER_IDS,
	CHROMIUM_BROWSER_NAMES,
	type ChromiumBrowserId,
} from "../shared/default-browser";
import { core } from "./core/process";
import type { OmpRuntime } from "./local/types";

let egoRequest: Promise<string | null> | null = null;

/** Where ego-browser is looked for besides the core's spawn PATH, which the core reads at the search. */
function egoSearch(home: string) {
	return { home, cwd: process.cwd() };
}

async function lookupEgo(): Promise<string | null> {
	const host = core();
	const cached = (await host.call<string | null>("browsers.cachedEgo", {})).result;
	if (cached !== null) return cached;
	return (await host.call<string | null>("browsers.resolveEgo", egoSearch(homedir()))).result;
}

/** Concurrent callers share the same lookup. A miss or error leaves the next caller free to retry. */
export function resolveEgoBrowser(): Promise<string | null> {
	egoRequest ??= lookupEgo().finally(() => {
		egoRequest = null;
	});
	return egoRequest;
}

/** Where the machine keeps things; a test points these at a temp folder. */
export interface BrowserPlaces {
	platform: NodeJS.Platform;
	home: string;
	/** macOS folders holding `.app` bundles. */
	appDirs: readonly string[];
	/** Windows `%ProgramFiles%`, `%ProgramFiles(x86)%` and `%LOCALAPPDATA%` roots for installed exes. */
	programDirs: readonly string[];
	/** Windows `%LOCALAPPDATA%`. */
	localAppData: string;
}

export function systemBrowserPlaces(): BrowserPlaces {
	const home = homedir();
	const env = process.env;
	const localAppData = env.LOCALAPPDATA ?? join(home, "AppData", "Local");
	return {
		platform: process.platform,
		home,
		appDirs: ["/Applications", join(home, "Applications")],
		programDirs: [env.ProgramFiles, env["ProgramFiles(x86)"], localAppData].filter(
			(dir): dir is string => typeof dir === "string" && dir.length > 0,
		),
		localAppData,
	};
}

/** A Chromium browser found on disk: what the launch needs. */
export interface FoundBrowser {
	id: ChromiumBrowserId;
	name: string;
	/** The `.app` bundle (macOS) or the exe (Windows). */
	app: string;
	dataDir: string;
	extensionsUrl: string;
}

const browsers = CHROMIUM_BROWSER_IDS.map(id => ({ id, name: CHROMIUM_BROWSER_NAMES[id] }));

/** The Chromium browsers installed in their standard places, in `auto` order. */
export async function findChromiumBrowsers(places: BrowserPlaces = systemBrowserPlaces()): Promise<FoundBrowser[]> {
	const params = { places, browsers };
	return (await core().call<FoundBrowser[]>("browsers.find", params)).result;
}

// Stock registers Google's native-messaging key on Windows; its macOS manifests also cover Brave and Chromium.
const NATIVE_HOST_BROWSERS: readonly ChromiumBrowserId[] =
	process.platform === "win32" ? ["chrome"] : ["chrome", "brave", "chromium"];

interface BrowserStatusRead {
	status: AgentBrowserStatus;
	changed: boolean;
}

/** The desktop catalog and installation roots are held with the core's page preferences. */
export function browserProbe(refresh: boolean) {
	const places = systemBrowserPlaces();
	return {
		nativeHostBrowsers: NATIVE_HOST_BROWSERS,
		probe: { places, browsers, ego: egoSearch(places.home), refresh },
	};
}

/** Spawns reuse the current probe. Settings rechecks the same cache directly in the core. */
export async function agentBrowserStatus(): Promise<AgentBrowserStatus> {
	const host = core();
	const cached = (
		await host.call<BrowserStatusRead | null>("browsers.status", {
			nativeHostBrowsers: NATIVE_HOST_BROWSERS,
		})
	).result;
	return (cached ?? (await host.call<BrowserStatusRead>("browsers.status", browserProbe(false))).result).status;
}

/** Stock registers the path-derived extension ID, so it installs directly in the final folder. */
export async function installRelayExtension(
	omp: OmpRuntime,
	id: ChromiumBrowserId,
	home: string = homedir(),
): Promise<string> {
	if (!NATIVE_HOST_BROWSERS.includes(id)) {
		throw new Error(
			`omp does not register a native messaging host for ${CHROMIUM_BROWSER_NAMES[id]} on this platform`,
		);
	}
	// The core runs it over its spawn environment with omp's folders on PATH (`omp_run_env`).
	const params = { omp: { bin: omp.bin, env: core().envSinceStart() }, id, home };
	// Stock's install has 30 s.
	return (await core().call<string>("browsers.installRelay", params, { timeoutMs: 37_000 })).result;
}
