/**
 * A file embedded in Markdown or attached to a prompt (PromptFiles), read the way
 * the Files viewer does for the tab it belongs to (a paired host's tab reads on that host), and
 * only once it nears the screen.
 *
 * Documents, archives, videos and 3D models use the picture or excerpt from the file's host, which
 * says a video's length and size too; a large picture comes as a small copy. Audio previews need no
 * file data. A file with nothing to draw keeps a one-line chip and its actions.
 * - A 3D model is its viewer at once, over its picture until it is drawn, and holds the GPU only near the
 *   screen. A press on a video's picture plays it in the card, streamed as it plays. Leaving the page
 *   lets go of both. The name still opens the preview.
 * - The actions are file-actions.tsx's: one button for the place it lives (show in Finder/Explorer
 *   on this computer, save here from a paired host or to the phone) and a ⋯ menu with the rest; a
 *   right click opens the same menu. A click on the card previews it (the Files viewer; a picture
 *   zooms).
 * - A draft's `@path` mention (composer, `compact`) is a one-line chip with the file's name that
 *   reads no preview.
 * A file that is gone reads "Deleted".
 */

import {
	Archive,
	AudioLines,
	Box,
	File,
	FileBadge,
	FileCode,
	FileImage,
	FileSpreadsheet,
	FileText,
	Folder,
	type LucideIcon,
	Presentation,
	Video,
} from "lucide-react";
import { type MouseEvent, useEffect, useRef, useState } from "react";
import {
	type IpcFsFilePreviewCountKind,
	type IpcFsFilePreviewResult,
	ROOM_FILES_TAB,
} from "../../../../shared/ipc-types";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import { idleChunk } from "../../../lib/chunk-load";
import { basename, formatBytes, formatPlayTime, uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useLinkMenu } from "../../../lib/link-menu";
import { useRuntimeTabId, useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { Chip, LinkButton, Tooltip } from "../../common";
import { detailViewerKind, fileExtension, fileIconKind, viewerKind } from "../../panels/viewers/file-kind";
import { filePicture } from "../../panels/viewers/use-file-read";
import type { FileCardLiveProps, FileCardPreviewProps } from "./FileCardPreviews";
import { FileActions, useFileLink } from "./file-actions";

export type FileCardKind =
	| "folder"
	| "image"
	| "pdf"
	| "html"
	| "audio"
	| "video"
	| "model3d"
	| "markdown"
	| "hwpx"
	| "word"
	| "spreadsheet"
	| "presentation"
	| "csv"
	| "office"
	| "archive"
	| "text"
	| "file";

/** What a card draws above its name: read from the file once it nears the screen. */
export type PreviewSource = "image" | "pdf" | "page" | "host" | "csv" | "audio" | "video" | "model3d" | "markdown";

interface KindSpec {
	icon: LucideIcon;
	/** Null: nothing to draw, so the file is a row. */
	preview: PreviewSource | null;
}

/** Every kind's icon and what its card draws: the one table the card's shape, preview and tile read. */
const KINDS: Record<FileCardKind, KindSpec> = {
	folder: { icon: Folder, preview: null },
	image: { icon: FileImage, preview: "image" },
	pdf: { icon: FileBadge, preview: "pdf" },
	html: { icon: FileCode, preview: "page" },
	audio: { icon: AudioLines, preview: "audio" },
	video: { icon: Video, preview: "video" },
	model3d: { icon: Box, preview: "model3d" },
	markdown: { icon: FileText, preview: "markdown" },
	hwpx: { icon: FileText, preview: "host" },
	word: { icon: FileText, preview: "host" },
	spreadsheet: { icon: FileSpreadsheet, preview: "host" },
	presentation: { icon: Presentation, preview: "host" },
	csv: { icon: FileSpreadsheet, preview: "csv" },
	office: { icon: FileText, preview: "host" },
	archive: { icon: Archive, preview: "host" },
	text: { icon: FileText, preview: null },
	file: { icon: File, preview: null },
};

/** The card's type by the Files viewer's extension table. */
export function fileCardKind(path: string, directory = false): FileCardKind {
	if (directory) return "folder";
	const extension = fileExtension(path);
	// The detailed viewer has no legacy Hangul or HEIC reader. The host can still draw them.
	if (extension === "hwp") return "office";
	if (extension === "heic") return "image";
	const kind = viewerKind(path);
	switch (kind) {
		case "image":
		case "pdf":
		case "html":
		case "csv":
		case "office":
		case "hwpx":
		case "model3d":
		case "audio":
		case "video":
		case "markdown":
			return kind;
		case "docx":
			return "word";
		case "xlsx":
			return "spreadsheet";
		case "pptx":
			return "presentation";
		case "binary":
			return fileIconKind(path) === "archive" ? "archive" : "file";
		default:
			return "text";
	}
}

function previewFor(path: string, kind: FileCardKind): PreviewSource | null {
	if (kind === "archive" && detailViewerKind(path) !== "archive") return null;
	if (kind === "image" && fileExtension(path) === "heic") return "host";
	return KINDS[kind].preview;
}

/** Previews the file's host makes; the rest are read and drawn here. */
const HOST_DRAWN = new Set<PreviewSource | null>(["host", "video", "model3d"]);

/** Keep the existing ceiling for the renderer-side PDF, HTML and delimited readers. */
const PREVIEW_MAX_BYTES = 20 * 1024 * 1024;

/** A host can return just a size and count, e.g. for an empty archive. Only actual content makes a card. */
function drawablePreview(file: IpcFsFilePreviewResult) {
	const title = file.title?.trim();
	const lines = file.lines?.filter(line => line.trim()) ?? [];
	const table = file.tableRows?.some(row => row.some(cell => cell.trim())) ? file.tableRows : undefined;
	const thumbnail = filePicture(file);
	if (!thumbnail && !title && !lines.length && !table) return undefined;
	const count = file.countKind && file.count !== undefined ? { unit: file.countKind, count: file.count } : undefined;
	return { title, lines, table, thumbnail, count };
}

export type DrawnPreview = NonNullable<ReturnType<typeof drawablePreview>>;

export interface FileCardCount {
	unit: IpcFsFilePreviewCountKind | "rows";
	count: number;
}

type CardState =
	| { status: "idle" | "loading" }
	| { status: "missing" }
	| { status: "failed" }
	| {
			status: "ready";
			kind: FileCardKind;
			size: number;
			preview?: DrawnPreview;
			/** How long a video runs. */
			durationMs?: number;
	  };

/** Shown running in the card: a video once it is pressed, a 3D model at once. */
export type LiveSource = "video" | "model3d";

function liveSource(source: PreviewSource | null): LiveSource | null {
	return source === "video" || source === "model3d" ? source : null;
}

// What the cards draw, in one chunk off the phone's first screen; the tile shows until it is there.
const loadPreviews = () => import("./FileCardPreviews");
const drawnPreview = idleChunk(
	() => loadPreviews().then(module => module.FileCardPreview),
	(_: FileCardPreviewProps) => null,
);
const livePreview = idleChunk(
	() => loadPreviews().then(module => module.FileCardLive),
	(_: FileCardLiveProps) => null,
);
const DrawnFile = drawnPreview.Component;
const LiveFile = livePreview.Component;

/** Loads what the cards draw; also run in the first idle moment after start. */
export function preloadFileCardPreviews(): Promise<unknown> {
	return Promise.all([drawnPreview.preload(), livePreview.preload()]);
}

/** Kinds named by their own extension ("ZIP", "MP3"): one word for many formats would say less. */
const BY_EXTENSION = new Set<FileCardKind>(["archive", "file", "text", "office", "audio", "video", "hwpx", "csv"]);

function kindLabel(kind: FileCardKind, path: string, t: ReturnType<typeof useT>): string {
	const extension = fileExtension(path);
	return BY_EXTENSION.has(kind) && extension ? extension.toUpperCase() : t(`fileCard.kind.${kind}`);
}

/** Splits a filename so long names elide the stem while preserving the extension (`.pdf`, `.tsx`, …). */
export function splitFileName(name: string): [stem: string, tail: string] {
	const dot = name.lastIndexOf(".");
	if (dot <= 0 || name.length - dot > 8) return [name, ""];
	return [name.slice(0, dot), name.slice(dot)];
}

function FileNameLabel({ name }: { name: string }) {
	const [stem, tail] = splitFileName(name);
	if (!tail) return <span className="omp-file-card-name-stem">{stem}</span>;
	return (
		<>
			<span className="omp-file-card-name-stem">{stem}</span>
			<span className="omp-file-card-name-ext">{tail}</span>
		</>
	);
}

function chipIconFor(kind: FileCardKind, path: string): LucideIcon {
	if (kind === "text") {
		const iconKind = fileIconKind(path);
		if (iconKind === "code" || iconKind === "json") return FileCode;
	}
	return KINDS[kind].icon;
}

/** The file's type as a tile (the meta line names it in words). */
function KindTile({ kind }: { kind: FileCardKind }) {
	const Icon = KINDS[kind].icon;
	return (
		<span aria-hidden className="omp-file-card-tile" data-kind={kind}>
			<Icon className="omp-file-card-tile-icon" />
		</span>
	);
}

export interface FileCardProps {
	path: string;
	/** Hide the card while the path does not exist (a draft's `@word` that names no file). */
	hideMissing?: boolean;
	/** With `onRemove`: a one-line chip with the file's name and no preview (a draft's mention). */
	compact?: boolean;
	/** Draw it as a row whatever it holds. */
	row?: boolean;
	/** The name to show instead of the file's (a markdown embed's alt text). */
	label?: string;
	/** Compact chip: remove the mention. */
	onRemove?: () => void;
	/** Told once whether the path names a file (a draft's chip strip counts the chips that show). */
	onResolved?: (exists: boolean) => void;
}

// Reset the reads and their failures together if React reuses an attachment slot for another file or tab.
export function FileCard(props: FileCardProps) {
	const tabId = useRuntimeTabId();
	if (!useWorkspaceAccess())
		return props.hideMissing ? null : <span className="font-mono">{props.label || props.path}</span>;
	return <FileCardBody key={`${tabId ?? ""}\0${props.path}`} {...props} runtimeTabId={tabId} />;
}

function FileCardBody({
	runtimeTabId,
	path,
	hideMissing = false,
	compact = false,
	row = false,
	label,
	onRemove,
	onResolved,
}: FileCardProps & { runtimeTabId: string | null }) {
	const t = useT();
	const tabId = runtimeTabId ?? undefined;
	const linkMenu = useLinkMenu(runtimeTabId);
	const openLink = useFileLink();
	const ref = useRef<HTMLDivElement>(null);
	const near = useNearViewport(ref);
	const pathKind = fileCardKind(path);
	const previewSource = compact || row ? null : previewFor(path, pathKind);
	const [state, setState] = useState<CardState>({ status: "idle" });
	const [count, setCount] = useState<FileCardCount | undefined>(undefined);
	const [previewFailed, setPreviewFailed] = useState(false);
	const [playing, setPlaying] = useState(false);

	useEffect(() => {
		if (!near) return;
		let live = true;
		setState({ status: "loading" });
		setCount(undefined);
		setPreviewFailed(false);
		void (async () => {
			try {
				// A successful host preview includes the stat. One round trip even on a paired tab.
				// A directory with an Office suffix or an older host still gets a normal stat below.
				if (HOST_DRAWN.has(previewSource)) {
					// A first poster can take its computer a second. The card that plays the file does not wait for it.
					if (liveSource(previewSource))
						void window.omp.fs.stat(path, tabId).then(
							stat => {
								if (!live || !stat.ok || stat.directory) return;
								const { size } = stat;
								setState(now => (now.status === "loading" ? { status: "ready", kind: pathKind, size } : now));
							},
							() => {},
						);
					const preview = await window.omp.fs.filePreview(path, tabId).catch(() => null);
					if (!live) return;
					if (preview?.ok) {
						const content = drawablePreview(preview);
						setCount(content?.count);
						setState({
							status: "ready",
							kind: pathKind,
							size: preview.size,
							preview: content,
							durationMs: preview.durationMs,
						});
						return;
					}
				}
				const stat = tabId ? await window.omp.fs.stat(path, tabId) : await window.omp.fs.stat(path);
				if (!live) return;
				if (!stat.ok) {
					setState(stat.code === "file_not_found" ? { status: "missing" } : { status: "failed" });
					return;
				}
				setState({ status: "ready", kind: fileCardKind(path, stat.directory === true), size: stat.size });
			} catch {
				if (live) setState({ status: "failed" });
			}
		})();
		return () => {
			live = false;
		};
	}, [near, path, tabId, pathKind, previewSource]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: the callback is a notification, not an input
	useEffect(() => {
		if (state.status === "ready") onResolved?.(true);
		else if (state.status === "missing") onResolved?.(false);
	}, [state.status]);
	if (hideMissing && state.status === "missing") return null;
	const name = label || basename(path.replace(/[\\/]+$/, "")) || path;
	const kind = state.status === "ready" ? state.kind : pathKind;
	const dir = kind === "folder";
	// Where Momo keeps a group's file says nothing to the person.
	const place = runtimeTabId === ROOM_FILES_TAB ? name : path;
	const missing = state.status === "missing";
	const meta = missing
		? t("fileCard.deleted")
		: [
				kindLabel(kind, path, t),
				count &&
					t(`fileCard.count.${count.unit}`, {
						count: count.count.toLocaleString(uiLocale()),
					}),
				state.status === "ready" && state.durationMs ? formatPlayTime(state.durationMs) : null,
				state.status === "ready" && !dir ? formatBytes(state.size) : null,
			]
				.filter(Boolean)
				.join(" · ");
	const open = () => {
		if (!missing) openLink(path, dir);
	};
	const onContextMenu = (event: MouseEvent<HTMLElement>) => {
		if (missing) return;
		event.preventDefault();
		linkMenu.onContextMenu(event, { kind: "path", path, dir });
	};

	if (compact && onRemove) {
		const Icon = KINDS[kind].icon;
		// A draft's mention: one chip with the file's name (the path, type and size are its tooltip). The strip's
		// keyboard route (strip-roving.ts) reaches its label; Delete on it removes the mention.
		return (
			<Chip
				actionLabel={t("fileCard.open", { name })}
				className="max-w-64"
				data-file-card={kind}
				data-file-path={path}
				data-state={state.status}
				data-strip-item=""
				icon={<Icon aria-hidden className="text-(--sc-text-muted)" />}
				labelAttrs={{ "data-strip-stop": "" }}
				labelDisabled={missing}
				onClick={open}
				onRemove={onRemove}
				ref={ref}
				removeAttrs={{ "data-strip-remove": "", tabIndex: -1 }}
				removeLabel={t("fileCard.remove", { name })}
				tone={missing ? "warning" : "default"}
				tooltip={`${place} · ${meta}`}
			>
				<span className="font-mono">{name}</span>
			</Chip>
		);
	}

	const sizeLimited = previewSource === "pdf" || previewSource === "page" || previewSource === "csv";
	const canPreview =
		previewSource !== null &&
		near &&
		state.status === "ready" &&
		!dir &&
		!previewFailed &&
		(previewSource !== "host" || state.preview !== undefined) &&
		(!sizeLimited || state.size <= PREVIEW_MAX_BYTES);
	const shape: "card" | "row" = canPreview ? "card" : "row";
	const live = liveSource(previewSource);
	const ChipIcon = chipIconFor(kind, path);
	const actions = <FileActions compact={shape === "row"} dir={dir} disabled={missing} name={name} path={path} />;
	const tooltipContent = shape === "row" && meta ? `${place} · ${meta}` : place;
	const caption = (
		<span className="omp-file-card-caption">
			<Tooltip content={tooltipContent}>
				<LinkButton
					aria-label={t(dir ? "fileCard.openFolder" : "fileCard.previewName", { name })}
					className="omp-file-card-name"
					disabled={missing}
					onClick={open}
					tone="inherit"
				>
					<FileNameLabel name={name} />
				</LinkButton>
			</Tooltip>
			<span className={shape === "row" && !missing ? "sr-only" : "omp-file-card-meta"} data-file-card-meta>
				{meta}
			</span>
		</span>
	);
	return (
		<div
			aria-label={name}
			className="omp-file-card"
			data-file-card={kind}
			data-file-path={path}
			data-shape={shape}
			data-state={state.status}
			onContextMenu={onContextMenu}
			ref={ref}
			role="group"
		>
			{canPreview && live && (playing || live === "model3d") ? (
				<span className="omp-file-card-view" data-live="" data-preview={previewSource}>
					<LiveFile
						name={name}
						onFailed={() => {
							setPlaying(false);
							open();
						}}
						path={path}
						preview={state.preview}
						source={live}
						tabId={tabId}
					/>
				</span>
			) : shape === "card" ? (
				<span className="omp-file-card-view" data-preview={previewSource}>
					{/* controls-ok: the whole preview opens the file (its own buttons sit in the caption below) */}
					<button
						aria-label={t(live ? "fileCard.play" : "fileCard.previewName", { name })}
						className="omp-file-card-open"
						disabled={missing}
						onClick={live ? () => setPlaying(true) : open}
						// The name below opens the same preview; what plays in the card has only this.
						tabIndex={live ? undefined : -1}
						type="button"
					>
						<KindTile kind={kind} />
					</button>
					{/* What the file holds covers the tile once it is drawn; a click on it reaches the button below. */}
					{canPreview && previewSource ? (
						<span className="omp-file-card-drawn">
							<DrawnFile
								name={name}
								onCount={setCount}
								onFailed={() => setPreviewFailed(true)}
								path={path}
								preview={state.preview}
								source={previewSource}
								tabId={tabId}
							/>
						</span>
					) : null}
				</span>
			) : (
				<ChipIcon aria-hidden className="omp-file-card-chip-icon" />
			)}
			<span className="omp-file-card-foot">
				{caption}
				{actions}
			</span>
			{linkMenu.menu}
		</div>
	);
}
