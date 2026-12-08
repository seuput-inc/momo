/**
 * The exit half of omp's per-session worktrees (`worktree.onExit`, omp 18.8.6),
 * ported from stock `src/session/session-worktree.ts` onto the git CLI. Stock
 * plans in the omp process and removes after the session's teardown
 * (`InteractiveMode.shutdown`, interactive-mode.ts 6817-6826); a GUI tab's omp
 * is already gone by then, so main runs these steps itself. The gits and their
 * rules run in the core process (`native/momo/crates/base/src/git/worktree.rs`);
 * main keeps the repository lock and passes the owner's policy with the snapshot request.
 *
 * Removal also passes the core's guard on real paths: only a
 * checkout strictly inside the worktree root it was created under, never the
 * user's clone. It goes through the core's one strict removal
 * (`disk/removal.rs`): only the worktree the decision read, never an ignored
 * file no other copy holds, a submodule or a branch an earlier Momo saved work
 * to, and past uncommitted work only what the person accepted.
 */
import type { RemovalIdentity, RemovalWork } from "../../../shared/ipc-types";
import { coreGit, withRepoLock } from "./exec";
import { worktreeGit } from "./worktree";

const WORKTREE_REMOVE_TIMEOUT_MS = 120_000;

export type WorktreeOnExit = "keep" | "ask" | "remove";

/** A worktree `worktree.onStart` created (stock `SessionWorktree`, plus the root it was created under). */
export interface LifecycleWorktree {
	/** Absolute, realpath'd worktree root. */
	path: string;
	/** Branch checked out in the worktree, created from the source `HEAD`. */
	branch: string;
	/** Checkout the worktree was forked from. */
	sourceCwd: string;
	/** Source `HEAD` the branch was created at. */
	baseCommit: string;
	/** omp's worktree base (`getWorktreesDir()`) at creation: the removal guard's root. */
	root: string;
}

/** State of a session-owned worktree at exit (stock `SessionWorktreeState`). */
export interface SessionWorktreeState {
	/** Uncommitted or untracked changes. */
	dirty: boolean;
	/** Branch tip moved off `baseCommit`; the branch is kept on removal. */
	moved: boolean;
	/** Worktree `HEAD` is not the branch tip, so its commits may be on no branch. */
	offBranch: boolean;
}

/** State plus a fingerprint that changes whenever any file, ref, or `HEAD` in the worktree changes. */
export interface WorktreeSnapshot {
	action: "keep" | "remove" | "prompt";
	state: SessionWorktreeState;
	/** Compares only with this app's own snapshots. */
	fingerprint: string;
	/** The worktree directory still exists as its own git checkout. */
	present: boolean;
	/** Who the present worktree is (`disk/removal.rs` `Identity`): the removal goes only while it still is. */
	expect?: RemovalIdentity;
	/** What removing it would lose, as read with this snapshot. */
	work?: RemovalWork;
}

/** What a removal goes by: who the worktree was at the decision, and the work the person accepted at a prompt. */
export interface ExitPin {
	expect?: RemovalIdentity;
	/** Uncommitted changes and own commits approved (ignored files never are); absent: nothing may be lost. */
	approved?: RemovalWork;
}

/**
 * Stock `snapshotSessionWorktree` (session-worktree.ts 175-214). A missing
 * worktree is not dirty and not off-branch; a deleted branch has not moved; a
 * missing source repository counts as moved so the branch is never deleted.
 */
export function snapshotSessionWorktree(wt: LifecycleWorktree, policy: WorktreeOnExit): Promise<WorktreeSnapshot> {
	// The source's root and branch tip, the worktree's root, its status and HEAD.
	return coreGit("git.sessionWorktreeSnapshot", { worktree: wt, policy }, 5);
}

/**
 * Remove `wt` as `pin` says; also delete its branch unless it `moved` (has new
 * commits), at the commit it was made at and only when another ref holds it.
 * Stock `removeSessionWorktree` (session-worktree.ts 308-316). A vanished
 * worktree is only pruned from git's list. Throws a user-facing error when the
 * guard, the one removal or git refuses a step (the worktree is then kept).
 */
export async function removeSessionWorktree(wt: LifecycleWorktree, moved: boolean, pin: ExitPin): Promise<void> {
	const { primary, target } = await worktreeGit<{ primary: string; target: string | null }>(
		"git.sessionWorktreeRemoval",
		{ worktree: wt },
		2,
	);
	await withRepoLock(primary, () =>
		worktreeGit(
			"git.sessionWorktreeRemove",
			{
				primary,
				path: wt.path,
				branch: wt.branch,
				baseCommit: wt.baseCommit,
				target,
				moved,
				...(pin.expect ? { expect: pin.expect } : {}),
				...(pin.approved ? { approved: pin.approved } : {}),
			},
			2,
			WORKTREE_REMOVE_TIMEOUT_MS,
		),
	);
}
