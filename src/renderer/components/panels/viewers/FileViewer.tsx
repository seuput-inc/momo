/**
 * Files drawer viewer: picks the view for a path (file-kind.ts) and relays
 * the size/MIME the view's read returned to the drawer header. Every view
 * ends in content, an error, or a too-large card.
 *
 * A plugin editor the person approved for the file's type (`stores/plugin-ui.ts`) opens it instead, in its sandboxed
 * frame (a chunk of its own, `plugins/PluginEditorFrame.tsx`), unless the person chose Momo's own view for the file.
 * The moment the listing stops approving it (declined, an update held, the plugin turned off or removed), the file
 * shows Momo's own view and what the editor had not saved is offered for Save or Discard.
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
import { type ReactNode, Suspense, useState } from "react";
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

export function FileViewer({
	path,
	tabId,
	line,
	onInfo,
}: {
	path: string;
	tabId: string | undefined;
	/** 1-based line text views scroll to and mark (a `path:line` link). */
	line?: number;
	/** Must be stable (views report from effects). */
	onInfo: (info: FileInfo) => void;
}) {
	const kind = viewerKind(path);
	const rpc = useTabRpc();
	const editor = usePluginEditor(rpc, tabId ?? "active", path);
	const builtIn = usePluginUiStore(state => state.builtIn[path] === true);
	const draft = usePluginUiStore(state => state.drafts[pluginDraftKey(tabId, path)]);
	// Bumped when the notice saved a plugin editor's text: the view reads the file again.
	const [revision, setRevision] = useState(0);
	if (editor && !builtIn) {
		return (
			<FileInfoContext.Provider value={onInfo}>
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
			</FileInfoContext.Provider>
		);
	}
	const views: Record<ViewerKind, ReactNode> = {
		markdown: <MarkdownFileView line={line} path={path} tabId={tabId} />,
		code: <CodeFileView line={line} path={path} tabId={tabId} />,
		image: <ImageView path={path} tabId={tabId} />,
		pdf: <PdfView path={path} tabId={tabId} />,
		audio: <AvView kind="audio" path={path} tabId={tabId} />,
		video: <AvView kind="video" path={path} tabId={tabId} />,
		csv: <CsvFileView path={path} tabId={tabId} />,
		json: <JsonFileView line={line} path={path} tabId={tabId} />,
		html: <HtmlFileView line={line} path={path} tabId={tabId} />,
		notebook: <NotebookFileView path={path} tabId={tabId} />,
		mermaid: <MermaidFileView line={line} path={path} tabId={tabId} />,
		docx: <DocxView path={path} tabId={tabId} />,
		xlsx: <XlsxView path={path} tabId={tabId} />,
		pptx: <PptxView path={path} tabId={tabId} />,
		office: <HexView office path={path} tabId={tabId} />,
		binary: <HexView path={path} tabId={tabId} />,
	};
	const view = (
		// A new file starts unzoomed: the key remounts the area with it.
		<PinchZoomArea className="h-full" key={path}>
			<div className="h-full min-h-0" data-viewer-kind={kind} key={revision}>
				{views[kind]}
			</div>
		</PinchZoomArea>
	);
	return (
		<FileInfoContext.Provider value={onInfo}>
			{draft || editor ? (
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
			)}
		</FileInfoContext.Provider>
	);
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
