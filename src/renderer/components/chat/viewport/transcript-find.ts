/**
 * Find in the conversation (⌘F; Orca's `viewport/find`, MIT, re-implemented). The transcript is virtualized, so the
 * count and the steps cover every loaded prompt and reply, mounted or not, and a step scrolls its row into view
 * before the mounted text is marked. What is searched is the text each prompt and reply shows (find-text.ts): a row
 * the virtualizer has not mounted is drawn off screen with the same component, once per message, and read the same
 * way, so the count is exactly what the marks find once the row is on screen. Reasoning, tool rows, times and
 * buttons are not a prompt's or a reply's text and are never searched (`.omp/rules/composer.md` › Find).
 */
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import type { Row } from "../chat-stream-utils";
import { MessageBubble } from "../MessageBubble";
import { type FoldedText, findMatches, foldQuery, foldText, matchFolded } from "./find-match";
import { partSpans, visibleParts } from "./find-text";

/** One occurrence: its row, and which occurrence of the query it is inside that row's text. */
export interface FindHit {
	row: number;
	nth: number;
}

/** At most this many matches are counted: past it a one-letter query would only cost time. */
export const FIND_MAX_HITS = 5000;

/** Each message's visible text parts, read once from the message drawn off screen. */
const drawn = new WeakMap<AgentMessage, string[]>();
/** The same parts folded for matching (find-match.ts), once per message. */
const foldedParts = new WeakMap<AgentMessage, FoldedText[]>();

/** The message as find draws it: its text blocks only (a reply's reasoning and tool rows are never searched). */
function textOnly(message: AgentMessage): AgentMessage {
	if (typeof message.content === "string" || !Array.isArray(message.content)) return message;
	return { ...message, content: message.content.filter(block => block.type === "text") } as AgentMessage;
}

/** The text of a message's prompt or reply as the row draws it, one string per part (find-text.ts). */
export function messageFindTexts(message: AgentMessage): string[] {
	if (message.role !== "user" && message.role !== "assistant") return [];
	const known = drawn.get(message);
	if (known) return known;
	let texts: string[];
	try {
		const html = renderToStaticMarkup(
			createElement(I18nProvider, null, createElement(MessageBubble, { message: textOnly(message) })),
		);
		// A parsed document of its own: nothing in it loads or runs.
		const page = new DOMParser().parseFromString(
			`<!doctype html><html><head></head><body>${html}</body></html>`,
			"text/html",
		);
		texts = visibleParts(page.body).map(part => part.text);
	} catch (error) {
		// Never "No results" for words on screen: the message's own text stands in if it cannot be drawn.
		console.warn("[find] drawing a row off screen failed; its own text is searched", error);
		const content = message.content;
		texts =
			typeof content === "string"
				? [content]
				: Array.isArray(content)
					? content.flatMap(block => (block.type === "text" ? [block.text] : []))
					: [];
	}
	drawn.set(message, texts);
	return texts;
}

/** The text parts of a row a reader can find: a prompt's or a reply's, as drawn. */
export function rowFindTexts(row: Row): string[] {
	return row.kind === "message" ? messageFindTexts(row.message) : [];
}

/** Draws and folds a row ahead of a query (the bar warms its rows up in idle moments). */
export function prepareRow(row: Row): void {
	rowFolded(row);
}

/** Non-overlapping occurrences of `query` in `text`, compared as find compares (find-match.ts). */
export function countOccurrences(text: string, query: string): number {
	return findMatches(text, query).length;
}

/** A row's parts folded for matching, once per message. */
function rowFolded(row: Row): FoldedText[] {
	if (row.kind !== "message") return [];
	const known = foldedParts.get(row.message);
	if (known) return known;
	const parts = messageFindTexts(row.message).map(foldText);
	foldedParts.set(row.message, parts);
	return parts;
}

/** Every occurrence of `query` in the rows, top to bottom, at most {@link FIND_MAX_HITS}. */
export function findHits(rows: readonly Row[], query: string): FindHit[] {
	const hits: FindHit[] = [];
	const needle = foldQuery(query);
	if (!needle) return hits;
	for (const [row, entry] of rows.entries()) {
		const count = rowFolded(entry).reduce((sum, part) => sum + matchFolded(part, needle).length, 0);
		for (let nth = 0; nth < count && hits.length < FIND_MAX_HITS; nth++) hits.push({ row, nth });
		if (hits.length >= FIND_MAX_HITS) break;
	}
	return hits;
}

/** The current match by its row's key and its place in that row: indexes shift as rows arrive above, keys don't. */
export interface KeptHit {
	key: string;
	nth: number;
}

/** Where the kept match is among `hits` now, or -1 when its row or that occurrence is gone. */
export function keptHitIndex(hits: readonly FindHit[], rowKeys: readonly string[], kept: KeptHit): number {
	return hits.findIndex(hit => rowKeys[hit.row] === kept.key && hit.nth === kept.nth);
}

/** The hit to start on: the first at or below the row the reader is on, else the last one above it. */
export function startingHit(hits: readonly FindHit[], firstRowInView: number): number {
	if (hits.length === 0) return -1;
	const below = hits.findIndex(hit => hit.row >= firstRowInView);
	return below === -1 ? hits.length - 1 : below;
}

/** DOM ranges of every occurrence of `query` inside the text a mounted row shows, in reading order. */
export function rowRanges(rowElement: Element, query: string): Range[] {
	const ranges: Range[] = [];
	for (const part of visibleParts(rowElement))
		for (const { start, end } of partSpans(part, query)) {
			const range = rowElement.ownerDocument.createRange();
			range.setStart(start[0], start[1]);
			range.setEnd(end[0], end[1]);
			ranges.push(range);
		}
	return ranges;
}

/**
 * How far to scroll so `match` sits mid-view, below the bar when the bar covers it. Adapted from Orca's
 * `nativeChatFindScrollDelta` (Copyright (c) 2026 Lovecast Inc., MIT; attributed in THIRD_PARTY_NOTICES.txt).
 */
export function findScrollDelta(
	match: Pick<DOMRect, "top" | "bottom" | "left" | "right">,
	view: Pick<DOMRect, "top" | "bottom">,
	bar: Pick<DOMRect, "bottom" | "left" | "right"> | null,
): number {
	const underBar = bar !== null && match.left < bar.right && match.right > bar.left;
	const top = underBar ? Math.max(view.top, bar.bottom) : view.top;
	return (match.top + match.bottom) / 2 - (top + view.bottom) / 2;
}
