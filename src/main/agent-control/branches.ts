/** The core owns branch decisions and Git. Main runs host-supervised hooks and settles the removal claim. */
import type { IpcTabWorktree } from "../../shared/ipc-types";
import type { RpcOrphanWorktree, RpcRemoteCopy, RpcSafeRemoval, WorktreeSetupReport } from "../../shared/rpc-types";
import { CoreError } from "../core/process";
import { coreGit } from "../local/git/exec";
import { archiveHookRefusal, runWorktreeHook, WORKTREE_HOOK_SCRIPTS } from "../local/git/worktree-seed";
import type { BeforeRemove } from "../worktree-orphans";

export type WorktreeRef = Pick<IpcTabWorktree, "path" | "branch" | "baseCwd">;

export interface FileChange {
	path: string;
	added: number;
	removed: number;
}

export interface BranchFacts {
	branch: string;
	/** The parent checkout's current branch; null while its HEAD is detached. */
	baseBranch: string | null;
	commitsAhead: number;
	/**
	 * Commits where the branch lands (see "Where a branch lands" in control-tools.md) that its tip lacks; 0 once its
	 * own work landed. Absent from a paired host older than this field.
	 */
	commitsBehind?: number;
	/** Tracked files that differ from where the branch left the parent, committed or not. */
	files: FileChange[];
	filesTruncated: boolean;
	/** Tracked files with uncommitted edits in the worktree (a merge would leave them behind). */
	uncommitted: number;
	untracked: number;
	/** Tracked files with uncommitted edits in the parent checkout. */
	baseUncommitted: number;
	/**
	 * The branch's commits are already in the parent's branch or in the upstream it tracks (merged here, pushed or
	 * merged there): it has landed, and only uncommitted or untracked work could be left to review.
	 */
	merged: boolean;
}

/** What merging a branch into the parent checkout's HEAD would do, without doing it. */
export type MergePrediction =
	| { kind: "clean" }
	| { kind: "conflict"; files: string[] }
	| { kind: "unknown"; reason: string };

export interface BranchEvidence {
	/** The child's unified diff against where it lands (the same base `branchFacts` measures from), cut to `diffChars` fairly across files; "" when `diffChars` is 0 or nothing differs. */
	diff: string;
	/** Characters of `diff` the cut left out (0 when whole); a lower bound when git's own output cap cut it first. */
	diffOmitted: number;
	/** Merging the branch into the parent checkout's HEAD now, predicted by `git merge-tree --write-tree` with a quarantined object store. */
	merge: MergePrediction;
}

export type MergeOutcome =
	/** `postMerge`: the post-merge hook ran and failed; the merge stays. `remote`: what became of the branch's copy on origin. */
	| { merged: true; sha: string; summary: string; postMerge?: WorktreeSetupReport; remote?: RpcRemoteCopy }
	/** The pre-merge hook failed or timed out: `git merge` never started. */
	| { merged: false; reason: "hook"; hook: WorktreeSetupReport }
	/** `predicted`: found by `merge-tree` before any merge ran, so the parent's checkout was never touched. */
	| { merged: false; reason: "conflict"; files: string[]; predicted: boolean };

/** A precondition that stops a merge; the message says what to do. */
export class BranchError extends Error {}

/**
 * Each request's deadline in default-timeout gits run one after another (`coreGit`; a git at the core's 120 s timeout
 * counts two). The landing judgement: three ancestry checks at once, then for the upstream and the parent's HEAD each
 * the content checks (object stores, merge-tree, the target's tree, cherry, merge-base, diff beside log, patch-id).
 */
const LANDING_ROUNDS = 1 + 2 * 11;
/** The base refs: `symbolic-ref`, then HEAD beside the upstream's. */
const BASE_ROUNDS = 3;
/** Base, landing, merge-base, then the counts at once. */
const FACTS_ROUNDS = BASE_ROUNDS + LANDING_ROUNDS + 2 + 2;
/** The branch tip, the base beside the reflog and status, the landing. */
const JUDGE_ROUNDS = 1 + BASE_ROUNDS + LANDING_ROUNDS;
/** The worktree list, then `worktree remove`. */
const REMOVE_ROUNDS = 2 + 2;
/**
 * The core's network timeout for one git of the remote copy's cleanup (`NETWORK_MS` in `branches.rs`, as main's own
 * push and fetch).
 */
const NETWORK_MS = 300_000;
/**
 * Cleaning up a branch's copy on origin: the remote list and the base names (four rounds), the object checks and the
 * landing judgement beside its three network gits (`ls-remote`, a `fetch` when commits are missing, the `push`; one
 * more `ls-remote` after a refused push).
 */
export const REMOTE_COPY_ROUNDS = 4 + 2 + LANDING_ROUNDS;
export const REMOTE_COPY_MS = 4 * NETWORK_MS;

/** One request to the core (`rounds`, `slowMs`: see `coreGit`); a `BranchError` of its rules keeps its class. */
async function branchGit<T>(method: string, params: object, rounds: number, slowMs?: number): Promise<T> {
	try {
		return await coreGit<T>(method, params, rounds, slowMs);
	} catch (error) {
		if (error instanceof CoreError && error.code === "branch_error") throw new BranchError(error.message);
		throw error;
	}
}

