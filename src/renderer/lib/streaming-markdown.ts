export interface StableMarkdownBlock {
	/** Stable source-end offset; remains unchanged as later text arrives. */
	end: number;
	content: string;
}

export interface StreamingMarkdownSegments {
	blocks: StableMarkdownBlock[];
	tail: string;
	tailStart: number;
	/** The tail ends inside a display-math block (`$$` / `\[`), which only typesets once closed. */
	mathOpen: boolean;
}

interface FenceState {
	marker: "`" | "~";
	length: number;
}

/** As in agentctl/rules/rooms.rs, only an opener can have an info string. */
function nextFence(line: string, open: FenceState | null): FenceState | null {
	const match = /^ {0,3}(`{3,}|~{3,})(.*)$/s.exec(line);
	if (!match) return open;
	const [, marks, info] = match;
	if (open) return marks[0] === open.marker && marks.length >= open.length && !info.trim() ? null : open;
	if (marks[0] === "`" && info.includes("`")) return null;
	return { marker: marks[0] as "`" | "~", length: marks.length };
}

/**
 * Where the code fence `text` ends inside starts (the offset of its opening line), or null when every fence it opens
 * closes. A streaming render draws that fence as plain text until it closes (`MarkdownRenderer`'s `streaming`).
 * Report each closed block, including its closing newline, so room mentions can skip it in the same pass.
 */
export function openFenceStart(text: string, onClosed?: (start: number, end: number) => void): number | null {
	let fence: FenceState | null = null;
	let start = 0;
	for (let offset = 0; offset < text.length; ) {
		const newline = text.indexOf("\n", offset);
		const line = text.slice(offset, newline === -1 ? text.length : newline);
		const end = newline === -1 ? text.length : newline + 1;
		const next = nextFence(line, fence);
		if (!fence && next) start = offset;
		if (fence && !next) onClosed?.(start, end);
		fence = next;
		offset = end;
	}
	return fence ? start : null;
}

const LIST_ITEM_RE = /^[ \t]{0,3}(?:[-*+]|\d{1,9}[.)])[ \t]/;
/** A lone, possibly-still-growing marker token ("-", "2", "2.") — a list
 * continuation candidate that must not yet end the block. */
const PARTIAL_MARKER_RE = /^(?:[-*+]|\d{1,9}[.)]?)$/;

/** Approximate visual columns of the line's leading whitespace (tab = 4). */
function leadingColumns(line: string): number {
	let columns = 0;
	for (const ch of line) {
		if (ch === " ") columns++;
		else if (ch === "\t") columns += 4 - (columns % 4);
		else break;
	}
	return columns;
}

/** Content column a list continuation must reach, or null when not a list. */
function listContentColumn(line: string): number | null {
	if (!LIST_ITEM_RE.test(line)) return null;
	const marker = line.trimStart().split(/[ \t]/, 1)[0] ?? "";
	return leadingColumns(line) + marker.length + 1;
}

/**
 * Split a growing Markdown stream into immutable blocks and one mutable tail.
 *
 * Blank lines are safe promotion points outside fenced code and display-math
 * blocks. A closed code/math fence is also promoted immediately. Stable blocks
 * can therefore be memoized and parsed exactly once while the unfinished tail
 * remains cheap plain text until its structure is complete.
 */
export function segmentStreamingMarkdown(text: string): StreamingMarkdownSegments {
	const blocks: StableMarkdownBlock[] = [];
	let blockStart = 0;
	let offset = 0;
	let fence: FenceState | null = null;
	let displayMath: "$$" | "\\]" | null = null;
	// Blank lines inside a list block are NOT stable boundaries: an indented
	// continuation or a further item still belongs to the same <li>, so
	// promotion defers until a line proves the list ended. Without this,
	// `1. first\n\n   second` rendered `second` outside the list live and
	// jumped at message_end.
	let listColumn: number | null = null;
	let sawFirstLine = false;
	let pendingBoundary: number | null = null;

	const promote = (end: number) => {
		const content = text.slice(blockStart, end);
		if (content.trim().length > 0) blocks.push({ end, content });
		blockStart = end;
		sawFirstLine = false;
		listColumn = null;
		pendingBoundary = null;
	};

	while (offset < text.length) {
		const newline = text.indexOf("\n", offset);
		const hasNewline = newline !== -1;
		const end = hasNewline ? newline + 1 : text.length;
		const line = text.slice(offset, hasNewline ? newline : text.length);
		const trimmed = line.trim();
		let closedFence = false;
		let closedMath = false;

		// A pending list boundary resolves against the FIRST following
		// non-blank line — even when that line opens a fence or math block,
		// which would otherwise swallow the boundary and strand a finished
		// list in the mutable tail for the whole fenced block. The check is
		// partial-line-safe: a bare "2" or "2." may still grow into an item,
		// so it counts as continuing instead of promoting (append-stable).
		if (pendingBoundary !== null && trimmed.length > 0) {
			const continuesList =
				LIST_ITEM_RE.test(line) || PARTIAL_MARKER_RE.test(trimmed) || leadingColumns(line) >= (listColumn ?? 0);
			if (!continuesList) promote(pendingBoundary);
			pendingBoundary = null;
		}

		if (!displayMath) {
			const next = nextFence(line, fence);
			closedFence = !!fence && !next;
			fence = next;
		}

		if (!fence && !closedFence) {
			if (displayMath === "$$" && trimmed === "$$") {
				displayMath = null;
				closedMath = true;
			} else if (!displayMath) {
				if (trimmed === "$$") displayMath = "$$";
				else if (trimmed.startsWith("\\[")) displayMath = "\\]";
			}
			// A bracket equation may start/end beside its body. A TeX row break
			// (`\\`) before `]` is content, not a closing delimiter.
			if (displayMath === "\\]" && /(?:^|[^\\])(?:\\\\)*\\\]$/.test(trimmed)) {
				displayMath = null;
				closedMath = true;
			}
		}

		if (hasNewline && !fence && !displayMath && (closedFence || (closedMath && listColumn === null))) {
			promote(end);
		} else if (!fence && !displayMath && !closedFence && !closedMath) {
			if (trimmed.length === 0) {
				if (hasNewline) {
					if (listColumn !== null) {
						if (pendingBoundary === null) pendingBoundary = end;
					} else {
						promote(end);
					}
				}
			} else if (hasNewline && !sawFirstLine) {
				// Classify list-ness only from complete lines — a partial first
				// line ("1.") would freeze a wrong non-list verdict.
				sawFirstLine = true;
				listColumn = listContentColumn(line);
			}
		}

		offset = end;
	}

	return {
		blocks,
		tail: text.slice(blockStart),
		tailStart: blockStart,
		mathOpen: displayMath !== null,
	};
}

/** A line that is nothing but a block marker still being typed: `-`, `##`, `2.`, `>`, a fence, a rule. */
const PARTIAL_MARKER_LINE = /(?:^|\n)[ \t]*(?:[-*+=#>_~`|]+|\d{1,9}[.)]?)[ \t]*$/;

/**
 * The tail as it may render this frame: a last line holding only a marker is
 * held back until it has content, so a lone `-` under a paragraph never flashes
 * as a setext heading, nor `##` as an empty heading or `2.` as a new list.
 */
export function renderableTail(tail: string): string {
	const match = PARTIAL_MARKER_LINE.exec(tail);
	if (!match) return tail;
	return tail.slice(0, match.index + (match[0].startsWith("\n") ? 1 : 0));
}
