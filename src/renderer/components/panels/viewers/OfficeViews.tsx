/**
 * Word, Excel and PowerPoint previews (.docx, .xlsx, .pptx). Each reads the
 * whole file through `fs.readBinary` and parses it in a lazily imported chunk:
 * docx-preview for Word, JSZip-based readers in xlsx.ts and pptx.ts for the
 * others. Nothing a document references outside its own package is fetched.
 */
import { type ReactNode, useEffect, useRef, useState } from "react";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { Badge, Card, Collapse, DisclosureButton, Select, Tabs } from "../../common";
import { DocumentImage, DocumentTable } from "./DocumentContent";
import type { DocxLayout } from "./docx-runtime";
import type { Slide } from "./pptx";
import { useParsed } from "./use-file-read";
import {
	BinaryFileFrame,
	DataTable,
	ParsedBinaryFile,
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
	<ParsedBinaryFile path={path} tabId={tabId} parse={loadWorkbook}>
		{workbook => <WorkbookView workbook={workbook} />}
	</ParsedBinaryFile>
);

// ---------------------------------------------------------------------------
// PowerPoint

const loadSlides = async (data: Uint8Array): Promise<Slide[]> => (await import("./pptx")).readPresentation(data);

function slideBody(slide: Slide) {
	const body: ReactNode[] = [];
	let table = 0;
	for (let i = 0; i <= slide.paragraphs.length; i++) {
		while (slide.tables[table]?.afterParagraph === i) {
			const { rows, header } = slide.tables[table++];
			body.push(<DocumentTable key={`table-${table}`} rows={rows} header={header} cell={value => value} />);
		}
		const paragraph = slide.paragraphs[i];
		if (paragraph) {
			body.push(
				<p
					className="whitespace-pre-wrap"
					key={i}
					style={paragraph.level ? { paddingInlineStart: `${Math.min(paragraph.level, 8) * 1.25}em` } : undefined}
				>
					{paragraph.text}
				</p>,
			);
		}
	}
	return body;
}

function SpeakerNotes({ notes }: { notes: string[] }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	return (
		<div data-slide-notes>
			<DisclosureButton
				className="min-h-(--sc-control-md) px-1 text-sc-xs text-(--sc-text-muted) hover:text-(--sc-text)"
				open={open}
				onToggle={() => setOpen(!open)}
			>
				{t("fileViewer.slideNotes")}
			</DisclosureButton>
			<Collapse open={open}>
				<div className="flex flex-col gap-1 px-2 pb-2 text-sc-sm whitespace-pre-wrap wrap-anywhere text-(--sc-text)">
					{notes.map((note, i) => (
						<p key={i}>{note}</p>
					))}
				</div>
			</Collapse>
		</div>
	);
}

function SlideCard({ slide }: { slide: Slide }) {
	const t = useT();
	const label = t("fileViewer.slide", { number: slide.number });
	const body = slideBody(slide);
	const hasText = Boolean(slide.title || body.length);
	const hasImages = Boolean(slide.cover || slide.images.length);
	return (
		<li>
			<article aria-label={label} data-slide={slide.number}>
				<Card
					className="@container relative aspect-video w-full overflow-hidden"
					padding="none"
					surface="2"
					data-slide-frame
				>
					<div className="absolute inset-0 flex flex-col">
						<div className="flex shrink-0 items-center gap-1.5 px-2 pt-2">
							<Badge className="tabular-nums" variant="accent" data-slide-number>
								{label}
							</Badge>
							{slide.hidden && <Badge>{t("fileViewer.slideHidden")}</Badge>}
						</div>
						{/* Dense slides scroll within their frame. The notes stay outside it. */}
						<div className="flex min-h-0 flex-1 flex-col overflow-auto px-[5%] py-2 text-(--sc-text)">
							<div
								className={
									hasText && hasImages
										? "my-auto grid shrink-0 grid-cols-2 items-center gap-2 @min-[19rem]:gap-3"
										: "my-auto shrink-0"
								}
							>
								{hasText && (
									<div className="flex min-w-0 flex-col gap-1.5 text-sc-sm wrap-anywhere @min-[30rem]:text-sc-md">
										{slide.title && (
											<h3 className="text-sc-lg font-semibold whitespace-pre-wrap @min-[30rem]:text-sc-xl">
												{slide.title}
											</h3>
										)}
										{body}
									</div>
								)}
								{hasImages && (
									<div className="flex min-w-0 flex-wrap items-center justify-center gap-2">
										{slide.cover && (
											<DocumentImage cover alt={t("fileViewer.slideCover")} image={slide.cover} />
										)}
										{slide.images.map((image, i) => (
											<DocumentImage
												alt={t("fileViewer.slideImage", { slide: slide.number, index: i + 1 })}
												key={i}
												image={image}
												slide
											/>
										))}
									</div>
								)}
								{!hasText && !hasImages && (
									<p className="text-center text-sc-sm text-(--sc-text-muted)">{t("fileViewer.slideEmpty")}</p>
								)}
							</div>
						</div>
					</div>
				</Card>
				{slide.skippedImages > 0 && (
					<p className="mt-1 text-sc-xs text-(--sc-text-muted)">
						{t("fileViewer.slideImagesSkipped", { count: slide.skippedImages })}
					</p>
				)}
				{slide.notes.length > 0 && <SpeakerNotes notes={slide.notes} />}
			</article>
		</li>
	);
}

function SlidesView({ slides }: { slides: Slide[] }) {
	const t = useT();
	const list = useRef<HTMLOListElement>(null);
	if (!slides.length) return <ViewerEmpty>{t("fileViewer.presentationEmpty")}</ViewerEmpty>;
	const jump = t("fileViewer.slideJump");
	return (
		<div className="flex h-full min-h-0 flex-col" data-viewer="pptx">
			<ViewerToolbar>
				{slides.length >= 5 && (
					<div className="min-w-0 max-w-full flex-1">
						<Select
							aria-label={jump}
							controlSize="sm"
							value=""
							onChange={event => {
								const target = list.current?.children[Number(event.target.value) - 1];
								target?.scrollIntoView({ block: "start" });
							}}
						>
							<option value="" disabled>
								{jump}
							</option>
							{slides.map(slide => (
								<option key={slide.number} value={slide.number}>
									{[t("fileViewer.slide", { number: slide.number }), slide.title].filter(Boolean).join(" · ")}
								</option>
							))}
						</Select>
					</div>
				)}
				<span className="ms-auto px-1 text-sc-xs text-(--sc-text-muted) tabular-nums" data-slides-simplified>
					{t("fileViewer.slideCount", { count: slides.length })}
				</span>
			</ViewerToolbar>
			<div className="min-h-0 flex-1 overflow-auto scroll-pt-3 p-3">
				<ol className="mx-auto flex max-w-5xl flex-col gap-3" ref={list}>
					{slides.map(slide => (
						<SlideCard key={slide.number} slide={slide} />
					))}
				</ol>
			</div>
		</div>
	);
}

export const PptxView = ({ path, tabId }: OfficeViewProps) => (
	<ParsedBinaryFile path={path} tabId={tabId} parse={loadSlides}>
		{slides => <SlidesView slides={slides} />}
	</ParsedBinaryFile>
);
