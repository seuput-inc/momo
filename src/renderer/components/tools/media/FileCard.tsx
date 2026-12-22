/**
 * A file embedded in Markdown or attached to a prompt (PromptFiles), read the way
 * the Files viewer does for the tab it belongs to (a paired host's tab reads on that host), and
 * only once it nears the screen.
 *
 * Documents and archives use the thumbnail or excerpt from the file's host. Only local video
 * posters open a stream. Audio and 3D previews need no file data. A file with nothing to draw
 * keeps a one-line chip and its actions.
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
	Play,
	Presentation,
	Video,
} from "lucide-react";
import { type MouseEvent, useEffect, useRef, useState } from "react";
import type { IpcFsFilePreviewCountKind, IpcFsFilePreviewResult } from "../../../../shared/ipc-types";
import { useNearViewport } from "../../../hooks/use-near-viewport";
import { basename, formatBytes, uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useLinkMenu } from "../../../lib/link-menu";
import { markdownPlainText } from "../../../lib/markdown-plain";
import { useRuntimeTabId, useWorkspaceAccess } from "../../../stores/session-runtime-context";
import { Badge, Chip, LinkButton, Tooltip } from "../../common";
import { parseDelimited } from "../../panels/viewers/delimited";
import { detailViewerKind, fileExtension, fileIconKind, viewerKind } from "../../panels/viewers/file-kind";
import { useMediaSource } from "../../panels/viewers/media-source";
import { lineCount } from "../diff-stats";
import { FileActions, useFileLink, useFileSurface } from "./file-actions";
import { ToolImage } from "./ToolImage";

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
type PreviewSource = "image" | "pdf" | "page" | "host" | "csv" | "audio" | "video" | "model3d" | "markdown";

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

/** Keep the existing ceiling for the renderer-side image, PDF, HTML and delimited readers. */
const PREVIEW_MAX_BYTES = 20 * 1024 * 1024;
const MARKDOWN_PREVIEW_BYTES = 4096;
/** Text read for a CSV or page preview and a CSV's row count (the Files viewer's first read). */
const TEXT_PREVIEW_BYTES = 200_000;
const PREVIEW_ROWS = 4;
const PREVIEW_COLUMNS = 4;
/** CSS width the PDF's first page is drawn at (the card's width, sharp on a 2x screen). */
const PDF_PAGE_WIDTH = 240;

/** A host can return just a size and count, e.g. for an empty archive. Only actual content makes a card. */
function drawablePreview(file: IpcFsFilePreviewResult) {
	const title = file.title?.trim();
	const lines = file.lines?.filter(line => line.trim()) ?? [];
	const table = file.tableRows?.some(row => row.some(cell => cell.trim())) ? file.tableRows : undefined;
	// A paired host supplies the metadata. Never turn a URL in it into an external image request.
	const thumbnail = file.thumbnailDataUrl?.startsWith("data:image/") ? file.thumbnailDataUrl : undefined;
	if (!thumbnail && !title && !lines.length && !table) return undefined;
	const count = file.countKind && file.count !== undefined ? { unit: file.countKind, count: file.count } : undefined;
	return { title, lines, table, thumbnail, count };
}

interface Count {
	unit: IpcFsFilePreviewCountKind | "rows";
	count: number;
}

type CardState =
	| { status: "idle" | "loading" }
	| { status: "missing" }
	| { status: "failed" }
	| { status: "ready"; kind: FileCardKind; size: number; preview?: ReturnType<typeof drawablePreview> };

interface PreviewProps {
	preview?: ReturnType<typeof drawablePreview>;
	path: string;
	name: string;
	tabId: string | undefined;
	onCount: (count: Count) => void;
	/** The file cannot be drawn. Keep the filename and its actions in a row. */
	onFailed: () => void;
}

function readBinaryFor(path: string, tabId: string | undefined) {
	return tabId ? window.omp.fs.readBinary(path, undefined, tabId) : window.omp.fs.readBinary(path);
}

function readTextFor(path: string, tabId: string | undefined, limit = TEXT_PREVIEW_BYTES) {
	return tabId ? window.omp.fs.read(path, limit, tabId) : window.omp.fs.read(path, limit);
}

