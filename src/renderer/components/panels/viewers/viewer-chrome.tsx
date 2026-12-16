/**
 * Shared chrome for the Files drawer viewers: loading / error / too-large
 * states, truncation note, per-view toolbar and fit-relative zoom controls,
 * shared sticky data table, binary file frame, and file-info reporting.
 */
import { AppWindow, ExternalLink as ExternalLinkIcon, ZoomIn, ZoomOut } from "lucide-react";
import {
	type ComponentProps,
	createContext,
	type HTMLAttributes,
	type ReactNode,
	type RefObject,
	useContext,
	useEffect,
	useRef,
	useState,
} from "react";
import type { InlineFailure } from "../../../lib/error-detail";
import { cx, formatBytes } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useFocusedTabDevice, useHostView } from "../../../stores/remote";
import { toastError } from "../../../stores/toast";
import { Banner, Button, Card, IconButton, InlineNotice, Skeleton } from "../../common";
import { PathLink } from "../../tools/media/PathLink";
import { useBinaryFile, useParsed } from "./use-file-read";

export interface FileInfo {
	size: number;
	/** Sniffed MIME from a binary read, when one happened. */
	mime?: string;
}

/** Set by FileViewer; views report the size/MIME their read returned. */
export const FileInfoContext = createContext<(info: FileInfo) => void>(() => {});

export function useReportFileInfo(size: number | null, mime?: string): void {
	const report = useContext(FileInfoContext);
	useEffect(() => {
		if (size !== null) report({ size, mime });
	}, [report, size, mime]);
}

/** Reports size/MIME from any viewer read state (`ready`, `tooLarge`, or `binary`). */
export function useReportStateInfo(state: { status: string; size?: number; mime?: string }): void {
	const sized = state.status === "ready" || state.status === "tooLarge" || state.status === "binary";
	useReportFileInfo(sized && state.size !== undefined ? state.size : null, sized ? state.mime : undefined);
}

