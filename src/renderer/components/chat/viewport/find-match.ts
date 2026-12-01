/**
 * How Find matches text, shared by the Find bar's count and marks (`transcript-find.ts`, in the bar's own chunk) and
 * the folded prompt that opens on a match (`find-query.ts`, on the first screen), so a prompt opens exactly when the
 * bar counts a match in it.
 */
import { markdownPlainText } from "../../../lib/markdown-plain";

/** The words a text shows, line by line: Markdown's syntax (emphasis, a link's address, list and heading markers) is not text a reader sees. */
export function findableText(text: string): string {
	return text
		.split("\n")
		.map(line => markdownPlainText(line))
		.join("\n");
}

/**
 * `text` lower-cased one character at a time, with the offset in `text` of the character each folded code unit came
 * from (and `text.length` after the last). Lower-casing can change a character's length ("İ" becomes "i" and a
 * combining dot), so a match found in the folded text is located in the original by these offsets, never by its own.
 */
function fold(text: string): { folded: string; from: number[] } {
	let folded = "";
	const from: number[] = [];
	for (let at = 0; at < text.length; ) {
		const point = text.codePointAt(at) ?? 0;
		const width = point > 0xffff ? 2 : 1;
		const lower = text.slice(at, at + width).toLowerCase();
		for (let unit = 0; unit < lower.length; unit++) from.push(at);
		folded += lower;
		at += width;
	}
	from.push(text.length);
	return { folded, from };
}

/** Case-insensitive, non-overlapping matches of `query` in `text`, as [start, end) offsets of whole characters of `text`. */
export function findMatches(text: string, query: string): [number, number][] {
	const needle = fold(query).folded;
	if (!needle) return [];
	const { folded, from } = fold(text);
	const matches: [number, number][] = [];
	for (let at = folded.indexOf(needle); at !== -1; at = folded.indexOf(needle, at + needle.length)) {
		// A match that ends inside a character's folded units takes the whole character.
		let end = at + needle.length;
		while (end < folded.length && from[end] === from[end - 1]) end++;
		matches.push([from[at] ?? 0, from[end] ?? text.length]);
	}
	return matches;
}
