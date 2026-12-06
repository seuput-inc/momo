/** The live queue above the composer. Rows use the same queue actions as the side panel. */
import { ChevronDown, ChevronRight, CornerDownRight, ListPlus, Pencil, Trash2 } from "lucide-react";
import { memo, useEffect, useId, useRef, useState } from "react";
import type { RpcQueuedMessage } from "../../../../shared/rpc-types";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { formatShortcut } from "../../../lib/keymap";
import { queueChipLabel } from "../../../lib/queue-chip";
import { useComposerStore } from "../../../stores/composer";
import { useModelStore } from "../../../stores/model";
import { type QueueLane, useQueuedMessages, useQueueStore } from "../../../stores/queue";
import { useSettingsStore } from "../../../stores/settings";
import { Button, IconButton, LinkButton, Tooltip } from "../../common";
import { type QueueActions, useQueueActions } from "../../panels/use-queue-actions";
import { useBeginQueueEdit } from "./ComposerQueueEdit";
import { QueueImageTiles, QueueLaneHeading, queueRowName } from "./queue-lane";

const LANE_ICON: Record<QueueLane, typeof CornerDownRight> = {
	steering: CornerDownRight,
	followUp: ListPlus,
};

const QueueRow = memo(function QueueRow({
	item,
	lane,
	actions,
	onSettled,
	last,
}: {
	item: RpcQueuedMessage;
	lane: QueueLane;
	actions: QueueActions;
	/** The row's Edit took the message into the composer field. */
	onSettled: () => void;
	/** This is the queue's only message. */
	last: boolean;
}) {
	const t = useT();
	const beginEdit = useBeginQueueEdit();
	const [open, setOpen] = useState(false);
	const moved = useQueueStore(state => (state.moved?.id === item.id ? state.moved : null));
	const rowRef = useRef<HTMLLIElement>(null);
	// The re-queued row lands at the end of its lane: bring it into view so the position note is seen.
	useEffect(() => {
		if (moved) rowRef.current?.scrollIntoView?.({ block: "nearest" });
	}, [moved]);

	const imageCount = item.images?.length ?? 0;
	const label = queueChipLabel(item.text, imageCount);
	const name = queueRowName(item.text, imageCount);
	const Icon = LANE_ICON[lane];
	const steerNow = lane === "followUp" ? () => actions.steerNow(item.id) : null;
	const notConnected = actions.ready ? undefined : t("common.notConnected");
	const remove = () => {
		actions.remove(lane, item.id);
		if (last) onSettled();
	};

	return (
		<li
			className={cx(
				"flex min-h-9 items-start gap-2 rounded-(--sc-radius-sm) py-1 pr-0.5 pl-2 transition-colors duration-(--sc-duration-instant) hover:bg-(--sc-hover) composer-queue-entry",
				moved && "bg-(--sc-accent-soft)",
			)}
			data-lane={lane}
			data-queue-row
			ref={rowRef}
		>
			<Tooltip content={t(`composerQueue.laneTip.${lane}`)} describe={false}>
				<span className="mt-1 inline-flex shrink-0 text-(--sc-text-muted)">
					<Icon aria-hidden className="size-(--sc-icon-sm)" />
					<span className="sr-only">{t(`composerQueue.lane.${lane}`)}</span>
				</span>
			</Tooltip>
			<div className="flex min-w-0 flex-1 flex-col items-start gap-0.5">
				<LinkButton
					aria-expanded={open}
					className={cx(
						"max-w-full min-w-0 py-0.5 text-sc-sm",
						open ? "whitespace-pre-wrap wrap-anywhere text-left" : "truncate",
						item.text === "" && "italic",
					)}
					data-queue-row-text
					onClick={() => setOpen(value => !value)}
					title={open ? t("composerQueue.previewLess") : t("composerQueue.preview")}
					tone="muted"
				>
					{label || "…"}
				</LinkButton>
				{imageCount > 0 && <QueueImageTiles count={imageCount} images={item.images} showCount />}
				{moved && (
					<span
						className="max-w-full truncate rounded-full bg-(--sc-accent-soft) px-2 text-sc-xs whitespace-nowrap text-(--sc-accent-on-soft)"
						data-queue-moved-note
					>
						{t(moved.kind === "edit" ? "composerQueue.rowMoved" : "composerQueue.rowMovedLane", {
							lane: t(`composerQueue.lane.${moved.lane}`),
						})}
					</span>
				)}
			</div>

			<span className="flex shrink-0 items-center gap-2 [--hit-gap-x:8px] [--hit-gap-y:20px]">
				{steerNow && (
					<Tooltip content={t("composerQueue.steerNowTip", { chord: formatShortcut("⌘↵") })} describe={false}>
						<Button
							aria-label={notConnected ?? t("composerQueue.steerNowAria", { text: name })}
							data-queue-primary
							disabled={!actions.canSteer}
							icon={<CornerDownRight aria-hidden />}
							onClick={steerNow}
							size="sm"
							variant="secondary"
						>
							<span className="whitespace-nowrap">{t("composerQueue.steerNow")}</span>
						</Button>
					</Tooltip>
				)}
				{item.editable && (
					<IconButton
						disabled={!actions.ready}
						icon={<Pencil />}
						label={notConnected ?? t("composerQueue.editAria", { text: name })}
						onClick={() => {
							beginEdit(item, lane);
							onSettled();
						}}
						size="sm"
					/>
				)}
				<IconButton
					disabled={!actions.ready}
					icon={<Trash2 />}
					label={notConnected ?? t("composerQueue.removeAria", { text: name })}
					onClick={remove}
					size="sm"
				/>
			</span>
		</li>
	);
});

