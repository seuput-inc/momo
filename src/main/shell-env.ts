/**
 * Login-shell environment resolution for GUI-spawned processes.
 *
 * A Finder-launched app inherits launchd's bare environment
 * (PATH=/usr/bin:/bin:/usr/sbin:/sbin, no rc-file exports). Anything the
 * terminal TUI gets from the user's shell rc is missing in the GUI:
 *   - PATH entries → MCP servers / CLI tools spawned by bare name die ENOENT
 *   - provider API keys (ANTHROPIC_API_KEY, OPENAI_API_KEY, …) → providers
 *     show as unauthenticated
 *   - $VISUAL/$EDITOR → the external-editor round trip is "unavailable"
 * v0.3.1 fixed this class for proxy vars; this module fixes it for the rest
 * of the shell environment.
 *
 * Strategy (VS Code-style): dump the login shell's env once with marker
 * delimiters (rc files may print arbitrary text), cache the result, merge
 * it UNDER the process env (an explicitly exported launch env always wins),
 * and degrade to a static PATH augmentation on any failure — resolution
 * must never block a spawn.
 */

import { execFile } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, join } from "node:path";
import { compareVersions } from "../shared/version";

const PROBE_TIMEOUT_MS = 4_000;
const BEGIN = "__OMP_ENV_BEGIN__";
const END = "__OMP_ENV_END__";

const PROXY_KEYS = new Set([
	"PI_PROXY",
	"ALL_PROXY",
	"HTTP_PROXY",
	"HTTPS_PROXY",
	"NO_PROXY",
	"all_proxy",
	"http_proxy",
	"https_proxy",
	"no_proxy",
]);

/** Keys that must never be overlaid from the shell probe. */
const OVERLAY_DENYLIST = new Set([
	// Process identity / launch context owned by the app or launchd.
	"HOME",
	"LOGNAME",
	"OLDPWD",
	"PWD",
	"SHELL",
	"SHLVL",
	"TMPDIR",
	"USER",
	"_",
]);

export interface LoginShellEnv {
	/** Full parsed env from the login shell; empty when the probe failed. */
	env: Record<string, string>;
	/** PATH exactly as the login shell computes it; null when the probe failed. */
	path: string | null;
	/** $VISUAL || $EDITOR from the login shell; null when unset or probe failed. */
	editor: string | null;
}

const PROBE_FAILED: LoginShellEnv = { env: {}, path: null, editor: null };

/** The probe, shared from its start: callers that ask while it runs wait for the same shell. */
let cached: Promise<LoginShellEnv> | undefined;

/** Drop the cached probe: a stubbed SHELL/HOME in tests, a PATH an installer just changed (refreshPath). */
export function resetLoginShellEnvCache(): void {
	cached = undefined;
}

/**
 * Probe `$SHELL -ilc 'env'` once and cache; on failure every field is empty.
 * Windows has no login-shell probe: the inherited environment is complete
 * there, and spawnPath() adds the well-known per-user tool directories.
 */
export function resolveLoginShellEnv(platform: NodeJS.Platform = process.platform): Promise<LoginShellEnv> {
	if (platform === "win32") return Promise.resolve(PROBE_FAILED);
	if (cached) return cached;
	const { promise, resolve } = Promise.withResolvers<LoginShellEnv>();
	cached = promise;
	const shell = process.env.SHELL || "/bin/zsh";
	// `command` bypasses rc aliases; markers isolate rc chatter.
	const script = `command printf '%s\\n' '${BEGIN}'; command env; command printf '%s\\n' '${END}'`;
	execFile(shell, ["-ilc", script], { timeout: PROBE_TIMEOUT_MS }, (error, stdout) => {
		if (error) return resolve(PROBE_FAILED);
		const begin = stdout.indexOf(BEGIN);
		const end = stdout.lastIndexOf(END);
		if (begin === -1 || end < begin) return resolve(PROBE_FAILED);
		const env: Record<string, string> = {};
		for (const line of stdout.slice(begin + BEGIN.length, end).split("\n")) {
			const eq = line.indexOf("=");
			if (eq <= 0) continue;
			env[line.slice(0, eq)] = line.slice(eq + 1);
		}
		const path = env.PATH?.trim() ?? "";
		const editor = env.VISUAL?.trim() || env.EDITOR?.trim() || "";
		resolve({
			env,
			path: path.length > 0 ? path : null,
			editor: editor.length > 0 ? editor : null,
		});
	});
	return promise;
}

/** Homebrew's bin dirs (Apple Silicon, Intel). */
const BREW_BIN_DIRS: readonly string[] = ["/opt/homebrew/bin", "/usr/local/bin"];

/**
 * Where a brew-installed tool is looked for even when the shell's PATH omits Homebrew's bin dir.
 * `MOMO_TEST_BREW_DIRS` (a PATH-style list, empty for none) replaces it so a test launch is not
 * answered by the developer's own Homebrew.
 */
