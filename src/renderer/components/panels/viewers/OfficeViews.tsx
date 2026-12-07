/**
 * Word, Excel and PowerPoint previews (.docx, .xlsx, .pptx). Each reads the
 * whole file through `fs.readBinary` and parses it in a lazily imported chunk:
 * docx-preview for Word, JSZip-based readers in xlsx.ts and pptx.ts for the
 * others. Nothing a document references outside its own package is fetched.
 */
import { ChevronRight } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { Tabs } from "../../common";
import type { DocxLayout } from "./docx-runtime";
import type { Slide } from "./pptx";
import { useParsed } from "./use-file-read";
import {
	BinaryFileFrame,
	DataTable,
	useFitZoom,
	ViewerEmpty,
	ViewerFailure,
	ViewerLoading,
	ViewerToolbar,
	viewerStatusFallback,
	ZoomControls,
} from "./viewer-chrome";
import type { SheetGrid, WorkbookFile } from "./xlsx";

interface OfficeViewProps {
	path: string;
	tabId: string | undefined;
}

function Parsed<T>(p: { data: Uint8Array; parse: (data: Uint8Array) => Promise<T>; render: (v: T) => ReactNode }) {
	const state = useParsed(p.data, p.parse);
	return state.status === "ready" ? p.render(state.value) : viewerStatusFallback(state);
}

// ---------------------------------------------------------------------------
// Word

const DOCX_GUTTER = 12;
const DOCX_CSS: Record<DocxLayout, string> = {
	pages: `.docx-wrapper { background: transparent; padding: ${DOCX_GUTTER}px; align-items: safe center; }
.docx-wrapper > section.docx { margin-bottom: ${DOCX_GUTTER}px; box-shadow: 0 1px 4px rgba(0, 0, 0, 0.35); }
a[title] { cursor: help; }`,
	reflow: `.docx-wrapper { background: transparent; padding: 0; display: block; }
.docx-wrapper > section.docx { box-sizing: border-box; width: auto !important; min-height: 0 !important; margin: 0; padding: 16px 20px !important; }
a[title] { cursor: help; }`,
};

type DocxPhase =
	| { status: "rendering" }
	| { status: "error"; failure: InlineFailure }
	| { status: "ready"; pageWidth: number };

function DocxDocument({ data }: { data: Uint8Array }) {
	const t = useT();
	const hostRef = useRef<HTMLDivElement>(null);
	const [phase, setPhase] = useState<DocxPhase>({ status: "rendering" });
	// Reading first: a fitted page in a ~380px panel shrinks body text to a few pixels.
	const [layout, setLayout] = useState<DocxLayout>("reflow");
	const paged = layout === "pages";
	const zoom = useFitZoom(paged && phase.status === "ready" ? phase.pageWidth + DOCX_GUTTER * 2 : 0);

	useEffect(() => {
		const host = hostRef.current;
		if (!host) return;
		const shadow = host.shadowRoot ?? host.attachShadow({ mode: "open" });
		const styles = document.createElement("div");
		const frame = document.createElement("style");
		frame.textContent = DOCX_CSS[layout];
		const body = document.createElement("div");
		shadow.replaceChildren(styles, frame, body);
		let cancelled = false;
		setPhase({ status: "rendering" });
		void (async () => {
			try {
				const { renderDocx } = await import("./docx-runtime");
				if (cancelled) return;
				await renderDocx(data, body, styles, layout);
				if (cancelled) return;
				const pages = [...body.querySelectorAll<HTMLElement>("section.docx")];
				setPhase({ status: "ready", pageWidth: Math.max(0, ...pages.map(page => page.offsetWidth)) });
			} catch (error) {
				if (!cancelled) setPhase({ status: "error", failure: inlineFailure(error, t("fileViewer.officeFailed")) });
			}
		})();
		return () => {
			cancelled = true;
			shadow.replaceChildren();
		};
	}, [data, layout, t]);

	return (
		<div className="flex h-full min-h-0 flex-col" data-docx-layout={layout} data-viewer="docx">
			<ViewerToolbar>
				<Tabs
					activeId={layout}
					ariaLabel={t("fileViewer.docxLayout")}
					compact
					onChange={id => setLayout(id === "pages" ? "pages" : "reflow")}
					tabs={[
						{ id: "reflow", label: t("fileViewer.docxReflow") },
						{ id: "pages", label: t("fileViewer.docxPages") },
					]}
					variant="segmented"
				/>
				{paged && <ZoomControls index={zoom.zoomIndex} onChange={zoom.setZoomIndex} />}
			</ViewerToolbar>
			<div className="min-h-0 flex-1 overflow-auto" ref={zoom.scrollRef}>
				{phase.status === "rendering" && <ViewerLoading />}
				{phase.status === "error" && <ViewerFailure failure={phase.failure} />}
				<div
					aria-label={t("fileViewer.docxContent")}
					data-docx-host
					hidden={phase.status === "error"}
					ref={hostRef}
					role="document"
					style={{ zoom: paged ? zoom.scale : 1 }}
				/>
			</div>
		</div>
	);
}

