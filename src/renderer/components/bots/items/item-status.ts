import type { Item, ItemStatus } from "../../../../shared/bots";
import type { HomeWork } from "../bot-home-order";

export const ITEM_GROUPS = ["waiting", "working", "review", "merge", "planned", "done"] as const;
export type ItemGroupId = (typeof ITEM_GROUPS)[number];

/** Cancellation stays addressable in history but has no board group. */
export function displayStatus(
	status: ItemStatus,
	work?: HomeWork,
	snoozed = false,
	paused = false,
): ItemGroupId | "canceled" {
	if (status === "done" || status === "canceled") return status;
	if (status === "needs_you") return "waiting";
	if (status === "planned") return work === "starting" ? "working" : "planned";
	if (status === "working") {
		if (snoozed || work === "queued") return "waiting";
		if (work === "review" || work === "reviewing") return "review";
		if (work === "merge") return "merge";
		return paused ? "waiting" : "working";
	}
	return work === "starting" ? "working" : "waiting";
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
