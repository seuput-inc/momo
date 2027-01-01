import type { BotWorker } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { Badge, StatusDot } from "../../common";
import { type ItemWorkers, listedItemWork, NO_ITEM_WORKERS, workerMark, workTarget } from "../bot-view";
import { ItemStatusIcon, type Mark } from "./ItemStatusGlyph";
import { boardWork, displayStatus, isSnoozed, itemReason, statusName, workerStopped } from "./item-status";

export { ItemStatusIcon, statusName };

/** An idle worker without a branch has nothing to merge. Its row still says Idle. */
export function WorkerStatusIcon({ worker }: { worker: BotWorker }) {
	const status = workerMark(worker);
	return status ? <ItemStatusIcon live status={status} /> : <StatusDot decorative tone="neutral" />;
}

const phaseNames = {
	starting: "bots.inspector.itemStarting",
	queued: "bots.inspector.itemQueued",
	reviewing: "bots.inspector.itemReviewing",
};

/** Keep unknown states from older snapshots from surfacing as untranslated keys. */
export function workerStateName(worker: BotWorker, t: ReturnType<typeof useT>) {
	const phase = workerMark(worker);
	if (phase === "starting" || phase === "queued" || phase === "reviewing") return t(phaseNames[phase]);
	return worker.state === "working" || worker.state === "idle" || worker.state === "closed"
		? t(`bots.workers.state.${worker.state}`)
		: null;
}

/** The same worker supplies the list and detail with their glyph, badge and model. */
export function itemIndicator(
	item: ListedItem,
	workers: ItemWorkers | undefined,
	t: ReturnType<typeof useT>,
	now = Date.now(),
	paused = false,
): {
	status: Mark;
	live: boolean;
	label: string;
	badge?: string;
	worker?: BotWorker;
	reason?: string;
	stopped: boolean;
} {
	const found = workers ?? NO_ITEM_WORKERS;
	const session = listedItemWork(item, found);
	const work = boardWork(item, session);
	const group = displayStatus(item.status, work, isSnoozed(item, now), paused);
	const label = statusName(group, t);
	const status =
		item.status === "needs_you" ? "needs_you" : group === "review" && work === "reviewing" ? "reviewing" : group;
	return {
		status,
		label,
		worker: session && workTarget(session, found),
		live: group !== "working" || work === "running" || work === "starting",
		badge: group === "review" || group === "merge" || work === "starting" || work === "queued" ? label : undefined,
		stopped: workerStopped(item, group, work),
		reason: itemReason(item, work, paused, t),
	};
}

export function WorkerStoppedBadge({ device }: { device?: string }) {
	const t = useT();
	const online = useBotsStore(s => s.hostLive(device));
	if (!online)
		return (
			<span className="text-sc-xs text-(--sc-text-muted)">
				{t(device ? "remote.state.offline" : "bots.items.worker.unknown")}
			</span>
		);
	return (
		<Badge data-worker-stopped="" size="xs" variant="warning">
			{t("bots.items.worker.stopped")}
		</Badge>
	);
}

export function ItemWorkBadge({ label, status }: { label: string; status: Mark }) {
	return (
		<Badge
			data-worker-badge={status}
			data-bot-item-worker-done={status === "review" || status === "reviewing" || status === "merge" || undefined}
			size="xs"
			variant="info"
			title={label}
		>
			{label}
		</Badge>
	);
}