/** A load that runs once per path and tab, dropping its answer (and running optional cleanup) when the card leaves. */
function useLoad(
	run: (live: () => boolean, onCleanup: (fn: () => void) => void) => Promise<void>,
	onFailed: () => void,
	path: string,
	tabId: string | undefined,
) {
	// biome-ignore lint/correctness/useExhaustiveDependencies: the load and its failure are callbacks of the same file
	useEffect(() => {
		let alive = true;
		let cleanup: (() => void) | undefined;
		run(
			() => alive,
			fn => {
				cleanup = fn;
			},
		).catch(() => alive && onFailed());
		return () => {
			alive = false;
			cleanup?.();
		};
	}, [path, tabId]);
}

function ImagePreview({ path, name, tabId, onFailed }: PreviewProps) {
	const [src, setSrc] = useState<string | null>(null);
	useLoad(
		async live => {
			const result = tabId ? await window.omp.fs.readImage(path, tabId) : await window.omp.fs.readImage(path);
			if (!live()) return;
			if (result.ok && result.dataUrl) setSrc(result.dataUrl);
			else onFailed();
		},
		onFailed,
		path,
		tabId,
	);
	if (!src) return null;
	return (
		<ToolImage
			className={fileExtension(path) === "svg" ? "omp-file-card-image omp-file-card-svg" : "omp-file-card-image"}
			decoding="async"
			label={name}
			path={path}
			src={src}
			thumbClassName="omp-file-card-zoom"
		/>
	);
}

function PdfPreview({ path, tabId, onFailed }: PreviewProps) {
	const canvasRef = useRef<HTMLCanvasElement>(null);
	const [drawn, setDrawn] = useState(false);
	useLoad(
		async (live, onCleanup) => {
			const file = await readBinaryFor(path, tabId);
			if (!file.ok) throw file;
			// Lazy chunk: pdf.js loads only when a PDF preview is on screen, like the Files viewer's.
			const { getDocument } = await import("../../panels/viewers/pdf-runtime");
			if (!live()) return;
			const task = getDocument({ data: file.data });
			onCleanup(() => void task.destroy());
			const doc = await task.promise;
			const page = await doc.getPage(1);
			const canvas = canvasRef.current;
			if (!live() || !canvas) return;
			const natural = page.getViewport({ scale: 1 });
			const viewport = page.getViewport({
				scale: (PDF_PAGE_WIDTH / natural.width) * (window.devicePixelRatio || 1),
			});
			canvas.width = Math.floor(viewport.width);
			canvas.height = Math.floor(viewport.height);
			await page.render({ canvas, viewport }).promise;
			if (live()) setDrawn(true);
		},
		onFailed,
		path,
		tabId,
	);
	return <canvas aria-hidden className="omp-file-card-page" hidden={!drawn} ref={canvasRef} />;
}

/**
 * A page drawn in an empty-sandbox frame — no scripts, same-origin, forms, popups or navigation;
 * as srcdoc it inherits this window's CSP, so it fetches nothing off the app (the Files viewer's
 * own HTML isolation) — at a desktop width, scaled down to the card, never taking a click.
 */
function PagePreview({ path, name, tabId, onFailed }: PreviewProps) {
	const t = useT();
	const [content, setContent] = useState<string | null>(null);
	useLoad(
		async live => {
			const result = await readTextFor(path, tabId);
			if (!live()) return;
			if (result.ok && typeof result.content === "string" && !result.binary) setContent(result.content);
			else onFailed();
		},
		onFailed,
		path,
		tabId,
	);
	if (content === null) return null;
	return (
		<span aria-hidden className="omp-file-card-frame-box" inert>
			<iframe
				// White canvas like a browser tab (and the Files viewer's frame): pages assume it.
				className="omp-file-card-frame bg-white"
				data-html-rendered
				sandbox=""
				srcDoc={content}
				tabIndex={-1}
				title={t("chat.media.htmlFrame", { name })}
			/>
		</span>
	);
}

