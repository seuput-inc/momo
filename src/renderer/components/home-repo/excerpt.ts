/** The first words of a document or of one of its sections, for a place too small to draw its Markdown. */
import { markdownPlainText } from "../../lib/markdown-plain";
import { readFrontmatter } from "./frontmatter";
import { draftOutline, findHeading } from "./outline";
import { wikiMatches } from "./wiki-links";

/** Wiki links as the words a reader sees. */
export function withoutWikiMarks(text: string): string {
	let plain = "";
	let from = 0;
	for (const { start, end, label } of wikiMatches(text)) {
		plain += text.slice(from, start) + label;
		from = end;
	}
	return plain + text.slice(from);
}

/** Markdown as one line of reading text. */
export const lineOf = (text: string): string => markdownPlainText(withoutWikiMarks(text));

/** The section a heading opens, without the heading itself; null when no heading has that name. */
export function sectionOf(markdown: string, heading: string): string | null {
	const outline = draftOutline(markdown);
	const at = findHeading(outline, heading);
	const start = outline[at];
	if (!start) return null;
	const end = outline.slice(at + 1).find(item => item.level <= start.level)?.offset;
	const text = markdown.slice(start.offset, end);
	const line = text.indexOf("\n");
	return line < 0 ? "" : text.slice(line + 1);
}

export function excerptOf(markdown: string, limit = 220): string {
	const lines: string[] = [];
	let length = 0;
	let fenced = false;
	for (const line of markdown.slice(readFrontmatter(markdown).bodyStart).split("\n")) {
		if (/^ {0,3}(?:`{3}|~{3})/.test(line)) {
			fenced = !fenced;
			continue;
		}
		if (fenced || !line.trim() || /^ {0,3}#{1,6}\s/.test(line) || /^[\s|:-]+$/.test(line)) continue;
		if (/^\s*>\s*\[!\w+\]\s*$/.test(line)) continue;
		const plain = lineOf(line);
		if (!plain) continue;
		lines.push(plain);
		length += plain.length + 1;
		if (length >= limit) break;
	}
	const text = lines.join(" ");
	return text.length > limit ? `${text.slice(0, limit).trimEnd()}…` : text;
}