export function branchFacts(worktree: WorktreeRef): Promise<BranchFacts> {
	return branchGit("git.branchFacts", { worktree }, FACTS_ROUNDS);
}

/** The bounded tracked diff and merge prediction against the landing branch. */
export function branchEvidence(worktree: WorktreeRef, diffChars: number): Promise<BranchEvidence> {
	return branchGit("git.branchEvidence", { worktree, diffChars }, FACTS_ROUNDS);
}

/** Predicts conflicts without writing objects to the parent repository. */
export function predictMerge(worktree: WorktreeRef): Promise<MergePrediction> {
	return branchGit("git.predictMerge", { worktree }, 4);
}

export interface LandingFacts {
	/** The branch has a commit of its own (its tip is not where it was created); an untouched branch has nothing to land. */
	hasWork: boolean;
	/** Its work is in the parent checkout's HEAD or in the upstream its branch tracks (merged here, pushed or merged there), by ancestry or by content. */
	landed: boolean;
	/** Present when `landed` by content (squash merge, rebase, cherry-pick) rather than by ancestry. */
	squashed?: true;
	/** No uncommitted or untracked file in the worktree: removing it loses nothing. */
	clean: boolean;
}

/** Whether the branch has work, whether it landed, and whether its checkout is clean. */
export function landingFacts(worktree: WorktreeRef): Promise<LandingFacts> {
	return branchGit("git.landingFacts", { worktree }, JUDGE_ROUNDS);
}

/**
 * What a safe removal did: worktree and branch gone, the worktree gone but the branch kept (asked to, or it moved after
 * its landing was judged), or nothing.
 */
export type WorktreeRemoval = "removed" | "branch-kept" | null;

/** The core requests an archive hook only for an eligible removal and rechecks after it runs. */
export async function removeSafeWorktree(
	worktree: WorktreeRef,
	options: { keepBranch?: boolean } = {},
): Promise<RpcSafeRemoval | null> {
	const remove = <T>(archive?: string) =>
		branchGit<T>(
			"git.removeSafeWorktree",
			{ worktree, keepBranch: options.keepBranch === true, archive },
			JUDGE_ROUNDS + REMOVE_ROUNDS + 1 + REMOTE_COPY_ROUNDS,
			REMOTE_COPY_MS,
		);
	const result = await remove<RpcSafeRemoval | { archive: true } | null>(WORKTREE_HOOK_SCRIPTS.archive);
	if (!result || !("archive" in result)) return result;
	if (await archiveHookRefusal(worktree.baseCwd, worktree.path)) return null;
	return remove<RpcSafeRemoval | null>();
}

/** Hold the host removal claim while the core discards the unused worktree at its inspected tip. */
export async function discardNewWorktree(worktree: WorktreeRef, prepare: BeforeRemove): Promise<WorktreeRemoval> {
	const found = await branchGit<{ worktree: RpcOrphanWorktree; tip: string } | null>(
		"git.discardCheck",
		{ worktree },
		5,
	);
	if (!found) return null;
	let settle: (removed: boolean) => Promise<void>;
	try {
		settle = await prepare(found.worktree);
	} catch {
		return null;
	}
	let removal: WorktreeRemoval = null;
	try {
		removal = await branchGit("git.discardRemove", { worktree, tip: found.tip }, REMOVE_ROUNDS + 1);
		return removal;
	} finally {
		await settle(removal !== null);
	}
}

/** The pre-merge hook gates Git. A failed post-merge hook is reported with the successful merge. */
export async function mergeBranch(worktree: WorktreeRef, label: string): Promise<MergeOutcome> {
	// The facts, what a merge would lose or tangle (a `BranchError`), then the prediction: one request.
	const checked = await branchGit<{ baseBranch: string } | Extract<MergeOutcome, { reason: "conflict" }>>(
		"git.mergeCheck",
		{ worktree },
		FACTS_ROUNDS + 4,
	);
	if ("merged" in checked) return checked;
	const pre = await runWorktreeHook("pre-merge", {
		primary: worktree.baseCwd,
		worktree: worktree.path,
		cwd: worktree.path,
	});
	if (pre && !pre.ok) return { merged: false, reason: "hook", hook: pre };
	// The merge (slow), the conflicted files and the abort, then the short HEAD and its summary (slow each).
	const outcome = await branchGit<MergeOutcome>(
		"git.mergeBranch",
		{ worktree, baseBranch: checked.baseBranch, label },
		2 + 1 + 1 + 2 + 2 + REMOTE_COPY_ROUNDS,
		REMOTE_COPY_MS,
	);
	if (!outcome.merged) return outcome;
	const post = await runWorktreeHook("post-merge", {
		primary: worktree.baseCwd,
		worktree: worktree.path,
		cwd: worktree.baseCwd,
	});
	return { ...outcome, ...(post && !post.ok ? { postMerge: post } : {}) };
}