export const DocxView = ({ path, tabId }: OfficeViewProps) => (
	<BinaryFileFrame path={path} tabId={tabId}>
		{data => <DocxDocument data={data} />}
	</BinaryFileFrame>
);

// ---------------------------------------------------------------------------
// Excel

// Dynamic on purpose: each reader (and JSZip) is its own lazy chunk, loaded only when such a file opens.
const loadWorkbook = async (data: Uint8Array): Promise<WorkbookFile> => (await import("./xlsx")).openWorkbook(data);

/** 1 → A, 27 → AA (here, not in xlsx.ts: a static import of that would make JSZip eager). */
function columnLabel(column: number): string {
	let name = "";
	for (let n = column; n > 0; n = Math.floor((n - 1) / 26)) name = String.fromCharCode(65 + ((n - 1) % 26)) + name;
	return name;
}

function SheetTable({ grid }: { grid: SheetGrid }) {
	const t = useT();
	if (grid.rows.length === 0)
		return <ViewerEmpty dataAttr="data-sheet-empty">{t("fileViewer.sheetEmpty")}</ViewerEmpty>;
	const clippedNote =
		[
			grid.clippedRows ? t("fileViewer.tableClipped", { rows: grid.rows.length }) : null,
			grid.clippedColumns ? t("fileViewer.sheetColumnsClipped", { columns: grid.columns }) : null,
		]
			.filter(Boolean)
			.join(" ") || null;
	return (
		<DataTable
			bordered
			cellNumeric={(row, c) => row[c].numeric}
			cellText={(row, c) => row[c].text}
			clippedNote={clippedNote}
			columns={grid.columns}
			dataAttr="data-sheet-grid"
			header={c => columnLabel(c + 1)}
			rows={grid.rows}
			stickyBg="bg-(--sc-surface-elevated)"
		/>
	);
}

function WorkbookView({ workbook }: { workbook: WorkbookFile }) {
	const t = useT();
	const [active, setActive] = useState(0);
	const sheet = useParsed(active, workbook.readSheet);
	if (workbook.sheets.length === 0) return <ViewerEmpty>{t("fileViewer.workbookEmpty")}</ViewerEmpty>;
	const sheetLabel = (index: number) =>
		workbook.sheets[index]?.name || t("fileViewer.sheetUntitled", { number: index + 1 });
	return (
		<div className="flex h-full min-h-0 flex-col" data-viewer="xlsx">
			<div className="shrink-0 overflow-x-auto px-2">
				<Tabs
					activeId={String(active)}
					ariaLabel={t("fileViewer.sheets")}
					compact
					onChange={id => setActive(Number(id))}
					tabs={workbook.sheets.map((_, index) => ({ id: String(index), label: sheetLabel(index) }))}
				/>
			</div>
			<div aria-label={sheetLabel(active)} className="min-h-0 flex-1 overflow-auto" role="tabpanel">
				{workbook.sheets[active]?.path === null ? (
					<ViewerEmpty>{t("fileViewer.sheetChart")}</ViewerEmpty>
				) : sheet.status === "ready" ? (
					<SheetTable grid={sheet.value} />
				) : (
					viewerStatusFallback(sheet)
				)}
			</div>
		</div>
	);
}

export const XlsxView = ({ path, tabId }: OfficeViewProps) => (
	<BinaryFileFrame path={path} tabId={tabId}>
		{data => <Parsed data={data} parse={loadWorkbook} render={workbook => <WorkbookView workbook={workbook} />} />}
	</BinaryFileFrame>
);

// ---------------------------------------------------------------------------
// PowerPoint

const loadSlides = async (data: Uint8Array): Promise<Slide[]> => (await import("./pptx")).readPresentation(data);

