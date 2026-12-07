/**
 * Files drawer viewer: picks the view for a path (file-kind.ts) and relays
 * the size/MIME the view's read returned to the drawer header. A plugin editor
 * approved for the file's type opens it in its sandboxed frame unless the
 * person chose Momo's own view.
 */
import {
	File,
	FileArchive,
	FileAudio,
	FileBadge,
	FileCode,
	FileImage,
	FileJson,
	FileSpreadsheet,
	FileText,
	FileType,
	FileVideo,
} from "lucide-react";
import { type ComponentType, type ReactNode, Suspense, useState } from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { useTabRpc } from "../../../lib/tab-rpc";
import { pluginDraftKey, usePluginEditor, usePluginUiStore } from "../../../stores/plugin-ui";
import { PinchZoomArea } from "../../common";
import { PluginDraftNotice, PluginEditorChoice } from "../../plugins/PluginEditorChrome";
import { type FileIconKind, fileIconKind, type ViewerKind, viewerKind } from "./file-kind";
import { HexView } from "./HexView";
import { AvView, ImageView } from "./MediaViews";
import { DocxView, PptxView, XlsxView } from "./OfficeViews";
import { PdfView } from "./PdfView";
import {
	CodeFileView,
	CsvFileView,
	HtmlFileView,
	JsonFileView,
	MarkdownFileView,
	MermaidFileView,
	NotebookFileView,
} from "./TextViews";
import { type FileInfo, FileInfoContext, ViewerLoading } from "./viewer-chrome";

const PluginEditorFrame = lazyChunk(() => import("../../plugins/PluginEditorFrame"));

type ViewProps = { path: string; tabId: string | undefined; line?: number };

const VIEW_COMPONENTS: Partial<Record<ViewerKind, ComponentType<ViewProps>>> = {
	markdown: MarkdownFileView,
	code: CodeFileView,
	image: ImageView,
	pdf: PdfView,
	csv: CsvFileView,
	json: JsonFileView,
	html: HtmlFileView,
	notebook: NotebookFileView,
	mermaid: MermaidFileView,
	docx: DocxView,
	xlsx: XlsxView,
	pptx: PptxView,
	binary: HexView,
};

function renderView(kind: ViewerKind, props: ViewProps): ReactNode {
	if (kind === "audio" || kind === "video") return <AvView kind={kind} path={props.path} tabId={props.tabId} />;
	if (kind === "office") return <HexView office path={props.path} tabId={props.tabId} />;
	const View = VIEW_COMPONENTS[kind] ?? HexView;
	return <View {...props} />;
}

export function FileViewer({ path, tabId, line, onInfo }: ViewProps & { onInfo: (info: FileInfo) => void }) {
	const kind = viewerKind(path);
	const rpc = useTabRpc();
	const editor = usePluginEditor(rpc, tabId ?? "active", path);
	const builtIn = usePluginUiStore(state => state.builtIn[path] === true);
	const draft = usePluginUiStore(state => state.drafts[pluginDraftKey(tabId, path)]);
	const [revision, setRevision] = useState(0);

	let content: ReactNode;
	if (editor && !builtIn) {
		content = (
			<div className="h-full min-h-0" data-viewer-kind="plugin">
				<Suspense fallback={<ViewerLoading />}>
					<PluginEditorFrame
						contribution={editor}
						key={`${editor.plugin}:${editor.id}:${path}`}
						path={path}
						tabId={tabId}
					/>
				</Suspense>
			</div>
		);
	} else {
		// A new file starts unzoomed: the key remounts the area with it.
		const view = (
			<PinchZoomArea className="h-full" key={path}>
				<div className="h-full min-h-0" data-viewer-kind={kind} key={revision}>
					{renderView(kind, { path, tabId, line })}
				</div>
			</PinchZoomArea>
		);
		content =
			draft || editor ? (
				<div className="flex h-full min-h-0 flex-col">
					<div className="flex shrink-0 flex-col gap-2 px-3 pt-2" data-plugin-fallback="">
						{draft && (
							<PluginDraftNotice
								draft={draft}
								onSaved={() => setRevision(n => n + 1)}
								path={path}
								tabId={tabId}
							/>
						)}
						{editor && <PluginEditorChoice contribution={editor} path={path} />}
					</div>
					<div className="min-h-0 flex-1">{view}</div>
				</div>
			) : (
				view
			);
	}
	return <FileInfoContext.Provider value={onInfo}>{content}</FileInfoContext.Provider>;
}

const ICONS: Record<FileIconKind, typeof File> = {
	code: FileCode,
	text: FileText,
	markdown: FileType,
	image: FileImage,
	video: FileVideo,
	audio: FileAudio,
	pdf: FileBadge,
	archive: FileArchive,
	table: FileSpreadsheet,
	json: FileJson,
	file: File,
};

/** Type-aware tree glyph for a file path. */
export function FileIcon({ path, size, className }: { path: string; size?: number; className?: string }) {
	const kind = fileIconKind(path);
	const Icon = ICONS[kind];
	return <Icon className={className} data-file-icon={kind} size={size} />;
}
