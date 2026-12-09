import type { ItemStatus } from "../../../shared/bots";

/** The order a bot Home lists item statuses in (the owner's request, #234). */
const STATUS_ORDER: readonly ItemStatus[] = ["needs_you", "working", "waiting", "planned", "done", "canceled"];
const STATUS_RANK = new Map<string, number>(STATUS_ORDER.map((status, index) => [status, index]));

type Ordered = { id: string; number: number; title: string; status: string };

/**
 * A bot Home's item order (#234): by status first (needs you, in progress, waiting, planned, done, canceled), then by
 * title in natural order ("Item 2" before "Item 10", case and accents aside), then by number and id so equal titles
 * never swap between renders. A status this build has no rank for sorts last.
 */
export function compareHomeItems(a: Ordered, b: Ordered): number {
	return (
		(STATUS_RANK.get(a.status) ?? STATUS_ORDER.length) - (STATUS_RANK.get(b.status) ?? STATUS_ORDER.length) ||
		a.title.localeCompare(b.title, undefined, { numeric: true, sensitivity: "base" }) ||
		a.number - b.number ||
		(a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
	);
}

export function homeItemOrder<T extends Ordered>(items: readonly T[]): T[] {
	return [...items].sort(compareHomeItems);
}
