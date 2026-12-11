/**
 * The exits of this computer's omps that were told to stop, by the folder they ran in: what a removal of that folder
 * waits for before git touches it. A tab's release (`SidecarPool`) and a paired device's tab closing here
 * (`LocalHostServices`) note theirs; `discardOpenedWorktree` waits on the folder's. This is the one signal that holds
 * on Windows, where no process's working folder can be read.
 *
 * The core's `worktreeRemovals` hub kind keeps which real folder each noted exit ran in and answers which lie in a
 * removal's folder. The exit itself is a Node promise of the spawn main holds, so main keeps it here by ticket and
 * waits on it with its own timer; the core never sees a process.
 */
import { nextRemovalTicket, removalsStep } from "./worktree-removals";

const exits = new Map<number, Promise<void>>();
/** Exits the core could not be told of: every removal waits for them, since their folder is unknown. */
const unplaced = new Set<Promise<void>>();

/** An omp that ran in `cwd` is going: `exited` settles once its process is gone. */
export function noteOmpExit(cwd: string, exited: Promise<void>): void {
	const ticket = nextRemovalTicket();
	let placed = true;
	try {
		removalsStep({ op: "noteExit", ticket, cwd });
		exits.set(ticket, exited);
	} catch (error) {
		placed = false;
		unplaced.add(exited);
		console.warn("[omp-exits] could not note an omp exit", error);
	}
	void exited
		.catch(() => undefined)
		.finally(() => {
			if (!placed) {
				unplaced.delete(exited);
				return;
			}
			exits.delete(ticket);
			try {
				removalsStep({ op: "exited", ticket });
			} catch (error) {
				// The ticket left in the core has no promise here any more and reads as exited.
				console.warn("[omp-exits] could not clear an omp exit", error);
			}
		});
}

/**
 * Settles true once every omp noted in `folder` (or inside it) has exited, false when one is still running after
 * `timeoutMs` or the core cannot say which are.
 */
export async function ompsExitedIn(folder: string, timeoutMs: number): Promise<boolean> {
	let tickets: number[];
	try {
		tickets = removalsStep<number[]>({ op: "exitsIn", folder });
	} catch (error) {
		console.warn("[omp-exits] could not read the omp exits in a folder", error);
		return false;
	}
	const waits = [...unplaced];
	for (const ticket of tickets) {
		const exited = exits.get(ticket);
		if (exited) waits.push(exited);
	}
	if (waits.length === 0) return true;
	const { promise: late, resolve } = Promise.withResolvers<boolean>();
	const timer = setTimeout(() => resolve(false), timeoutMs);
	try {
		return await Promise.race([
			Promise.all(waits).then(
				() => true,
				() => false,
			),
			late,
		]);
	} finally {
		clearTimeout(timer);
	}
}
