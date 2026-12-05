/**
 * The projects a device's sidebar lists, kept apart from its sessions (as Codex desktop keeps its saved workspace
 * roots apart from its threads). A project the person opened or added stays listed when its last session goes, and
 * leaves only by the person's "Remove from sidebar", which deletes no file and no session. A project only sessions
 * brought in (an agent's session ran in that folder; `by: "sessions"`) leaves with its last session unless it is
 * pinned. Each computer keeps its own list (a paired host's sidebar section shows the host's), in main's prefs under
 * `SIDEBAR_PROJECTS_PREF`.
 *
 * A project is a folder: a main checkout, a subfolder of one, or a plain folder. A linked worktree is never one; it
 * names the project it was cut from (main resolves it before a path is stored).
 */

import { type AutopilotRun, isMomoWorktreeFolder, type WorktreeKind } from "./project-origin";
import { normalizeSessionPathKey } from "./session-path-match";
import { readSidebarPrefs, type SidebarChange, type SidebarEntryField, type SidebarPrefs } from "./sidebar-prefs";

export const SIDEBAR_PROJECTS_COMMAND = "sidebar-projects:command";
/** Pushed on every change: an `IpcSidebarProjects` (`device` unset for this computer's own list). */
export const SIDEBAR_PROJECTS_STATE = "sidebar-projects:state";
export const SIDEBAR_PROJECTS_PREF = "sidebarProjects";

export interface SidebarProject {
	path: string;
	/** When it entered the list (ms; a folder found with sessions: its newest session's start): an empty project's
	 *  place among the others by recency. */
	addedAt: number;
	/** Its folder is gone from disk: still listed (dimmed), until the person removes it or it comes back. */
	missing?: true;
	/**
	 * Listed only because sessions ran in its folder (no person opened or added it): it leaves the list with its last
	 * session, unless pinned, and comes back with the next. The person opening or adding it clears this.
	 */
	by?: "sessions";
}

