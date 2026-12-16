/**
 * Extension → viewer dispatch for the Files drawer. The extension picks the
 * viewer; content can still demote a text kind to the hex view (`fs.read`
 * reports a NUL byte as `binary`). Pure functions so tests and the tree's
 * icons share one table.
 */

import { MODEL3D_FORMATS } from "../../../../../resources/gui-bridge/modes/a2ui-model3d-contracts";

export type ViewerKind =
	| "markdown"
	| "code"
	| "image"
	| "pdf"
	| "audio"
	| "video"
	| "csv"
	| "json"
	| "html"
	| "notebook"
	| "mermaid"
	| "docx"
	| "xlsx"
	| "pptx"
	| "hwpx"
	| "model3d"
	| "office"
	| "binary";

/** Icon family for the file tree (lucide glyph chosen in FileIcon). */
export type FileIconKind =
	| "code"
	| "text"
	| "markdown"
	| "image"
	| "video"
	| "audio"
	| "pdf"
	| "model3d"
	| "archive"
	| "table"
	| "json"
	| "file";

function expandGroups<T extends string>(groups: Partial<Record<T, string>>): Readonly<Record<string, T>> {
	const map: Record<string, T> = Object.create(null);
	for (const [kind, list] of Object.entries(groups) as [T, string | undefined][]) {
		if (!list) continue;
		for (const ext of list.split(" ")) map[ext] = kind;
	}
	return map;
}

const ZIP_EXTS = ["zip", "jar", "war"];
const ARCHIVE_EXTS = `${ZIP_EXTS.join(" ")} gz tgz tar 7z rar bz2 xz zst dmg iso`;

/** Extensions with a dedicated viewer; anything absent is read as text (`code`). */
const KIND_BY_EXT = expandGroups<ViewerKind>({
	markdown: "md mdx markdown",
	image: "png jpg jpeg gif webp avif bmp ico svg",
	pdf: "pdf",
	audio: "mp3 wav ogg oga opus flac aac m4a",
	video: "mp4 m4v mov webm mkv ogv",
	csv: "csv tsv",
	json: "json jsonl ndjson geojson webmanifest",
	html: "html htm xhtml",
	notebook: "ipynb",
	mermaid: "mmd mermaid",
	docx: "docx",
	xlsx: "xlsx",
	pptx: "pptx",
	hwpx: "hwpx",
	model3d: MODEL3D_FORMATS.join(" "),
	// Office formats without an in-app reader (binary or OpenDocument/iWork): the fallback card.
	office: "doc xls ppt odt ods odp key pages numbers",
	// Known non-text formats skip the text read and go straight to the hex view.
	binary: `${ARCHIVE_EXTS} bin dat exe dll so dylib o a lib class pyc wasm sqlite sqlite3 db woff woff2 ttf otf eot pkg msi deb rpm apk ipa psd sketch fig heic tif tiff`,
});

/** Icon overrides that the viewer kind alone doesn't decide. */
const ICON_BY_EXT = expandGroups<FileIconKind>({
	archive: ARCHIVE_EXTS,
	table: "xlsx xls ods numbers",
	text: "txt log text rst adoc env ini cfg conf lock",
});

const ICON_BY_KIND = expandGroups<FileIconKind>({
	code: "code html notebook mermaid",
	table: "csv xlsx",
	markdown: "markdown",
	image: "image",
	pdf: "pdf",
	audio: "audio",
	video: "video",
	json: "json",
	text: "docx hwpx",
	model3d: "model3d",
});

/** Lowercased extension without the dot; "" when the name has none (dotfiles count as none). */
export function fileExtension(path: string): string {
	const name = path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
	const dot = name.lastIndexOf(".");
	return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

export function viewerKind(path: string): ViewerKind {
	return KIND_BY_EXT[fileExtension(path)] ?? "code";
}

/** Chat treats archives as binary file links. Only the detailed viewer opens the ZIP directory. */
export function detailViewerKind(path: string): ViewerKind | "archive" {
	return ZIP_EXTS.includes(fileExtension(path)) ? "archive" : viewerKind(path);
}

export function fileIconKind(path: string): FileIconKind {
	const ext = fileExtension(path);
	if (ext === "") return "text";
	return ICON_BY_EXT[ext] ?? ICON_BY_KIND[viewerKind(path)] ?? "file";
}
