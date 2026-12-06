/**
 * What every view of the queue shares: how a row is named for assistive tech and its picture tiles, so the composer's
 * queue list and its edit-in-field never name a message differently (DR-7).
 */

import { Image as ImageIcon } from "lucide-react";
import type { ImageContent } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { queueChipLabel } from "../../../lib/queue-chip";

/** Characters of a message that name its row's buttons ("Edit: <first 40 chars>", DR-11). */
const ROW_NAME_CHARS = 40;

/** A row's name: the start of its text on one line, or the picture-only label. */
export function queueRowName(text: string, imageCount = 0): string {
	const label = queueChipLabel(text, imageCount).replace(/\s+/g, " ").trim();
	return label.length > ROW_NAME_CHARS ? `${label.slice(0, ROW_NAME_CHARS - 1)}…` : label;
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
