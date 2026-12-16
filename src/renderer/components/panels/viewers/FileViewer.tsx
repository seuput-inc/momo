/**
 * Files drawer viewer: picks the view for a path (file-kind.ts) and relays
 * the size/MIME the view's read returned to the drawer header. A plugin editor
 * approved for the file's type opens it in its sandboxed frame unless the
 * person chose Momo's own view.
 */
import {
	Box,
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
import { ArchiveView } from "./ArchiveView";
import { detailViewerKind, type FileIconKind, fileIconKind } from "./file-kind";
import { HexView } from "./HexView";
import { HwpxView } from "./HwpxView";
import { AvView, ImageView } from "./MediaViews";
import { Model3DFileView } from "./Model3DFileView";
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

type DetailKind = ReturnType<typeof detailViewerKind>;

const VIEW_COMPONENTS: Record<Exclude<DetailKind, "audio" | "video" | "office">, ComponentType<ViewProps>> = {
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
	hwpx: HwpxView,
	model3d: Model3DFileView,
	archive: ArchiveView,
	binary: HexView,
};

function renderView(kind: DetailKind, props: ViewProps): ReactNode {
	if (kind === "audio" || kind === "video") return <AvView kind={kind} path={props.path} tabId={props.tabId} />;
	if (kind === "office") return <HexView office path={props.path} tabId={props.tabId} />;
	const View = VIEW_COMPONENTS[kind];
	return <View {...props} />;
}

export function FileViewer({ path, tabId, line, onInfo }: ViewProps & { onInfo: (info: FileInfo) => void }) {
	const kind = detailViewerKind(path);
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
		const body = (
			<div className="h-full min-h-0" data-viewer-kind={kind} key={revision}>
				{renderView(kind, { path, tabId, line })}
			</div>
		);
		// The 3D camera owns pinch gestures. Other files start unzoomed on a path change.
		const view =
			kind === "model3d" ? (
				body
			) : (
				<PinchZoomArea className="h-full" key={path}>
					{body}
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
	model3d: Box,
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
