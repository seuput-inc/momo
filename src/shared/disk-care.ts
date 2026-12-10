/**
 * Disk care: what Momo's automatic disk management reports (main `src/main/disk/`, Settings › Updates & about ›
 * This computer, the agent's `disk.*` app actions). Dependency-free: main, the renderer and the web page import it.
 *
 * Each computer keeps its own disk: a paired host runs its own disk care; this contract crosses no device link.
 */

/** A worktree no one changed for this long loses the build output and dependencies its project can make again. */
export const DISK_CARE_ARTIFACT_IDLE_DAYS = 3;
/**
 * Free bytes on Momo's volume under which disk care runs at once (`pressure`) and drops the build output of every
 * closed worktree idle `DISK_CARE_PRESSURE_IDLE_MS`, not only those idle `DISK_CARE_ARTIFACT_IDLE_DAYS`: twice the
 * heavy commands' 6 GiB start floor (`crates/checks/src/heavy.rs` `min_free`), so space comes back before builds wait.
 */
export const DISK_CARE_PRESSURE_FREE_BYTES = 12 * 1024 ** 3;
/** Under pressure, a worktree no one changed for this long (no tab, no process in it) loses its build output. */
export const DISK_CARE_PRESSURE_IDLE_MS = 2 * 60 * 60_000;

/** Where Momo's disk goes, measured in allocated blocks (a copy-on-write clone counts in full). */
export type DiskPartId =
	| "worktrees"
	| "sessions"
	| "ompLogs"
	| "stats"
	| "appData"
	| "bunCache"
	| "bunTranspilerCache"
	| "npmCache"
	| "checks"
	| "scratch";

export interface DiskUsagePart {
	id: DiskPartId;
	bytes: number;
	path: string;
	/** The worktrees part only: its largest folders (one worktree each) and their bytes, largest first. */
	children?: { path: string; bytes: number }[];
}

export interface DiskUsage {
	measuredAt: number;
	total: number;
	parts: DiskUsagePart[];
}

/**
 * What a run did, one kind per row:
 * - `artifacts`: build output and dependencies dropped from an idle worktree (the project makes them again);
 * - `worktree-landed`, `worktree-saved`: runs of an earlier Momo only (removed landed worktrees; saved then removed
 *   idle ones). No run makes them now: whole workspaces go by the cleanup rules, saving nothing;
 * - `http-cache`: the app's own HTTP cache cleared past its size bound;
 * - `bun-cache`: Bun's install cache cleared past its size bound while no install ran;
 * - `bun-transpiler-cache`: Bun's runtime transpiler cache cleared past its size bound;
 * - `npm-cache`: npm's cache cleared past its size bound while no npm ran;
 * - `check-inputs`: generated input lists and hash caches removed from idle checks;
 * - `scratch`: a closed session's scratch folder removed, or its files no reply shows;
 * - `terminal-history`: saved terminal scrollback of a session that no longer exists, or not saved for 30 days;
 * - `app-temp`: what Momo left in the system's temp folder (an old session dump folder, an old setup log).
 */
export type DiskCareActionKind =
	| "artifacts"
	| "worktree-landed"
	| "worktree-saved"
	| "http-cache"
	| "bun-cache"
	| "bun-transpiler-cache"
	| "npm-cache"
	| "check-inputs"
	| "scratch"
	| "terminal-history"
	| "app-temp";

/** `pressure`: free space on Momo's volume fell under `DISK_CARE_PRESSURE_FREE_BYTES`. */
export type DiskCareTrigger = "launch" | "daily" | "user" | "agent" | "pressure";

export interface DiskCareActionTotal {
	kind: DiskCareActionKind;
	count: number;
	/** Allocated bytes of what went (a clone's shared blocks are counted, so the disk may gain less). */
	bytes: number;
}

export interface DiskCareRunSummary {
	trigger: DiskCareTrigger;
	startedAt: number;
	endedAt: number;
	/** Sum of `actions[].bytes`. */
	freedBytes: number;
	actions: DiskCareActionTotal[];
	/**
	 * Idle worktrees, caches past their bound and idle scratch folders left in place this run, each with its reason in
	 * the runtime log.
	 */
	kept: number;
	failed: number;
}

export interface DiskCareState {
	running: boolean;
	/** Null until the first measurement of this launch (or the last one kept from an earlier launch). */
	usage: DiskUsage | null;
	lastRun: DiskCareRunSummary | null;
	/** Runs by themselves on this computer (a packaged app outside headless tests); the button always works. */
	automatic: boolean;
}

/** A worktree an earlier Momo's disk care saved and removed: the Work tree view's Restore puts it and its archive back. */
export interface SavedWorktree {
	id: string;
	/** Where the worktree was (real path); a restore puts it there again. */
	path: string;
	/** The primary checkout of its repository. */
	repo: string;
	/** Its branch, or null on a detached HEAD. */
	branch: string | null;
	/** Its HEAD commit when it was removed. */
	head: string;
	/**
	 * The branch holding what no other ref held: the uncommitted and untracked work as one commit on top of `head`, or
	 * a detached HEAD's commits. Null when `branch` already held everything.
	 */
	savedBranch: string | null;
	/** The commit (on `savedBranch`'s line, between `head` and its tip) holding what was staged; a restore puts it back into the index. */
	staged?: string;
	removedAt: number;
	/** Files kept in the private archive (ignored or secret-looking files that never enter git). */
	archivedFiles: number;
	archivedBytes: number;
}

/** `restore_saved_worktree`: where it came back and what happened to its parts. */
export interface SavedWorktreeRestore {
	path: string;
	/** The branch checked out, or null when it came back detached (its branch moved or is checked out elsewhere). */
	branch: string | null;
	archive: { restored: number; skipped: number };
}

/** One folder the storage panel measures (`disk.spaceScan`'s target): a worktree, a main checkout or a plain folder. */
export interface SpaceTarget {
	id: string;
	path: string;
	/** The repository's main checkout; absent for a folder that is no repository. */
	repo?: string;
	repoName?: string;
	name?: string;
	branch?: string;
	/** A main checkout or a plain folder: never reclaimable. */
	main: boolean;
}