function SlideImages({ slide }: { slide: Slide }) {
	const t = useT();
	const [urls, setUrls] = useState<string[]>([]);
	useEffect(() => {
		const next = slide.images.map(img =>
			URL.createObjectURL(new Blob([img.data as Uint8Array<ArrayBuffer>], { type: img.mime })),
		);
		setUrls(next);
		return () => {
			for (const url of next) URL.revokeObjectURL(url);
			setUrls([]);
		};
	}, [slide]);
	if (urls.length === 0) return null;
	return (
		<div className="mt-3 flex flex-wrap gap-2">
			{urls.map((url, index) => (
				<img
					alt={t("fileViewer.slideImage", { slide: slide.number, index: index + 1 })}
					className="max-h-64 max-w-full rounded-(--sc-radius-sm) border border-(--sc-line) object-contain"
					data-slide-image
					key={url}
					src={url}
				/>
			))}
		</div>
	);
}

function SlideCard({ slide }: { slide: Slide }) {
	const t = useT();
	const label = t("fileViewer.slide", { number: slide.number });
	const empty = slide.title === null && slide.paragraphs.length === 0 && slide.images.length === 0;
	return (
		<li>
			<article
				aria-label={label}
				className="rounded-(--sc-radius-md) border border-(--sc-line) p-3"
				data-slide={slide.number}
			>
				<p className="flex items-center gap-2 text-sc-xs text-(--sc-text-muted)">
					<span className="tabular-nums">{label}</span>
					{slide.hidden && (
						<span className="rounded-(--sc-radius-sm) border border-(--sc-line) px-1">
							{t("fileViewer.slideHidden")}
						</span>
					)}
				</p>
				{slide.title !== null && (
					<h3 className="mt-1 text-sc-md font-semibold whitespace-pre-wrap break-words text-(--sc-text)">
						{slide.title}
					</h3>
				)}
				{slide.paragraphs.length > 0 && (
					<div className="mt-2 flex flex-col gap-1 text-sc-sm break-words text-(--sc-text)">
						{slide.paragraphs.map((p, i) => (
							<p
								className="whitespace-pre-wrap"
								key={i}
								style={p.level > 0 ? { paddingInlineStart: `${p.level * 1.25}rem` } : undefined}
							>
								{p.text}
							</p>
						))}
					</div>
				)}
				{empty && <p className="mt-1 text-sc-sm text-(--sc-text-muted)">{t("fileViewer.slideEmpty")}</p>}
				<SlideImages slide={slide} />
				{slide.skippedImages > 0 && (
					<p className="mt-2 text-sc-xs text-(--sc-text-muted)">
						{t("fileViewer.slideImagesSkipped", { count: slide.skippedImages })}
					</p>
				)}
				{slide.notes.length > 0 && (
					<details className="group/notes mt-3 border-t border-(--sc-line) pt-2" data-slide-notes>
						<summary className="flex min-h-(--sc-control-sm) cursor-pointer list-none items-center gap-1 rounded-(--sc-radius-sm) text-sc-xs text-(--sc-text-muted) hover:text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring) [&::-webkit-details-marker]:hidden">
							<ChevronRight aria-hidden className="size-(--sc-icon-sm) group-open/notes:rotate-90" />
							{t("fileViewer.slideNotes")}
						</summary>
						<div className="mt-1 flex flex-col gap-1 text-sc-sm break-words text-(--sc-text)">
							{slide.notes.map((note, i) => (
								<p className="whitespace-pre-wrap" key={i}>
									{note}
								</p>
							))}
						</div>
					</details>
				)}
			</article>
		</li>
	);
}

function SlidesView({ slides }: { slides: Slide[] }) {
	const t = useT();
	return (
		<div className="flex h-full min-h-0 flex-col" data-viewer="pptx">
			<ViewerToolbar>
				<span className="ps-1 text-sc-xs text-(--sc-text-muted)" data-slides-simplified>
					{t("fileViewer.slidesSimplified")}
				</span>
				<span className="ms-auto pe-1 text-sc-xs text-(--sc-text-muted) tabular-nums">
					{t("fileViewer.slideCount", { count: slides.length })}
				</span>
			</ViewerToolbar>
			<div className="min-h-0 flex-1 overflow-auto p-3">
				{slides.length === 0 ? (
					<p className="text-omp-sm text-(--sc-text-subtle)">{t("fileViewer.presentationEmpty")}</p>
				) : (
					<ol className="flex flex-col gap-3">
						{slides.map(slide => (
							<SlideCard key={slide.number} slide={slide} />
						))}
					</ol>
				)}
			</div>
		</div>
	);
}

export const PptxView = ({ path, tabId }: OfficeViewProps) => (
	<BinaryFileFrame path={path} tabId={tabId}>
		{data => <Parsed data={data} parse={loadSlides} render={slides => <SlidesView slides={slides} />} />}
	</BinaryFileFrame>
);
