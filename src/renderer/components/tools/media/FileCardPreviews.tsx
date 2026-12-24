/**
 * What a file card draws (FileCard.tsx) and what runs in its place (a pressed video, a 3D model): a chunk of its own off the
 * phone's first screen (scripts/check-main-bundle.ts). The first idle moment loads it; until then the card's tile
 * holds the place.
 */

import { Box, File, Folder, Play } from "lucide-react";
import { type ReactElement, Suspense, useEffect, useRef, useState } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { markdownPlainText } from "../../../lib/markdown-plain";
import { Badge, MediaPlayer, Spinner } from "../../common";
import { parseDelimited } from "../../panels/viewers/delimited";
import { detailViewerKind, fileExtension, viewerKind } from "../../panels/viewers/file-kind";
import { useMediaSource } from "../../panels/viewers/media-source";
import { lineCount } from "../diff-stats";
import type { DrawnPreview, FileCardCount, LiveSource, PreviewSource } from "./FileCard";
import { ToolImage } from "./ToolImage";

const MARKDOWN_PREVIEW_BYTES = 4096;
/** Text read for a CSV or page preview and a CSV's row count (the Files viewer's first read). */
const TEXT_PREVIEW_BYTES = 200_000;
const PREVIEW_ROWS = 4;
const PREVIEW_COLUMNS = 4;
/** CSS width the PDF's first page is drawn at (the card's width, sharp on a 2x screen). */
const PDF_PAGE_WIDTH = 240;
interface PreviewProps {
	preview?: DrawnPreview;
	path: string;
	name: string;
	tabId: string | undefined;
	onCount: (count: FileCardCount) => void;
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
	const [image, setImage] = useState<{ src: string; reduced: boolean } | null>(null);
	useLoad(
		async live => {
			const result = await window.omp.fs.readImage(path, tabId, true);
			if (!live()) return;
			if (result.ok && result.dataUrl) setImage({ src: result.dataUrl, reduced: result.reduced === true });
			else onFailed();
		},
		onFailed,
		path,
		tabId,
	);
	if (!image) return null;
	return (
		<ToolImage
			{...image}
			className={fileExtension(path) === "svg" ? "omp-file-card-image omp-file-card-svg" : "omp-file-card-image"}
			decoding="async"
			label={name}
			path={path}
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

/** The picture the file's host drew, else nothing: the tile under it stays. */
function Poster({ preview }: Pick<PreviewProps, "preview">) {
	const [broken, setBroken] = useState(false);
	return preview?.thumbnail && !broken ? (
		<img alt="" decoding="async" onError={() => setBroken(true)} src={preview.thumbnail} />
	) : null;
}

function VideoPreview({ preview }: PreviewProps) {
	return (
		<span aria-hidden className="omp-file-card-video">
			<Poster preview={preview} />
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

interface LiveProps extends Pick<PreviewProps, "path" | "name" | "preview" | "tabId"> {
	/** It cannot be shown here: the preview says why and offers the file's own app. */
	onFailed: () => void;
}

/** The video in its card, streamed from the computer that has it as it plays. */
function LiveVideo({ path, name, preview, tabId, onFailed }: LiveProps) {
	const source = useMediaSource(path, tabId, "video");
	const failed = source.status === "unavailable" || source.status === "tooLarge";
	// biome-ignore lint/correctness/useExhaustiveDependencies: the callback is a notification, not an input
	useEffect(() => {
		if (failed) onFailed();
	}, [failed]);
	if (source.status !== "ready") {
		return (
			<span className="omp-file-card-video">
				<Poster preview={preview} />
				<span>
					<Spinner size="sm" />
				</span>
			</span>
		);
	}
	return (
		<MediaPlayer autoPlay kind="video" label={name} onError={onFailed} poster={preview?.thumbnail} src={source.url} />
	);
}

// The viewer and three.js are chunks of their own (lib/a2ui/views/Model3D.tsx).
const ModelFile = lazyChunk(() =>
	import("../../panels/viewers/Model3DFileView").then(module => ({ default: module.Model3DFileView })),
);

/**
 * The model in its card, over the picture its computer has of it, which shows only while the viewer loads
 * (components.css). The viewer says itself why a model cannot be shown.
 */
function LiveModel({ path, tabId, preview }: LiveProps) {
	return (
		<>
			<span aria-hidden className="omp-file-card-model">
				<Box />
				<Poster preview={preview} />
				<Badge>{fileExtension(path).toUpperCase()}</Badge>
			</span>
			<Suspense fallback={null}>
				<ModelFile path={path} tabId={tabId} />
			</Suspense>
		</>
	);
}
const LIVE: Record<LiveSource, (props: LiveProps) => ReactElement> = { video: LiveVideo, model3d: LiveModel };

const PREVIEWS: Record<Exclude<PreviewSource, "model3d">, (props: PreviewProps) => ReturnType<typeof ImagePreview>> = {
	image: ImagePreview,
	pdf: PdfPreview,
	page: PagePreview,
	host: HostPreview,
	markdown: MarkdownPreview,
	video: VideoPreview,
	audio: AudioPreview,
	csv: CsvPreview,
};

export interface FileCardPreviewProps extends PreviewProps {
	source: PreviewSource;
}

export function FileCardPreview({ source, ...props }: FileCardPreviewProps) {
	if (source === "model3d") return null;
	const Preview = PREVIEWS[source];
	return <Preview {...props} />;
}

export interface FileCardLiveProps extends LiveProps {
	source: LiveSource;
}

/** What runs in the card: the video playing, the model turning. */
export function FileCardLive({ source, ...props }: FileCardLiveProps) {
	const View = LIVE[source];
	return <View {...props} />;
}
