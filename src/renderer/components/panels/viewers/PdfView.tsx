/**
 * PDF through pdf.js (lazy chunk, own worker): pages on canvas, each painted
 * only while near the viewport and released when it scrolls far away. Zoom is
 * relative to fitting the panel width; above 100% the page scrolls horizontally.
 */
import type { PDFDocumentLoadingTask, PDFDocumentProxy, RenderTask } from "pdfjs-dist/legacy/build/pdf.mjs";
import { type RefObject, useEffect, useRef, useState } from "react";
import { type InlineFailure, inlineFailure } from "../../../lib/error-detail";
import { useT } from "../../../lib/i18n";
import { BinaryFileFrame, useFitZoom, ViewerToolbar, viewerStatusFallback, ZoomControls } from "./viewer-chrome";

/** Horizontal breathing room around a fitted page (px). */
const PAGE_GUTTER = 24;
/** Pages within this margin of the viewport paint ahead of the scroll. */
const PRERENDER_MARGIN = "100% 0px";

type PageSize = { width: number; height: number };
type PdfPhase =
	| { status: "loading" }
	| { status: "error"; failure: InlineFailure }
	| { status: "ready"; doc: PDFDocumentProxy; firstPage: PageSize };

export function PdfView({ path, tabId }: { path: string; tabId: string | undefined }) {
	return (
		<BinaryFileFrame path={path} tabId={tabId}>
			{data => <PdfDocumentView data={data} />}
		</BinaryFileFrame>
	);
}

function PdfDocumentView({ data }: { data: Uint8Array }) {
	const t = useT();
	const [phase, setPhase] = useState<PdfPhase>({ status: "loading" });
	const zoom = useFitZoom(phase.status === "ready" ? phase.firstPage.width : 0, PAGE_GUTTER);

	useEffect(() => {
		let cancelled = false;
		let task: PDFDocumentLoadingTask | null = null;
		setPhase({ status: "loading" });
		void (async () => {
			try {
				// Lazy chunk: pdf.js (~1 MB plus its worker) loads only when a PDF opens, like loadHljs.
				const { getDocument } = await import("./pdf-runtime");
				if (cancelled) return;
				task = getDocument({ data });
				const doc = await task.promise;
				const viewport = (await doc.getPage(1)).getViewport({ scale: 1 });
				if (!cancelled)
					setPhase({ status: "ready", doc, firstPage: { width: viewport.width, height: viewport.height } });
			} catch (error) {
				if (!cancelled) setPhase({ status: "error", failure: inlineFailure(error, t("fileViewer.pdfFailed")) });
			}
		})();
		return () => {
			cancelled = true;
			void task?.destroy();
		};
	}, [data, t]);

	return (
		<div className="flex h-full min-h-0 flex-col" data-viewer="pdf">
			<ViewerToolbar>
				<ZoomControls index={zoom.zoomIndex} onChange={zoom.setZoomIndex} />
				{phase.status === "ready" && (
					<span className="ms-auto pe-1 text-sc-xs text-(--sc-text-muted) tabular-nums">
						{t("fileViewer.pdfPages", { count: phase.doc.numPages })}
					</span>
				)}
			</ViewerToolbar>
			<div className="min-h-0 flex-1 overflow-auto" ref={zoom.scrollRef}>
				{phase.status !== "ready" ? (
					viewerStatusFallback(phase)
				) : (
					<div
						className="flex w-max min-w-full flex-col items-center gap-3 py-3"
						style={{ paddingInline: PAGE_GUTTER }}
					>
						{Array.from({ length: phase.doc.numPages }, (_, i) => (
							<PdfPage
								doc={phase.doc}
								estimate={phase.firstPage}
								key={i + 1}
								pageNumber={i + 1}
								root={zoom.scrollRef}
								scale={zoom.scale}
							/>
						))}
					</div>
				)}
			</div>
		</div>
	);
}

function PdfPage(p: {
	doc: PDFDocumentProxy;
	pageNumber: number;
	scale: number;
	estimate: PageSize;
	root: RefObject<HTMLDivElement | null>;
}) {
	const t = useT();
	const frameRef = useRef<HTMLDivElement>(null);
	const canvasRef = useRef<HTMLCanvasElement>(null);
	const [size, setSize] = useState<PageSize | null>(null);
	const [nearViewport, setNearViewport] = useState(() => typeof IntersectionObserver === "undefined");

	useEffect(() => {
		const element = frameRef.current;
		if (!element || typeof IntersectionObserver === "undefined") return;
		const observer = new IntersectionObserver(entries => setNearViewport(entries.some(e => e.isIntersecting)), {
			root: p.root.current,
			rootMargin: PRERENDER_MARGIN,
		});
		observer.observe(element);
		return () => observer.disconnect();
	}, [p.root]);

	useEffect(() => {
		const canvas = canvasRef.current;
		if (!canvas) return;
		if (!nearViewport) {
			// Far from view: drop the bitmap; the frame keeps the page's size.
			canvas.width = 0;
			canvas.height = 0;
			return;
		}
		let cancelled = false;
		let task: RenderTask | null = null;
		void (async () => {
			try {
				const page = await p.doc.getPage(p.pageNumber);
				if (cancelled) return;
				const natural = page.getViewport({ scale: 1 });
				setSize({ width: natural.width, height: natural.height });
				const viewport = page.getViewport({ scale: p.scale * (window.devicePixelRatio || 1) });
				canvas.width = Math.floor(viewport.width);
				canvas.height = Math.floor(viewport.height);
				task = page.render({ canvas, viewport });
				await task.promise;
			} catch {
				// Cancelled by a newer scale or by scrolling away; the next pass repaints.
			}
		})();
		return () => {
			cancelled = true;
			task?.cancel();
		};
	}, [p.doc, p.pageNumber, p.scale, nearViewport]);

	const page = size ?? p.estimate;
	return (
		<div
			aria-label={t("fileViewer.pdfPage", { page: p.pageNumber })}
			className="relative shrink-0 bg-white shadow-(--sc-shadow-sm)"
			data-pdf-page={p.pageNumber}
			ref={frameRef}
			role="img"
			style={{ width: Math.round(page.width * p.scale), height: Math.round(page.height * p.scale) }}
		>
			<canvas className="block h-full w-full" ref={canvasRef} />
		</div>
	);
}
