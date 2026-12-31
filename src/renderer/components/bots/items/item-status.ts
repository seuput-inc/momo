import { ITEM_STAGES, ITEM_STATUSES, type Item, type ItemStatus } from "../../../../shared/bots";
import type { HomeWork } from "../bot-home-order";

export const ITEM_GROUPS = ["needs_you", "working", "review", "merge", "waiting", "planned", "done"] as const;
export type ItemGroupId = (typeof ITEM_GROUPS)[number];

export type BoardStatus = ItemStatus | NonNullable<Item["stage"]>;

/** Status words in item history and tool replies also include the stages chosen by the bot. */
export function isBoardStatus(value: string): value is BoardStatus {
	return ITEM_STATUSES.some(status => status === value) || ITEM_STAGES.some(stage => stage === value);
}

/** A bot's choice governs the label and sort order. Session controls still follow the actual worker. */
export function boardWork(item: { status: string; stage?: Item["stage"] }, work?: HomeWork): HomeWork | undefined {
	if (item.status !== "working" || !item.stage) return work;
	return item.stage === "review" && work === "reviewing" ? work : item.stage;
}

/** Cancellation stays addressable in history but has no board group. */
export function itemGroup(
	status: ItemStatus,
	work?: HomeWork,
	snoozed = false,
	paused = false,
): ItemGroupId | "canceled" {
	if (status === "done" || status === "canceled" || status === "needs_you") return status;
	if (status === "planned") return work === "starting" ? "working" : "planned";
	if (status === "working") {
		if (snoozed || work === "queued") return "waiting";
		if (work === "review" || work === "reviewing") return "review";
		if (work === "merge") return "merge";
		return paused ? "waiting" : "working";
	}
	return work === "starting" ? "working" : "waiting";
}

/** Questions have their own place in lists but still count and read as Waiting. */
export function displayStatus(status: ItemStatus, work?: HomeWork, snoozed = false, paused = false) {
	const group = itemGroup(status, work, snoozed, paused);
	return group === "needs_you" ? "waiting" : group;
}

export function isRunningWork(work?: HomeWork): boolean {
	return work === "running" || work === "starting";
}

export function statusName(status: ItemStatus | ItemGroupId, t: (key: string) => string): string {
	return status === "canceled" ? "" : t(`bots.items.status.${status === "needs_you" ? "waiting" : status}`);
}

export function itemReason(
	status: ItemStatus,
	work: HomeWork | undefined,
	paused: boolean,
	t: (key: string) => string,
) {
	if (status === "working" && paused && displayStatus(status, work, false, paused) === "waiting")
		return t("bots.items.paused");
	if (work === "starting") return t("bots.inspector.itemStarting");
	if (work === "queued") return t("bots.items.queued");
	return undefined;
}

export function isClosed(status: ItemStatus): boolean {
	return status === "done" || status === "canceled";
}

/** Snoozed is derived, never a status: an open item whose wake time has not come. */
export function isSnoozed(item: Pick<Item, "status" | "snoozedUntil">, now: number): boolean {
	return !isClosed(item.status) && item.snoozedUntil !== undefined && Date.parse(item.snoozedUntil) > now;
}
