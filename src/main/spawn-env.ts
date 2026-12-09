/**
 * The login-shell environment for the processes main still starts, computed by the core (`tools.spawnEnv`,
 * `native/momo/crates/core/src/tools/env.rs`): the core's variables (main's `process.env` at its start) with the
 * managed tools' bin folders, on Windows the registry's PATH, and the login shell's exports with the merged spawn PATH
 * (`momo-shellenv`: Momo's own folders and a terminal launch's exports first, the login shell's PATH in its order,
 * launchd's defaults last, #189). The core keeps the probe and refreshes it after an install.
 *
 * The overlay keeps only what main's own `process.env` lacks, and `PATH`: an exported launch environment always beats
 * rc files. A core that cannot answer (the quit) leaves the spawn on main's own environment; it never blocks a spawn.
 */
import { core } from "./core/process";

/**
 * Overlay for a spawn over `process.env`: every login-shell variable main lacks (API keys, locale, tool config) and the
 * spawn PATH. `includeProxy`: the login shell's proxy variables too, for a spawn that applies Momo's proxy policy.
 */
export async function shellSpawnEnv(includeProxy = false): Promise<Record<string, string>> {
	const env = await core()
		.call<Record<string, string>>("tools.spawnEnv", { includeProxy })
		.then(({ result }) => result)
		.catch(() => ({}));
	return Object.fromEntries(Object.entries(env).filter(([key]) => key === "PATH" || !(key in process.env)));
}

/** The spawn PATH ({@link shellSpawnEnv}'s), main's own when the core cannot answer. */
export async function spawnPath(): Promise<string> {
	return (await shellSpawnEnv()).PATH ?? process.env.PATH ?? "";
}
