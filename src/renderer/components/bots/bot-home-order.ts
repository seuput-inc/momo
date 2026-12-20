/**
 * What an open item's worker is at, as far as the order goes: finished with a branch to review and merge, under review
 * by another session now, or at work now. An item with none of them (no worker, or one queued or idle without a
 * branch) has none.
 */
export type HomeWork = "review" | "reviewing" | "running";

/**
 * A bot Home lists items in this order (#899): needs you, running workers, other work in progress, items awaiting
 * or under review, waiting, planned, then closed (done and canceled together).
 */
const GROUPS = ["needs_you", "running", "working", "review", "waiting", "planned", "closed"] as const;
const GROUP_RANK = new Map<string, number>(GROUPS.map((group, index) => [group, index]));
const CLOSED_RANK = GROUPS.indexOf("closed");

type Ordered = { id: string; number: number; status: string };

/**
 * The group an item reads in. Needs you and a closed status keep their own whatever a worker does; any other item
 * whose worker is at work or waits for its merge reads with those, the way its row is drawn. A status this build has
 * no rank for sorts last.
 */
export function homeItemRank(status: string, work?: HomeWork): number {
	if (status === "done" || status === "canceled") return CLOSED_RANK;
	if (status === "needs_you") return 0;
	// A review is a step of the same stage: the row keeps its place while one runs.
	return GROUP_RANK.get(work === "reviewing" ? "review" : (work ?? status)) ?? GROUPS.length;
}

const byId = (a: Ordered, b: Ordered): number => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

/**
 * Within each group, sort by number, ascending for open items and descending for closed items (#899).
 * The id breaks ties so rows keep their places between renders.
 */
export function compareHomeItems<T extends Ordered>(a: T, b: T, workOf?: (item: T) => HomeWork | undefined): number {
	const rank = homeItemRank(a.status, workOf?.(a));
	const group = rank - homeItemRank(b.status, workOf?.(b));
	if (group !== 0) return group;
	if (rank === CLOSED_RANK) return b.number - a.number || byId(a, b);
	return a.number - b.number || byId(a, b);
}

export function homeItemOrder<T extends Ordered>(items: readonly T[], workOf?: (item: T) => HomeWork | undefined): T[] {
	// Read each item's work once: the answer must not change while the sort runs.
	const work = new Map(items.map(item => [item, workOf?.(item)]));
	return [...items].sort((a, b) => compareHomeItems(a, b, item => work.get(item)));
}
