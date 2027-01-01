import { ITEM_STAGES, ITEM_STATUSES, type Item, type ItemStatus } from "../../../../shared/bots";
import type { HomeWork } from "../bot-home-order";

export const ITEM_GROUPS = ["needs_you", "working", "review", "merge", "waiting", "planned", "done"] as const;
export type ItemGroupId = (typeof ITEM_GROUPS)[number];

export type BoardStatus = ItemStatus | NonNullable<Item["stage"]>;

/** Status words in item history and tool replies also include the stages chosen by the bot. */
export function isBoardStatus(value: string): value is BoardStatus {
	return ITEM_STATUSES.some(status => status === value) || ITEM_STAGES.some(stage => stage === value);
}

/** Reconcile only Done and Ready to merge. Session controls still follow the actual worker. */
export type BoardWork = HomeWork | "done";
export function boardWork(
	item: Pick<Item, "stage" | "landing"> & { status: string },
	work?: HomeWork,
): BoardWork | undefined {
	if (item.status === "done" && item.landing === "pending") return "merge";
	if (item.status !== "working") return work;
	const phase = item.stage === "review" && work === "reviewing" ? work : (item.stage ?? work);
	if (
		phase === "merge" &&
		(item.landing === "published" ||
			item.landing === "unpublished" ||
			item.landing === "merged" ||
			item.landing === "none")
	)
		return "done";
	return phase;
}

/** Cancellation stays addressable in history but has no board group. */
export function itemGroup(
	status: ItemStatus,
	work?: BoardWork,
	snoozed = false,
	paused = false,
): ItemGroupId | "canceled" {
	if (status === "done") return work === "merge" ? "merge" : "done";
	if (status === "canceled" || status === "needs_you") return status;
	if (status === "planned") return work === "starting" ? "working" : "planned";
	if (status === "working") {
		if (work === "done") return "done";
		if (snoozed || work === "queued") return "waiting";
		if (work === "review" || work === "reviewing") return "review";
		if (work === "merge") return "merge";
		return paused ? "waiting" : "working";
	}
	return work === "starting" ? "working" : "waiting";
}

/** Questions have their own place in lists but still count and read as Waiting. */
export function displayStatus(status: ItemStatus, work?: BoardWork, snoozed = false, paused = false) {
	const group = itemGroup(status, work, snoozed, paused);
	return group === "needs_you" ? "waiting" : group;
}

export function isRunningWork(work?: BoardWork): boolean {
	return work === "running" || work === "starting";
}

export function statusName(status: ItemStatus | ItemGroupId, t: (key: string) => string): string {
	return status === "canceled" ? "" : t(`bots.items.status.${status === "needs_you" ? "waiting" : status}`);
}

/** Require both the stored and displayed status. Review and merge share working on the wire. */
export function workerStopped(
	item: Pick<Item, "status" | "activeWorkers" | "stage">,
	group: ItemGroupId | "canceled",
	work?: BoardWork,
) {
	return item.status === "working" && !item.stage && group === "working" && !work && item.activeWorkers === 0;
}

export function itemReason(
	item: Pick<Item, "status" | "landing" | "workerPresence" | "activeWorkers">,
	work: BoardWork | undefined,
	paused: boolean,
	t: (key: string) => string,
) {
	const status = displayStatus(item.status, work, false, paused);
	if (item.status === "working" && paused && status === "waiting") return t("bots.items.paused");
	if (work === "starting") return t("bots.inspector.itemStarting");
	if (work === "queued") return t("bots.items.queued");
	if ((status === "done" || status === "merge") && item.landing === "unknown") return t("bots.items.landing.unknown");
	if (status === "done" && item.landing === "unpublished") return t("bots.items.landing.unpublished");
	if (status === "working" && !work && item.activeWorkers === undefined && item.workerPresence)
		return t(`bots.items.worker.${item.workerPresence}`);
	return undefined;
}

export function isClosed(status: ItemStatus): boolean {
	return status === "done" || status === "canceled";
}

/** Snoozed is derived, never a status: an open item whose wake time has not come. */
export function isSnoozed(item: Pick<Item, "status" | "snoozedUntil">, now: number): boolean {
	return !isClosed(item.status) && item.snoozedUntil !== undefined && Date.parse(item.snoozedUntil) > now;
}