function TablePreview({ rows }: { rows: string[][] }) {
	const [header, ...body] = rows.slice(0, PREVIEW_ROWS);
	return (
		<table aria-hidden className="omp-file-card-table">
			<thead>
				<tr>
					{header?.slice(0, PREVIEW_COLUMNS).map((cell, index) => (
						<th key={index} scope="col">
							{cell}
						</th>
					))}
				</tr>
			</thead>
			<tbody>
				{body.map((row, rowIndex) => (
					<tr key={rowIndex}>
						{row.slice(0, PREVIEW_COLUMNS).map((cell, cellIndex) => (
							<td key={cellIndex}>{cell}</td>
						))}
					</tr>
				))}
			</tbody>
		</table>
	);
}

function CsvPreview({ path, tabId, onCount, onFailed }: PreviewProps) {
	const [rows, setRows] = useState<string[][] | null>(null);
	useLoad(
		async live => {
			const file = await readTextFor(path, tabId);
			if (!live()) return;
			if (!file.ok || file.binary) throw file;
			const table = parseDelimited(file.content, fileExtension(path) === "tsv" ? "\t" : ",", PREVIEW_ROWS);
			if (!table.rows.length) throw file;
			setRows(table.rows);
			if (!file.truncated) onCount({ unit: "rows", count: lineCount(file.content) });
		},
		onFailed,
		path,
		tabId,
	);
	return rows ? <TablePreview rows={rows} /> : null;
}

function Excerpt({ title, lines, slide = false }: { title?: string; lines: string[]; slide?: boolean }) {
	const [heading, ...body] = title ? [title, ...lines] : lines;
	return (
		<span aria-hidden className="omp-file-card-excerpt" data-slide={slide}>
			<strong>{heading}</strong>
			{body.slice(0, 3).map((line, index) => (
				<span key={index}>{line}</span>
			))}
		</span>
	);
}

function HostPreview({ preview, onFailed, path }: PreviewProps) {
	const [broken, setBroken] = useState(false);
	if (!preview) return null;
	const { thumbnail, table, title, lines, count } = preview;
	if (thumbnail && !broken) {
		return (
			<img
				alt=""
				className="omp-file-card-thumbnail"
				decoding="async"
				onError={() => {
					if (table || title || lines.length) setBroken(true);
					else onFailed();
				}}
				src={thumbnail}
			/>
		);
	}
	if (table) return <TablePreview rows={table} />;
	if (lines.length && detailViewerKind(path) === "archive") {
		return (
			<span aria-hidden className="omp-file-card-archive">
				{lines.map((line, index) => {
					const Icon = line.endsWith("/") ? Folder : File;
					return (
						<span key={index}>
							<Icon />
							<span>{line}</span>
						</span>
					);
				})}
			</span>
		);
	}
	return <Excerpt lines={lines} slide={count?.unit === "slides" || viewerKind(path) === "pptx"} title={title} />;
}

function MarkdownPreview({ path, tabId, onFailed }: PreviewProps) {
	const [lines, setLines] = useState<string[]>([]);
	useLoad(
		async live => {
			const file = await readTextFor(path, tabId, MARKDOWN_PREVIEW_BYTES);
			if (!live()) return;
			if (!file.ok || file.binary) throw file;
			const text: string[] = [];
			for (const line of file.content.split(/\r?\n/)) {
				const plain = markdownPlainText(line);
				if (plain) text.push(plain);
				if (text.length === 4) break;
			}
			if (!text.length) throw file;
			setLines(text);
		},
		onFailed,
		path,
		tabId,
	);
	return lines.length ? <Excerpt lines={lines} /> : null;
}

function VideoPoster({ path, tabId, onFailed }: PreviewProps) {
	const source = useMediaSource(path, tabId, "video");
	return source.status === "ready" ? (
		<video muted onError={onFailed} playsInline preload="metadata" src={source.url} />
	) : null;
}

