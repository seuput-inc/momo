import { ITEM_STATUSES, type Item, type WorkerStartup } from "../../../shared/bots";
import { boardWork, displayStatus, ITEM_GROUPS } from "./items/item-status";

/** The worker's display state, independent of the item's stored status. */
export type HomeWork = WorkerStartup | "review" | "reviewing" | "merge" | "running";

type Ordered = Pick<Item, "id" | "number" | "stage" | "snoozedUntil"> & { status: string };

/** Keep questions first in Waiting, live work first in In progress, and reminders last in their own group. */
export function homeItemRank(status: string, work?: HomeWork, snoozed = false, paused = false): number {
	const known = ITEM_STATUSES.find(value => value === status);
	if (!known) return Number.POSITIVE_INFINITY;
	const group = displayStatus(known, work, snoozed, paused);
	if (group === "canceled") return Number.POSITIVE_INFINITY;
	const rank = ITEM_GROUPS.indexOf(group) * 4;
	if (status === "needs_you") return rank + Number(snoozed);
	if (snoozed) return rank + 3;
	if (group === "working" && (work === "running" || work === "starting")) return rank;
	return rank + 2;
}

function place(item: Ordered, now: number, work?: HomeWork, paused?: boolean) {
	const until = item.snoozedUntil && Date.parse(item.snoozedUntil);
	const wake = until && until > now && item.status !== "done" ? until : 0;
	return { rank: homeItemRank(item.status, boardWork(item, work), wake > 0, paused), wake };
}

/** Rows of the same state keep their number order (newest first for Done), then their id breaks ties. */
function compare(a: Ordered, b: Ordered, left: ReturnType<typeof place>, right: ReturnType<typeof place>): number {
	return (
		left.rank - right.rank ||
		left.wake - right.wake ||
		(a.status === "done" ? b.number - a.number : a.number - b.number) ||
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
