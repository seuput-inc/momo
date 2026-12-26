import type { BotWorker, ItemStatus } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import type { useT } from "../../../lib/i18n";
import { Badge, StatusDot } from "../../common";
import { type ItemWorkers, listedItemWork, NO_ITEM_WORKERS, workerMark, workTarget } from "../bot-view";
import { ItemStatusIcon, type Mark, type Phase } from "./ItemStatusGlyph";

export { ItemStatusIcon };

/** An idle worker without a branch has nothing to merge. Its row still says Idle. */
export function WorkerStatusIcon({ worker }: { worker: BotWorker }) {
	const status = workerMark(worker);
	return status ? <ItemStatusIcon live status={status} /> : <StatusDot decorative tone="neutral" />;
}

const phaseNames = {
	starting: "bots.inspector.itemStarting",
	queued: "bots.inspector.itemQueued",
	review: "bots.inspector.itemReview",
	reviewing: "bots.inspector.itemReviewing",
	merge: "bots.inspector.itemMerge",
};

export function workName(phase: Phase, t: ReturnType<typeof useT>) {
	return t(phaseNames[phase]);
}

/** Keep unknown states from older snapshots from surfacing as untranslated keys. */
export function workerStateName(worker: BotWorker, t: ReturnType<typeof useT>) {
	const phase = workerMark(worker);
	if (phase === "starting" || phase === "queued" || phase === "reviewing") return workName(phase, t);
	return worker.state === "working" || worker.state === "idle" || worker.state === "closed"
		? t(`bots.workers.state.${worker.state}`)
		: null;
}

/** The same worker supplies the list and detail with their glyph, badge and model. */
export function itemIndicator(
	item: ListedItem,
	workers: ItemWorkers | undefined,
	t: ReturnType<typeof useT>,
): { status: Mark; live: boolean; label: string; badge?: string; worker?: BotWorker } {
	const found = workers ?? NO_ITEM_WORKERS;
	const work = listedItemWork(item, found);
	const worker = work && workTarget(work, found);
	if (work && work !== "running") {
		const label = workName(work, t);
		return { status: work, live: true, label, badge: label, worker };
	}
	return {
		status: item.status,
		worker,
		live: item.status !== "working" || work === "running",
		label: statusName(item.status, t),
	};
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

export function statusName(status: ItemStatus, t: (key: string) => string): string {
	return t(`bots.items.status.${status}`);
}
