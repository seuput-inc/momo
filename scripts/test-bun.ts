import { existsSync, realpathSync } from "node:fs";
import { homedir } from "node:os";
import { posix, win32 } from "node:path";

export interface ResolveBunOptions {
	env?: NodeJS.ProcessEnv;
	platform?: NodeJS.Platform;
	home?: string;
	execPath?: string;
	exists?: (file: string) => boolean;
	realpath?: (file: string) => string;
}

const POSIX_FALLBACK_DIRS = ["/opt/homebrew/bin", "/usr/local/bin"];

function pathKey(env: NodeJS.ProcessEnv, platform: NodeJS.Platform): string {
	if (platform !== "win32") return "PATH";
	return Object.keys(env).find(key => key.toUpperCase() === "PATH") ?? "PATH";
}

function pathEntries(env: NodeJS.ProcessEnv, platform: NodeJS.Platform): string[] {
	const raw = env[pathKey(env, platform)] ?? "";
	const sep = platform === "win32" ? ";" : ":";
	return raw.split(sep).filter(Boolean);
}

function isBunExecutableName(name: string, platform: NodeJS.Platform): boolean {
	const normalized = platform === "win32" ? name.toLowerCase() : name;
	return platform === "win32" ? normalized === "bun.exe" || normalized === "bun" : normalized === "bun";
}

function findBunOnPath(
	env: NodeJS.ProcessEnv,
	platform: NodeJS.Platform,
	exists: (file: string) => boolean,
): string | null {
	const pathImpl = platform === "win32" ? win32 : posix;
	const names = platform === "win32" ? ["bun.exe", "bun"] : ["bun"];
	for (const dir of pathEntries(env, platform)) {
		for (const name of names) {
			const candidate = pathImpl.join(dir, name);
			if (exists(candidate)) return candidate;
		}
	}
	return null;
}

/**
 * Resolves a runnable `bun` executable even in worker shells where `~/.bun/bin` is not on `PATH`
 * (for example when only `bunx` is symlinked into `~/.local/bin`).
 *
 * Resolution order:
 * 1. `BUN_BIN` env override (when it points to an existing file)
 * 2. Current `process.execPath` when already running under Bun
 * 3. `bun` / `bun.exe` on `PATH`
 * 4. `BUN_INSTALL/bin` and `<home>/.bun/bin`
 * 5. Target or sibling of `bunx` on `PATH` (resolving symlinks such as `~/.local/bin/bunx -> ~/.bun/bin/bun`)
 * 6. Standard POSIX Homebrew / local bin directories
 */
export function resolveBunBin(options: ResolveBunOptions = {}): string | null {
	const platform = options.platform ?? process.platform;
	const env = options.env ?? process.env;
	const home = options.home ?? (platform === "win32" ? env.USERPROFILE || homedir() : env.HOME || homedir());
	const execPath = options.execPath ?? process.execPath;
	const exists = options.exists ?? existsSync;
	const realpath = options.realpath ?? realpathSync;
	const pathImpl = platform === "win32" ? win32 : posix;
	const bunNames = platform === "win32" ? ["bun.exe", "bun"] : ["bun"];
	const bunxNames = platform === "win32" ? ["bunx.exe", "bunx"] : ["bunx"];

	const explicit = env.BUN_BIN?.trim();
	if (explicit && exists(explicit)) return explicit;

	if (execPath && isBunExecutableName(pathImpl.basename(execPath), platform) && exists(execPath)) {
		return execPath;
	}

	const onPath = findBunOnPath(env, platform, exists);
	if (onPath) return onPath;

	const installDirs = [env.BUN_INSTALL?.trim(), home ? pathImpl.join(home, ".bun") : undefined].filter(
		(dir): dir is string => Boolean(dir),
	);
	for (const installDir of installDirs) {
		for (const name of bunNames) {
			const candidate = pathImpl.join(installDir, "bin", name);
			if (exists(candidate)) return candidate;
		}
	}

	for (const dir of pathEntries(env, platform)) {
		for (const name of bunxNames) {
			const bunxPath = pathImpl.join(dir, name);
			if (!exists(bunxPath)) continue;
			try {
				const resolved = realpath(bunxPath);
				if (isBunExecutableName(pathImpl.basename(resolved), platform) && exists(resolved)) {
					return resolved;
				}
				for (const bunName of bunNames) {
					const sibling = pathImpl.join(pathImpl.dirname(resolved), bunName);
					if (exists(sibling)) return sibling;
				}
			} catch {
				// Ignore dangling symlinks or inaccessible targets and keep searching.
			}
		}
	}

	if (platform !== "win32") {
		for (const dir of POSIX_FALLBACK_DIRS) {
			const candidate = pathImpl.join(dir, "bun");
			if (exists(candidate)) return candidate;
		}
	}

	return null;
}

/** Resolved path to `bun`, falling back to bare `"bun"` when no concrete binary is found. */
export function bunBin(options: ResolveBunOptions = {}): string {
	return resolveBunBin(options) ?? "bun";
}

/**
 * Ensures `env`'s `PATH` includes the directory containing `bun` when `bun` is installed outside `PATH`.
 * Leaves `env` untouched when `bun` is already on `PATH` or cannot be found.
 * Necessary so scripts launched with `#!/usr/bin/env bun` (such as `~/.bun/bin/omp` or fake test bins) also resolve `bun`.
 */
export function ensureBunOnPath(
	env: NodeJS.ProcessEnv = process.env,
	options: Omit<ResolveBunOptions, "env"> = {},
): string | null {
	const platform = options.platform ?? process.platform;
	const exists = options.exists ?? existsSync;
	const already = findBunOnPath(env, platform, exists);
	if (already) return already;

	const resolved = resolveBunBin({ ...options, env, platform, exists });
	if (!resolved) return null;

	const pathImpl = platform === "win32" ? win32 : posix;
	const dir = pathImpl.dirname(resolved);
	const key = pathKey(env, platform);
	const sep = platform === "win32" ? ";" : ":";
	const current = env[key] ?? "";
	const entries = current.split(sep).filter(Boolean);
	const normalize = (entry: string) => (platform === "win32" ? entry.replace(/[\\/]+$/, "").toLowerCase() : entry);
	if (!entries.some(entry => normalize(entry) === normalize(dir))) {
		env[key] = current ? `${current}${sep}${dir}` : dir;
	}
	return resolved;
}
