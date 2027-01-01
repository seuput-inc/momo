/**
 * Momo reports automatic disk management from `native/momo/crates/base/src/disk/care.rs` to
 * Settings › Updates & about › This computer and the agent's `disk.*` app actions.
 *
 * Each computer keeps its own disk: a paired host runs its own disk care; this contract crosses no device link.
 */

/**
 * Normal idle period for regenerable worktree output and dependencies. A working item, running session or
 * process keeps the build. Idle tabs, past input and missing session records do not decide cache eligibility.
 * Removing the checkout itself has separate protections.
 */
export const DISK_CARE_ARTIFACT_IDLE_HOURS = 2;
/** A recent incremental compiler cache still has the full two-hour grace. */
export const DISK_CARE_PRESSURE_IDLE_MINUTES = 30;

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
 * - `worktree-landed`: idle, clean Momo worker checkouts with every commit in an integration branch;
 * - `worktree-saved`: an earlier Momo saved then removed an idle worktree;
 * - `http-cache`: the app's own HTTP cache cleared past its size bound;
 * - `bun-cache`: Bun's install cache cleared past its size bound while no install ran;
 * - `bun-transpiler-cache`: Bun's runtime transpiler cache cleared past its size bound;
 * - `npm-cache`: npm's cache cleared past its size bound while no npm ran;
 * - `check-inputs`: generated input lists and hash caches removed from idle checks;
 * - `check-runs`: expired completed check records;
 * - `scratch`: a closed session's scratch folder removed, or its files no reply shows;
 * - `terminal-history`: saved terminal scrollback of a session that no longer exists, or not saved for 30 days;
 * - `temp-folders`: abandoned worker scratch, Playwright transforms and completed transfer folders;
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
	| "check-runs"
	| "scratch"
	| "terminal-history"
	| "temp-folders"
	| "app-temp";

/** Daily is retained for persisted summaries from older versions. */
export type DiskCareTrigger = "launch" | "hourly" | "daily" | "user" | "agent" | "pressure";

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
	/** Net increase in usable space on the measured volumes. Actions can share blocks. */
	freedBytes: number;
	actions: DiskCareActionTotal[];
	/**
	 * Idle worktrees, caches past their bound and idle scratch folders left in place this run, each with its reason in
	 * the runtime log.
	 */
	kept: number;
	keptReasons?: Record<string, number>;
	failed: number;
	/** Bounded, redacted examples from the last cleanup. Older runs keep only the count. */
	failureDetails?: { step: string; path?: string; branch?: string; code: string; error: string }[];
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