/** "Steers arrive together · running tools are not interrupted": the policy of the agent's real settings (DR-18). */
function PolicyLine() {
	const t = useT();
	const native = useModelStore(state => state.nativeBackend);
	const steeringMode = useSettingsStore(state => state.steeringMode);
	const interruptMode = useSettingsStore(state => state.interruptMode);
	if (native) return null;
	return (
		<p className="mt-1 text-sc-xs text-(--sc-text-subtle)" data-queue-policy>
			{t(steeringMode === "all" ? "composerQueue.policy.steerAll" : "composerQueue.policy.steerOne")}
			{" · "}
			{t(
				interruptMode === "wait" ? "composerQueue.policy.interruptWait" : "composerQueue.policy.interruptImmediate",
			)}
		</p>
	);
}

export function ComposerQueue({ onSettled }: { onSettled: () => void }) {
	const { steering, followUp } = useQueuedMessages();
	const editing = useComposerStore(state => state.editingQueued !== null || state.editsRequeueing > 0);
	if (editing || steering.length + followUp.length === 0) return null;
	return <QueueList steering={steering} followUp={followUp} onSettled={onSettled} />;
}

function QueueList({
	steering,
	followUp,
	onSettled,
}: {
	steering: RpcQueuedMessage[];
	followUp: RpcQueuedMessage[];
	onSettled: () => void;
}) {
	const t = useT();
	const actions = useQueueActions();
	const [open, setOpen] = useState(true);
	const listId = useId();
	const total = steering.length + followUp.length;
	const lanes = [
		{ lane: "steering", items: steering },
		{ lane: "followUp", items: followUp },
	] as const;
	const clearAll = () => {
		for (const { lane, items } of lanes) if (items.length) actions.clearLane(lane);
		onSettled();
	};
	return (
		<section
			aria-label={t("composerQueue.listLabel")}
			className="mb-1 min-w-0 overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-sidebar)"
			data-composer-queue
		>
			<div className="flex items-center justify-between gap-2 px-2 [--hit-gap-y:0px]">
				<Button
					aria-expanded={open}
					aria-controls={listId}
					data-queue-toggle
					icon={open ? <ChevronDown /> : <ChevronRight />}
					onClick={() => setOpen(value => !value)}
					size="sm"
					variant="ghost"
				>
					{t("composerQueue.count", { count: total })}
				</Button>
				{open && (
					<Button data-queue-clear disabled={!actions.ready} onClick={clearAll} size="sm" variant="ghost">
						{t("composerQueue.clearAll")}
					</Button>
				)}
			</div>
			{open && (
				<div
					id={listId}
					className="max-h-[min(14rem,25dvh)] overflow-y-auto overscroll-contain border-t border-(--sc-line) p-1 [--hit-gap-y:0px]"
					data-queue-list
				>
					{lanes.map(
						({ lane, items }) =>
							items.length > 0 && (
								<section aria-label={t(`composerQueue.lane.${lane}`)} key={lane}>
									<QueueLaneHeading
										count={items.length}
										lane={lane}
										onClear={
											actions.ready
												? () => {
														actions.clearLane(lane);
														if (items.length === total) onSettled();
													}
												: undefined
										}
									/>
									<ul>
										{items.map(item => (
											<QueueRow
												key={item.id}
												item={item}
												lane={lane}
												actions={actions}
												last={total === 1}
												onSettled={onSettled}
											/>
										))}
									</ul>
								</section>
							),
					)}
					<PolicyLine />
				</div>
			)}
		</section>
	);
}

/** Time a live message stays before the region clears (a repeat of the same text then announces again). */
const LIVE_CLEAR_MS = 5_000;
/** The queue hydrates a moment after the composer mounts: its first rows are not news. */
const LIVE_QUIET_MS = 800;

/**
 * The composer's polite live region (one per composer): "Queued (n)" when a message joins, where an edited or moved
 * message landed, and that a Stop brought the queue back into the composer (nothing sends until Resume).
 */
export function ComposerQueueLive() {
	const t = useT();
	const { steering, followUp } = useQueuedMessages();
	const moved = useQueueStore(state => state.moved);
	const held = useComposerStore(state => state.restoredQueue.length);
	/** The newest held messages were kept from an omp that went, not withdrawn by a Stop. */
	const heldKept = useComposerStore(state => state.restoredQueue.at(-1)?.kept === true);
	const editingLane = useComposerStore(state => state.editingQueued?.lane ?? null);
	const [message, setMessage] = useState("");
	const total = steering.length + followUp.length;
	const seen = useRef({ total, moved, held, editingLane, since: Date.now() });
	useEffect(() => {
		const before = seen.current;
		seen.current = { total, moved, held, editingLane, since: before.since };
		const hydrating = Date.now() - before.since < LIVE_QUIET_MS;
		if (editingLane && !before.editingLane)
			setMessage(
				`${t("composerQueue.editBanner")}. ${t("composerQueue.editSaves", { lane: t(`composerQueue.lane.${editingLane}`) })}`,
			);
		else if (held > before.held)
			setMessage(t(heldKept ? "composerQueue.liveKept" : "composerQueue.livePaused", { count: held }));
		else if (moved && moved !== before.moved)
			setMessage(t("composerQueue.liveMoved", { lane: t(`composerQueue.lane.${moved.lane}`) }));
		else if (!hydrating && total > before.total) setMessage(t("composerQueue.liveQueued", { count: total }));
	}, [total, moved, held, heldKept, editingLane, t]);
	useEffect(() => {
		if (!message) return;
		const timer = setTimeout(() => setMessage(""), LIVE_CLEAR_MS);
		return () => clearTimeout(timer);
	}, [message]);
	return (
		<div aria-live="polite" className="sr-only" data-composer-live role="status">
			{message}
		</div>
	);
}
