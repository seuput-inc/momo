/**
 * Momo's own folders on this computer (`src/shared/momo-paths.ts`; the core's `paths.rs` is their source): its bots
 * under `~/.momo/bots`, its chats without a project in `~/momo/chats` and its worktrees in `~/momo/workspaces`.
 * `agentDir()` (`agent-paths.ts`) is only the external omp runtime's folder, never one of these.
 */
import * as os from "node:os";
import * as path from "node:path";

import { BOTS_FOLDER, CHATS_FOLDER, LEGACY_WORKTREES_FOLDER, WORKSPACES_FOLDER } from "../shared/momo-paths";

/**
 * The home folder Momo's own folders go under: the person's, or an end-to-end run's own (`OMP_GUI_TEST_MOMO_HOME`,
 * e2e/harness.ts), so a test app never makes or changes the person's `~/momo/chats`, `~/momo/workspaces` or
 * `~/.momo/bots`.
 */
export function momoHome(): string {
	return process.env.OMP_GUI_TEST_MOMO_HOME || os.homedir();
}

/** `~/.momo/bots`: where a new bot's folder goes. */
export function momoBotsRoot(): string {
	return path.join(momoHome(), ...BOTS_FOLDER.split("/"));
}

/** `~/momo/chats`: the workspace of chats without a project (the core makes it, `fs.defaultWorkspace`). */
export function momoChatsDir(): string {
	return path.join(momoHome(), ...CHATS_FOLDER.split("/"));
}

/** `~/momo/workspaces`: where a new worktree goes, in its repository's folder (the core picks it, `git/worktree.rs`). */
export function momoWorkspacesRoot(): string {
	return path.join(momoHome(), ...WORKSPACES_FOLDER.split("/"));
}

/** `~/.omp/wt`: where an older Momo's worktrees (`gui-<name>-<hash7>`) are, still Momo's to list and remove. */
export function legacyWorktreesRoot(): string {
	return path.join(momoHome(), ...LEGACY_WORKTREES_FOLDER.split("/"));
}

/** The folders Momo's worktrees are in, the new one first. */
export function momoWorktreeRoots(): string[] {
	return [momoWorkspacesRoot(), legacyWorktreesRoot()];
}

/** The bots registry and the root its new bots go to; the core also manages the legacy `~/.omp/bots` beside it. */
export function botStorage(userData: string) {
	return { root: momoBotsRoot(), file: path.join(userData, "bots.json") };
}
