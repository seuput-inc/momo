/**
 * Momo's own folders on this computer, as the native shell resolved them at launch from the core's `paths.rs` (their
 * single source; the page's matchers are `src/shared/momo-paths.ts`): its bots under `~/.momo/bots`, its chats without
 * a project in `~/momo/chats` and its worktrees in `~/momo/workspaces`, all under the person's home or an end-to-end
 * run's own (`MOMO_TEST_MOMO_HOME`, e2e/harness.ts). `agentDir()` (`agent-paths.ts`) is only the external omp
 * runtime's folder, never one of these.
 */
import * as path from "node:path";

import type { HostFacts } from "./shell-host/facts";

type MomoPaths = Pick<HostFacts, "momoPaths">;

/** The roots the native shell resolves at launch, before main constructs any services. */
let host: MomoPaths | undefined;

export function bindMomoPaths(facts: MomoPaths): void {
	host = facts;
}

function roots(): HostFacts["momoPaths"] {
	const resolved = host?.momoPaths;
	if (!resolved) throw new Error("Missing Momo folders from the native shell");
	return resolved;
}

/** The home folder Momo's own folders go under. */
export function momoHome(): string {
	return roots().home;
}

/** `~/.momo/bots`: where a new bot's folder goes. */
export function momoBotsRoot(): string {
	return roots().botsRoot;
}

/** `~/momo/workspaces`: where a new worktree goes, in its repository's folder (the core picks it, `git/worktree.rs`). */
export function momoWorkspacesRoot(): string {
	return roots().workspacesRoot;
}

/** `~/.omp/wt`: where an older Momo's worktrees (`gui-<name>-<hash7>`) are, still Momo's to list and remove. */
export function legacyWorktreesRoot(): string {
	return roots().legacyWorktreesRoot;
}

/** The folders Momo's worktrees are in, the new one first. */
export function momoWorktreeRoots(): string[] {
	return [momoWorkspacesRoot(), legacyWorktreesRoot()];
}

/** The bots registry and the root its new bots go to; the core also manages the legacy `~/.omp/bots` beside it. */
export function botStorage(userData: string) {
	return { root: momoBotsRoot(), file: path.join(userData, "bots.json") };
}