/** Tracks an element's content width (0 until measured). */
export function useContentWidth(ref: RefObject<HTMLElement | null>): number {
	const [width, setWidth] = useState(0);
	useEffect(() => {
		const element = ref.current;
		if (!element || typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(entries => {
			const next = entries[0]?.contentRect.width;
			if (next) setWidth(next);
		});
		observer.observe(element);
		return () => observer.disconnect();
	}, [ref]);
	return width;
}

/** Zoom levels relative to fitting the panel width (PDF pages, Word pages). */
export const ZOOM_STEPS = [0.5, 0.75, 1, 1.25, 1.5, 2, 3] as const;
export const ZOOM_FIT_INDEX = ZOOM_STEPS.indexOf(1);

/** Fit-relative zoom state + scroll container width measurement. */
export function useFitZoom(naturalWidth: number, gutter = 0) {
	const scrollRef = useRef<HTMLDivElement>(null);
	const [zoomIndex, setZoomIndex] = useState<number>(ZOOM_FIT_INDEX);
	const width = useContentWidth(scrollRef);
	const fitScale = naturalWidth > 0 && width > gutter * 2 ? (width - gutter * 2) / naturalWidth : 1;
	return { scrollRef, zoomIndex, setZoomIndex, scale: fitScale * (ZOOM_STEPS[zoomIndex] ?? 1) };
}

const VIEWER_SKELETON_WIDTHS = [48, 72, 64, 36, 80, 58, 44, 68, 52, 76] as const;

export function ViewerLoading() {
	const t = useT();
	return (
		<div aria-label={t("filesPanel.reading")} className="flex flex-col gap-2 p-4" role="status">
			{VIEWER_SKELETON_WIDTHS.map((width, index) => (
				<Skeleton className="h-3" key={`${index}-${width}`} style={{ width: `${width}%` }} />
			))}
		</div>
	);
}

export function ViewerFailure({ failure, className = "p-4" }: { failure: InlineFailure; className?: string }) {
	return <InlineNotice className={className} detail={failure.cause} live title={failure.message} tone="danger" />;
}

export function ViewerEmpty({ children, dataAttr }: { children: ReactNode; dataAttr?: string }) {
	return (
		<p className="p-4 text-sc-sm text-(--sc-text-muted)" {...(dataAttr ? { [dataAttr]: "" } : undefined)}>
			{children}
		</p>
	);
}

/** Renders the shared loading / error / too-large fallback for a viewer state, or `null` when ready. */
export function viewerStatusFallback(
	state: { status: string; failure?: InlineFailure; size?: number },
	path?: string,
): ReactNode {
	if (state.status === "loading" || state.status === "idle") return <ViewerLoading />;
	if (state.status === "error" && state.failure) return <ViewerFailure failure={state.failure} />;
	if (state.status === "tooLarge" && path !== undefined && state.size !== undefined) {
		return <ViewerTooLarge path={path} size={state.size} />;
	}
	return null;
}

/** A file this view can't show (too large or unsupported format); omits local-open on paired host tabs. */
export function ViewerFallbackCard({ path, title, detail }: { path: string; title: string; detail?: ReactNode }) {
	const t = useT();
	const remote = useFocusedTabDevice() !== undefined;
	return (
		<Card className="m-3" data-viewer-fallback padding="lg">
			<p className="text-sc-sm break-words text-(--sc-text)">{title}</p>
			{detail && <p className="mt-1 text-sc-xs break-words text-(--sc-text-muted)">{detail}</p>}
			{!remote && (
				<PathLink
					path={path}
					className="mt-3 inline-flex min-h-(--sc-control-sm) items-center gap-1.5 rounded-(--sc-radius-md) border border-(--sc-line) px-2 py-1 text-sc-xs text-(--sc-text) hover:bg-(--sc-hover) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
				>
					<ExternalLinkIcon className="size-(--sc-icon-sm)" />
					<span>{t("fileViewer.openDefault")}</span>
				</PathLink>
			)}
		</Card>
	);
}

export function ViewerTooLarge({ path, size }: { path: string; size: number }) {
	const t = useT();
	const device = useFocusedTabDevice();
	const host = useHostView(device);
	return (
		<ViewerFallbackCard
			path={path}
			title={t("fileViewer.tooLarge", { size: formatBytes(size) })}
			detail={
				device === undefined
					? t("fileViewer.tooLargeDetail")
					: t("fileViewer.tooLargeRemoteDetail", { device: host?.name ?? t("remote.tab.unknownDevice") })
			}
		/>
	);
}

/** Whole-file binary read and its end states (loading / error / too-large); `children` gets the bytes. */
export function BinaryFileFrame(p: {
	path: string;
	tabId: string | undefined;
	children: (data: Uint8Array) => ReactNode;
}) {
	const state = useBinaryFile(p.path, p.tabId);
	useReportStateInfo(state);
	return state.status === "ready" ? p.children(state.data) : viewerStatusFallback(state, p.path);
}

interface ParserProps<T> {
	parse: (data: Uint8Array) => Promise<T>;
	fallbackKey?: string;
	children: (value: T) => ReactNode;
}

function Parsed<T>({ data, parse, fallbackKey, children }: ParserProps<T> & { data: Uint8Array }) {
	const state = useParsed(data, parse, fallbackKey);
	return state.status === "ready" ? children(state.value) : viewerStatusFallback(state);
}

/** Load a reader only after the host returned a complete file. */
export function ParsedBinaryFile<T>({
	path,
	tabId,
	...props
}: ParserProps<T> & { path: string; tabId: string | undefined }) {
	return (
		<BinaryFileFrame path={path} tabId={tabId}>
			{data => <Parsed {...props} data={data} />}
		</BinaryFileFrame>
	);
}

/** Shown under a text view read as a prefix; offers the rest up to main's cap. */
export function TruncatedNote(p: {
	shownBytes: number;
	size: number;
	canLoadMore: boolean;
	loadingMore: boolean;
	onLoadMore: () => void;
}) {
	const t = useT();
	return (
		<div
			className="flex flex-wrap items-center gap-2 border-t border-(--sc-line) px-3 py-2 text-sc-xs text-(--sc-text-muted)"
			data-truncated-note
		>
			<span>{t("fileViewer.truncated", { shown: formatBytes(p.shownBytes), size: formatBytes(p.size) })}</span>
			{p.canLoadMore && (
				<Button loading={p.loadingMore} onClick={p.onLoadMore} size="sm" variant="ghost">
					{t("fileViewer.loadMore")}
				</Button>
			)}
		</div>
	);
}

/** One row of view controls above the content (mode switch, wrap, zoom). */
export function ViewerToolbar(p: { children: ReactNode; label?: string; className?: string }) {
	const t = useT();
	return (
		<div
			aria-label={p.label ?? t("fileViewer.toolbar")}
			className={cx(
				"flex min-h-(--sc-control-md) shrink-0 flex-wrap items-center gap-1 border-b border-(--sc-line) px-2 py-1",
				p.className,
			)}
			role="toolbar"
		>
			{p.children}
		</div>
	);
}

/** Padded banner slot above an editor's body (conflicts, trust prompts, kernel notices). */
export function EditorBanner({
	wrapperProps,
	...props
}: ComponentProps<typeof Banner> & { wrapperProps?: HTMLAttributes<HTMLDivElement> }) {
	return (
		<div {...wrapperProps} className={cx("shrink-0 px-3 pt-2", wrapperProps?.className)}>
			<Banner {...props} />
		</div>
	);
}

interface DataTableProps<Row> {
	columns: number;
	rows: readonly Row[];
	header: (col: number) => string;
	cellText: (row: Row, col: number) => string | undefined;
	cellNumeric?: (row: Row, col: number) => boolean;
	/** Surface fill class for sticky headers and row numbers, supplied by the caller. */
	stickyBg: string;
	bordered?: boolean;
	mono?: boolean;
	dataAttr: "data-sheet-grid" | "data-table-view";
	clippedNote?: string | null;
}

/** Sticky header + row-number table shared by spreadsheet and CSV/TSV previews. */
export function DataTable<Row>(p: DataTableProps<Row>) {
	const colHeader = cx(
		"border-b border-(--sc-line) px-2 py-1",
		p.bordered
			? "border-l text-center font-normal text-(--sc-text-muted)"
			: "text-left font-semibold whitespace-nowrap text-(--sc-text)",
		p.stickyBg,
	);
	const rowHeader = cx(
		"sticky left-0 border-b border-(--sc-line) px-2 py-0.5 text-right font-normal text-(--sc-text-muted)",
		p.bordered && "tabular-nums",
		p.stickyBg,
	);
	return (
		<>
			<table
				className={cx("min-w-full border-separate border-spacing-0 text-sc-sm", p.mono && "font-mono")}
				{...{ [p.dataAttr]: "" }}
			>
				<thead className="sticky top-0 z-(--sc-z-sticky)">
					<tr>
						<th className={cx("sticky left-0 border-b border-(--sc-line) px-2 py-1", p.stickyBg)} />
						{Array.from({ length: p.columns }, (_, c) => (
							<th className={colHeader} key={c} scope="col">
								{p.header(c)}
							</th>
						))}
					</tr>
				</thead>
				<tbody>
					{p.rows.map((row, r) => (
						<tr key={r}>
							<th className={rowHeader} scope="row">
								{r + 1}
							</th>
							{Array.from({ length: p.columns }, (_, c) => {
								const text = p.cellText(row, c);
								return (
									<td
										className={cx(
											"max-w-96 truncate border-b border-(--sc-line) px-2 py-0.5 whitespace-pre text-(--sc-text)",
											p.bordered && "border-l",
											p.cellNumeric?.(row, c) && "text-right tabular-nums",
										)}
										key={c}
										title={text}
									>
										{text ?? ""}
									</td>
								);
							})}
						</tr>
					))}
				</tbody>
			</table>
			{p.clippedNote && (
				<p className="px-3 py-2 text-sc-xs text-(--sc-text-muted)" data-table-clipped>
					{p.clippedNote}
				</p>
			)}
		</>
	);
}

/** Shows a page or SVG of this computer's tab in its Preview; hidden on paired host tabs. */
export function OpenInPreviewButton({ path, tabId }: { path: string; tabId: string | undefined }) {
	const t = useT();
	const device = useFocusedTabDevice();
	if (!tabId || device) return null;
	return (
		<IconButton
			icon={<AppWindow />}
			label={t("fileViewer.openInPreview")}
			onClick={() =>
				void window.omp.preview
					.openFile(tabId, path)
					.catch(error => toastError({ title: t("fileViewer.openInPreviewFailed"), error }))
			}
			size="sm"
		/>
	);
}

/** Zoom out, the current percentage (click: back to fit), zoom in. */
export function ZoomControls({ index, onChange }: { index: number; onChange: (index: number) => void }) {
	const t = useT();
	return (
		<>
			<IconButton
				disabled={index === 0}
				icon={<ZoomOut />}
				label={t("fileViewer.zoomOut")}
				onClick={() => onChange(Math.max(0, index - 1))}
				size="sm"
			/>
			<Button
				aria-label={t("fileViewer.zoomFit")}
				className="min-w-14 tabular-nums"
				onClick={() => onChange(ZOOM_FIT_INDEX)}
				size="sm"
				variant="ghost"
			>
				{`${Math.round((ZOOM_STEPS[index] ?? 1) * 100)}%`}
			</Button>
			<IconButton
				disabled={index === ZOOM_STEPS.length - 1}
				icon={<ZoomIn />}
				label={t("fileViewer.zoomIn")}
				onClick={() => onChange(Math.min(ZOOM_STEPS.length - 1, index + 1))}
				size="sm"
			/>
		</>
	);
}
