/**
 * Worktrees an earlier Momo's disk care saved, and what disk care drops from a worktree.
 *
 * - `dropArtifacts`: the ignored (or untracked) output the project's own tools make again goes; everything else stays.
 * - `restoreSavedWorktree`: puts back a worktree an earlier Momo saved (a `momo/saved/…` branch and a private archive
 *   under userData) when the person asks; `git worktree add` at the old path, the saved changes back in the working
 *   tree (not committed), the repository's own seeding and setup hook, then the archive copied back.
 * - `guardBeforeRemove`: what keeps a worktree right before a removal (a process in it, a half-done git operation, the
 *   repository's archive hook refusing).
 *
 * Nothing is saved or archived as a step of a removal any more (the owner's rule, 1 Dec 2026: a removal is a real
 * deletion). Existing saved worktrees, their branches and archives stay until the person restores or deletes them.
 */

import type { SavedWorktree, SavedWorktreeRestore } from "../../shared/disk-care";
import { discardNewWorktree, type WorktreeRef, type WorktreeRemoval } from "../agent-control/branches";
import { CoreError } from "../core/process";
import { coreGit, coreGitAnswer, coreHeld } from "../local/git/exec";
import { archiveHookRefusal, prepareWorktree, setupDecided } from "../local/git/worktree-seed";
import { LocalCommandError } from "../local/types";
import { ompsExitedIn } from "../omp-exits";
import type { BeforeRemove } from "../worktree-orphans";
import { withRemovalClaim } from "../worktree-removals";
import { inProgressOperation, processInside, processWorkingFolders, type WorktreeFiles } from "./worktree-facts";

/**
 * Deadlines of the core requests: the slow gits of a save and a restore (`add -A` of a big tree, `worktree add`,
 * `worktree remove`) and the copy of an archive (up to 512 MB, cloned where the volume can).
 */
const SLOW_MS = 300_000;
const ARCHIVE_COPY_MS = 10 * 60_000;
const ARCHIVE_STEP_MS = 60_000;
/** Build output to drop is measured, then removed. */
const DROP_MS = 30 * 60_000;

/** Why a worktree was left in place; the runtime log carries it. */
export class KeepWorktree extends Error {
	/** The core's reason code when it refused (`kept`, `approval_changed`, `not_a_worktree`). */
	readonly code: string | undefined;

	constructor(message: string, code?: string) {
		super(message);
		this.code = code;
	}
}

/** The saved records and their archives: `<dir>/saved.json`, `<dir>/saved/<id>/`. */
export class SavedWorktreeStore {
	readonly dir: string;

	constructor(dir: string) {
		this.dir = dir;
	}

	list(primary: string): Promise<SavedWorktree[]> {
		return coreHeld("disk.savedWorktrees", { dir: this.dir, cwd: process.cwd(), primary }, ARCHIVE_STEP_MS);
	}

	find(lookup: { folder: string } | { id: string }): Promise<SavedWorktree | null> {
		return coreHeld("disk.findSavedWorktree", { dir: this.dir, cwd: process.cwd(), ...lookup }, ARCHIVE_STEP_MS);
	}
}

let store: SavedWorktreeStore | null = null;

/** Set once at startup (index.ts); the local handlers and disk care read it. */
export function setSavedWorktreeStore(next: SavedWorktreeStore): void {
	store = next;
}

export function savedWorktreeStore(): SavedWorktreeStore {
	if (!store) throw new LocalCommandError("Momo is still starting; try again in a moment.", "not_ready");
	return store;
}

/**
 * The `prepare` of every removal by the orphan list and a failed open's discard (`removeOrphanWorktree`,
 * `discardNewWorktree`): keeps one a process works in, one where which processes work in folders cannot be read
 * (`folders` null: Windows, a failed read), or with a half-done git operation, and runs the repository's archive hook
 * (`archiveHookRefusal`; a failure keeps it). It saves nothing: ignored files no other copy holds keep the worktree in
 * the core's one removal.
 */
export function guardBeforeRemove(folders: readonly string[] | null): BeforeRemove {
	return async worktree => {
		if (folders === null) throw new KeepWorktree("which programs work in it cannot be read here");
		if (processInside(worktree.path, folders)) throw new KeepWorktree("a process works in it");
		const operation = await inProgressOperation(worktree.path);
		if (operation) throw new KeepWorktree(`a git operation is half done (${operation})`);
		const hookRefusal = await archiveHookRefusal(worktree.repo, worktree.path);
		if (hookRefusal) throw new KeepWorktree(hookRefusal);
		return async () => {};
	};
}

/** How long a discard waits for the closed tab's omp (and, where readable, any process) to leave the worktree. */
const DISCARD_EXIT_WAIT_MS = 5_000;
const DISCARD_EXIT_POLL_MS = 250;

