/**
 * Find in the conversation (⌘F; Orca's `viewport/find`, MIT, re-implemented). The transcript is virtualized, so the
 * count and the steps cover every loaded prompt and reply, mounted or not, and a step scrolls its row into view
 * before the mounted text is marked. What is searched is the text each prompt and reply shows (find-text.ts): a row
 * the virtualizer has not mounted is drawn off screen with the same component, once per message, and read the same
 * way, so the count is exactly what the marks find once the row is on screen. Reasoning, tool rows, times and
 * buttons are not a prompt's or a reply's text and are never searched (`.momo/rules/composer.md` › Find).
 *
 * This module is the index: a message is drawn and folded once (`indexRow`) and kept while the message object lives,
 * so a changed message is drawn again and an unchanged one never. The Find bar builds it in short slices
 * (TranscriptFindBar.tsx), never in a keystroke's render.
 */
import { createElement, type ReactElement } from "react";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { preloadMarkdownPipeline } from "../../../lib/markdown";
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

/** Visit the reader's row first. A new keystroke can discard the rest without
 * ever allocating or walking an array the size of the transcript. */
export function* nearestFirst(count: number, anchor: number): Generator<number> {
	const start = Math.min(Math.max(anchor, 0), Math.max(count - 1, 0));
	for (let distance = 0; start + distance < count || start - distance >= 0; distance++) {
		if (start + distance < count) yield start + distance;
		if (distance > 0 && start - distance >= 0) yield start - distance;
	}
}

/** Each message's visible text parts, folded for matching (find-match.ts), once per message. */
const indexed = new WeakMap<AgentMessage, FoldedText[]>();

let renderStatic: ((element: ReactElement) => string) | undefined;
let preparing: Promise<void> | undefined;

/**
 * Loads what drawing a row off screen needs before any row is drawn: React's server renderer (its own chunk) and
 * every lazy step of the Markdown pipeline (raw HTML, math), which a mounted row loads in an effect that a row drawn
 * off screen never runs. A row is never indexed without them, so its text reads as the mounted row's does.
 */
export function prepareFind(): Promise<void> {
	preparing ??= Promise.all([
		import("react-dom/server").then(module => {
			renderStatic = module.renderToStaticMarkup;
		}),
		preloadMarkdownPipeline(),
	]).then(
		() => {},
		(error: unknown) => {
			preparing = undefined;
			throw error;
		},
	);
	return preparing;
}

/** Whether rows can be indexed now ({@link prepareFind} finished). */
export function findPrepared(): boolean {
	return renderStatic !== undefined;
}

/** The message as find draws it: its text blocks only (a reply's reasoning and tool rows are never searched). */
function textOnly(message: AgentMessage): AgentMessage {
	if (typeof message.content === "string" || !Array.isArray(message.content)) return message;
	return { ...message, content: message.content.filter(block => block.type === "text") } as AgentMessage;
}

/** The text of a message's prompt or reply as the row draws it, one string per part (find-text.ts). */
function drawTexts(message: AgentMessage, render: (element: ReactElement) => string): string[] {
	try {
		const html = render(
			createElement(
				I18nProvider,
				null,
				createElement(MessageBubble, { message: textOnly(message), indexing: true }),
			),
		);
		// A parsed document of its own: nothing in it loads or runs.
		const page = new DOMParser().parseFromString(
			`<!doctype html><html><head></head><body>${html}</body></html>`,
			"text/html",
		);
		return visibleParts(page.body).map(part => part.text);
	} catch (error) {
		// Never "No results" for words on screen: the message's own text stands in if it cannot be drawn.
		console.warn("[find] drawing a row off screen failed; its own text is searched", error);
		const content = message.content;
		return typeof content === "string"
			? [content]
			: Array.isArray(content)
				? content.flatMap(block => (block.type === "text" ? [block.text] : []))
				: [];
	}
}

/** Draws and folds a row once (its cost is one row's drawing); undefined until {@link prepareFind} finished. */
function indexRow(row: Row): FoldedText[] | undefined {
	if (row.kind !== "message") return [];
	const message = row.message;
	if (message.role !== "user" && message.role !== "assistant") return [];
	const known = indexed.get(message);
	if (known) return known;
	if (!renderStatic) return undefined;
	const parts = drawTexts(message, renderStatic).map(foldText);
	indexed.set(message, parts);
	return parts;
}

/** The text parts of a row a reader can find, as drawn; undefined until {@link prepareFind} finished. */
export function rowFindTexts(row: Row): string[] | undefined {
	return indexRow(row)?.map(part => part.text);
}

/** How many times a folded query occurs in a row, indexing it first; undefined until {@link prepareFind} finished. */
export function rowMatchCount(row: Row, needle: string): number | undefined {
	const parts = indexRow(row);
	return parts?.reduce((sum, part) => sum + matchFolded(part, needle).length, 0);
}

/** Non-overlapping occurrences of `query` in `text`, compared as find compares (find-match.ts). */
export function countOccurrences(text: string, query: string): number {
	return findMatches(text, query).length;
}

/**
 * The hits in row order from each row's count (undefined: not counted yet), at most {@link FIND_MAX_HITS}, and how
 * many prompts and replies are still to count.
 */
export function collectHits(
	rows: readonly Row[],
	countOf: (row: Row) => number | undefined,
): { hits: FindHit[]; pending: number } {
	const hits: FindHit[] = [];
	let pending = 0;
	for (const [row, entry] of rows.entries()) {
		const count = countOf(entry);
		if (count === undefined) {
			pending++;
			continue;
		}
		for (let nth = 0; nth < count && hits.length < FIND_MAX_HITS; nth++) hits.push({ row, nth });
	}
	return { hits, pending };
}

/** Every occurrence of `query` in the rows, indexing each now (tests; the bar indexes in slices). */
export function findHits(rows: readonly Row[], query: string): FindHit[] {
	const needle = foldQuery(query);
	return needle ? collectHits(rows, row => rowMatchCount(row, needle)).hits : [];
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
