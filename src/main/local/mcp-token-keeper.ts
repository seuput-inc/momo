/**
 * Keeps the person's MCP sign-ins fresh while a tab on another backend (Claude Code, Codex CLI, Antigravity) runs.
 * Such a tab's backend gets the person's omp servers with their stored access token (`agent::user_mcp`, which reads
 * omp's credential store and never refreshes it), and only an omp session refreshed a token: with no omp tab open a
 * signed-in remote server ran out within the hour, fell out of the tab's launch as "sign-in expired" and had to be
 * signed in again (#186). While a tab in a folder lives, the stock helper refreshes, with stock's own refresh, every
 * stored sign-in of that folder's servers that runs out soon (`stock-helper/mcp.ts` `mcp.refresh`), at once and then
 * every few minutes; the tab's next turn takes the fresh token (Antigravity and Codex reopen on it).
 */

/** Inside stock's 5-minute refresh lead (`stock-helper/mcp.ts` `REFRESH_AHEAD_MS`): no token runs out between passes. */
export const MCP_REFRESH_EVERY_MS = 4 * 60_000;

type Refresh = (cwd: string) => Promise<unknown>;

const folders = new Map<string, { holders: number; timer: ReturnType<typeof setInterval> }>();

/** Holds `cwd`'s sign-ins fresh until the returned release is called (once per hold; a second call does nothing). */
export function keepMcpSignInsFresh(cwd: string, refresh: Refresh, everyMs = MCP_REFRESH_EVERY_MS): () => void {
	const held = folders.get(cwd);
	if (held) held.holders += 1;
	else {
		const pass = () => void refresh(cwd).catch(() => undefined);
		const timer = setInterval(pass, everyMs);
		timer.unref?.();
		folders.set(cwd, { holders: 1, timer });
		pass();
	}
	let released = false;
	return () => {
		if (released) return;
		released = true;
		const entry = folders.get(cwd);
		if (!entry) return;
		entry.holders -= 1;
		if (entry.holders > 0) return;
		clearInterval(entry.timer);
		folders.delete(cwd);
	};
}

/** The folders held now (tests). */
export function heldMcpFolders(): string[] {
	return [...folders.keys()];
}
