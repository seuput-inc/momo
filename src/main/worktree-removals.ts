/**
 * The one reservation between removing a worktree and opening a tab in it: a client of the core's `worktreeRemovals`
 * hub kind (crates/core/src/hub/worktree_removals.rs), which keeps the claims and real-path containment rules and
 * answers synchronously. A removal (worktree-orphans.ts) claims its folder in one hub call that also reads every open
 * session's folder, and holds it until git is done; a tab that would start in a claimed folder (SidecarPool.acquire,
 * LocalHostServices' tab.open for a paired device) is refused meanwhile. Main keeps only the last checkpoint the core
 * acknowledged, so a replaced core reopens holding every claim and noted exit (`omp-exits.ts`).
 */

import { hub } from "./core/hub";
import { LocalCommandError } from "./local/types";

interface Checkpoint {
	revision: number;
}

let issuedFolders: (() => Promise<readonly string[]>) | undefined;
let instanceId: number | null = null;
let checkpoint: Checkpoint | null = null;
let tickets = 0;

export function setWslIssuedFoldersSource(read: typeof issuedFolders): void {
	issuedFolders = read;
}

function instance(): number {
	if (instanceId !== null) return instanceId;
	const id = hub().nextId();
	instanceId = id;
	try {
		hub().open(
			id,
			"worktreeRemovals",
			{ checkpoint },
			{
				item: () => {},
				ask: q => {
					throw new Error(`worktreeRemovals has no question ${q}`);
				},
				lost: () => {
					if (instanceId === id) instanceId = null;
				},
			},
		);
	} catch (error) {
		if (instanceId === id) instanceId = null;
		throw error;
	}
	return id;
}

/** One step of the core's removals state; a change's reply carries the checkpoint main keeps. */
export function removalsStep<T>(step: object | (() => object)): T {
	const reply = hub().callOnce<T>(instance, "step", step);
	const next = (reply as { checkpoint?: Checkpoint } | null)?.checkpoint;
	if (next && next.revision > (checkpoint?.revision ?? 0)) checkpoint = next;
	return reply;
}

/** A ticket for one claim or noted exit, unique in this process. */
export function nextRemovalTicket(): number {
	return ++tickets;
}

/**
 * The one form both sides compare: the OS's real path (Windows: the long name of an 8.3 path, the drive and every
 * part in their on-disk case, native separators), or the resolved path of a folder that does not exist.
 */
export function realFolder(folder: string): string {
	return removalsStep<string>({ op: "real", folder });
}

/** Whether one of `folders` (already real paths) is `worktree`'s real path or inside it. */
export function foldersInside(worktree: string, folders: readonly string[]): boolean {
	return removalsStep<boolean>({ op: "contains", root: worktree, folders });
}

/** A removal holds `cwd` (it is that worktree or inside it): a tab must not start there. */
export function removalHolds(cwd: string): boolean {
	return removalsStep<boolean>({ op: "holds", cwd });
}

function release(ticket: number): void {
	try {
		removalsStep({ op: "release", ticket });
	} catch (error) {
		console.warn("[worktree-removals] could not release a removal claim", error);
	}
}

/**
 * Run `remove` holding `worktree`: refused with `in_use` when one of `openFolders` (every open session's folder, read
 * now) is that worktree or inside it, or another removal holds it.
 */
export async function withRemovalClaim<T>(
	worktree: string,
	openFolders: () => readonly string[],
	remove: () => Promise<T>,
): Promise<T> {
	const ticket = nextRemovalTicket();
	let claimed: boolean;
	try {
		({ claimed } = removalsStep<{ claimed: boolean }>(() => ({
			op: "claim",
			ticket,
			worktree,
			open: openFolders(),
		})));
	} catch (error) {
		// A call given up may still have claimed in the core.
		release(ticket);
		throw error;
	}
	if (!claimed)
		throw new LocalCommandError(`${worktree} is in use by an open session; nothing was removed.`, "in_use");
	try {
		const issued = issuedFolders ? await issuedFolders() : [];
		if (issued.length > 0 && removalsStep<boolean>({ op: "claimCovers", ticket, folders: issued }))
			throw new LocalCommandError(`${worktree} has no confirmed WSL session exit; nothing was removed.`, "in_use");
		return await remove();
	} finally {
		release(ticket);
	}
}
