/**
 * Wiki links as the home repo's index reads them (native/momo/crates/services/src/home_repo/index/markdown.rs):
 * `[[name]]`, `[[folder/page.md#Heading|label]]`. The native index is the authority for saved text (its edges say where
 * a link goes); the same lookup rules run here for text that is not saved yet. Code never holds a link.
 */
import type { Link, Parent, Root, RootContent } from "mdast";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";

/** In-page address of a wiki link in the rendered tree. A fragment passes the sanitizer without a custom scheme. */
export const WIKI_HREF = "#home-wiki=";

export interface WikiMatch {
	start: number;
	end: number;
	/** The destination as the index stores it (`rawTarget`): trimmed, with its `#heading`, without the label. */
	raw: string;
	label: string;
}

const WIKI = /!?\[\[([^[\]\n]+)\]\]/g;

export function wikiMatches(text: string): WikiMatch[] {
	return [...text.matchAll(WIKI)].flatMap(match => {
		const [target = "", ...label] = (match[1] ?? "").split("|");
		const raw = target.trim();
		if (!raw) return [];
		return [{ start: match.index, end: match.index + match[0].length, raw, label: label.join("|").trim() || raw }];
	});
}

/** Which `[[` pairs of a text node were written `\[[` in the source: they are words, not links. */
function escapedPairs(value: string, source: string): boolean[] {
	const pairs = source.match(/\\?\[\\?\[/g) ?? [];
	return pairs.length === (value.match(/\[\[/g)?.length ?? 0) ? pairs.map(pair => pair.includes("\\")) : [];
}

/** Turns wiki links in prose into links. It walks text nodes only, so inline code and code blocks keep their brackets. */
export function remarkWikiLinks() {
	return (tree: Root, file: { value: unknown }) => {
		const source = String(file.value);
		const walk = (parent: Parent) => {
			parent.children = parent.children.flatMap((child): RootContent[] => {
				if (child.type === "link" || child.type === "linkReference") return [child];
				if ("children" in child) {
					walk(child);
					return [child];
				}
				if (child.type !== "text" || !child.value.includes("[[")) return [child];
				const { value, position } = child;
				const written = position ? source.slice(position.start.offset, position.end.offset) : "";
				const escaped = written.includes("\\[") ? escapedPairs(value, written) : [];
				const parts: RootContent[] = [];
				let from = 0;
				for (const { start, end, raw, label } of wikiMatches(value)) {
					const pair = value.slice(0, value.indexOf("[[", start)).split("[[").length - 1;
					if (escaped[pair]) continue;
					if (start > from) parts.push({ type: "text", value: value.slice(from, start) });
					const link: Link = {
						type: "link",
						url: `${WIKI_HREF}${encodeURIComponent(raw)}`,
						children: [{ type: "text", value: label }],
					};
					parts.push(link);
					from = end;
				}
				if (from < value.length) parts.push({ type: "text", value: value.slice(from) });
				return parts;
			});
		};
		walk(tree);
	};
}

export function decoded(text: string): string {
	try {
		return decodeURIComponent(text);
	} catch {
		return text;
	}
}

/** The index's comparison form of a path, a name or a heading. */
export const normalized = (text: string): string => text.trim().normalize("NFC").toLowerCase();

export const stemOf = (path: string): string => path.slice(path.lastIndexOf("/") + 1).replace(/\.[^.]*$/, "");

/** Name and path lookups over the documents; a name two documents share leads nowhere, as in the index. */
export function linkIndex(nodes: readonly HomeNode[]): ReadonlyMap<string, string | null> {
	const index = new Map<string, string | null>();
	const add = (key: string, path: string) => {
		const known = index.get(key);
		index.set(key, known === undefined || known === path ? path : null);
	};
	for (const { path, title } of nodes) {
		add(`path:${normalized(path)}`, path);
		add(`name:${normalized(stemOf(path))}`, path);
		add(`name:${normalized(title)}`, path);
	}
	return index;
}

export interface LinkTarget {
	path: string | null;
	heading?: string;
}

/** Where a link leads by the index's own rules, for text the index has not read yet. */
export function resolveLink(
	source: string,
	raw: string,
	wiki: boolean,
	index: ReadonlyMap<string, string | null>,
): LinkTarget {
	const hash = raw.indexOf("#");
	const heading = hash < 0 ? "" : decoded(raw.slice(hash + 1)).trim();
	const dest = decoded((hash < 0 ? raw : raw.slice(0, hash)).split("?", 1)[0] ?? "").trim();
	const target = (path: string | null): LinkTarget => (heading ? { path, heading } : { path });
	if (!dest) return target(source);
	if (/[:\\]/.test(dest) || dest.startsWith("/")) return target(null);
	const markdown = dest.toLowerCase().endsWith(".md");
	if (wiki && !dest.includes("/") && !markdown) return target(index.get(`name:${normalized(dest)}`) ?? null);
	const path = !wiki || /^\.\.?\//.test(dest) ? source.split("/").slice(0, -1) : [];
	for (const segment of dest.split("/")) {
		if (segment === "" || segment === ".") continue;
		if (segment === "..") {
			if (path.length === 0) return target(null);
			path.pop();
		} else if (segment.startsWith(".")) return target(null);
		else path.push(segment);
	}
	return target(index.get(`path:${normalized(`${path.join("/")}${markdown ? "" : ".md"}`)}`) ?? null);
}

/** The saved document's own edge for this link (it also knows aliases), else the lookup above. */
export function linkTarget(
	source: string,
	raw: string,
	wiki: boolean,
	edges: readonly HomeEdge[],
	index: ReadonlyMap<string, string | null>,
): LinkTarget {
	const edge = edges.find(item => item.kind === (wiki ? "wiki" : "markdown") && item.rawTarget === raw && item.target);
	return edge ? { path: edge.target, heading: edge.targetHeading } : resolveLink(source, raw, wiki, index);
}

export interface WikiQuery {
	/** Offset of the typed text after `[[`. */
	from: number;
	/** The document part typed so far. */
	name: string;
	/** Set once a `#` was typed: the heading part. */
	heading?: string;
}

/** Whether `offset` sits in a fenced block or an inline code span. */
export function insideCode(text: string, offset: number): boolean {
	const lineStart = text.lastIndexOf("\n", offset - 1) + 1;
	let fence: string | null = null;
	for (const line of text.slice(0, lineStart).split("\n")) {
		const mark = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(line);
		if (!mark) continue;
		const [, ticks = "", rest = ""] = mark;
		if (fence === null) {
			if (ticks[0] === "~" || !rest.includes("`")) fence = ticks;
		} else if (ticks[0] === fence[0] && ticks.length >= fence.length && !rest.trim()) fence = null;
	}
	if (fence !== null) return true;
	const lineEnd = text.indexOf("\n", offset);
	const line = text.slice(lineStart, lineEnd < 0 ? undefined : lineEnd);
	const at = offset - lineStart;
	const runs = [...line.matchAll(/`+/g)];
	for (let open = 0; open < runs.length; open++) {
		const start = runs[open]?.index ?? 0;
		const ticks = runs[open]?.[0].length ?? 0;
		if (start >= at) return false;
		const close = runs.findIndex((run, index) => index > open && run[0].length === ticks);
		// A span still being typed has no end yet.
		if (close < 0) return true;
		if ((runs[close]?.index ?? 0) >= at) return true;
		open = close;
	}
	return false;
}

/** The link being typed at `offset`: an open `[[` on the same line, outside code, before its label. */
export function wikiQueryAt(text: string, offset: number): WikiQuery | null {
	const lineStart = text.lastIndexOf("\n", offset - 1) + 1;
	const open = /\[\[([^[\]\n|]*)$/.exec(text.slice(lineStart, offset));
	if (!open) return null;
	const typed = open[1] ?? "";
	if (text[lineStart + open.index - 1] === "\\" || insideCode(text, offset)) return null;
	const hash = typed.indexOf("#");
	return {
		from: offset - typed.length,
		name: hash < 0 ? typed : typed.slice(0, hash),
		...(hash < 0 ? {} : { heading: typed.slice(hash + 1) }),
	};
}

/** What to write for a link to `path`: its short name where that is unique, else its path. */
export function linkText(path: string, index: ReadonlyMap<string, string | null>): string {
	const stem = stemOf(path);
	return index.get(`name:${normalized(stem)}`) === path ? stem : path;
}
