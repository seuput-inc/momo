/**
 * The disk core owns cache locations, bounds and clears. In the app it also reads Bun's folders from its spawn
 * environment and finds bun and npm along that PATH (`disk/cache_policy.rs`, `spawnEnv`): main reads no PATH for them.
 * A test names its stand-in tools and environment instead.
 */
import * as os from "node:os";
import * as path from "node:path";
import type { DiskCareActionKind, DiskPartId } from "../../shared/disk-care";
import { coreHeld } from "../local/git/exec";
import { bunInstallDir } from "../setup/paths";

const TOOL_MS = 130_000;

/** How disk care reaches the tools whose caches it bounds. */
export interface CacheTools {
	/** The environment the tools run with; absent: the core's spawn environment, where it also finds them. */
	env?(): Promise<NodeJS.ProcessEnv>;
	/** The tool's executable on that environment's PATH, or null (with `env`). */
	find?(name: "bun" | "npm"): Promise<string | null>;
	/** `ps -axo command=`, unavailable on Windows. */
	ps: string | null;
}

type CachePart = Extract<DiskPartId, "bunCache" | "bunTranspilerCache" | "npmCache">;
type CacheAction = Extract<DiskCareActionKind, "bun-cache" | "bun-transpiler-cache" | "npm-cache">;
export type CacheHolds = Partial<Record<CachePart, string>>;

export interface LocatedCache {
	cache: { part: CachePart; action: CacheAction; maxBytes: number; checkProcesses: boolean };
	dir: string;
}

interface Tool {
	bin: string;
	cwd: string;
	env: NodeJS.ProcessEnv;
}

async function tool(name: "bun" | "npm", tools: CacheTools): Promise<Tool | null> {
	const bin = (await tools.find?.(name)) ?? null;
	return bin && tools.env ? { bin, cwd: os.homedir(), env: await tools.env() } : null;
}

export async function locateCaches(
	tools: CacheTools,
	platform: NodeJS.Platform = process.platform,
): Promise<LocatedCache[]> {
	if (!tools.env)
		return coreHeld<LocatedCache[]>("disk.locateCaches", { cwd: process.cwd(), spawnEnv: true }, TOOL_MS);
	const env = await tools.env().catch(() => null);
	const home = os.homedir();
	const named = env?.BUN_RUNTIME_TRANSPILER_CACHE_PATH;
	return coreHeld<LocatedCache[]>(
		"disk.locateCaches",
		{
			cwd: process.cwd(),
			bun: env && {
				install: path.normalize(bunInstallDir(env, home)),
				cache: env.BUN_INSTALL_CACHE_DIR,
				transpiler: named && named !== "0" ? path.resolve(named) : named,
				xdg: env.XDG_CACHE_HOME && path.normalize(env.XDG_CACHE_HOME),
				home: path.normalize((platform === "win32" ? env.USERPROFILE : env.HOME) || home),
				mac: platform === "darwin",
			},
			npm: await tool("npm", tools).catch(() => null),
		},
		TOOL_MS,
	);
}

export function cacheHolds(tools: CacheTools): Promise<CacheHolds> {
	return coreHeld(
		"disk.cacheHolds",
		{
			ps: tools.ps && { bin: tools.ps, cwd: os.homedir(), env: process.env },
		},
		TOOL_MS,
	);
}

export async function clearCache({ cache, dir }: LocatedCache, tools: CacheTools): Promise<string | null> {
	return coreHeld(
		"disk.clearCache",
		{
			part: cache.part,
			dir,
			...(tools.env ? { bun: cache.part === "bunCache" ? await tool("bun", tools) : null } : { spawnEnv: true }),
		},
		30 * 60_000,
	);
}

/** The tools as this computer has them: the core finds them along its spawn PATH. */
export function systemCacheTools(platform: NodeJS.Platform = process.platform): CacheTools {
	return { ps: platform === "win32" ? null : "ps" };
}
