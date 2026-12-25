/**
 * Momo's `ImageCompare` (a2ui-catalog.json): two versions of a picture laid over each other, the earlier one cut at a
 * divider the person drags, clicks or moves with the arrow keys. The pictures are read as every reply picture is
 * (`useImageReads`: the session's own computer, its permissions, small copies of large files), so a paired computer's
 * and a group bot's pictures work the same. A pair that cannot be laid over each other falls back to the two pictures
 * as `Image` draws them, each with its own reason.
 */

import { ChevronsLeftRight, Maximize2 } from "lucide-react";
import { type KeyboardEvent, type PointerEvent, useRef, useState } from "react";
import { IconButton, Sheet, Skeleton } from "../../../components/common";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import { useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { cx } from "../../format";
import { useT } from "../../i18n";
import { classifyImageSrc, MarkdownImage, useImageReads } from "../../markdown";
import { readText, type ViewProps } from "./props";

const STEP = 2;
const BIG_STEP = 10;
/** A finger that moves less than this has tapped; one that moves down first scrolls the chat (`touch-action`). */
const TAP_SLOP = 4;
/** The frame until a picture says its own shape. */
const DEFAULT_RATIO = 16 / 9;

const clamp = (value: number) => Math.min(100, Math.max(0, value));

const MARK =
	"pointer-events-none absolute top-1.5 max-w-[45%] truncate rounded-(--sc-radius-sm) border border-(--sc-line-strong) bg-(--sc-surface-popover) px-1.5 py-0.5 text-sc-xs leading-none font-medium text-(--sc-text) shadow-(--sc-shadow-sm)";

interface Side {
	src: string;
	label: string;
}

function Stage({
	before,
	after,
	at,
	onMove,
	cover,
	maxHeight,
	name,
	onBroken,
}: {
	before: Side;
	after: Side;
	at: number;
	onMove: (at: number) => void;
	cover: boolean;
	maxHeight: string;
	name: string;
	onBroken: () => void;
}) {
	const t = useT();
	const frame = useRef<HTMLDivElement>(null);
	const handle = useRef<HTMLDivElement>(null);
	const drag = useRef<{ id: number; x: number; moving: boolean } | null>(null);
	const [shapes, setShapes] = useState<{ before?: number; after?: number }>({});
	// Whole pictures share the taller shape, so both keep the full width and line up from their top edge.
	const ratio =
		(cover ? shapes.after : Math.min(shapes.before ?? Number.POSITIVE_INFINITY, shapes.after ?? DEFAULT_RATIO)) ||
		DEFAULT_RATIO;

	const moveTo = (clientX: number) => {
		const box = frame.current?.getBoundingClientRect();
		if (box?.width) onMove(clamp(((clientX - box.left) / box.width) * 100));
	};
	const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
		if (event.button !== 0 || drag.current) return;
		const touch = event.pointerType === "touch";
		drag.current = { id: event.pointerId, x: event.clientX, moving: !touch };
		event.currentTarget.setPointerCapture?.(event.pointerId);
		if (!touch) {
			// Keep the arrow keys on the divider the person just moved, and the browser from selecting the page.
			event.preventDefault();
			handle.current?.focus({ preventScroll: true });
			moveTo(event.clientX);
		}
	};
	const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
		const held = drag.current;
		if (held?.id !== event.pointerId) return;
		held.moving ||= Math.abs(event.clientX - held.x) >= TAP_SLOP;
		if (held.moving) moveTo(event.clientX);
	};
	const onPointerUp = (event: PointerEvent<HTMLDivElement>) => {
		if (drag.current?.id !== event.pointerId) return;
		drag.current = null;
		moveTo(event.clientX);
	};
	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if (event.metaKey || event.ctrlKey || event.altKey) return;
		const step = event.shiftKey ? BIG_STEP : STEP;
		const next = {
			ArrowLeft: at - step,
			ArrowDown: at - step,
			ArrowRight: at + step,
			ArrowUp: at + step,
			PageDown: at - BIG_STEP,
			PageUp: at + BIG_STEP,
			Home: 0,
			End: 100,
		}[event.key];
		if (next === undefined) return;
		event.preventDefault();
		event.stopPropagation();
		onMove(clamp(next));
	};

	const picture = (side: "before" | "after", { src, label }: Side) => (
		<img
			alt={label}
			className={cx("absolute inset-0 size-full", cover ? "object-cover" : "object-contain object-top")}
			decoding="async"
			draggable={false}
			onError={onBroken}
			onLoad={event => {
				const { naturalWidth, naturalHeight } = event.currentTarget;
				if (naturalWidth && naturalHeight)
					setShapes(current => ({ ...current, [side]: naturalWidth / naturalHeight }));
			}}
			src={src}
		/>
	);
	const shown = Math.round(at);
	return (
		<div
			className="relative max-w-full touch-pan-y overflow-hidden rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar) select-none [cursor:ew-resize]"
			data-a2ui-compare-stage=""
			onPointerCancel={event => {
				if (drag.current?.id === event.pointerId) drag.current = null;
			}}
			onPointerDown={onPointerDown}
			onPointerMove={onPointerMove}
			onPointerUp={onPointerUp}
			ref={frame}
			style={{ aspectRatio: ratio, width: `min(100%, calc(${maxHeight} * ${ratio}))` }}
		>
			{picture("after", after)}
			<span className={cx(MARK, "right-1.5")}>{after.label}</span>
			{/* The earlier picture and its mark are cut together, so a mark never names the other side. */}
			<div
				className="absolute inset-0 bg-(--sc-surface-sidebar)"
				data-a2ui-compare-before=""
				style={{ clipPath: `inset(0 ${100 - at}% 0 0)` }}
			>
				{picture("before", before)}
				<span className={cx(MARK, "left-1.5")}>{before.label}</span>
			</div>
			<div
				aria-label={name}
				aria-orientation="horizontal"
				aria-valuemax={100}
				aria-valuemin={0}
				aria-valuenow={shown}
				aria-valuetext={t("a2ui.compare.value", { before: before.label, percent: shown })}
				className="group absolute inset-y-0 w-0 outline-none"
				onKeyDown={onKeyDown}
				ref={handle}
				role="slider"
				style={{ left: `${at}%` }}
				tabIndex={0}
			>
				<span className="absolute inset-y-0 -left-px w-0.5 bg-(--sc-surface-popover) ring-1 ring-(--sc-line-strong)" />
				<span className="absolute top-1/2 left-0 flex size-7 -translate-1/2 items-center justify-center rounded-full border border-(--sc-line-strong) bg-(--sc-surface-popover) text-(--sc-text) shadow-(--sc-shadow-sm) group-focus-visible:outline-2 group-focus-visible:outline-offset-2 group-focus-visible:outline-(--sc-focus-ring)">
					<ChevronsLeftRight aria-hidden className="size-(--sc-icon-md)" />
				</span>
			</div>
		</div>
	);
}

