/** The tag being typed in the editor. */
import { readFrontmatter } from "./frontmatter";
import { insideCode } from "./wiki-links";

export interface TagQuery {
	/** Offset of the `#`. */
	from: number;
	tag: string;
	/** In the YAML block a tag stands without its `#`, which would begin a comment. */
	plain: boolean;
}

/** The tag being typed at `offset`: `#` after a space, outside code, links and headings; in the YAML block, on `tags`. */
export function tagQueryAt(text: string, offset: number): TagQuery | null {
	const lineStart = text.lastIndexOf("\n", offset - 1) + 1;
	const before = text.slice(lineStart, offset);
	const typed = /(^|[\s([,])#([\p{L}\p{N}_/-]*)$/u.exec(before);
	if (!typed) return null;
	// `[text](#heading)` names a heading of this page.
	if (/\]\([^)]*$/.test(before)) return null;
	const tag = typed[2] ?? "";
	const from = offset - tag.length - 1;
	if (offset < readFrontmatter(text).bodyStart) {
		const above = text.slice(0, lineStart).split("\n").slice(0, -1);
		const key = /^\s*-\s/.test(before) ? above.findLast(line => !/^\s*-\s/.test(line)) : before;
		return /^tags\s*:/.test(key ?? "") ? { from, tag, plain: true } : null;
	}
	// A `#` that begins a line begins a heading until a letter follows it.
	if (!tag && !before.slice(0, -1).trim()) return null;
	return insideCode(text, offset) ? null : { from, tag, plain: false };
}
