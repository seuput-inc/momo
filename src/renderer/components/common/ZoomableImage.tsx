/**
 * An image in the transcript that opens full size on click. The thumbnail is a
 * button (keyboard reachable); the viewer is a chromeless Modal, so Escape, a
 * backdrop click and focus return come from the shared modal layer. The viewer
 * covers the chat pane the image sits in (sidebar and side panel stay visible),
 * or the window when the image is outside a pane, under a bar of its own (name,
 * position, open in default app, close) that keeps clear of the window's own
 * controls. The picture fits that area;
 * a click toggles actual size (scrollable) for screenshots whose detail the
 * fit scale hides. On a touch screen, whose page never zooms, two fingers zoom
 * the picture, one finger moves it and a tap zooms in or back (`use-pinch-view`). A picture in the transcript opens
 * the gallery of every picture loaded there when it opened, in order, as Orca's chat gallery does
 * (`NativeChatImageGalleryDialog.tsx`, MIT, see THIRD_PARTY_NOTICES.txt); elsewhere a `gallery` (every picture of one
 * message or result) is its set. The viewer steps with ←/→, its buttons and a sideways swipe of one finger, stops at
 * either end (focus moves to the other arrow when one turns off) and says each step to screen readers; under the
 * picture a strip of thumbnails (two pictures or more) shows where it stands and jumps to any of them, as a messenger's
 * photo viewer does (owner, 7 Dec 2026: no more open one, close, open the next). A picture that is a
 * file (`path`) also opens in the system's default app. Right-click offers
 * open, copy, save as (and default app / remove when they apply).
 */
