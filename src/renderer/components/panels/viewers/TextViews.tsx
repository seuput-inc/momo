/**
 * Viewers fed by `fs.read`: code/text, Markdown, JSON, CSV/TSV, HTML, Mermaid
 * and Jupyter notebooks. TextFileFrame owns the read and its end states; a NUL
 * byte in the content hands the file to the hex view instead. A `line` opens
 * documents on their source and marks that line; rendered/source is otherwise
 * remembered per path (stores/ui).
 */
import { ListTree } from "lucide-react";
import { type ReactNode, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { AnsiText } from "../../../lib/ansi";
import { languageFromPath } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer, useMarkdownReady } from "../../../lib/markdown";
import { useUiStore } from "../../../stores/ui";
import { CodeBlock } from "../../chat/CodeBlock";
import { FigureModeToggle } from "../../chat/Figure";
import { MermaidBlock } from "../../chat/MermaidBlock";
import { IconButton, ListRow } from "../../common";
import { FileSelectionActions } from "../notes/FileSelection";
import { CodeView, useBlameToggle, useWrapToggle } from "./CodeView";
import { parseDelimited } from "./delimited";
import { fileExtension } from "./file-kind";
import { HexView } from "./HexView";
import { NotebookOutputs } from "./NotebookOutputs";
import { parseNotebook, prettyJson } from "./parse";
import { TEXT_FULL_BYTES, useTextFile } from "./use-file-read";
import {
	DataTable,
	OpenInPreviewButton,
	TruncatedNote,
	useReportStateInfo,
	ViewerEmpty,
	ViewerToolbar,
	viewerStatusFallback,
} from "./viewer-chrome";

/** Table rows rendered before the "showing the first N rows" note. */
export const TABLE_ROW_CAP = 2000;

interface TextViewProps {
	path: string;
	tabId: string | undefined;
	/** 1-based line to open at (a `path:line` link). */
	line?: number;
}

function TextFileFrame<T = string>(
	p: TextViewProps & {
		toolbar?: ReactNode;
		parse?: (content: string) => T;
		render: (parsed: T, content: string) => ReactNode;
		notes?: { markdown: boolean };
	},
) {
	const { state, loadMore } = useTextFile(p.path, p.tabId);
	const scrollRef = useRef<HTMLDivElement>(null);
	useReportStateInfo(state);
	const content = state.status === "ready" ? state.content : null;
	const parsed = useMemo(() => (content !== null && p.parse ? p.parse(content) : (content as T)), [content, p.parse]);
	if (state.status === "binary") return <HexView path={p.path} tabId={p.tabId} />;
	if (state.status !== "ready") return viewerStatusFallback(state);
	return (
		<div className="flex h-full min-h-0 flex-col">
			{p.toolbar}
			<div className="min-h-0 flex-1 overflow-auto" data-viewer-scroll ref={scrollRef}>
				{p.render(parsed, state.content)}
			</div>
			<FileSelectionActions notes={p.notes} path={p.path} rootRef={scrollRef} />
			{state.truncated && (
				<TruncatedNote
					canLoadMore={state.maxBytes < TEXT_FULL_BYTES}
					loadingMore={state.loadingMore}
					onLoadMore={loadMore}
					shownBytes={state.maxBytes}
					size={state.size}
				/>
			)}
		</div>
	);
}

const InvalidFallback = (p: { dataAttr: string; message: string; code: string; language: string; wrap: boolean }) => (
	<>
		<p className="px-3 pt-2 text-sc-xs text-(--sc-text-muted)" {...{ [p.dataAttr]: "" }}>
			{p.message}
		</p>
		<CodeView code={p.code} language={p.language} wrap={p.wrap} />
	</>
);

export function CodeFileView({ path, tabId, line }: TextViewProps) {
	const { wrap, toggle } = useWrapToggle();
	const blame = useBlameToggle(path);
	const log = fileExtension(path) === "log";
	return (
		<TextFileFrame
			notes={log ? undefined : { markdown: false }}
			path={path}
			render={content =>
				// A captured terminal log carries SGR colour escapes: paint them instead of showing ESC bytes.
				log && !line && content.includes("\u001b[") ? (
					<pre
						className={`m-0 p-3 font-mono text-sc-sm leading-(--sc-leading-normal) text-(--sc-text) ${wrap ? "whitespace-pre-wrap [overflow-wrap:anywhere]" : "w-max min-w-full whitespace-pre"}`}
						data-ansi-log
					>
						<AnsiText text={content} />
					</pre>
				) : (
					<CodeView
						blame={blame.blame}
						code={content}
						language={languageFromPath(path)}
						targetLine={line}
						wrap={wrap}
					/>
				)
			}
			tabId={tabId}
			toolbar={
				<ViewerToolbar>
					{toggle}
					{blame.toggle}
				</ViewerToolbar>
			}
		/>
	);
}

type DocumentMode = "rendered" | "source";