export function brewBinDirs(): readonly string[] {
	const override = process.env.MOMO_TEST_BREW_DIRS;
	return override === undefined ? BREW_BIN_DIRS : override.split(delimiter).filter(Boolean);
}

/** Existing well-known user bin dirs, used when the shell probe fails. */
function fallbackBinDirs(platform: NodeJS.Platform): string[] {
	const home = homedir();
	if (platform === "win32") {
		const local = process.env.LOCALAPPDATA || join(home, "AppData", "Local");
		const roaming = process.env.APPDATA || join(home, "AppData", "Roaming");
		return [
			join(home, ".bun", "bin"),
			join(home, ".cargo", "bin"),
			join(home, ".local", "bin"),
			join(local, "Programs", "bun"),
			join(roaming, "npm"),
			join(local, "Microsoft", "WindowsApps"),
		].filter(dir => existsSync(dir));
	}
	const candidates = [
		join(home, ".local", "bin"),
		join(home, ".bun", "bin"),
		join(home, "bin"),
		join(home, ".cargo", "bin"),
		join(home, ".volta", "bin"),
		...BREW_BIN_DIRS,
	];
	// nvm keeps no stable "current" symlink; take the newest installed node.
	try {
		const nvmDir = join(home, ".nvm", "versions", "node");
		const newest = readdirSync(nvmDir)
			.filter(entry => entry.startsWith("v"))
			.sort((a, b) => compareVersions(a, b) ?? 0)
			.at(-1);
		if (newest) candidates.push(join(nvmDir, newest, "bin"));
	} catch {
		// No nvm install — fine.
	}
	return candidates.filter(dir => existsSync(dir));
}

/**
 * launchd's default PATH (`_PATH_STDPATH`): what a Finder-launched app inherits. These entries are the
 * system's fallbacks, never a choice the person exported, so they never sit ahead of the login shell's
 * entries (Homebrew, mise, ~/.local/bin): ahead, `/usr/bin/python3` and `/usr/bin/openssl` would shadow the
 * person's own (#189).
 */
const SYSTEM_DEFAULT_DIRS: ReadonlySet<string> = new Set(["/usr/bin", "/bin", "/usr/sbin", "/sbin"]);

/**
 * The spawn PATH from the inherited one and the login shell's (or the static fallback's), first entry
 * winning on a duplicate. POSIX: the inherited entries the app or its launcher put there (Momo's own
 * folders, a terminal launch's exports) first in their order, then the shell's in its order, then the
 * inherited system defaults the shell lacks. Windows keeps the inherited PATH first: it is complete there,
 * and the additions are only per-user tool folders.
 */
export function mergeSpawnPath(
	inherited: readonly string[],
	shell: readonly string[],
	platform: NodeJS.Platform,
): string[] {
	const front =
		platform === "win32"
			? inherited
			: inherited.filter(entry => !SYSTEM_DEFAULT_DIRS.has(entry.replace(/(?<=.)\/+$/, "")));
	return [...new Set([...front, ...shell, ...inherited].filter(Boolean))];
}

/** The spawn PATH: the inherited PATH merged with the probed login-shell PATH, or the static fallback when probing failed. */
export async function spawnPath(platform: NodeJS.Platform = process.platform): Promise<string> {
	const inherited = (process.env.PATH ?? "").split(delimiter).filter(Boolean);
	const probed = await resolveLoginShellEnv(platform);
	const extra = probed.path !== null ? probed.path.split(delimiter).filter(Boolean) : fallbackBinDirs(platform);
	return mergeSpawnPath(inherited, extra, platform).join(delimiter);
}

/**
 * Env overlay for sidecar spawns: every probed shell var the process lacks
 * (API keys, locale, tool config) plus the merged PATH. Keys the launch env
 * already defines win — an exported terminal env always beats rc files.
 */
export async function shellSpawnEnv(
	platform: NodeJS.Platform = process.platform,
	includeProxy = false,
): Promise<Record<string, string>> {
	const probed = await resolveLoginShellEnv(platform);
	const overlay: Record<string, string> = {};
	for (const [key, value] of Object.entries(probed.env)) {
		if (OVERLAY_DENYLIST.has(key) || key === "PATH" || key in process.env) continue;
		// Only a spawn applying Momo's proxy policy can take the login shell's fallback.
		if (
			PROXY_KEYS.has(key) &&
			(!includeProxy || key.toLowerCase() in process.env || key.toUpperCase() in process.env)
		)
			continue;
		overlay[key] = value;
	}
	overlay.PATH = await spawnPath(platform);
	return overlay;
}

/** Editor command from process env, falling back to the login shell's $VISUAL/$EDITOR. */
export async function resolveEditorCommand(platform: NodeJS.Platform = process.platform): Promise<string | undefined> {
	const configured = process.env.VISUAL?.trim() || process.env.EDITOR?.trim();
	if (configured) return configured;
	if (platform === "win32") return "notepad";
	const probed = await resolveLoginShellEnv(platform);
	return probed.editor ?? undefined;
}
