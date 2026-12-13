/** Installation paths used by the setup and omp update checks. */
import { join } from "node:path";
import type { SetupPlatform } from "../../../src/shared/setup";

export function setupPlatform(platform: NodeJS.Platform = process.platform): SetupPlatform {
	return platform === "darwin" || platform === "win32" ? platform : "other";
}

/**
 * The managed tools directory: `%LOCALAPPDATA%\momo\tools` on Windows (not
 * the roaming profile: PortableGit is ~300 MB of machine-local binaries),
 * `<userData>/tools` elsewhere.
 */
export function managedToolsDir(
	platform: SetupPlatform,
	env: NodeJS.ProcessEnv,
	home: string,
	userData: string,
): string {
	if (platform !== "win32") return join(userData, "tools");
	return join(env.LOCALAPPDATA || join(home, "AppData", "Local"), "momo", "tools");
}

/** `BUN_INSTALL` (honored by both Bun install scripts) or `~/.bun`. */
export function bunInstallDir(env: NodeJS.ProcessEnv, home: string): string {
	return env.BUN_INSTALL || join(home, ".bun");
}
