/**
 * How Find matches text, shared by the Find bar's count and marks (`transcript-find.ts`, in the bar's own chunk) and
 * the folded prompt that opens on a match (`find-query.ts`, on the first screen), so a prompt opens exactly when the
 * bar counts a match in it.
 */
import { markdownPlainText } from "../../../lib/markdown-plain";

/** A fence line: up to three spaces, then three or more backticks or tildes, then the info string. */
const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
/** Inside a list a fence sits under its item, as deep as the item is nested. */
const FENCE_IN_LIST = /^\s*(`{3,}|~{3,})(.*)$/;
/** An indented code block's indent: four spaces or a tab. */
const INDENT = /^(?: {4}|\t)/;
/** A list item's marker, whose indented lines continue the item (not code). */
const LIST_ITEM = /^ {0,3}(?:[-*+]|\d{1,9}[.)])(?:\s|$)/;
/** A backslash escape: Markdown shows the punctuation alone. */
const ESCAPE = /\\([!-/:-@[-`{-~])/g;
/** Stands in for text that must pass `markdownPlainText` untouched (private-use characters a reply never shows). */
const HELD = /\uE000(\d+)\uE001/g;

/**
 * The words a text shows, line by line, as the rendered row shows them: Markdown's syntax (emphasis, a link's address,
 * list and heading markers) is not text a reader sees, but code is shown as typed, so a fenced or indented block's
 * lines and an inline code span keep every character ("# comment", "__init__", "**kwargs"). Not a parser: the
 * blocks a quote nests (a fence after "> ") read as prose.
 */
export function findableText(text: string): string {
	const lines: string[] = [];
	let fence: { mark: string; length: number } | null = null;
	// An indented code block opens after a blank line (or at the start) outside a list, and runs over blank lines.
	let indentedCode = false;
	let inList = false;
	let afterBlank = true;
	for (const line of text.split("\n")) {
		const marker = (inList ? FENCE_IN_LIST : FENCE).exec(line);
		const run = marker?.[1] ?? "";
		if (fence) {
			// The closing fence: the same character, at least as long, nothing after it.
			if (run[0] === fence.mark && run.length >= fence.length && !marker?.[2]?.trim()) {
				fence = null;
				lines.push("");
			} else lines.push(line);
			continue;
		}
		if (!line.trim()) {
			afterBlank = true;
			lines.push("");
			continue;
		}
		const indented = INDENT.test(line);
		if (indented && !inList && (afterBlank || indentedCode)) {
			indentedCode = true;
			afterBlank = false;
			lines.push(line.replace(INDENT, ""));
			continue;
		}
		indentedCode = false;
		// A backtick fence's info string has no backtick (else the line is inline code).
		if (marker && !(run[0] === "`" && marker[2]?.includes("`"))) {
			fence = { mark: run[0] ?? "`", length: run.length };
			afterBlank = false;
			lines.push("");
			continue;
		}
		if (LIST_ITEM.test(line)) inList = true;
		else if (!indented && afterBlank) inList = false;
		afterBlank = false;
		lines.push(proseText(line));
	}
	return lines.join("\n");
}

/** One prose line's shown words: inline code spans and escaped punctuation held as typed while the syntax goes. */
function proseText(line: string): string {
	const held: string[] = [];
	const hold = (shown: string) => `\uE000${held.push(shown) - 1}\uE001`;
	let out = "";
	let at = 0;
	while (at < line.length) {
		const open = line.indexOf("`", at);
		if (open === -1) break;
		const width = runLength(line, open);
		// The span closes at the next run of exactly as many backticks; an unmatched run is literal.
		let close = -1;
		for (let next = line.indexOf("`", open + width); next !== -1; ) {
			const length = runLength(line, next);
			if (length === width) {
				close = next;
				break;
			}
			next = line.indexOf("`", next + length);
		}
		if (close === -1) {
			out += line.slice(at, open + width).replace(ESCAPE, (_, mark: string) => hold(mark));
			at = open + width;
			continue;
		}
		let code = line.slice(open + width, close);
		// One space on each side is stripped when both are there and the span is not all spaces (CommonMark).
		if (code.length > 1 && code.startsWith(" ") && code.endsWith(" ") && code.trim()) code = code.slice(1, -1);
		out += line.slice(at, open).replace(ESCAPE, (_, mark: string) => hold(mark)) + hold(code);
		at = close + width;
	}
	out += line.slice(at).replace(ESCAPE, (_, mark: string) => hold(mark));
	return markdownPlainText(out).replace(HELD, (whole, index: string) => held[Number(index)] ?? whole);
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
		// One character at a time in the page's locale (as Find did on the whole text), and a final sigma as a sigma:
		// alone, a capital sigma lower-cases to "σ" even where the word ends, while a reader types "ς" there.
		const lower = text
			.slice(at, at + width)
			.toLocaleLowerCase()
			.replace("ς", "σ");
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

/** How many backticks run from `at`. */
function runLength(line: string, at: number): number {
	let end = at;
	while (line[end] === "`") end++;
	return end - at;
}