export interface DiscardDeps {
	/** Every folder a session of this computer has open (windows' tabs and those run for paired devices). */
	openFolders: () => readonly string[];
	/** The working folders of running processes; null where the platform cannot tell (Windows). */
	processes?: () => Promise<string[] | null>;
	/** Whether every omp this computer stopped in the folder has exited (`ompsExitedIn`). */
	ompsExited?: (folder: string, timeoutMs: number) => Promise<boolean>;
	pause?: (ms: number) => Promise<void>;
}

/**
 * A failed open's unused worktree and branch (`discardNewWorktree`), removed under the removal claim every removal
 * takes (`withRemovalClaim`: no session of this computer may have it open, and none starts there meanwhile), once the
 * closed tab's omp has exited (`omp-exits.ts`, the signal that holds on every platform) and no other process works in
 * it; either still there after a few seconds keeps it, and so does a computer that cannot read which processes work in
 * folders (Windows): it stays for the person to delete from Resources › Storage. Nothing is saved first.
 */
export function discardOpenedWorktree(worktree: WorktreeRef, deps: DiscardDeps): Promise<WorktreeRemoval> {
	const processes = deps.processes ?? processWorkingFolders;
	const pause =
		deps.pause ??
		((ms: number) => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, ms);
			return promise;
		});
	return withRemovalClaim(worktree.path, deps.openFolders, async () => {
		if (!(await (deps.ompsExited ?? ompsExitedIn)(worktree.path, DISCARD_EXIT_WAIT_MS))) return null;
		let folders = await processes();
		for (
			let waited = 0;
			folders !== null && processInside(worktree.path, folders) && waited < DISCARD_EXIT_WAIT_MS;
		) {
			await pause(DISCARD_EXIT_POLL_MS);
			waited += DISCARD_EXIT_POLL_MS;
			folders = await processes();
		}
		// Unknown is not none: a computer that cannot tell which programs work in the folder keeps it (re-review B8).
		if (folders === null || processInside(worktree.path, folders)) return null;
		return discardNewWorktree(worktree, guardBeforeRemove(folders));
	});
}

/** What the tab spawn asks of this computer's saved worktrees (`SpawnTabDeps.savedWorktrees`). */
export const savedWorktreesForSpawn = {
	async find(folder: string): Promise<SavedWorktree | null> {
		return savedWorktreeStore().find({ folder });
	},
	restore: (id: string) => restoreSavedWorktree(id, savedWorktreeStore()),
};

/** The saved worktrees of `cwd`'s repository, newest removal first. */
export function listSavedWorktrees(primary: string, saved: SavedWorktreeStore): Promise<SavedWorktree[]> {
	return saved.list(primary);
}

/**
 * Put a saved worktree back at its old path: on its branch when the branch still points where it did and no other
 * worktree has it checked out, else detached at the saved HEAD; the saved changes as uncommitted work; then the
 * repository's seeding and setup hook; then the archive over whatever those made (the archived bytes win; a file
 * something else made there is set aside as `<name>.momo-before-restore`, never deleted). The record and archive
 * go only when every archived file came back; otherwise both stay. A setup hook that waits for the person's answer
 * (W01) is waited for, with the run an Allow starts and any question that run asks again: the archive goes back over
 * what it made, and stays saved until then (the W01 review's blocker 1, the delta review's B1). A restore the app quit
 * during finishes on the next try in the checkout it made; any other folder at the path is `path_exists` (B2).
 */
export async function restoreSavedWorktree(id: string, saved: SavedWorktreeStore): Promise<SavedWorktreeRestore> {
	const record = await saved.find({ id });
	if (!record) throw new LocalCommandError(`No saved worktree ${id}.`, "not_saved");
	let checkout: { onBranch: boolean; root: [number, number, number, number] };
	try {
		checkout = await coreGit<typeof checkout>(
			"disk.restoreCheckout",
			{
				path: record.path,
				repo: record.repo,
				branch: record.branch,
				head: record.head,
				savedBranch: record.savedBranch,
				staged: record.staged ?? null,
			},
			6,
			SLOW_MS,
		);
	} catch (error) {
		if (error instanceof CoreError && error.code === "path_exists")
			throw new LocalCommandError(error.message, "path_exists");
		throw error;
	}
	const prepared = await prepareWorktree(record.repo, record.path);
	if (prepared.setup?.held === "ask") await setupDecided(record.path);
	const archive = await coreHeld<{ restored: number; skipped: number }>(
		"disk.finishRestore",
		{ dir: saved.dir, record, root: checkout.root },
		ARCHIVE_COPY_MS,
	);
	return { path: record.path, branch: checkout.onBranch ? record.branch : null, archive };
}

/** Removes the regenerable entries of `files`; each with what it took (allocated bytes, measured before). */
export function dropArtifacts(
	worktree: string,
	files: WorktreeFiles,
): Promise<{ path: string; bytes: number; reason: string }[]> {
	const entries = [...files.ignored, ...files.untracked].flatMap(entry =>
		entry.regenerable ? [{ path: entry.path, reason: entry.regenerable.reason }] : [],
	);
	return entries.length === 0 ? Promise.resolve([]) : coreHeld("disk.dropArtifacts", { worktree, entries }, DROP_MS);
}