/** Source when a line is targeted, else the path's remembered mode (rendered by default). */
function useDocumentMode(path: string, line: number | undefined): [DocumentMode, (mode: DocumentMode) => void] {
	const [mode, setLocalMode] = useState<DocumentMode>(() =>
		line ? "source" : (useUiStore.getState().fileViewModes.get(path) ?? "rendered"),
	);
	useEffect(() => {
		if (line) setLocalMode("source");
	}, [line]);
	return [
		mode,
		next => {
			setLocalMode(next);
			useUiStore.getState().setFileViewMode(path, next);
		},
	];
}

/** Rendered Markdown with an optional heading outline read from the rendered ids (GitHub slugs). */
function MarkdownBody({ content, outline }: { content: string; outline: boolean }) {
	const t = useT();
	const ref = useRef<HTMLDivElement>(null);
	const ready = useMarkdownReady();
	const [headings, setHeadings] = useState<Array<{ id: string; text: string; level: number }>>([]);
	useLayoutEffect(() => {
		const body = ref.current;
		if (!outline || !ready || !body) return;
		const readHeadings = () => {
			const nodes = body.querySelectorAll<HTMLElement>("h1[id], h2[id], h3[id], h4[id], h5[id], h6[id]");
			const next = Array.from(nodes, h => ({
				id: h.id,
				text: h.textContent ?? "",
				level: Number(h.tagName.slice(1)),
			}));
			// Skip a render when only a code block or diagram changed.
			setHeadings(current =>
				current.length === next.length &&
				current.every((h, i) => h.id === next[i]?.id && h.text === next[i]?.text && h.level === next[i]?.level)
					? current
					: next,
			);
		};
		readHeadings();
		// The optional HTML pass can add headings after the initial Markdown commit. Keep the outline
		// in sync with the rendered ids and titles, including when the file is re-read or emptied.
		const observer = new MutationObserver(readHeadings);
		observer.observe(body, { subtree: true, childList: true, characterData: true, attributeFilter: ["id"] });
		return () => observer.disconnect();
	}, [outline, ready]);
	return (
		<>
			{outline && ready && (
				<nav
					aria-label={t("fileViewer.outline")}
					className="max-h-48 overflow-y-auto border-b border-(--sc-line) px-2 py-1.5"
					data-markdown-outline
				>
					{headings.length === 0 ? (
						<p className="px-1.5 py-1 text-sc-xs text-(--sc-text-muted)">{t("fileViewer.outlineEmpty")}</p>
					) : (
						<ul className="m-0 list-none p-0">
							{headings.map(h => (
								<li key={h.id}>
									<ListRow
										onClick={() =>
											Array.from(ref.current?.querySelectorAll<HTMLElement>("[id]") ?? [])
												.find(el => el.id === h.id)
												?.scrollIntoView?.({ block: "start" })
										}
										rowProps={{ style: { paddingInlineStart: `${0.5 + (h.level - 1) * 0.75}rem` } }}
										size="sm"
										title={h.text}
										titleText={h.text}
									/>
								</li>
							))}
						</ul>
					)}
				</nav>
			)}
			<div className="p-4 text-sc-md text-(--sc-text)" data-markdown-rendered ref={ref}>
				<MarkdownRenderer content={content} />
			</div>
		</>
	);
}

function DualModeFileView(
	p: TextViewProps & {
		language: string;
		notes?: { markdown: boolean };
		renderedToolbar?: ReactNode;
		extraToolbar?: ReactNode;
		renderPreview: (content: string) => ReactNode;
	},
) {
	const t = useT();
	const [mode, setMode] = useDocumentMode(p.path, p.line);
	const { wrap, toggle } = useWrapToggle();
	return (
		<TextFileFrame
			notes={p.notes}
			path={p.path}
			render={content =>
				mode === "rendered" ? (
					p.renderPreview(content)
				) : (
					<CodeView code={content} language={p.language} targetLine={p.line} wrap={wrap} />
				)
			}
			tabId={p.tabId}
			toolbar={
				<ViewerToolbar>
					<FigureModeToggle
						codeLabel={t("fileViewer.source")}
						groupLabel={t("fileViewer.mode")}
						mode={mode === "source" ? "code" : "preview"}
						onChange={next => setMode(next === "code" ? "source" : "rendered")}
						previewLabel={t("fileViewer.rendered")}
					/>
					{mode === "source" ? toggle : p.renderedToolbar}
					{p.extraToolbar}
				</ViewerToolbar>
			}
		/>
	);
}

export function MarkdownFileView(props: TextViewProps) {
	const t = useT();
	const [outline, setOutline] = useState(false);
	return (
		<DualModeFileView
			{...props}
			language="markdown"
			notes={{ markdown: true }}
			renderPreview={content => <MarkdownBody content={content} outline={outline} />}
			renderedToolbar={
				<IconButton
					icon={<ListTree />}
					label={t("fileViewer.outline")}
					onClick={() => setOutline(v => !v)}
					pressed={outline}
					size="sm"
				/>
			}
		/>
	);
}

