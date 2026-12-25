/**
 * Momo's `Gallery` (a2ui-catalog.json): several pictures with captions, as a grid or one at a time. Each picture is
 * `Image`'s own (path rules, reads on the session's computer, the full-size viewer that steps through the chat).
 */

import { ChevronLeft, ChevronRight } from "lucide-react";
import { useRef, useState } from "react";
import { IconButton } from "../../../components/common";
import { cx } from "../../format";
import { useT } from "../../i18n";
import { MarkdownImage } from "../../markdown";
import { readText, type ViewProps } from "./props";

/** The schema refuses more; a replayed call from another client is cut here. */
const MAX_IMAGES = 24;

interface Picture {
	url: string | undefined;
	caption: string;
}

function pictures(raw: unknown): Picture[] {
	return (Array.isArray(raw) ? raw : []).slice(0, MAX_IMAGES).map((image: Record<string, unknown> | null) => ({
		url: typeof image?.url === "string" ? image.url : undefined,
		caption: readText(image?.caption),
	}));
}

function Tile({ picture, shape, fit }: { picture: Picture; shape: string; fit: string }) {
	return (
		<MarkdownImage
			alt={picture.caption}
			src={picture.url}
			thumbnail={{
				thumbClassName: "block w-full",
				className: cx(
					"block w-full rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar)",
					shape,
					fit,
				),
			}}
		/>
	);
}

const CAPTION = "text-sc-xs wrap-anywhere text-(--sc-text-muted)";

export function GalleryView({ props }: ViewProps) {
	const t = useT();
	const strip = useRef<HTMLUListElement>(null);
	const [index, setIndex] = useState(0);
	const images = pictures(props.images);
	const fit = props.fit === "cover" ? "object-cover" : "object-contain";
	if (props.layout !== "carousel") {
		return (
			<ul
				className="m-0 grid min-w-0 list-none grid-cols-[repeat(auto-fill,minmax(min(100%,9rem),1fr))] gap-2 p-0"
				data-a2ui-gallery="grid"
			>
				{images.map((picture, at) => (
					<li className="m-0 min-w-0" key={at}>
						<Tile fit={fit} picture={picture} shape="aspect-4/3" />
						{picture.caption && <p className={cx("m-0 mt-0.5 line-clamp-2", CAPTION)}>{picture.caption}</p>}
					</li>
				))}
			</ul>
		);
	}
	const shown = Math.min(index, Math.max(0, images.length - 1));
	const go = (to: number) => {
		const list = strip.current;
		if (list) list.scrollTo({ left: to * list.clientWidth });
		setIndex(to);
	};
	return (
		<div aria-label={t("a2ui.gallery")} className="min-w-0" data-a2ui-gallery="carousel" role="group">
			<ul
				className="m-0 flex min-w-0 list-none snap-x snap-mandatory overflow-x-auto scroll-smooth p-0 [scrollbar-width:none] motion-reduce:scroll-auto"
				onScroll={event => {
					const { scrollLeft, clientWidth } = event.currentTarget;
					if (clientWidth) setIndex(Math.round(scrollLeft / clientWidth));
				}}
				ref={strip}
			>
				{images.map((picture, at) => (
					<li className="m-0 w-full shrink-0 snap-start" key={at}>
						<Tile fit={fit} picture={picture} shape="aspect-video max-h-96" />
					</li>
				))}
			</ul>
			<div className="mt-0.5 flex min-w-0 items-center gap-1">
				<p className={cx("m-0 min-w-0 flex-1", CAPTION)}>{images[shown]?.caption}</p>
				<IconButton
					disabled={shown === 0}
					icon={<ChevronLeft />}
					label={t("image.previous")}
					onClick={() => go(shown - 1)}
					size="sm"
				/>
				<span aria-live="polite" className="text-sc-xs tabular-nums text-(--sc-text-muted)">
					{shown + 1} / {images.length}
				</span>
				<IconButton
					disabled={shown >= images.length - 1}
					icon={<ChevronRight />}
					label={t("image.next")}
					onClick={() => go(shown + 1)}
					size="sm"
				/>
			</div>
		</div>
	);
}
