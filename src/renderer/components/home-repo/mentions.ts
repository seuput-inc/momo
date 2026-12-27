/**
 * Unlinked mentions: places where a document's text names another document without linking to it, and the text with
 * that link written in. The Markdown tree decides what is prose, so code, links, headings and HTML never count.
 */
import type { Node, Parent } from "mdast";
import remarkParse from "remark-parse";
import { unified } from "unified";
import type { HomeNode } from "../../../shared/home-repo";
import { remarkGfm, remarkMath } from "../../lib/remark-parse-syntax";
import { withoutWikiMarks } from "./excerpt";
import { readFrontmatter } from "./frontmatter";
import { linkText, normalized, resolveLink, wikiMatches } from "./wiki-links";

type Index = ReadonlyMap<string, string | null>;

export interface MentionTarget {
	path: string;
	names: readonly string[];
}

export interface Mention {
	start: number;
	end: number;
	/** The wiki link to write in its place. */
	link: string;
	/** The line around it, as a reader sees it. */
	before: string;
	text: string;
	after: string;
}

/** The title and the aliases a document is called by. A name that another document shares would lead nowhere. */
export function mentionTarget(node: HomeNode, markdown: string, index: Index): MentionTarget {
	const aliases = readFrontmatter(markdown).fields.find(field => field.key === "aliases")?.values ?? [];
	const names = [...new Set([node.title, ...aliases].map(name => name.trim().normalize("NFC")))].filter(name => {
		if (name.length < 2 || /^[\p{N}\p{P}\s]+$/u.test(name) || /[\n[\]|]/.test(name)) return false;
		const known = index.get(`name:${normalized(name)}`);
		return known === undefined || known === node.path;
	});
	// The longest name first: "검색 순위 결정" is not the mention of "검색 순위" inside it.
	return { path: node.path, names: names.sort((a, b) => b.length - a.length) };
}

const SKIPPED = new Set([
	"heading",
	"link",
	"linkReference",
	"definition",
	"image",
	"imageReference",
	"code",
	"inlineCode",
	"html",
	"math",
	"inlineMath",
]);

interface Prose {
	start: number;
	end: number;
	/** A `|` in a table cell ends the cell, so a link there cannot carry a label. */
	table: boolean;
}

const parser = unified().use(remarkParse).use(remarkGfm).use(remarkMath);

function proseOf(body: string): Prose[] {
	const found: Prose[] = [];
	const walk = (parent: Parent, table: boolean) => {
		// Words between `<a>` and `</a>` or in raw `<code>` are siblings of the tags.
		let open = 0;
		for (const child of parent.children as Node[]) {
			if (child.type === "html") {
				const tags = (child as { value?: string }).value ?? "";
				open += tags.match(/<(?:a|code|pre|kbd)\b/gi)?.length ?? 0;
				open = Math.max(0, open - (tags.match(/<\/(?:a|code|pre|kbd)\s*>/gi)?.length ?? 0));
			}
			if (open > 0 || SKIPPED.has(child.type)) continue;
			const [start, end] = [child.position?.start.offset, child.position?.end.offset];
			if (child.type === "text" && start !== undefined && end !== undefined) found.push({ start, end, table });
			else if ("children" in child) walk(child as Parent, table || child.type === "table");
		}
	};
	walk(parser.parse(body), false);
	return found;
}

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const WORD = /[\p{L}\p{M}\p{N}_]/u;
/** Chinese and Japanese put no space between words. */
const UNSPACED = /[\p{sc=Han}\p{sc=Hiragana}\p{sc=Katakana}]/u;
/** What Korean writes onto a name without a space: particles, and the forms of "to be". */
const PARTICLE =
	/^(?:은|는|이|가|을|를|에|의|와|과|도|로|만|나|랑|이나|이랑|에서|에게|한테|으로|까지|부터|처럼|보다|마다|조차|밖에|뿐|씩|란|이란|라도|이라도|이?라는|이?라고|이?다|입니다|이?고|이?며|인|인데)?(?:서|은|는|도|만|의)?$/;

