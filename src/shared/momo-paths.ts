/**
 * Momo's own folders as every process names them (the core's `native/momo/crates/core/src/paths.rs` is their source;
 * main resolves them under the home folder in `src/main/momo-paths.ts`). New bots go to `~/.momo/bots/<slug>` and
 * chats without a project work in `~/momo/chats`; a bot or chat an older Momo made in `~/.omp/bots` or `~/.omp/work`
 * stays where it is and is still recognized, from the canonical folder a computer names (an older host names the
 * legacy one alone). A Windows path matches whatever its case and slashes. Dependency-free but for the path keys the
 * phone's first screen already reads.
 */

import { sameSessionPath, WIN_DRIVE } from "./session-path-match";

/** Where a new bot's folder goes, under the home folder, unless the owner picks one. */
export const BOTS_FOLDER = ".momo/bots";
/** The workspace of chats without a project, under the home folder. */
export const CHATS_FOLDER = "momo/chats";

const CANONICAL_BOTS = /^(.*?)([\\/])\.momo[\\/]bots[\\/]?$/;
const CANONICAL_CHATS = /^(.*?)([\\/])momo[\\/]chats[\\/]?$/;

/** `pattern`'s match in `path`, ignoring case for a Windows path (a drive or `\\server` one), as its disk does. */
function canonical(pattern: RegExp, path: string): RegExpExecArray | null {
	const windows = WIN_DRIVE.test(path) || path.startsWith("\\\\");
	return (windows ? new RegExp(pattern.source, "i") : pattern).exec(path);
}

/** The bots folders a computer's bots root manages: itself, and beside `<home>/.momo/bots` the legacy `<home>/.omp/bots`. */
export function managedBotRoots(root: string): string[] {
	const match = canonical(CANONICAL_BOTS, root);
	return match ? [root, `${match[1]}${match[2]}.omp${match[2]}bots`] : [root];
}

/** The folders whose sessions are a computer's chats: its chats workspace, and beside `<home>/momo/chats` the legacy `<home>/.omp/work`. */
export function chatWorkspaces(workspace: string): string[] {
	const match = canonical(CANONICAL_CHATS, workspace);
	return match ? [workspace, `${match[1]}${match[2]}.omp${match[2]}work`] : [workspace];
}

/**
 * Whether `cwd` is one of the chats folders of a computer whose chats workspace is `workspace`; a Windows path is the
 * same one in any case and with either slash.
 */
export function isChatWorkspace(cwd: string, workspace: string | null | undefined): boolean {
	return Boolean(workspace && cwd) && chatWorkspaces(workspace as string).some(each => sameSessionPath(each, cwd));
}