import {
	ChevronLeft,
	ChevronRight,
	Copy,
	Download,
	ExternalLink,
	Maximize2,
	Trash2,
	X,
	ZoomIn,
	ZoomOut,
} from "lucide-react";
import {
	type ImgHTMLAttributes,
	type KeyboardEvent,
	type PointerEvent,
	type Ref,
	useContext,
	useImperativeHandle,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { copyImage, saveImage } from "../../lib/image-actions";
import { MAX_PINCH_SCALE } from "../../lib/pinch-view";
import { useRuntimeTabId, useWorkspaceAccess } from "../../stores/session-runtime-context";
import { toast, toastError } from "../../stores/toast";
import { ContextMenu, type ContextMenuItem } from "./ContextMenu";
import { GalleryRowsContext } from "./gallery-rows";
import { IconButton } from "./IconButton";
import { Modal } from "./Modal";
import { usePinchView } from "./use-pinch-view";

export interface GalleryImage {
	src: string;
	alt: string;
	/** The file behind the picture, when there is one. */
	path?: string;
	/** The transcript row the picture sits in, for a gallery opened over the transcript. */
	rowKey?: string;
}

/** A finger that travels this far sideways, and mostly sideways, on a fitted picture steps the gallery. */
const SWIPE_PX = 56;

const noRows = () => () => {};
const noVersion = () => 0;

/** The transcript's pictures in order when one of them opens: what the transcript has loaded then, as Orca's gallery. */
function transcriptGallery(thumb: HTMLButtonElement | null): { items: GalleryImage[]; index: number } | null {
	const transcript = thumb?.closest(".omp-transcript-editorial") ?? thumb?.closest(".markdown-body");
	if (!thumb || !transcript) return null;
	const thumbs = [...transcript.querySelectorAll<HTMLButtonElement>("button[data-zoomable-image]")];
	const index = thumbs.indexOf(thumb);
	if (thumbs.length < 2 || index < 0) return null;
	const items = thumbs.map(button => {
		const img = button.querySelector("img");
		const path = button.dataset.galleryPath;
		const rowKey = button.closest<HTMLElement>("[data-row-key]")?.dataset.rowKey;
		return {
			src: img?.getAttribute("src") ?? "",
			alt: img?.getAttribute("alt") ?? "",
			...(path ? { path } : {}),
			...(rowKey ? { rowKey } : {}),
		};
	});
	return { items, index };
}

/** What a toolbar can ask of a picture it sits beside. */
export interface ZoomableImageHandle {
	/** Open the full-size viewer. */
	open: () => void;
}

export interface ZoomableImageProps extends Omit<ImgHTMLAttributes<HTMLImageElement>, "src" | "onClick"> {
	src: string;
	alt: string;
	/** Markdown opens over the entire viewport, with mouse pan and zoom controls. */
	viewport?: boolean;
	/** The file behind the picture: the viewer offers "Open in default app". */
	path?: string;
	/** Every picture this one belongs with, in order (it is one of them, matched by `src`). */
	gallery?: readonly GalleryImage[];
	/** A picture the user can still take back (a composer attachment): the menu offers Remove. */
	onRemove?: () => void;
	/** Classes for the thumbnail button (the zoom target around the picture). */
	thumbClassName?: string;
	/** Lets a toolbar elsewhere (a figure's header) open the viewer. */
	handleRef?: Ref<ZoomableImageHandle>;
}

export function ZoomableImage({
	src,
	alt,
	path: sourcePath,
	gallery,
	onRemove,
	className,
	thumbClassName,
	handleRef,
	viewport = false,
	...imgProps
}: ZoomableImageProps) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const workspace = useWorkspaceAccess();
	const path = workspace ? sourcePath : undefined;
	const [open, setOpen] = useState(false);
	const [actualSize, setActualSize] = useState(false);
	const imageButton = useRef<HTMLButtonElement>(null);
	const pinch = usePinchView(viewport, imageButton);
	const [index, setIndex] = useState(0);
	const thumbRef = useRef<HTMLButtonElement>(null);
	const viewerRef = useRef<HTMLDivElement>(null);
	const [pane, setPane] = useState<HTMLElement | null>(null);
	const [scope, setScope] = useState<readonly GalleryImage[] | null>(null);
	// The transcript's rows: a picture whose message left it leaves the open gallery (Orca checks its messages).
	const rows = useContext(GalleryRowsContext);
	const rowsVersion = useSyncExternalStore(rows?.subscribe ?? noRows, rows?.version ?? noVersion, noVersion);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `rowsVersion` marks a change of the rows `rows.has` reads.
	const live = useMemo(
		() => (scope && rows ? scope.filter(item => !item.rowKey || rows.has(item.rowKey)) : scope),
		[scope, rows, rowsVersion],
	);
	const items: readonly GalleryImage[] = live ?? (gallery && gallery.length > 1 ? gallery : [{ src, alt, path }]);
	const shown = items[Math.min(index, items.length - 1)] ?? { src, alt, path };
	// The bar names the file when there is one, else the picture's own description.
	const viewerName = shown.path ? (shown.path.split(/[\\/]/).pop() ?? shown.path) : shown.alt;
	const [menuAt, setMenuAt] = useState<{ x: number; y: number } | null>(null);
	const close = () => {
		setOpen(false);
		setActualSize(false);
		setScope(null);
		pinch.reset();
		touches.current.clear();
		swipe.current = null;
	};
	const openViewer = () => {
		setPane(viewport ? null : (thumbRef.current?.closest<HTMLElement>(".omp-session-pane") ?? null));
		const transcript = transcriptGallery(thumbRef.current);
		setScope(transcript?.items ?? null);
		setIndex(
			transcript?.index ??
				Math.max(
					0,
					items.findIndex(item => item.src === src),
				),
		);
		setOpen(true);
	};
	useImperativeHandle(handleRef, () => ({ open: openViewer }));
	const imageContext = (path?: string) => ({
		path: workspace ? path : undefined,
		tabId,
		displayed: (open ? imageButton : thumbRef).current?.querySelector("img"),
	});
	const save = async (image: GalleryImage) => {
		try {
			const result = await saveImage(image.src, image.alt, imageContext(image.path));
			if (result.error) toastError({ title: t("image.saveFailed"), error: result.error });
		} catch (cause) {
			toastError({ title: t("image.saveFailed"), error: cause });
		}
	};
	const menuItems = (): ContextMenuItem[] => [
		{ id: "open", label: t("image.menu.open"), icon: Maximize2, onSelect: openViewer },
		...(path
			? [
					{
						id: "default-app",
						label: t("image.openDefault"),
						icon: ExternalLink,
						onSelect: () => void openInDefaultApp(path),
					},
				]
			: []),
		{
			id: "copy",
			label: t("image.menu.copy"),
			icon: Copy,
			separatorBefore: true,
			onSelect: () =>
				void copyImage(src, imageContext(path)).then(
					() => toast({ variant: "success", message: t("image.copied") }),
					cause => toastError({ title: t("image.copyFailed"), error: cause }),
				),
		},
		{
			id: "save",
			label: t("image.menu.save"),
			icon: Download,
			onSelect: () => void save({ src, path, alt }),
		},
		...(onRemove
			? [
					{
						id: "remove",
						label: t("image.menu.remove"),
						icon: Trash2,
						danger: true,
						separatorBefore: true,
						onSelect: onRemove,
					},
				]
			: []),
	];
	// Keeps the picture shown when others leave the gallery, and closes the viewer when it is the one that left.
	const shownItem = useRef<GalleryImage | null>(null);
	const lastLive = useRef(live);
	useLayoutEffect(() => {
		const was = shownItem.current;
		// Only a change while open: opening sets the gallery, it removes nothing.
		if (open && live && was && lastLive.current && live !== lastLive.current) {
			lastLive.current = live;
			const at = live.indexOf(was);
			if (at < 0) {
				close();
				return;
			}
			if (at !== index) {
				setIndex(at);
				return;
			}
		}
		lastLive.current = live;
		shownItem.current = items[Math.min(index, items.length - 1)] ?? null;
	});
	const atFirst = index <= 0;
	const atLast = index >= items.length - 1;
	const stepped = useRef<-1 | 1 | null>(null);
	/** Another picture always starts fitted: no zoom, pan or actual size carried over. */
	const show = (next: number) => {
		setIndex(Math.min(items.length - 1, Math.max(0, next)));
		setActualSize(false);
		pinch.reset();
	};
	const step = (by: -1 | 1) => {
		if (by < 0 ? atFirst : atLast) return;
		stepped.current = by;
		show(index + by);
	};
	// One finger across the fitted picture steps the gallery; a zoomed or actual-size picture keeps its fingers for
	// moving, and two fingers are a pinch.
	const touches = useRef(new Set<number>());
	const swipe = useRef<{ x: number; y: number; steps: boolean } | null>(null);
	// The click a swipe's lift may still send must not zoom the picture the swipe arrived at.
	const swiped = useRef(false);
	const onStagePointerDown = (event: PointerEvent<HTMLDivElement>) => {
		swiped.current = false;
		if (event.pointerType !== "touch") return;
		touches.current.add(event.pointerId);
		if (touches.current.size === 1)
			swipe.current = {
				x: event.clientX,
				y: event.clientY,
				steps: items.length > 1 && !pinch.zoomed && !actualSize,
			};
		else if (swipe.current) swipe.current.steps = false;
	};
	const onStagePointerEnd = (event: PointerEvent<HTMLDivElement>) => {
		if (!touches.current.delete(event.pointerId) || touches.current.size > 0) return;
		const from = swipe.current;
		swipe.current = null;
		if (!from?.steps || event.type !== "pointerup") return;
		const dx = event.clientX - from.x;
		const dy = event.clientY - from.y;
		if (Math.abs(dx) < SWIPE_PX || Math.abs(dx) < Math.abs(dy) * 1.5) return;
		swiped.current = true;
		step(dx < 0 ? 1 : -1);
	};
	// The strip follows the picture shown, so its thumbnail never sits scrolled out of sight.
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs when the picture shown, or the set it is in, changes.
	useLayoutEffect(() => {
		if (!open) return;
		const current = viewerRef.current?.querySelector<HTMLElement>('[data-image-thumb][aria-current="true"]');
		// Focus left on a thumbnail (it was clicked) goes with the picture: its ring never marks another one.
		const focused = document.activeElement as HTMLElement | null;
		if (current && focused !== current && focused?.hasAttribute("data-image-thumb"))
			current.focus({ preventScroll: true });
		current?.scrollIntoView?.({ inline: "center", block: "nearest", behavior: "smooth" });
	}, [open, index, items.length]);
	// An arrow that a step turned off loses focus: it moves to the other arrow (Orca's `recoverFocus`).
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs in the commit of each step, which `index` marks.
	useLayoutEffect(() => {
		const by = stepped.current;
		stepped.current = null;
		const active = document.activeElement as HTMLButtonElement | null;
		if (by === null || active?.disabled !== true) return;
		viewerRef.current?.querySelector<HTMLElement>(`[data-image-step="${by < 0 ? "next" : "previous"}"]`)?.focus();
	}, [index]);
	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if (items.length < 2 || (event.key !== "ArrowLeft" && event.key !== "ArrowRight")) return;
		event.preventDefault();
		step(event.key === "ArrowLeft" ? -1 : 1);
	};
	const openInDefaultApp = async (file: string) => {
		try {
			const result = await window.omp.system.openPath(file, tabId ?? undefined);
			if (!result.ok) toastError({ title: t("image.openFailed"), error: result.error });
		} catch (cause) {
			toastError({ title: t("image.openFailed"), error: cause });
		}
	};
	return (
		<>
			<button
				aria-label={t("image.zoom", { name: alt })}
				className={cx(
					"inline-block max-w-full cursor-zoom-in rounded-(--sc-radius-md) p-0 align-top focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-(--sc-accent)",
					thumbClassName,
				)}
				data-gallery-path={path}
				data-zoomable-image
				onClick={event => {
					event.preventDefault();
					event.stopPropagation();
					openViewer();
				}}
				onContextMenu={event => {
					event.stopPropagation();
					event.preventDefault();
					setMenuAt({ x: event.clientX, y: event.clientY });
				}}
				ref={thumbRef}
				type="button"
			>
				<img {...imgProps} alt={alt} className={className} src={src} />
			</button>
			{menuAt && (
				<ContextMenu
					ariaLabel={t("image.menu.label")}
					// ContextMenu leaves closing to its owner: a choice closes the menu first.
					items={menuItems().map(item => ({
						...item,
						onSelect: () => {
							setMenuAt(null);
							item.onSelect();
						},
					}))}
					onClose={() => setMenuAt(null)}
					x={menuAt.x}
					y={menuAt.y}
				/>
			)}
			<Modal
				ariaLabel={shown.alt || viewerName || t("tools.image.alt")}
				bodyClassName="flex flex-col overflow-hidden p-0"
				chromeless
				container={pane}
				onClose={close}
				open={open}
				panelClassName={cx(
					"max-w-none bg-(--sc-surface-canvas)",
					// `!`: the full size's own rule (100dvh − 2rem, unlayered) would otherwise outgrow a pane under the title
					// bar and cut the viewer's bottom edge off.
					pane ? "h-full! w-full! max-h-full!" : "h-[calc(100dvh-2rem)] w-[calc(100vw-2rem)]",
				)}
				size="full"
			>
				{/* ←/→ step the gallery from anywhere inside the viewer; the buttons stay the accessible path. */}
				<div className="flex min-h-0 flex-1 flex-col" onKeyDown={onKeyDown} ref={viewerRef}>
					{items.length > 1 ? (
						<p aria-atomic="true" aria-live="polite" className="sr-only">
							{t("image.step", { index: index + 1, total: items.length, name: shown.alt })}
						</p>
					) : null}
					{/* The viewer's own bar, so its close never reads as the window's. A viewer over the window clears the
					    caption buttons (Windows, top right) and the traffic lights (macOS, top left) drawn over it. */}
					<div
						className="omp-image-viewer-head flex h-10 shrink-0 items-center gap-1 border-b border-(--sc-line) bg-(--sc-surface-popover) px-2"
						data-image-viewer-head
						style={
							pane
								? undefined
								: {
										paddingLeft: "max(var(--sc-space-2), var(--sc-traffic-lights))",
										paddingRight: "calc(var(--sc-space-2) + var(--sc-caption-buttons))",
									}
						}
					>
						<span
							className="min-w-0 flex-1 truncate pl-1 text-sc-sm text-(--sc-text-secondary)"
							title={viewerName}
						>
							{viewerName}
						</span>
						{items.length > 1 && (
							<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-muted)">
								{t("image.position", { index: index + 1, total: items.length })}
							</span>
						)}
						{viewport && (
							<>
								<IconButton
									icon={<ZoomOut />}
									label={t("fileViewer.zoomOut")}
									disabled={!pinch.zoomed}
									onClick={() => imageButton.current && pinch.zoomBy(1 / 1.5, imageButton.current)}
									size="sm"
								/>
								<IconButton
									icon={<ZoomIn />}
									label={t("fileViewer.zoomIn")}
									disabled={pinch.view.scale >= MAX_PINCH_SCALE}
									onClick={() => imageButton.current && pinch.zoomBy(1.5, imageButton.current)}
									size="sm"
								/>
								<IconButton
									icon={<Download />}
									label={t("image.menu.save")}
									onClick={() => void save(shown)}
									size="sm"
								/>
							</>
						)}
						{workspace && shown.path && (
							<IconButton
								icon={<ExternalLink />}
								label={t("image.openDefault")}
								onClick={() => shown.path && void openInDefaultApp(shown.path)}
								size="sm"
							/>
						)}
						<IconButton icon={<X />} label={t("common.close")} onClick={close} size="sm" />
					</div>
					{/* Clear of a phone's or tablet's home bar. */}
					<div
						className={cx("relative min-h-0 flex-1", items.length < 2 && "mb-(--safe-b,0px)")}
						onPointerCancel={onStagePointerEnd}
						onPointerDown={onStagePointerDown}
						onPointerUp={onStagePointerEnd}
					>
						{/* A pinched picture overflows by its transform: clipped, never scrolled (its own pan moves it). */}
						<div className={cx("absolute inset-0 flex", pinch.zoomed ? "overflow-hidden" : "overflow-auto")}>
							<button
								aria-label={t(
									actualSize || pinch.zoomed
										? "image.fit"
										: viewport
											? "fileViewer.zoomIn"
											: "image.actualSize",
								)}
								aria-pressed={actualSize || pinch.zoomed}
								className={cx(
									"m-auto p-0",
									actualSize ? "cursor-zoom-out" : "flex h-full w-full items-center justify-center",
									!actualSize && (pinch.zoomed ? "cursor-grab active:cursor-grabbing" : "cursor-zoom-in"),
								)}
								ref={imageButton}
								data-image-viewer
								data-pinch-zoomed={pinch.zoomed || undefined}
								onClick={event => {
									if (swiped.current) {
										swiped.current = false;
										return;
									}
									if (!pinch.gestureClick(event.currentTarget)) setActualSize(value => !value);
								}}
								// The fitted picture takes every finger itself (zoom, move); actual size scrolls natively.
								style={actualSize ? undefined : { touchAction: "none" }}
								type="button"
								{...(actualSize ? {} : pinch.handlers)}
							>
								<img
									alt={shown.alt}
									draggable={false}
									// Fit fills the window (small pictures scale up: that is the point of
									// enlarging); actual size shows natural pixels and scrolls.
									className={actualSize ? "max-w-none" : "h-full w-full object-contain"}
									src={shown.src}
									style={
										pinch.zoomed && !actualSize
											? {
													transform: `translate(${pinch.view.x}px, ${pinch.view.y}px) scale(${pinch.view.scale})`,
													transformOrigin: "0 0",
												}
											: undefined
									}
								/>
							</button>
						</div>
						{items.length > 1 && (
							<>
								<IconButton
									className="absolute top-1/2 left-2 z-(--sc-z-sticky) -translate-y-1/2 bg-(--sc-surface-popover) disabled:opacity-40"
									data-image-step="previous"
									disabled={atFirst}
									icon={<ChevronLeft />}
									label={t("image.previous")}
									onClick={() => step(-1)}
									size="sm"
								/>
								<IconButton
									className="absolute top-1/2 right-2 z-(--sc-z-sticky) -translate-y-1/2 bg-(--sc-surface-popover) disabled:opacity-40"
									data-image-step="next"
									disabled={atLast}
									icon={<ChevronRight />}
									label={t("image.next")}
									onClick={() => step(1)}
									size="sm"
								/>
							</>
						)}
					</div>
					{/* Every picture of the gallery, small: the one shown is ringed, any other is one click away. */}
					{items.length > 1 && (
						<div
							className="flex shrink-0 justify-center border-t border-(--sc-line) bg-(--sc-surface-popover) pb-(--safe-b,0px)"
							data-image-strip
						>
							<div className="flex max-w-full gap-1.5 overflow-x-auto px-3 py-2">
								{items.map((item, at) => (
									<button
										aria-current={at === index ? "true" : undefined}
										aria-label={t("image.step", { index: at + 1, total: items.length, name: item.alt })}
										className={cx(
											"size-14 shrink-0 overflow-hidden rounded-(--sc-radius-md) border-2 p-0 transition-opacity focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-(--sc-accent)",
											at === index
												? "border-(--sc-accent)"
												: "border-transparent opacity-55 hover:opacity-100 focus-visible:opacity-100",
										)}
										data-image-thumb
										// One picture can stand in a gallery twice: its place is its identity.
										key={at}
										onClick={() => show(at)}
										title={item.alt || undefined}
										type="button"
									>
										<img alt="" className="h-full w-full object-cover" draggable={false} src={item.src} />
									</button>
								))}
							</div>
						</div>
					)}
				</div>
			</Modal>
		</>
	);
}