/** Whether the name at `start`–`end` stands as a word: not a piece of a longer one, a path, a tag or an address. */
function standsAlone(text: string, start: number, end: number): boolean {
	const before = text.slice(Math.max(0, start - 2), start).at(-1) ?? "";
	const rest = text.slice(end, end + 24);
	if (/[[\\#@/]/.test(before) || rest.startsWith("]")) return false;
	if (WORD.test(before) && !UNSPACED.test(text[start] ?? "")) return false;
	if (/[-.]/.test(before) && WORD.test(text[start - 2] ?? "")) return false;
	if (/^[-/]\S/.test(rest) || /^\.[a-z\d]/i.test(rest)) return false;
	if (UNSPACED.test(text[end - 1] ?? "")) return true;
	return PARTICLE.test(/^[\p{L}\p{M}\p{N}_]*/u.exec(rest)?.[0].normalize("NFC") ?? "");
}

/** The link for `text`: the words alone where they already name the page, else the page with the words as its label. */
function linkFor(source: string, text: string, target: string, index: Index, table: boolean): string | null {
	const leads = (raw: string) => !/[#?%[\]|]/.test(raw) && resolveLink(source, raw, true, index).path === target;
	if (leads(text)) return `[[${text}]]`;
	const page = [linkText(target, index), target].find(leads);
	return page && !table ? `[[${page}|${text}]]` : null;
}

/** The name itself has to show in two short lines. */
const BEFORE = 12;
const AFTER = 60;
/** A line as a reader sees it, spaces at its ends kept. */
const plain = (text: string) => withoutWikiMarks(text).replace(/`+|\*\*|~~/g, "");

/** Quick check before a document is parsed: most candidates hold only a part of the name. */
function namePattern(names: readonly string[]): RegExp {
	const forms = names.flatMap(name => [name, name.normalize("NFD")]).map(escaped);
	return new RegExp([...new Set(forms)].join("|"), "giu");
}

export function findMentions(text: string, source: string, target: MentionTarget, index: Index): Mention[] {
	if (target.names.length === 0 || source === target.path) return [];
	const pattern = namePattern(target.names);
	if (text.search(pattern) < 0) return [];
	const { bodyStart, invalid } = readFrontmatter(text);
	if (invalid) return [];
	const links = wikiMatches(text);
	const found: Mention[] = [];
	for (const prose of proseOf(text.slice(bodyStart))) {
		const [from, to] = [prose.start + bodyStart, prose.end + bodyStart];
		for (const match of text.slice(from, to).matchAll(pattern)) {
			const start = from + match.index;
			const end = start + match[0].length;
			if (links.some(link => start < link.end && end > link.start) || !standsAlone(text, start, end)) continue;
			const lineStart = text.lastIndexOf("\n", start - 1) + 1;
			const lineEnd = text.indexOf("\n", end);
			const line = text.slice(lineStart, lineEnd < 0 ? undefined : lineEnd);
			// `[[` still open on this line: someone is writing a link here.
			if (/\[\[[^\]\n]*$/.test(line.slice(0, start - lineStart))) continue;
			const link = linkFor(source, match[0], target.path, index, prose.table);
			if (!link) continue;
			const lead = plain(line.slice(0, start - lineStart)).replace(/^[\s>#*+|-]+/, "");
			const tail = plain(line.slice(end - lineStart)).trimEnd();
			found.push({
				start,
				end,
				link,
				before: lead.length > BEFORE ? `…${lead.slice(-BEFORE).trimStart()}` : lead,
				text: match[0],
				after: tail.length > AFTER ? `${tail.slice(0, AFTER)}…` : tail,
			});
		}
	}
	return found;
}

/** `text` with the link written over the mention. */
export const withLink = (text: string, { start, end, link }: Mention): string =>
	text.slice(0, start) + link + text.slice(end);