function VideoPreview(props: PreviewProps) {
	// A paired media source would read the full file into a blob. Leave that to the player.
	const local = useFileSurface(props.tabId ?? null) === "local";
	const [failed, setFailed] = useState(false);
	const ref = useRef<HTMLSpanElement>(null);
	const visible = useNearViewport(ref, { continuous: true });

	return (
		<span aria-hidden className="omp-file-card-video" ref={ref}>
			{visible && local && !failed && <VideoPoster {...props} onFailed={() => setFailed(true)} />}
			<span>
				<Play fill="currentColor" />
			</span>
		</span>
	);
}

// One decorative path per card. Opening the viewer is the first time we need any audio bytes.
const WAVE = [
	3, 5, 4, 9, 13, 6, 10, 7, 4, 7, 12, 19, 14, 8, 15, 9, 6, 4, 6, 13, 18, 11, 16, 21, 12, 10, 4, 6, 4, 9, 14, 9, 12, 6,
	4, 3,
]
	.map((height, i) => `M${i * 5 + 2.5} ${24 - height}v${2 * height}`)
	.join(" ");

function AudioPreview() {
	return (
		<svg aria-hidden className="omp-file-card-wave" viewBox="0 0 180 48">
			<path d={WAVE} stroke="currentColor" strokeLinecap="round" strokeWidth="2.5" />
		</svg>
	);
}

function ModelPreview({ path }: PreviewProps) {
	return (
		<span aria-hidden className="omp-file-card-model">
			<Box />
			<Badge>{fileExtension(path).toUpperCase()}</Badge>
		</span>
	);
}

const PREVIEWS: Record<PreviewSource, (props: PreviewProps) => ReturnType<typeof ImagePreview>> = {
	image: ImagePreview,
	pdf: PdfPreview,
	page: PagePreview,
	host: HostPreview,
	markdown: MarkdownPreview,
	video: VideoPreview,
	audio: AudioPreview,
	model3d: ModelPreview,
	csv: CsvPreview,
};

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
	const [count, setCount] = useState<Count | undefined>(undefined);
	const [previewFailed, setPreviewFailed] = useState(false);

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
				if (previewSource === "host") {
					const preview = await window.omp.fs.filePreview(path, tabId).catch(() => null);
					if (!live) return;
					if (preview?.ok) {
						const content = drawablePreview(preview);
						setCount(content?.count);
						setState({ status: "ready", kind: pathKind, size: preview.size, preview: content });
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
	const missing = state.status === "missing";
	const meta = missing
		? t("fileCard.deleted")
		: [
				kindLabel(kind, path, t),
				count &&
					t(`fileCard.count.${count.unit}`, {
						count: count.count.toLocaleString(uiLocale()),
					}),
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
				tooltip={`${path} · ${meta}`}
			>
				<span className="font-mono">{name}</span>
			</Chip>
		);
	}

	const sizeLimited =
		previewSource === "image" || previewSource === "pdf" || previewSource === "page" || previewSource === "csv";
	const canPreview =
		previewSource !== null &&
		near &&
		state.status === "ready" &&
		!dir &&
		!previewFailed &&
		(previewSource !== "host" || state.preview !== undefined) &&
		(!sizeLimited || state.size <= PREVIEW_MAX_BYTES);
	const shape: "card" | "row" = canPreview ? "card" : "row";
	const Preview = previewSource ? PREVIEWS[previewSource] : null;
	const ChipIcon = chipIconFor(kind, path);
	const actions = <FileActions compact={shape === "row"} dir={dir} disabled={missing} name={name} path={path} />;
	const tooltipContent = shape === "row" && meta ? `${path} · ${meta}` : path;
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
			{shape === "card" ? (
				<span className="omp-file-card-view" data-preview={previewSource}>
					{/* controls-ok: the whole preview opens the file (its own buttons sit in the caption below) */}
					<button
						aria-label={t("fileCard.previewName", { name })}
						className="omp-file-card-open"
						disabled={missing}
						onClick={open}
						tabIndex={-1}
						type="button"
					>
						<KindTile kind={kind} />
					</button>
					{/* What the file holds covers the tile once it is drawn; a click on it reaches the button below. */}
					{canPreview && Preview ? (
						<span className="omp-file-card-drawn">
							<Preview
								name={name}
								onCount={setCount}
								onFailed={() => setPreviewFailed(true)}
								path={path}
								preview={state.preview}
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
