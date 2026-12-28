/**
 * An image in the transcript that opens full size on click. The thumbnail is a
 * button (keyboard reachable); the viewer (ImageViewer.tsx, loaded in the first idle moment) is a chromeless
 * Modal, so Escape, a backdrop click and focus return come from the shared modal layer. A picture in the transcript
 * opens the gallery of every picture loaded there when it opened, in order, as Orca's chat gallery does
 * (`NativeChatImageGalleryDialog.tsx`, MIT, see THIRD_PARTY_NOTICES.txt); elsewhere a `gallery` (every picture of one
 * message or result) is its set. A picture that is a file (`path`) also opens in the system's default app. Right-click
 * offers open, copy, save as (and default app / remove when they apply). A large file's picture is a small copy here
 * (`reduced`): save and copy take the original, as the viewer does.
 */
import { Copy, Download, ExternalLink, Maximize2, Trash2 } from "lucide-react";
import { type ImgHTMLAttributes, type Ref, useImperativeHandle, useRef, useState } from "react";
import { isImageSnapshot } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { idleChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { copyImage, saveImage } from "../../lib/image-actions";
import { useRuntimeTabId, useWorkspaceAccess } from "../../stores/session-runtime-context";
import { toast, toastError } from "../../stores/toast";
import { ContextMenu, type ContextMenuItem } from "./ContextMenu";
import type { ImageViewerProps } from "./ImageViewer";

const imageViewer = idleChunk(
	() => import("./ImageViewer").then(module => module.ImageViewer),
	(_: ImageViewerProps) => null,
);
const ImageViewer = imageViewer.Component;

/** Loads the viewer; also run in the first idle moment after start. */
export function preloadImageViewer(): Promise<unknown> {
	return imageViewer.preload();
}

export interface GalleryImage {
	src: string;
	alt: string;
	/** The file behind the picture, when there is one. */
	path?: string;
	/** `src` is a small copy of the file at `path`. */
	reduced?: boolean;
	/** The tab the file at `path` is read by: in a bot group's room each picture has its own bot's (`botFilesTab`). */
	tabId?: string;
	/** The transcript row the picture sits in, for a gallery opened over the transcript. */
	rowKey?: string;
}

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
		const { galleryTab } = button.dataset;
		const rowKey = button.closest<HTMLElement>("[data-row-key]")?.dataset.rowKey;
		return {
			src: img?.getAttribute("src") ?? "",
			alt: img?.getAttribute("alt") ?? "",
			...(path ? { path, reduced: button.dataset.galleryReduced !== undefined } : {}),
			...(path && galleryTab ? { tabId: galleryTab } : {}),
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
	/** `src` is a small copy of the file at `path`: the viewer draws the file. */
	reduced?: boolean;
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
	reduced = false,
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
	const thumbRef = useRef<HTMLButtonElement>(null);
	// The last opening: the viewer keeps it while it closes, and each one starts afresh (`id`).
	const [opening, setOpening] = useState<(Pick<ImageViewerProps, "scope" | "start" | "pane"> & { id: number }) | null>(
		null,
	);
	const images: readonly GalleryImage[] = gallery && gallery.length > 1 ? gallery : [{ src, alt, path, reduced }];
	const [menuAt, setMenuAt] = useState<{ x: number; y: number } | null>(null);
	const openViewer = () => {
		const transcript = transcriptGallery(thumbRef.current);
		setOpening(last => ({
			id: (last?.id ?? 0) + 1,
			pane: viewport ? null : (thumbRef.current?.closest<HTMLElement>(".omp-session-pane") ?? null),
			scope: transcript?.items ?? null,
			start:
				transcript?.index ??
				Math.max(
					0,
					images.findIndex(item => item.src === src),
				),
		}));
		setOpen(true);
	};
	useImperativeHandle(handleRef, () => ({ open: openViewer }));
	const thumbImage = () => thumbRef.current?.querySelector("img");
	const save = async (image: GalleryImage, displayed: HTMLImageElement | null | undefined) => {
		try {
			const result = await saveImage(image.src, image.alt, {
				path: workspace ? image.path : undefined,
				reduced: image.reduced,
				tabId: image.tabId ?? tabId,
				displayed,
			});
			if (result.error) toastError({ title: t("image.saveFailed"), error: result.error });
		} catch (cause) {
			toastError({ title: t("image.saveFailed"), error: cause });
		}
	};
	const openInDefaultApp = async (file: string, tab = tabId) => {
		try {
			const result = await window.omp.system.openPath(file, tab ?? undefined);
			if (!result.ok) toastError({ title: t("image.openFailed"), error: result.error });
		} catch (cause) {
			toastError({ title: t("image.openFailed"), error: cause });
		}
	};
	const menuItems = (): ContextMenuItem[] => [
		{ id: "open", label: t("image.menu.open"), icon: Maximize2, onSelect: openViewer },
		...(path && !isImageSnapshot(path)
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
				void copyImage(src, { path, reduced, tabId, displayed: thumbImage() }).then(
					() => toast({ variant: "success", message: t("image.copied") }),
					cause => toastError({ title: t("image.copyFailed"), error: cause }),
				),
		},
		{
			id: "save",
			label: t("image.menu.save"),
			icon: Download,
			onSelect: () => void save({ src, path, alt, reduced }, thumbImage()),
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
	return (
		<>
			<button
				aria-label={t("image.zoom", { name: alt })}
				className={cx(
					"inline-block max-w-full cursor-zoom-in rounded-(--sc-radius-md) p-0 align-top focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-(--sc-accent)",
					thumbClassName,
				)}
				data-gallery-path={path}
				data-gallery-reduced={(path && reduced) || undefined}
				data-gallery-tab={(path && tabId) || undefined}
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
			{opening && (
				<ImageViewer
					images={images}
					key={opening.id}
					onClose={() => setOpen(false)}
					onOpenDefault={image => image.path && void openInDefaultApp(image.path, image.tabId)}
					onSave={(image, displayed) => void save(image, displayed)}
					open={open}
					pane={opening.pane}
					scope={opening.scope}
					start={opening.start}
					viewport={viewport}
				/>
			)}
		</>
	);
}
