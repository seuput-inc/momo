/**
 * Classify explicit Markdown embeds and resolve inline file links. Stock tools
 * return audio and video by path (read, write, tts and browser recordings).
 * Players use the Files viewer's media source.
 */
import { resultDetails, resultText } from "../../../lib/format";
import { asRecord } from "../../../lib/wire-value";
import { viewerKind } from "../../panels/viewers/file-kind";

export type ChatMediaKind = "video" | "audio";
/**
 * Files the chat shows as a card (FileCard.tsx) without playing: a picture,
 * a PDF's first page, a page in a sandbox, a document (Word, Excel,
 * PowerPoint, CSV/TSV and other Office files), a 3D model in its viewer, and
 * known binary files such as archives, installers and databases (`file`).
 */
export type ChatFileKind = "image" | "pdf" | "html" | "document" | "model3d" | "file";
export type ChatReferenceKind = ChatMediaKind | ChatFileKind;

/** What a tool result shows in place: a player, or a 3D model's viewer. */
export type ToolMediaKind = ChatMediaKind | "model3d";

/** `video`/`audio` by the Files viewer's own extension table, else null. */
export function chatMediaKind(path: string): ChatMediaKind | null {
	const kind = viewerKind(path);
	return kind === "video" || kind === "audio" ? kind : null;
}

/**
 * Media, pictures (SVG included), PDFs, pages, documents, 3D models and other non-text files (archives,
 * installers, databases) by the Files viewer's extension table; a text or source file is none:
 * a reply names those to point at code, and they stay links in its text.
 */
export function chatReferenceKind(path: string): ChatReferenceKind | null {
	const kind = viewerKind(path);
	if (kind === "docx" || kind === "xlsx" || kind === "pptx" || kind === "csv" || kind === "office") return "document";
	if (kind === "binary") return "file";
	return kind === "video" ||
		kind === "audio" ||
		kind === "image" ||
		kind === "pdf" ||
		kind === "html" ||
		kind === "model3d"
		? kind
		: null;
}

/** An absolute path (`/…`, `~/…`, `C:\…`, `\\server\…`): one the reply names outside the tab's folder can be. */
export function isAbsoluteChatPath(path: string): boolean {
	return /^(?:\/|~[\\/]|[A-Za-z]:[\\/]|\\\\)/.test(path);
}

function safeDecode(raw: string): string {
	try {
		return decodeURIComponent(raw);
	} catch {
		return raw;
	}
}

/** A host drive has one separator after the colon. Markdown may encode either slash. */
export const WINDOWS_DRIVE_PATH = /^[a-z]:(?:[\\/]|%5c|%2f)(?![\\/]|%5c|%2f)/i;

/** Resolve a markdown destination on the session's machine, independent of the renderer's OS. */
export function fileUrlPath(url: string): string {
	if (!/^file:\/\//i.test(url)) return safeDecode(url);
	const raw = url
		.slice("file://".length)
		.replace(/[?#].*$/, "")
		.replace(/^localhost(?=\/|$)/i, "");
	// Momo's own mention links encode the entire absolute path, including its separators.
	const path = safeDecode(raw);
	if (isAbsoluteChatPath(path)) return path.replace(/^\/(?=[a-z]:[\\/])/i, "");
	return path ? `//${path}` : "";
}

/**
 * The local path a markdown href names, or null for web, mail, in-page and
 * other-scheme links (`local://`, `artifact://` keep their own handlers). A
 * Windows drive prefix is a path, not a scheme.
 */
export function localFilePath(href: string): string | null {
	if (/^(?:https?:|mailto:|#|\/\/)/i.test(href)) return null;
	if (/^file:\/\//i.test(href)) return fileUrlPath(href);
	if (/^[a-z][a-z0-9+.-]*:/i.test(href) && !WINDOWS_DRIVE_PATH.test(href)) return null;
	return safeDecode(href.replace(/[?#].*$/, "")) || null;
}

/** Paths found under `details.value` (a browser run's return), at most `depth` levels down. */
function returnedPaths(value: unknown, depth: number, out: string[]): void {
	if (depth < 0) return;
	if (Array.isArray(value)) {
		for (const item of value.slice(0, 16)) returnedPaths(item, depth - 1, out);
		return;
	}
	const record = asRecord(value);
	if (!record) return;
	for (const [key, item] of Object.entries(record)) {
		if (typeof item === "string" && /path$/i.test(key)) out.push(item);
		else if (typeof item === "object") returnedPaths(item, depth - 1, out);
	}
}

/**
 * Audio, video and 3D model files a finished tool call produced or showed, in result
 * order and without repeats: stock read's `details.mediaPath`, write's
 * `details.resolvedPath` (the path it was given on a backend that says none), tts's saved file (the local backend may swap the
 * requested `.mp3` for `.wav`, so its result line wins over `output_path`),
 * and `*path` fields of a browser run's return value (`tab.recordStop()`).
 */
export function toolResultMedia(
	toolName: string,
	args: Record<string, unknown>,
	result: unknown,
): { path: string; kind: ToolMediaKind }[] {
	const details = resultDetails(result);
	const found: string[] = [];
	if (typeof details?.mediaPath === "string") found.push(details.mediaPath);
	if (toolName === "write") {
		const written = details?.resolvedPath ?? args.path ?? args.file_path;
		if (typeof written === "string") found.push(written);
	}
	if (toolName === "tts") {
		const saved = /^Saved \d+ bytes to (.+?) \(/m.exec(resultText(result))?.[1];
		if (saved) found.push(saved);
		else if (typeof args.output_path === "string") found.push(args.output_path);
	}
	if (details && "value" in details) returnedPaths(details.value, 3, found);
	return [...new Set(found)].flatMap(path => {
		const kind = path ? viewerKind(path) : null;
		return kind === "video" || kind === "audio" || kind === "model3d" ? [{ path, kind }] : [];
	});
}
