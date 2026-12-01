/**
 * What find searches (the rule, also in docs/design/orca-chat-port-plan.md › Find): the text the reader sees in each
 * prompt and reply, read from the row as it is drawn, in reading order, with a line break where a block ends (a
 * paragraph, a list item, a table cell, a code block, a line break). A row's chrome is not its text: buttons, a code
 * block's head, line numbers and anything hidden from the reader are skipped. Nothing else decides what is findable:
 * a mounted row is read from the page, a row the virtualizer has not mounted from the same component drawn off screen
 * (transcript-find.ts), and every match is compared by find-match.ts and located back in these text nodes.
 */
import { findMatches } from "./find-match";

/** The parts of a row whose text find reads: a prompt's text and a reply's own Markdown. */
export const FIND_TEXT_SELECTOR = ".omp-user-text, .omp-transcript-content > .markdown-body";

/** Elements that end a line where they open and close. */
const BLOCKS = new Set([
	"ADDRESS",
	"ARTICLE",
	"ASIDE",
	"BLOCKQUOTE",
	"BR",
	"CAPTION",
	"DD",
	"DETAILS",
	"DIV",
	"DL",
	"DT",
	"FIGCAPTION",
	"FIGURE",
	"FOOTER",
	"H1",
	"H2",
	"H3",
	"H4",
	"H5",
	"H6",
	"HEADER",
	"HR",
	"LI",
	"OL",
	"P",
	"PRE",
	"SECTION",
	"SUMMARY",
	"TABLE",
	"TBODY",
	"TD",
	"TFOOT",
	"TH",
	"THEAD",
	"TR",
	"UL",
]);

/** A row's chrome and what the reader does not see. KaTeX draws its visible glyphs inside `aria-hidden`. */
const SKIPPED =
	"script, style, template, svg, button, [hidden], .sr-only, [data-figure-header], .katex-mathml, [aria-hidden='true']:not(.katex-html)";

/** A piece of a part's text: a text node's data, or a block's line break (no node). */
export interface TextPiece {
	node: Text | null;
	start: number;
	text: string;
}

/** One part's visible text and the pieces it is made of, in reading order. */
export interface VisiblePart {
	text: string;
	pieces: TextPiece[];
}

function read(element: Element, part: VisiblePart): void {
	const breakLine = () => {
		const last = part.pieces.at(-1);
		if (!last || last.node === null) return;
		part.pieces.push({ node: null, start: part.text.length, text: "\n" });
		part.text += "\n";
	};
	for (const child of element.childNodes) {
		if (child.nodeType === 3) {
			const node = child as Text;
			if (!node.data) continue;
			part.pieces.push({ node, start: part.text.length, text: node.data });
			part.text += node.data;
			continue;
		}
		if (child.nodeType !== 1) continue;
		const inner = child as Element;
		if (inner.matches(SKIPPED)) continue;
		const block = BLOCKS.has(inner.tagName.toUpperCase());
		if (block) breakLine();
		read(inner, part);
		if (block) breakLine();
	}
}

/** The visible text of every part under `root` that find reads, in document order. */
export function visibleParts(root: ParentNode): VisiblePart[] {
	const parts: VisiblePart[] = [];
	for (const element of root.querySelectorAll(FIND_TEXT_SELECTOR)) {
		if (element.matches(SKIPPED) || element.parentElement?.closest(SKIPPED)) continue;
		const part: VisiblePart = { text: "", pieces: [] };
		read(element, part);
		parts.push(part);
	}
	return parts;
}

/** A match located in a part's text nodes: where it starts and where it ends. */
export interface NodeSpan {
	start: [Text, number];
	end: [Text, number];
}

/**
 * Where a match's edge sits in the part's text nodes: a start by the piece holding its first character, an end by the
 * piece holding its last. An edge on a line break moves to the nearest text node inside the match.
 */
function locate(part: VisiblePart, at: number, edge: "start" | "end"): [Text, number] | null {
	const pieces = part.pieces;
	const char = edge === "start" ? at : at - 1;
	const index = pieces.findIndex(piece => char >= piece.start && char < piece.start + piece.text.length);
	if (index === -1) return null;
	const step = edge === "start" ? 1 : -1;
	for (let at2 = index; at2 >= 0 && at2 < pieces.length; at2 += step) {
		const piece = pieces[at2];
		if (!piece?.node) continue;
		if (at2 !== index) return [piece.node, edge === "start" ? 0 : piece.node.data.length];
		return [piece.node, at - piece.start];
	}
	return null;
}

/** Every match of `query` in a part, located in its text nodes. */
export function partSpans(part: VisiblePart, query: string): NodeSpan[] {
	const spans: NodeSpan[] = [];
	for (const [start, end] of findMatches(part.text, query)) {
		const from = locate(part, start, "start");
		const to = locate(part, end, "end");
		if (from && to) spans.push({ start: from, end: to });
	}
	return spans;
}

/** How many matches of `query` the parts under `root` hold. */
export function countIn(root: ParentNode, query: string): number {
	return visibleParts(root).reduce((sum, part) => sum + findMatches(part.text, query).length, 0);
}
