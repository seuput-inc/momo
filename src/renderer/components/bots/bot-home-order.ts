/**
 * What an open item's worker is at, as far as the order goes: finished with a branch to review and merge, under review
 * by another session now, or at work now. An item with none of them (no worker, or one queued or idle without a
 * branch) has none.
 */
export type HomeWork = "review" | "reviewing" | "running";

/**
 * The groups a bot Home lists its items in (the owner's request, #323, after #234): needs you, ready to review and
 * merge, a worker at work, in progress without one, waiting, planned, then closed (done and canceled as one group).
 */
const GROUPS = ["needs_you", "review", "running", "working", "waiting", "planned", "closed"] as const;
const GROUP_RANK = new Map<string, number>(GROUPS.map((group, index) => [group, index]));
const CLOSED_RANK = GROUPS.indexOf("closed");

type Ordered = { id: string; number: number; status: string; closedAt?: string; updatedAt?: string };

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

/** When a closed item closed: its close time, else its last change. */
const closedTime = (item: Ordered): number => Date.parse(item.closedAt ?? "") || Date.parse(item.updatedAt ?? "") || 0;

const byId = (a: Ordered, b: Ordered): number => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

/**
 * A bot Home's item order (#323): by group first (`homeItemRank`), so one state always reads together. Inside an open
 * group by number, lowest first (the order they were made in), so a row at work never jumps as it works; inside the
 * closed group by close time, latest first, then by number, highest first. The id settles what is still equal, so no
 * two rows swap between renders.
 */
export function compareHomeItems<T extends Ordered>(a: T, b: T, workOf?: (item: T) => HomeWork | undefined): number {
	const rank = homeItemRank(a.status, workOf?.(a));
	const group = rank - homeItemRank(b.status, workOf?.(b));
	if (group !== 0) return group;
	if (rank === CLOSED_RANK) return closedTime(b) - closedTime(a) || b.number - a.number || byId(a, b);
	return a.number - b.number || byId(a, b);
}

export function homeItemOrder<T extends Ordered>(items: readonly T[], workOf?: (item: T) => HomeWork | undefined): T[] {
	// Read each item's work once: the answer must not change while the sort runs.
	const work = new Map(items.map(item => [item, workOf?.(item)]));
	return [...items].sort((a, b) => compareHomeItems(a, b, item => work.get(item)));
}
