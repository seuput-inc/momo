/**
 * New words of a streaming reply fade in where they land, adapted from Orca's `comment-markdown-word-fade.ts`,
 * `CommentMarkdownWords.tsx` and the word units of `native-chat-text-reveal.ts` (MIT, see THIRD_PARTY_NOTICES.txt).
 * Only the words in the fade window become elements, each keyed by its offset, so a word keeps its node (and its
 * finished fade) while the window moves on and then turns back into plain text. A word fades its own colour
 * (components.css `[data-word-fade]`): an opacity fade would give every fading word a compositing layer.
 *
 * Momo's changes: the window is the streaming tail's text shown in the last fade (`StreamingText`), not Orca's paced
 * reveal clock, which steps a journal's saved revisions Momo's stream does not have; text is shown as it arrives,
 * a word still being typed included; no selection hold.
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

/** Every text node becomes a word group that records where in its text the window starts. Text a plugin added has
 *  no position: it is placed after what came before it. */
function splitWords(node: Root | Element, from: number, cursor: { at: number }): void {
	node.children.forEach((child, index) => {
		const start = child.position?.start.offset;
		const end = child.position?.end.offset;
		if (child.type === "text") {
			const at = start ?? cursor.at;
			cursor.at = end ?? at + child.value.length;
			node.children[index] = {
				type: "element",
				tagName: "span",
				properties: {
					dataWordGroup: "",
					dataFadeFrom: Math.min(child.value.length, Math.max(0, from - at)),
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
			splitWords(child, from, cursor);
		else if (end === undefined) cursor.at += textLength(child);
		cursor.at = end ?? cursor.at;
	});
}

/** Words from source offset `from` on fade in; text before it renders plain. */
export function rehypeWordFade(from: number): (tree: Root) => void {
	return tree => splitWords(tree, from, { at: 0 });
}

/** A text node of a fading block: text before the window stays plain, each word in it is a span keyed by its offset. */
export function MarkdownWords({ node, children, ...props }: ComponentProps<"span"> & ExtraProps) {
	const from = node?.properties.dataFadeFrom;
	if (typeof from !== "number") return <span {...props}>{children}</span>;
	const text = String(children ?? "");
	const start = Number(node?.properties.dataFadeOffset ?? 0) + from;
	return (
		<span data-word-group="">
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