export function ImageCompareView({ props }: ViewProps) {
	const t = useT();
	const workspace = useWorkspaceAccess();
	const root = useRef<HTMLElement>(null);
	const near = useNearViewport(root, { settleMs: 80 });
	const { initialPosition } = props;
	const [at, setAt] = useState(() =>
		typeof initialPosition === "number" && Number.isFinite(initialPosition) ? clamp(initialPosition) : 50,
	);
	const [expanded, setExpanded] = useState(false);
	const [broken, setBroken] = useState<string>();

	// Literals only, as Image.url: the validators refuse a binding, and a value that is not text names no picture.
	const urls = [props.before, props.after].map(url => (typeof url === "string" ? url : undefined));
	const sources = urls.map(classifyImageSrc);
	const reads = useImageReads(
		sources.flatMap(source => (source.kind === "local" ? [source.path] : [])),
		near,
	);
	const pair = sources.map(source => {
		if (source.kind === "direct") return source.src;
		if (source.kind !== "local" || !workspace) return false;
		const read = reads.get(source.path);
		return read ? read.src : read;
	});
	const labels = [
		readText(props.beforeLabel) || t("a2ui.compare.before"),
		readText(props.afterLabel) || t("a2ui.compare.after"),
	];
	const caption = readText(props.caption);
	const name = caption || t("a2ui.compare.label", { before: labels[0], after: labels[1] });
	const [before, after] = pair;
	const key = `${before}\0${after}`;

	let body = <Skeleton className="aspect-video w-full rounded-(--sc-radius-md)" />;
	if (before === false || after === false || broken === key) {
		body = (
			<div className="flex min-w-0 flex-wrap gap-2" data-a2ui-compare-apart="">
				{urls.map((url, index) => (
					<div className="min-w-0 flex-[1_1_12rem]" key={index}>
						<MarkdownImage
							alt={labels[index]}
							src={url}
							thumbnail={{ className: "block max-h-80 w-full object-contain", thumbClassName: "w-full" }}
						/>
					</div>
				))}
			</div>
		);
	} else if (before && after) {
		const stage = (maxHeight: string) => (
			<Stage
				after={{ src: after, label: labels[1] }}
				at={at}
				before={{ src: before, label: labels[0] }}
				cover={props.fit === "cover"}
				maxHeight={maxHeight}
				name={name}
				onBroken={() => setBroken(key)}
				onMove={setAt}
			/>
		);
		body = (
			<>
				{stage("min(32rem, 70dvh)")}
				<div className="mt-0.5 flex min-w-0 items-center gap-1.5">
					<figcaption className="min-w-0 flex-1 text-sc-xs wrap-anywhere text-(--sc-text-muted)">
						{caption}
					</figcaption>
					<IconButton
						icon={<Maximize2 />}
						label={t("a2ui.compare.expand")}
						onClick={() => setExpanded(true)}
						size="sm"
					/>
				</div>
				<Sheet
					bodyClassName="flex items-center justify-center p-2"
					onClose={() => setExpanded(false)}
					open={expanded}
					placement="full"
					title={name}
				>
					{expanded && stage("calc(100dvh - 6rem)")}
				</Sheet>
			</>
		);
	}
	return (
		<figure aria-label={name} className="m-0 min-w-0" data-a2ui-compare="" ref={root}>
			{body}
		</figure>
	);
}
