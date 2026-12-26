/** Worker phases are display states only. They never change an item's stored status. */
import { useRef } from "react";
import type { BotWorker, ItemStatus } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import type { useT } from "../../../lib/i18n";
import { Badge, StatusDot, useWindowVisible, WorkingArc } from "../../common";
import type { HomeWork } from "../bot-home-order";
import { type ItemWorkers, listedItemWork, NO_ITEM_WORKERS, workerMark, workTarget } from "../bot-view";
import "./item-status.css";

type Phase = Exclude<HomeWork, "running">;
type Mark = ItemStatus | Phase | "failed";

const phaseGlyph = { starting: "working", queued: "waiting", merge: "review" } as const;

/** The row supplies the accessible name. History, snoozed items and inactive work keep a still pose. */
export function ItemStatusIcon({ status, live, muted }: { status: Mark; live?: boolean; muted?: boolean }) {
	if (status === "starting" || status === "queued" || status === "merge") status = phaseGlyph[status];
	if (
		live &&
		!muted &&
		(status === "working" ||
			status === "review" ||
			status === "reviewing" ||
			status === "waiting" ||
			status === "needs_you")
	)
		return <LiveMark status={status} />;
	return (
		<span aria-hidden className="bot-item-mark" data-item-glyph={status} data-muted={muted || undefined}>
			<Glyph status={status} />
		</span>
	);
}

// As with the row's particle field, run loops only in the visible part of a visible window.
// Static rows (in particular the entire archive) need no observers.
function LiveMark({ status }: { status: keyof typeof shapes | "reviewing" }) {
	const ref = useRef<HTMLSpanElement>(null);
	const visible = useWindowVisible();
	const near = useNearViewport(ref, { continuous: true, margin: "0px" });
	return (
		<span
			aria-hidden
			className="bot-item-mark"
			data-item-glyph={status}
			data-live={(visible && near) || undefined}
			ref={ref}
		>
			{/* A review under way turns the same arc in its one hue; the row's wash and badge say which work it is. */}
			{status === "working" || status === "reviewing" ? <WorkingArc state="turn" /> : <Glyph status={status} />}
		</span>
	);
}

const shapes = {
	planned: <circle cx="10" cy="10" r="8" pathLength="40" strokeDasharray="2 3" />,
	working: (
		<>
			<circle cx="10" cy="10" r="8" opacity=".55" />
			<circle cx="10" cy="10" r="3" fill="currentColor" stroke="none" />
		</>
	),
	review: (
		<>
			<path d="M5 6.5v7M15 13.5C15 8.8 6.6 11 5 6.5" />
			<circle cx="5" cy="4" r="2.4" />
			<circle cx="5" cy="16" r="2.4" />
			<circle cx="15" cy="16" r="2.4" />
		</>
	),
	needs_you: (
		<>
			<circle cx="10" cy="10" r="8" fill="currentColor" fillOpacity=".12" />
			<path d="M10 6v4.6M10 14h.01" strokeWidth="2.6" />
		</>
	),
	waiting: (
		<>
			<path d="M4 2h12M4 18h12M5 2c0 5 2 6 4 8-2 2-4 3-4 8M15 2c0 5-2 6-4 8 2 2 4 3 4 8" />
			<path d="M7.5 5.5h5L10 9zM6 17l4-3 4 3z" fill="currentColor" stroke="none" />
		</>
	),
	done: (
		<>
			<circle cx="10" cy="10" r="9" stroke="none" fill="currentColor" />
			<path d="m5.6 10 2.9 3 6-6.1" stroke="var(--sc-surface-canvas)" strokeWidth="2.4" />
		</>
	),
	canceled: (
		<>
			<circle cx="10" cy="10" r="8" />
			<path d="m4.5 15.5 11-11" />
		</>
	),
	failed: (
		<>
			<circle cx="10" cy="10" r="8" />
			<path d="m7 7 6 6m0-6-6 6" />
		</>
	),
};

function Glyph({ status }: { status: keyof typeof shapes | "reviewing" }) {
	return (
		<svg
			aria-hidden
			focusable="false"
			viewBox="0 0 20 20"
			fill="none"
			stroke="currentColor"
			strokeWidth="2"
			strokeLinecap="round"
			strokeLinejoin="round"
		>
			{shapes[status === "reviewing" ? "review" : status]}
		</svg>
	);
}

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