/** A drive folder or this machine's WSL UNC share, not an SMB server or Win32 device namespace. */
export function isLocalWindowsProject(path: string): boolean {
	return /^(?:[a-z]:[\\/]|[\\/]{2}(?:wsl\$|wsl\.localhost)[\\/](?!\.{1,2}(?:[\\/]|$))[^\\/:*?"<>|]+(?:[\\/]|$))/i.test(
		path,
	);
}

/**
 * The host's arrangement a paired view draws and edits. The keyed entries (groups, colors, emoji, parents) are absent
 * from a host older than them.
 */
export type SidebarLayout = Pick<
	SidebarPrefs,
	"pinnedGroups" | "pinnedSessions" | "archivedSessions" | "groupOrder" | "sessionOrder"
> &
	Partial<Pick<SidebarPrefs, SidebarEntryField>>;

export type SidebarLayoutChange = Extract<
	SidebarChange,
	{
		op:
			| "set-group-pinned"
			| "set-session-pinned"
			| "set-sessions-archived"
			| "set-group-order"
			| "set-session-order"
			| "set-entry"
			| "rename-project-group";
	}
>;

export interface SidebarProjectsState {
	botsRoot?: string;
	/** This host's shareable arrangement, absent on a host without layout support. */
	layout?: SidebarLayout;
	projects: SidebarProject[];
	/**
	 * Folders the person removed: their sessions stay on disk but list under no project until the person opens the
	 * folder again (a session found there later does not bring it back).
	 */
	removed: string[];
	/**
	 * Each session folder that is a linked worktree → the project it was cut from, as git on that computer says (a
	 * paired device cannot ask the host's git): its sessions are rows of that project, never a project of their own. A
	 * worktree removed since (listed in `gone`) keeps naming its project, so a session of it a tab holds stays there.
	 */
	worktrees: Record<string, string>;
	/**
	 * What each linked worktree folder in `worktrees` is (an agent's, an Autopilot run's, any other), as git on that
	 * computer says while the folder is there: a paired device cannot ask the host's git, and an agent worktree's
	 * sessions fold into their project as they do in the host's own sidebar (`sidebarRows`). Absent from an older
	 * host.
	 */
	worktreeKinds?: Record<string, WorktreeKind>;
	/**
	 * Which Autopilot run each live worktree folder in `worktrees` belongs to (the run's own folder or one of its
	 * children's, by the branch git on that computer reads): a paired device groups a run's children under the run's
	 * row as this computer's sidebar does (`sidebarRows`' `runOf`). Absent from an older host.
	 */
	autopilotRuns?: Record<string, AutopilotRun>;
	/**
	 * Session folders that are gone from disk (a removed worktree, a deleted folder), as that computer sees it: a paired
	 * device places their sessions by `sidebarRows`, as this computer's own sidebar does (a gone worktree's
	 * sessions leave, a gone project's stay under it, dimmed). Absent from an older host.
	 */
	gone?: string[];
	/**
	 * Listed projects another local profile of that computer owns (`src/shared/profiles.ts`): its sidebar hides them
	 * and their sessions until that profile is active again or the project moves here. Never stored with the list.
	 */
	foreign?: string[];
}

export type SidebarProjectsRequest =
	| { action: "get"; registeredOnly?: boolean }
	| { action: "add"; path: string }
	| { action: "remove"; path: string }
	| { action: "layout"; change: SidebarLayoutChange };

export interface IpcSidebarProjects {
	/** The paired host whose list this is; unset for this computer's. */
	device?: string;
	state: SidebarProjectsState;
}

/** `device`: the paired host whose section it is; absent = this computer. */
export interface SidebarProjectsApi {
	command(request: SidebarProjectsRequest, device?: string): Promise<SidebarProjectsState>;
	/** A list changed: this computer's (`device` unset) or a paired host's (pushed over the link). */
	onState(callback: (update: IpcSidebarProjects) => void): () => void;
}

export const EMPTY_SIDEBAR_PROJECTS: SidebarProjectsState = { projects: [], removed: [], worktrees: {} };

/**
 * A stored value read back: anything malformed falls away, duplicates keep their first entry. Nothing is trimmed here:
 * only main's `sync` drops a project sessions brought in, and a removed one must stay removed.
 */
export function parseSidebarProjects(value: unknown): SidebarProjectsState {
	const record = value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
	const seen = new Set<string>();
	const projects: SidebarProject[] = [];
	for (const entry of Array.isArray(record.projects) ? record.projects : []) {
		if (!entry || typeof entry !== "object") continue;
		const { path, addedAt, missing, by } = entry as Record<string, unknown>;
		if (typeof path !== "string" || path.length === 0 || seen.has(path)) continue;
		seen.add(path);
		projects.push({
			path,
			addedAt: typeof addedAt === "number" && Number.isFinite(addedAt) ? addedAt : 0,
			...(missing === true ? { missing: true as const } : {}),
			...(by === "sessions" ? { by: "sessions" as const } : {}),
		});
	}
	const removed = [
		...new Set(
			(Array.isArray(record.removed) ? record.removed : []).filter(
				(path): path is string => typeof path === "string" && path.length > 0 && !seen.has(path),
			),
		),
	];
	const worktrees: Record<string, string> = {};
	const rawWorktrees = record.worktrees;
	if (rawWorktrees && typeof rawWorktrees === "object" && !Array.isArray(rawWorktrees))
		for (const [cwd, project] of Object.entries(rawWorktrees))
			if (cwd && typeof project === "string" && project) worktrees[cwd] = project;
	const gone = Array.isArray(record.gone)
		? [...new Set(record.gone.filter((path): path is string => typeof path === "string" && path.length > 0))]
		: [];
	const worktreeKinds: Record<string, WorktreeKind> = {};
	const rawKinds = record.worktreeKinds;
	if (rawKinds && typeof rawKinds === "object" && !Array.isArray(rawKinds))
		for (const [cwd, kind] of Object.entries(rawKinds))
			if (cwd && (kind === "autopilot" || kind === "agent" || kind === "other")) worktreeKinds[cwd] = kind;
	const autopilotRuns: Record<string, AutopilotRun> = {};
	const rawRuns = record.autopilotRuns;
	if (rawRuns && typeof rawRuns === "object" && !Array.isArray(rawRuns))
		for (const [cwd, value] of Object.entries(rawRuns)) {
			const run = value as Partial<AutopilotRun> | null;
			if (cwd && typeof run?.run === "string" && run.run && typeof run.child === "boolean")
				autopilotRuns[cwd] = { run: run.run, child: run.child };
		}
	const foreign = Array.isArray(record.foreign)
		? [...new Set(record.foreign.filter((path): path is string => typeof path === "string" && path.length > 0))]
		: [];
	const layout = record.layout && typeof record.layout === "object" ? readSidebarPrefs(record.layout) : null;
	return {
		...(typeof record.botsRoot === "string" && { botsRoot: record.botsRoot }),
		projects,
		removed,
		worktrees,
		...(layout
			? {
					layout: {
						pinnedGroups: layout.pinnedGroups,
						pinnedSessions: layout.pinnedSessions,
						archivedSessions: layout.archivedSessions,
						groupOrder: layout.groupOrder,
						sessionOrder: layout.sessionOrder,
						projectGroups: layout.projectGroups,
						projectColors: layout.projectColors,
						projectEmoji: layout.projectEmoji,
						sessionEmoji: layout.sessionEmoji,
						sessionParents: layout.sessionParents,
					},
				}
			: {}),
		...(Object.keys(worktreeKinds).length > 0 ? { worktreeKinds } : {}),
		...(Object.keys(autopilotRuns).length > 0 ? { autopilotRuns } : {}),
		...(gone.length > 0 ? { gone } : {}),
		...(foreign.length > 0 ? { foreign } : {}),
	};
}

/**
 * Whether two spellings name the same project folder, as the core's `profiles::key_for` compares them: a Windows folder
 * ignores case and either slash, and no folder counts a trailing separator.
 */
export function sameProjectPath(a: string, b: string): boolean {
	return a === b || normalizeSessionPathKey(a) === normalizeSessionPathKey(b);
}

/** Whether `folder` is `root` or lies inside it, by any spelling of either. */
function within(folder: string, root: string): boolean {
	if (folder === root) return true;
	const inside = normalizeSessionPathKey(folder);
	const base = normalizeSessionPathKey(root);
	if (inside === base) return true;
	const separator = base.includes("\\") ? "\\" : "/";
	return inside.startsWith(base.endsWith(separator) ? base : `${base}${separator}`);
}

/** Whether a session folder belongs to a project another local profile owns (its own folder, a subfolder, a worktree). */
export function inForeignProject(state: Pick<SidebarProjectsState, "foreign" | "worktrees">, cwd: string): boolean {
	const foreign = state.foreign;
	if (!foreign || foreign.length === 0 || !cwd) return false;
	const folder = state.worktrees[cwd] ?? cwd;
	return foreign.some(root => within(folder, root));
}

/**
 * Whether an open tab (or a live summary) works in a project another local profile owns: by its folder, or, for a
 * worktree no list names yet, by the checkout its binding says it was cut from.
 */
export function tabInForeignProject(
	state: Pick<SidebarProjectsState, "foreign" | "worktrees">,
	tab: { cwd?: string; worktree?: { path?: string; baseCwd?: string } },
): boolean {
	return [tab.cwd, tab.worktree?.path, tab.worktree?.baseCwd].some(
		folder => folder !== undefined && inForeignProject(state, folder),
	);
}

/** The list the active profile shows: another profile's projects left out (the same object when there are none). */
export function profileScopedProjects(state: SidebarProjectsState): SidebarProjectsState {
	const foreign = new Set((state.foreign ?? []).map(path => normalizeSessionPathKey(path)));
	if (foreign.size === 0) return state;
	return { ...state, projects: state.projects.filter(entry => !foreign.has(normalizeSessionPathKey(entry.path))) };
}

/** The sessions the active profile shows (the same array when no project is another profile's). */
export function profileScopedSessions<T extends { cwd: string }>(
	sessions: T[],
	state: Pick<SidebarProjectsState, "foreign" | "worktrees">,
): T[] {
	if (!state.foreign || state.foreign.length === 0) return sessions;
	return sessions.filter(session => !inForeignProject(state, session.cwd));
}

/**
 * The folders of a computer's list that were Momo worktrees and are gone (disk care removed them once their work
 * landed, or they were discarded): their sessions are finished. Main closes a restored tab on one that nobody has
 * shown since (`SidecarPool.closeAsleepTabsIn`), on that computer and on every device with a tab on it.
 */
export function finishedWorktreeFolders(state: Pick<SidebarProjectsState, "gone">): Set<string> {
	return new Set((state.gone ?? []).filter(isMomoWorktreeFolder));
}
