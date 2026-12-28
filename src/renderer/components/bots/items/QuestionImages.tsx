/**
 * A question's pictures as one row of small thumbnails over its answers; a press opens the shared viewer on all of
 * them. The row keeps its height whatever it holds and scrolls sideways, so the answers under it never move. Read like
 * a reply's pictures (`useImageReads`): on the bot's computer (`BotFilesScope` around it), again when it reconnects.
 */
import { ImageOff } from "lucide-react";
import { useRef, useState } from "react";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import { useT } from "../../../lib/i18n";
import { useImageReads } from "../../../lib/markdown";
import { Skeleton, ZoomableImage } from "../../common";
import type { QuestionPicture } from "./question-images";

const TILE = "h-14 w-20 shrink-0 rounded-(--sc-radius-md)";

export function QuestionImages({ pictures }: { pictures: readonly QuestionPicture[] }) {
	const t = useT();
	const row = useRef<HTMLDivElement>(null);
	const near = useNearViewport(row, { settleMs: 80 });
	const reads = useImageReads(
		pictures.map(picture => picture.path),
		near,
	);
	/** Sources the page could not draw though the file looked like a picture. */
	const [undrawn, setUndrawn] = useState<ReadonlySet<string>>(new Set());
	const tiles = pictures.map(picture => {
		const read = reads.get(picture.path);
		return { ...picture, read: read && undrawn.has(read.src) ? false : read };
	});
	const gallery = tiles.flatMap(({ read, name, path }) => (read ? [{ ...read, alt: name, path }] : []));
	return (
		<div
			aria-label={t("bots.items.ask.images")}
			className="-m-1 flex items-center gap-2 overflow-x-auto overscroll-x-contain p-1"
			data-question-images={gallery.length}
			ref={row}
			role="group"
		>
			{tiles.map(({ path, name, sure, read }) => {
				if (read)
					return (
						<ZoomableImage
							{...read}
							alt={name}
							className={`${TILE} border border-(--sc-line) bg-(--sc-surface-sidebar) object-cover object-top`}
							gallery={gallery}
							key={path}
							onError={() => setUndrawn(known => new Set(known).add(read.src))}
							path={path}
							thumbClassName="shrink-0"
							title={name}
							viewport
						/>
					);
				if (!sure) return null;
				if (read === undefined) return <Skeleton className={TILE} key={path} />;
				return (
					<span
						className="inline-flex max-w-56 shrink-0 items-center gap-1.5 rounded-(--sc-radius-md) border border-(--sc-line) px-2 py-1 text-sc-xs text-(--sc-text-muted)"
						data-question-image-missing=""
						key={path}
						title={name}
					>
						<ImageOff aria-hidden className="size-(--sc-icon-sm) shrink-0" />
						<span className="truncate">{name}</span>
						<span className="shrink-0">{t("bots.items.ask.imageMissing")}</span>
					</span>
				);
			})}
		</div>
	);
}
