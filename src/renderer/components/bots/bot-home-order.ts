import { ITEM_STATUSES, type Item, type WorkerStartup } from "../../../shared/bots";
import { type BoardWork, boardWork, ITEM_GROUPS, isRunningWork, itemGroup } from "./items/item-status";

/** The worker's display state, independent of the item's stored status. */
export type HomeWork = WorkerStartup | "review" | "reviewing" | "merge" | "running";

type Ordered = Pick<Item, "id" | "number" | "stage" | "landing" | "snoozedUntil"> & { status: string };

/** Keep live work first in In progress and reminders last in their own group. */
export function homeItemRank(status: string, work?: BoardWork, snoozed = false, paused = false): number {
	const known = ITEM_STATUSES.find(value => value === status);
	if (!known) return Number.POSITIVE_INFINITY;
	const group = itemGroup(known, work, snoozed, paused);
	if (group === "canceled") return Number.POSITIVE_INFINITY;
	const rank = ITEM_GROUPS.indexOf(group) * 3;
	if (snoozed) return rank + 2;
	return group === "working" && isRunningWork(work) ? rank : rank + 1;
}

function place(item: Ordered, now: number, work?: HomeWork, paused?: boolean) {
	const until = item.snoozedUntil && Date.parse(item.snoozedUntil);
	const wake = until && until > now && item.status !== "done" ? until : 0;
	const phase = boardWork(item, work);
	return {
		rank: homeItemRank(item.status, phase, wake > 0, paused),
		wake,
		done: phase === "done" || (item.status === "done" && phase !== "merge"),
	};
}

/** Rows of the same state keep their number order (newest first for Done), then their id breaks ties. */
function compare(a: Ordered, b: Ordered, left: ReturnType<typeof place>, right: ReturnType<typeof place>): number {
	return (
		left.rank - right.rank ||
		left.wake - right.wake ||
		(left.done ? b.number - a.number : a.number - b.number) ||
		(a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
	);
}

export function compareHomeItems<T extends Ordered>(a: T, b: T, workOf?: (item: T) => HomeWork | undefined): number {
	const now = Date.now();
	return compare(a, b, place(a, now, workOf?.(a)), place(b, now, workOf?.(b)));
}

export function homeItemOrder<T extends Ordered>(
	items: readonly T[],
	workOf?: (item: T) => HomeWork | undefined,
	pausedOf?: (item: T) => boolean,
	now = Date.now(),
): T[] {
	// Read each item's work once: the answer must not change while the sort runs.
	return items
		.filter(item => item.status !== "canceled")
		.map(item => ({ item, position: place(item, now, workOf?.(item), pausedOf?.(item)) }))
		.sort((a, b) => compare(a.item, b.item, a.position, b.position))
		.map(entry => entry.item);
}
