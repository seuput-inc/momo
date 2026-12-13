/**
 * Which local files the chat shows as media, and where it finds them. Stock
 * tool results carry only text and image blocks: a video, a sound or a
 * document reaches the transcript as a path — a read's `details.mediaPath`,
 * a write's `resolvedPath`, tts's "Saved … to <path>", a browser recording's
 * returned `{ path }` — or as a path the reply links or quotes. Players and
 * chips read those files through the Files viewer's `fs.readBinary`, never
 * through a `file:` URL.
 */
import { resultDetails, resultText } from "../../../lib/format";
import { asRecord } from "../../../lib/wire-value";
import { viewerKind } from "../../panels/viewers/file-kind";
import { workFilePathKey } from "../edit-args";

export type ChatMediaKind = "video" | "audio";
/**
 * Files the chat shows as a card (FileCard.tsx) without playing: a picture,
 * a PDF's first page, a page in a sandbox, a document (Word, Excel,
 * PowerPoint, CSV/TSV and other Office files), and known binary files such as
 * archives, installers and databases (`file`).
 */
export type ChatFileKind = "image" | "pdf" | "html" | "document" | "file";
export type ChatReferenceKind = ChatMediaKind | ChatFileKind;

export interface ChatFileReference {
	path: string;
	kind: ChatReferenceKind;
}

/** `video`/`audio` by the Files viewer's own extension table, else null. */
export function chatMediaKind(path: string): ChatMediaKind | null {
	const kind = viewerKind(path);
	return kind === "video" || kind === "audio" ? kind : null;
}

/**
 * Media, pictures (SVG included), PDFs, pages, documents and other non-text files (archives,
 * installers, databases) by the Files viewer's extension table; a text or source file is none:
 * a reply names those to point at code, and they stay links in its text.
 */
export function chatReferenceKind(path: string): ChatReferenceKind | null {
	const kind = viewerKind(path);
	if (kind === "docx" || kind === "xlsx" || kind === "pptx" || kind === "csv" || kind === "office") return "document";
	if (kind === "binary") return "file";
	return kind === "video" || kind === "audio" || kind === "image" || kind === "pdf" || kind === "html" ? kind : null;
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
 * Audio and video files a finished tool call produced or showed, in result
 * order and without repeats: stock read's `details.mediaPath`, write's
 * `details.resolvedPath`, tts's saved file (the local backend may swap the
 * requested `.mp3` for `.wav`, so its result line wins over `output_path`),
 * and `*path` fields of a browser run's return value (`tab.recordStop()`).
 */
export function toolResultMedia(
	toolName: string,
	args: Record<string, unknown>,
	result: unknown,
): { path: string; kind: ChatMediaKind }[] {
	const details = resultDetails(result);
	const found: string[] = [];
	if (typeof details?.mediaPath === "string") found.push(details.mediaPath);
	if (toolName === "write" && typeof details?.resolvedPath === "string") found.push(details.resolvedPath);
	if (toolName === "tts") {
		const saved = /^Saved \d+ bytes to (.+?) \(/m.exec(resultText(result))?.[1];
		if (saved) found.push(saved);
		else if (typeof args.output_path === "string") found.push(args.output_path);
	}
	if (details && "value" in details) returnedPaths(details.value, 3, found);
	return [...new Set(found)].flatMap(path => {
		const kind = path ? chatMediaKind(path) : null;
		return kind ? [{ path, kind }] : [];
	});
}

const LINK = /(!?)\[(?:[^\]\\\n]|\\.)*\]\(\s*(<[^>\n]*>|[^\s)]+)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)/g;
const DEFINITION = /^ {0,3}\[[^\]\n]+\]:\s*(<[^>\n]*>|\S+)/gm;
const CODE_SPAN = /`([^`\n]+)`/g;
const HTML_IMG = /<img\b[^>]*?\ssrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/gi;
const FENCE = /^ {0,3}(`{3,}|~{3,})/;

function unwrapHref(href: string): string {
	return href.startsWith("<") && href.endsWith(">") ? href.slice(1, -1) : href;
}

/** Compare decoded paths on the session host, including Windows paths in a Mac or phone view. */
export function chatFileKey(path: string, cwd = ""): string {
	return workFilePathKey(path.replace(/\\/g, "/").replace(/^\/(?=[a-z]:\/)/i, ""), cwd);
}

function outsideFences(markdown: string): string {
	const prose: string[] = [];
	let fence: string | null = null;
	for (const line of markdown.split("\n")) {
		const marker = FENCE.exec(line)?.[1];
		if (fence) {
			if (marker && marker[0] === fence[0] && marker.length >= fence.length) fence = null;
			continue;
		}
		if (marker) {
			fence = marker;
			continue;
		}
		prose.push(line);
	}
	return prose.join("\n");
}

function embeddedImages(text: string): string[] {
	// A picture the reply embeds (`![…](…)`, `<img src>`) already shows in place: a link to the same file
	// (`[a.png](file:///…/a.png)`) must not draw it a second time as a card under the reply.
	const embedded: string[] = [];
	const embed = (href: string) => {
		const path = localFilePath(unwrapHref(href));
		if (path && chatReferenceKind(path) === "image") embedded.push(path);
	};
	for (const match of text.matchAll(LINK)) if (match[1]) embed(match[2] ?? "");
	for (const match of text.matchAll(HTML_IMG)) embed(match[1] ?? match[2] ?? match[3] ?? "");
	return embedded;
}

export function embeddedImagePaths(markdown: string): string[] {
	return markdown.includes("![") || /<img\b/i.test(markdown) ? embeddedImages(outsideFences(markdown)) : [];
}

/**
 * Local media and documents the reply names by link (`[demo](out/demo.mp4)`,
 * a reference definition) or as a quoted path (`` `out/demo.mp4` ``), deduped,
 * in order. Image embeds and raw `<video>`/`<audio>` already render in place
 * (a picture an embed shows draws no card even where a link or quote names it again),
 * fenced code is a command or a listing rather than a mention, and a code span
 * with spaces or shell syntax is a command, not a path.
 */
export function referencedFiles(markdown: string): ChatFileReference[] {
	const text = outsideFences(markdown);
	const candidates: { index: number; href: string }[] = [];
	for (const match of text.matchAll(LINK)) {
		if (!match[1]) candidates.push({ index: match.index, href: match[2] ?? "" });
	}
	for (const match of text.matchAll(DEFINITION)) candidates.push({ index: match.index, href: match[1] ?? "" });
	for (const match of text.matchAll(CODE_SPAN)) {
		const quoted = (match[1] ?? "").trim();
		if (quoted && !/[\s*?{}$|<>;&]/.test(quoted)) candidates.push({ index: match.index, href: quoted });
	}
	const embedded = new Set(embeddedImages(text).map(path => chatFileKey(path)));
	const seen = new Set<string>();
	const references: ChatFileReference[] = [];
	for (const { href } of candidates.sort((a, b) => a.index - b.index)) {
		const path = localFilePath(unwrapHref(href));
		// A network share needs an explicit click before the tab reads it.
		if (path && /^[\\/]{2}/.test(path)) continue;
		const kind = path ? chatReferenceKind(path) : null;
		const key = path ? chatFileKey(path) : "";
		if (!path || !kind || seen.has(key) || (kind === "image" && embedded.has(key))) continue;
		seen.add(key);
		references.push({ path, kind });
	}
	return references;
}
