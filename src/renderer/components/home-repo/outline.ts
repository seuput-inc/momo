/** A document's headings with their place in the text: the index's for saved text, a line scan while it is edited. */
import type { HomeHeading } from "../../../shared/home-repo";
import { readFrontmatter } from "./frontmatter";
import { normalized } from "./wiki-links";

export interface OutlineItem {
	heading: string;
	level: number;
	/** UTF-16 offset in the text. */
	offset: number;
}

/** The index counts UTF-8 bytes; the editor and strings count UTF-16 units. */
export function savedOutline(text: string, headings: readonly HomeHeading[]): OutlineItem[] {
	const bytes = new TextEncoder().encode(text);
	const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
	let offset = 0;
	let read = 0;
	return headings.map(({ heading, level, startByte }) => {
		if (startByte > read) {
			offset += decoder.decode(bytes.subarray(read, startByte)).length;
			read = startByte;
		}
		return { heading, level, offset };
	});
}

export function draftOutline(text: string): OutlineItem[] {
	const items: OutlineItem[] = [];
	let offset = readFrontmatter(text).bodyStart;
	let fence: string | null = null;
	for (const line of text.slice(offset).split("\n")) {
		const mark = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
		if (mark) {
			const [, ticks = "", rest = ""] = mark;
			if (fence === null) fence = ticks;
			else if (ticks[0] === fence[0] && ticks.length >= fence.length && !rest.trim()) fence = null;
		} else if (fence === null) {
			const heading = /^ {0,3}(#{1,6})[ \t]+(.*?)(?:[ \t]+#+)?[ \t]*\r?$/.exec(line);
			if (heading?.[2]) items.push({ heading: heading[2], level: heading[1]?.length ?? 1, offset });
		}
		offset += line.length + 1;
	}
	return items;
}

const slug = (text: string) =>
	normalized(text)
		.replace(/[^\p{L}\p{M}\p{N}_ -]/gu, "")
		.replace(/ /g, "-");

/** The outline item a link's `#heading` names, by its words or its slug. */
export function findHeading(items: readonly OutlineItem[], heading: string): number {
	const name = normalized(heading);
	const exact = items.findIndex(item => normalized(item.heading) === name);
	return exact >= 0 ? exact : items.findIndex(item => slug(item.heading) === slug(heading));
}

/** The rendered heading of outline item `index`: the same words, counted from the top. */
export function headingElement(root: ParentNode, items: readonly OutlineItem[], index: number): HTMLElement | null {
	const name = items[index]?.heading;
	if (name === undefined) return null;
	const words = (text: string) => slug(text.replace(/[`*_~[\]]/g, ""));
	const same = items.slice(0, index).filter(item => words(item.heading) === words(name)).length;
	const elements = [...root.querySelectorAll<HTMLElement>("h1, h2, h3, h4, h5, h6")];
	return elements.filter(element => words(element.textContent ?? "") === words(name))[same] ?? elements[index] ?? null;
}
