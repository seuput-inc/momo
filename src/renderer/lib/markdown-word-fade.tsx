/**
 * New words of a streaming reply fade in where they land, adapted from Orca's `comment-markdown-word-fade.ts`,
 * `CommentMarkdownWords.tsx` and the word units of `native-chat-text-reveal.ts` (MIT, see THIRD_PARTY_NOTICES.txt).
 * Only the words in the fade window become elements, each keyed by its offset, so a word keeps its node (and its
 * finished fade) while the window moves on and then turns back into plain text. A word fades its own colour
 * (components.css `[data-word-fade]`): an opacity fade would give every fading word a compositing layer.
 *
 * Words a selection reaches keep their elements while it lasts (Orca's fade hold), so a word selected while it fades
 * in stays selected as the window moves past it.
 *
 * Momo's changes: the window is the streaming tail's text shown in the last fade (`StreamingText`), not Orca's paced
 * reveal clock, which steps a journal's saved revisions Momo's stream does not have; text is shown as it arrives,
 * a word still being typed included.
 */
import type { Element, ElementContent, Root } from "hast";
import type { ComponentProps } from "react";
import type { ExtraProps } from "react-markdown";

/** Scripts written without spaces: each character is a word. */
const SPACELESS_SCRIPT_RANGES = String.raw`⺀-퟿豈-￯`;
const WORD_PATTERN = new RegExp(`\\s+|[${SPACELESS_SCRIPT_RANGES}]|[^\\s${SPACELESS_SCRIPT_RANGES}]+`, "gu");

/** Elements whose renderers read their text, or that appear as a whole. */
const UNSPLIT_TAGS = new Set(["a", "code", "pre", "kbd", "svg", "math"]);

export function markdownWordTokens(value: string): { value: string; offset: number }[] {
	return Array.from(value.matchAll(WORD_PATTERN), match => ({ value: match[0], offset: match.index }));
}

function textLength(node: ElementContent): number {
	if (node.type === "text") return node.value.length;
	return node.type === "element" ? node.children.reduce((sum, child) => sum + textLength(child), 0) : 0;
}

/** Source offsets of selected fading words; their groups keep their word elements as the window moves. */
export interface WordFadeHold {
	from: number;
	to: number;
}

/** Every text node becomes a word group that records where in its text the window starts. Text a plugin added has
 *  no position: it is placed after what came before it. */
function splitWords(node: Root | Element, from: number, hold: WordFadeHold | undefined, cursor: { at: number }): void {
	node.children.forEach((child, index) => {
		const start = child.position?.start.offset;
		const end = child.position?.end.offset;
		if (child.type === "text") {
			const at = start ?? cursor.at;
			cursor.at = end ?? at + child.value.length;
			const held = hold && at < hold.to && at + child.value.length > hold.from;
			const groupFrom = held ? Math.min(from, hold.from) : from;
			node.children[index] = {
				type: "element",
				tagName: "span",
				properties: {
					dataWordGroup: "",
					dataFadeFrom: Math.min(child.value.length, Math.max(0, groupFrom - at)),
					dataFadeOffset: at,
				},
				children: [{ type: "text", value: child.value }],
			};
			return;
		}
		if (child.type !== "element") return;
		cursor.at = start ?? cursor.at;
		const className = child.properties.className;
		if (!UNSPLIT_TAGS.has(child.tagName) && !(Array.isArray(className) && className.includes("katex")))
			splitWords(child, from, hold, cursor);
		else if (end === undefined) cursor.at += textLength(child);
		cursor.at = end ?? cursor.at;
	});
}

/** Words from source offset `from` on fade in; text before it renders plain, except in groups `hold` reaches. */
export function rehypeWordFade(from: number, hold?: WordFadeHold): (tree: Root) => void {
	return tree => splitWords(tree, from, hold, { at: 0 });
}

/** Reading the selection flushes layout, so one listener keeps the selected range; a Range is live. */
let selectedRange: Range | null = null;
let rangeWatchers = 0;
function readDocumentRange(): void {
	const selection = document.getSelection?.();
	selectedRange = selection && !selection.isCollapsed && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
}

/** Keeps the selected range current while a streaming reply shows; the returned function stops it. */
export function watchDocumentRange(): () => void {
	if (rangeWatchers++ === 0) {
		readDocumentRange();
		document.addEventListener("selectionchange", readDocumentRange);
	}
	return () => {
		if (--rangeWatchers === 0) document.removeEventListener("selectionchange", readDocumentRange);
	};
}

/** The source offsets of the word groups in `root` a selected range reaches, which must keep their word elements. */
export function selectedFadingWords(root: HTMLElement | null): WordFadeHold | undefined {
	const range = selectedRange;
	if (!root || !range?.intersectsNode(root)) return undefined;
	let hold: WordFadeHold | undefined;
	for (const group of root.querySelectorAll<HTMLElement>("[data-word-group]")) {
		if (!range.intersectsNode(group)) continue;
		const from = Number(group.dataset.fadeStart);
		const to = Number(group.dataset.fadeEnd);
		if (Number.isFinite(from) && Number.isFinite(to))
			hold = { from: Math.min(hold?.from ?? from, from), to: Math.max(hold?.to ?? to, to) };
	}
	return hold;
}

/** A text node of a fading block: text before the window stays plain, each word in it is a span keyed by its offset. */
export function MarkdownWords({ node, children, ...props }: ComponentProps<"span"> & ExtraProps) {
	const from = node?.properties.dataFadeFrom;
	if (typeof from !== "number") return <span {...props}>{children}</span>;
	const text = String(children ?? "");
	const offset = Number(node?.properties.dataFadeOffset ?? 0);
	const start = offset + from;
	// Where this group's fading words start and its text ends: what a selection of them holds (selectedFadingWords).
	return (
		<span data-fade-end={offset + text.length} data-fade-start={start} data-word-group="">
			{text.slice(0, from)}
			{markdownWordTokens(text.slice(from)).map(({ value, offset }) =>
				value.trim() === "" ? (
					value
				) : (
					<span data-word="" key={start + offset}>
						{value}
					</span>
				),
			)}
		</span>
	);
}
