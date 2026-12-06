/**
 * What every view of the queue shares: the lane names ("After next step" / "After this turn"), the heading above a
 * lane's rows (with its Clear), and how a row is named for assistive tech, so the composer's queue list and its
 * edit-in-field never call the same lane differently (DR-7).
 */

import { Image as ImageIcon } from "lucide-react";
import type { ImageContent } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { queueChipLabel } from "../../../lib/queue-chip";
import { useModelStore } from "../../../stores/model";
import type { QueueLane } from "../../../stores/queue";
import { useSettingsStore } from "../../../stores/settings";
import { LinkButton } from "../../common";

/** Characters of a message that name its row's buttons ("Edit: <first 40 chars>", DR-11). */
const ROW_NAME_CHARS = 40;

/** A row's name: the start of its text on one line, or the picture-only label. */
export function queueRowName(text: string, imageCount = 0): string {
	const label = queueChipLabel(text, imageCount).replace(/\s+/g, " ").trim();
	return label.length > ROW_NAME_CHARS ? `${label.slice(0, ROW_NAME_CHARS - 1)}…` : label;
}

/**
 * The lane's heading: its name, how many wait in it, how they are delivered (the agent's real steering or follow-up
 * mode: one-at-a-time hands one over per step or per turn), and `onClear` empties only this lane.
 */
export function QueueLaneHeading({ lane, count, onClear }: { lane: QueueLane; count: number; onClear?: () => void }) {
	const t = useT();
	const native = useModelStore(state => state.nativeBackend);
	const mode = useSettingsStore(state => (lane === "steering" ? state.steeringMode : state.followUpMode));
	return (
		<div
			className="flex h-5 items-center gap-1.5 px-2 text-sc-xs font-medium text-(--sc-text-subtle)"
			data-lane-head={lane}
			title={t(`composerQueue.laneTip.${lane}`)}
		>
			<span className="shrink-0">{t(`composerQueue.lane.${lane}`)}</span>
			<span className="shrink-0 tabular-nums">{count}</span>
			<span className="min-w-0 flex-1 truncate font-normal">
				· {t(`composerQueue.laneSub.${lane}${!native && mode === "all" ? "All" : "One"}`)}
			</span>
			{onClear ? (
				<LinkButton
					aria-label={t("composerQueue.clearLane", { lane: t(`composerQueue.lane.${lane}`) })}
					className="shrink-0 px-1 font-normal"
					data-lane-clear={lane}
					onClick={onClear}
					tone="muted"
				>
					{t("queuePanel.clearLane")}
				</LinkButton>
			) : null}
		</div>
	);
}

/** Picture tiles of a queued message (at most three, then "+N"); a tile is the picture itself while the renderer still has it. */
export function QueueImageTiles({
	images,
	count,
	showCount,
}: {
	images?: ImageContent[];
	count: number;
	showCount?: boolean;
}) {
	const t = useT();
	return (
		<span className="inline-flex shrink-0 items-center gap-0.5" data-queue-images>
			{Array.from({ length: Math.min(count, showCount ? 1 : 3) }, (_, index) => {
				const image = images?.[index];
				return (
					<span
						className="inline-flex size-5 items-center justify-center overflow-hidden rounded-(--sc-radius-xs) border border-(--sc-line) bg-(--sc-surface-elevated) text-(--sc-text-muted)"
						key={index}
					>
						{image ? (
							<img
								alt=""
								className="size-full object-cover"
								src={`data:${image.mimeType};base64,${image.data}`}
							/>
						) : (
							<ImageIcon aria-hidden className="size-(--sc-icon-sm)" />
						)}
					</span>
				);
			})}
			{!showCount && count > 3 && (
				<span aria-hidden className="text-sc-xs tabular-nums text-(--sc-text-muted)">
					+{count - 3}
				</span>
			)}
			<span className={showCount ? "text-sc-xs text-(--sc-text-muted)" : "sr-only"}>
				{t("composerQueue.images", { count })}
			</span>
		</span>
	);
}