export function HtmlFileView(props: TextViewProps) {
	const t = useT();
	return (
		<DualModeFileView
			{...props}
			extraToolbar={<OpenInPreviewButton path={props.path} tabId={props.tabId} />}
			language="xml"
			renderPreview={content => (
				// Empty sandbox: no scripts, same-origin, forms, popups or top navigation.
				<iframe
					className="block h-full min-h-80 w-full border-0 bg-white"
					data-html-rendered
					sandbox=""
					srcDoc={content}
					title={t("fileViewer.htmlFrame", { name: props.path })}
				/>
			)}
		/>
	);
}

/** .mmd/.mermaid: the figure's own header holds the Rendered/Source switch, remembered per path. */
export function MermaidFileView({ path, tabId, line }: TextViewProps) {
	const [mode, setMode] = useDocumentMode(path, line);
	return (
		<TextFileFrame
			path={path}
			render={content => (
				<div className="p-3" data-mermaid-rendered>
					<MermaidBlock
						code={content}
						codeView={<CodeView code={content} language="plaintext" targetLine={line} wrap={false} />}
						mode={mode === "source" ? "code" : "preview"}
						onModeChange={next => setMode(next === "code" ? "source" : "rendered")}
					/>
				</div>
			)}
			tabId={tabId}
		/>
	);
}

const prettyJsonSingle = (content: string) => prettyJson(content, false);
const prettyJsonLines = (content: string) => prettyJson(content, true);

export function JsonFileView({ path, tabId, line }: TextViewProps) {
	const t = useT();
	const { wrap, toggle } = useWrapToggle();
	const ext = fileExtension(path);
	// A targeted line refers to the file as written, so it skips pretty-printing.
	const parse = line ? undefined : ext === "jsonl" || ext === "ndjson" ? prettyJsonLines : prettyJsonSingle;
	return (
		<TextFileFrame
			parse={parse}
			path={path}
			render={(pretty, content) =>
				line || pretty !== null ? (
					<CodeView code={line ? content : (pretty ?? content)} language="json" targetLine={line} wrap={wrap} />
				) : (
					<InvalidFallback
						code={content}
						dataAttr="data-json-invalid"
						language="plaintext"
						message={t("fileViewer.jsonInvalid")}
						wrap={wrap}
					/>
				)
			}
			tabId={tabId}
			toolbar={<ViewerToolbar>{toggle}</ViewerToolbar>}
		/>
	);
}

const parseCsv = (content: string) => parseDelimited(content, ",", TABLE_ROW_CAP + 1);
const parseTsv = (content: string) => parseDelimited(content, "\t", TABLE_ROW_CAP + 1);

export function CsvFileView({ path, tabId }: TextViewProps) {
	const t = useT();
	return (
		<TextFileFrame
			parse={fileExtension(path) === "tsv" ? parseTsv : parseCsv}
			path={path}
			render={table => {
				const [header, ...body] = table.rows;
				if (!header) return <ViewerEmpty>{t("fileViewer.tableEmpty")}</ViewerEmpty>;
				return (
					<DataTable
						cellText={(row, c) => row[c]}
						clippedNote={table.clipped ? t("fileViewer.tableClipped", { rows: TABLE_ROW_CAP }) : null}
						columns={Math.max(header.length, ...body.map(row => row.length))}
						dataAttr="data-table-view"
						header={c => header[c] ?? ""}
						mono
						rows={body}
						stickyBg="bg-(--sc-surface-elevated)"
					/>
				);
			}}
			tabId={tabId}
		/>
	);
}

export function NotebookFileView({ path, tabId }: TextViewProps) {
	const t = useT();
	return (
		<TextFileFrame
			parse={parseNotebook}
			path={path}
			render={(notebook, content) => {
				if (!notebook) {
					return (
						<InvalidFallback
							code={content}
							dataAttr="data-notebook-invalid"
							language="json"
							message={t("fileViewer.notebookInvalid")}
							wrap={false}
						/>
					);
				}
				if (notebook.cells.length === 0) return <ViewerEmpty>{t("fileViewer.notebookEmpty")}</ViewerEmpty>;
				return (
					<div className="flex flex-col gap-3 p-3" data-notebook-view>
						{notebook.cells.map((cell, index) =>
							cell.kind === "markdown" ? (
								<div className="px-1 text-sc-md text-(--sc-text)" data-cell="markdown" key={index}>
									<MarkdownRenderer content={cell.source} />
								</div>
							) : cell.kind === "code" ? (
								<div className="flex min-w-0 flex-col gap-1.5" data-cell="code" key={index}>
									<span className="font-mono text-sc-xs text-(--sc-text-muted)">{`In [${cell.executionCount ?? " "}]`}</span>
									<CodeBlock code={cell.source} language={notebook.language} showLanguage={false} />
									<NotebookOutputs cell={index + 1} outputs={cell.outputs} />
								</div>
							) : (
								<pre
									className="overflow-x-auto px-1 font-mono text-sc-sm whitespace-pre-wrap break-words text-(--sc-text-muted)"
									data-cell="raw"
									key={index}
								>
									{cell.source}
								</pre>
							),
						)}
					</div>
				);
			}}
			tabId={tabId}
		/>
	);
}
