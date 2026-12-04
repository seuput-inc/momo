/**
 * The stock pi-utils (and the settings handles beside it) of the fake omp install (`fixtureOmp`): stock's worktree
 * folder and path hash, and its blobs folder.
 */
import * as nodePath from "node:path";

let override: string | undefined;

export const Settings = { loadReadOnly: async (_options: { cwd: string }) => ({}) };
export const cfgWorktreeBase = { get: (_settings: unknown): string | undefined => undefined };

export function setWorktreesDir(dir: string | undefined): string | undefined {
	override = dir;
	return dir;
}

export function getWorktreesDir(): string {
	return process.env.OMP_WORKTREE_DIR ?? override ?? nodePath.join(process.env.PI_CODING_AGENT_DIR ?? "", "wt");
}

export function hashPath(absPath: string): string {
	return Bun.hash(nodePath.resolve(absPath)).toString(16).padStart(16, "0").slice(-7);
}

/** pi-utils `getBlobsDir`, for a session handed between the two apps (session-handoff.e2e.ts). */
export function getBlobsDir(): string {
	return nodePath.join(process.env.PI_CODING_AGENT_DIR ?? "", "blobs");
}
