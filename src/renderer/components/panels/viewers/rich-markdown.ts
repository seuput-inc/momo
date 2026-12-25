/**
 * The Files editor's Rich view of a Markdown file (#77 unit 11, F04): the file's source stays the one document
 * (`FileEditor`'s draft, saved through its one `fs.mutate` write), and the Rich view edits it in place.
 *
 * Each paragraph, heading, table cell and fenced code block is one *run* whose exact source range is replaced on edit;
 * everything outside it stays untouched, and opening/switching views changes no byte. Un-tilable runs and raw blocks
 * stay read-only in Rich view. Nothing interprets HTML or follows links.
 */
import type { Nodes, PhrasingContent, Root, RootContent } from "mdast";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { remarkGfm } from "../../../lib/remark-parse-syntax";

export type RunKind = "text" | "heading" | "cell" | "code";

/** One editable range of the source. */
export interface Run {
	path: string;
	kind: RunKind;
	start: number;
	end: number;
	/** `source.slice(start, end)` when the document was read. */
	source: string;
	nodes: PhrasingContent[];
	code?: string;
	eol: string;
	/** What a new line inside the run starts with (a quote's `> `, a list item's indentation). */
	prefix: string;
	fill?: string;
	fence?: string;
	editable: boolean;
}

export type Block =
	| { type: "heading"; key: string; depth: number; run: Run }
	| { type: "paragraph"; key: string; run: Run }
	| { type: "quote"; key: string; children: Block[] }
	| { type: "list"; key: string; ordered: boolean; start: number | null; items: Item[] }
	| { type: "code"; key: string; lang: string | null; run: Run }
	| { type: "table"; key: string; align: Array<"left" | "right" | "center" | null>; rows: Run[][] }
	| { type: "rule"; key: string }
	| { type: "raw"; key: string; text: string };

export interface Item {
	key: string;
	/** A task item's box: `at` is the offset of its mark (` `, `x` or `X`). */
	task: { checked: boolean; at: number } | null;
	children: Block[];
}

export interface RichDocument {
	blocks: Block[];
	eol: string;
	runs: Map<string, Run>;
}

const parser = unified().use(remarkParse).use(remarkGfm);
const FENCE = /^[ \t]{0,3}(`{3,}|~{3,})/;
const closingFenceRe = (fence: string) =>
	new RegExp(`^[ \\t]{0,3}${fence[0] === "`" ? "`" : "~"}{${fence.length},}[ \\t]*$`);

export const eolOf = (source: string) => (source.includes("\r\n") ? "\r\n" : "\n");

/** The end of a leading YAML/TOML front matter block, or 0. */
function frontMatterEnd(source: string): number {
	const open = /^(---|\+\+\+)[ \t]*\r?\n/.exec(source);
	if (!open) return 0;
	const close = new RegExp(`\\r?\\n${open[1] === "---" ? "---" : "\\+\\+\\+"}[ \\t]*(\\r?\\n|$)`).exec(
		source.slice(open[0].length - 1),
	);
	return close ? open[0].length - 1 + close.index + close[0].length : 0;
}

function offsets(node: Nodes): [number, number] | null {
	const start = node.position?.start.offset;
	const end = node.position?.end.offset;
	return typeof start === "number" && typeof end === "number" ? [start, end] : null;
}

function spanOf(nodes: readonly Nodes[]): [number, number] | null {
	if (nodes.length === 0) return null;
	const first = offsets(nodes[0] as Nodes);
	const last = offsets(nodes[nodes.length - 1] as Nodes);
	return first && last ? [first[0], last[1]] : null;
}

/** Whether `nodes` cover `[start, end)` exactly, recursively: every byte of the run belongs to one node. */
function tiles(nodes: readonly Nodes[], start: number, end: number): boolean {
	let at = start;
	for (const node of nodes) {
		const range = offsets(node);
		if (!range || range[0] !== at) return false;
		if ("children" in node && node.children.length > 0) {
			const inner = spanOf(node.children as Nodes[]);
			if (
				!inner ||
				inner[0] < range[0] ||
				inner[1] > range[1] ||
				!tiles(node.children as Nodes[], inner[0], inner[1])
			) {
				return false;
			}
		}
		at = range[1];
	}
	return at === end;
}

/** Continuation prefix for new lines inside a paragraph run. */
function continuation(source: string, start: number, end: number): string {
	const second = /\r?\n([ \t>]*)/.exec(source.slice(start, end));
	if (second) return second[1] ?? "";
	const lineStart = source.lastIndexOf("\n", start - 1) + 1;
	return source.slice(lineStart, start).replace(/[^>\s]/g, " ");
}

function makeRun(
	source: string,
	eol: string,
	path: string,
	kind: RunKind,
	start: number,
	end: number,
	nodes: PhrasingContent[],
	extra?: Partial<Run>,
): Run {
	return {
		path,
		kind,
		start,
		end,
		source: source.slice(start, end),
		nodes,
		eol,
		prefix: kind === "text" ? continuation(source, start, end) : "",
		editable: tiles(nodes, start, end),
		...extra,
	};
}

function inlineRun(
	source: string,
	eol: string,
	path: string,
	kind: "text" | "heading" | "cell",
	node: { children: PhrasingContent[] } & Nodes,
): Run | null {
	const range = offsets(node);
	if (!range) return kind === "cell" ? makeRun(source, eol, path, "cell", 0, 0, [], { editable: false }) : null;
	if (node.children.length > 0) {
		const inner = spanOf(node.children);
		return inner
			? makeRun(source, eol, path, kind, inner[0], inner[1], node.children)
			: makeRun(source, eol, path, kind, range[0], range[0], [], { editable: false });
	}
	const text = source.slice(range[0], range[1]);
	if (kind === "cell") {
		const pipe = text.startsWith("|") ? 1 : 0;
		const at = range[0] + pipe + (/^[ \t]/.test(text.slice(pipe)) ? 1 : 0);
		return makeRun(source, eol, path, "cell", at, at, [], { editable: true });
	}
	const lead = /^[ \t]*#{1,6}[ \t]?/.exec(text);
	const at = range[0] + (lead ? lead[0].length : 0);
	return makeRun(source, eol, path, kind, at, at, [], { editable: kind === "heading" && lead !== null });
}

function codeRun(source: string, eol: string, path: string, node: Nodes & { value: string }): Run | null {
	const range = offsets(node);
	if (!range) return null;
	const text = source.slice(range[0], range[1]);
	const open = FENCE.exec(text);
	const firstBreak = text.indexOf("\n");
	const shown = node.value.replace(/\r\n/g, "\n");
	if (!open || firstBreak < 0)
		return makeRun(source, eol, path, "code", range[0], range[0], [], { code: shown, editable: false });
	const fence = open[1] ?? "```";
	const contentStart = range[0] + firstBreak + 1;
	const lastLine = range[0] + text.lastIndexOf("\n") + 1;
	const closed = lastLine >= contentStart && closingFenceRe(fence).test(source.slice(lastLine, range[1]));
	const contentEnd = closed
		? lastLine === contentStart
			? contentStart
			: lastLine - (source[lastLine - 2] === "\r" ? 2 : 1)
		: range[1];
	const raw = source.slice(contentStart, contentEnd);
	return makeRun(source, eol, path, "code", contentStart, contentEnd, [], {
		code: shown,
		fence: text.slice(0, firstBreak).replace(/\r$/, ""),
		...(closed && lastLine === contentStart ? { fill: eol } : {}),
		editable: raw.replace(/\r\n/g, "\n") === shown,
	});
}

function blocksOf(
	source: string,
	eol: string,
	nodes: readonly RootContent[],
	prefix: string,
	skipUntil: number,
	runs: Map<string, Run>,
): Block[] {
	const blocks: Block[] = [];
	const track = (run: Run) => {
		runs.set(run.path, run);
		return run;
	};
	nodes.forEach((node, index) => {
		const key = `${prefix}b${index}`;
		const range = offsets(node);
		if (range && range[1] <= skipUntil) return;
		if (node.type === "heading" || node.type === "paragraph") {
			const run = inlineRun(source, eol, key, node.type === "heading" ? "heading" : "text", node);
			if (run)
				blocks.push(
					node.type === "heading"
						? { type: "heading", key, depth: node.depth, run: track(run) }
						: { type: "paragraph", key, run: track(run) },
				);
		} else if (node.type === "blockquote") {
			blocks.push({ type: "quote", key, children: blocksOf(source, eol, node.children, `${key}.`, 0, runs) });
		} else if (node.type === "list") {
			blocks.push({
				type: "list",
				key,
				ordered: node.ordered === true,
				start: node.start ?? null,
				items: node.children.map((item, i) => {
					const itemKey = `${key}.i${i}`;
					let task: Item["task"] = null;
					const itemRange = offsets(item);
					if (typeof item.checked === "boolean" && itemRange) {
						const firstChild = item.children[0] ? offsets(item.children[0]) : null;
						const mark = /\[([ xX])\]/.exec(
							source.slice(itemRange[0], firstChild ? firstChild[0] : itemRange[1]),
						);
						if (mark) task = { checked: item.checked, at: itemRange[0] + mark.index + 1 };
					}
					return { key: itemKey, task, children: blocksOf(source, eol, item.children, `${itemKey}.`, 0, runs) };
				}),
			});
		} else if (node.type === "code") {
			const run = codeRun(source, eol, key, node);
			if (run) blocks.push({ type: "code", key, lang: node.lang ?? null, run: track(run) });
		} else if (node.type === "table") {
			blocks.push({
				type: "table",
				key,
				align: node.align ?? [],
				rows: node.children.map((row, r) =>
					row.children.map((cell, c) => track(inlineRun(source, eol, `${key}.r${r}c${c}`, "cell", cell) as Run)),
				),
			});
		} else if (node.type === "thematicBreak") blocks.push({ type: "rule", key });
		else blocks.push({ type: "raw", key, text: range ? source.slice(range[0], range[1]) : "" });
	});
	return blocks;
}

export function readDocument(source: string): RichDocument {
	const eol = eolOf(source);
	const matter = frontMatterEnd(source);
	const runs = new Map<string, Run>();
	const blocks = blocksOf(source, eol, (parser.parse(source) as Root).children, "", matter, runs);
	if (matter > 0) blocks.unshift({ type: "raw", key: "matter", text: source.slice(0, matter).replace(/\r?\n$/, "") });
	return { blocks, eol, runs };
}

/** The source with the run at `path` replaced by `text`; null when the document no longer has that run. */
export function replaceRun(source: string, path: string, text: string): string | null {
	const run = readDocument(source).runs.get(path);
	if (!run?.editable) return null;
	if (text === run.source) return source;
	if (run.fence && closesFence(text, run.fence)) return null;
	const written = run.fill && run.start === run.end && text.length > 0 ? text + run.fill : text;
	return source.slice(0, run.start) + written + source.slice(run.end);
}

/** The source with one task box turned (` ` ↔ `x`); null when it is gone. */
export function toggleTask(source: string, itemKey: string): string | null {
	const find = (blocks: readonly Block[]): Item | null => {
		for (const block of blocks) {
			if (block.type === "quote") {
				const found = find(block.children);
				if (found) return found;
			} else if (block.type === "list") {
				for (const item of block.items) {
					const found = item.key === itemKey ? item : find(item.children);
					if (found) return found;
				}
			}
		}
		return null;
	};
	const item = find(readDocument(source).blocks);
	if (!item?.task) return null;
	return source.slice(0, item.task.at) + (item.task.checked ? " " : "x") + source.slice(item.task.at + 1);
}

// ---------------------------------------------------------------------------------------------------------------
// A run in the page: each inline node becomes an element that keeps its source, so the run reads back exactly.

const ATOMIC = new Set(["inlineCode", "html", "image", "imageReference", "footnoteReference", "break", "inlineMath"]);
const WRAP_MARKS: Readonly<Record<string, string>> = {
	b: "**",
	strong: "**",
	i: "*",
	em: "*",
	s: "~~",
	strike: "~~",
	del: "~~",
};
const INLINE_TAGS: Readonly<Record<string, string>> = { strong: "strong", emphasis: "em", delete: "del" };
const textOf = (value: string) => value.replace(/\r\n?/g, "\n");

/** Fills `host` with the run's inline nodes (or a code run's text). Never parses HTML: every node is built. */
export function renderRun(host: HTMLElement, run: Run): void {
	const doc = host.ownerDocument;
	host.replaceChildren();
	if (run.kind === "code") {
		host.append(doc.createTextNode(run.code ?? ""));
		return;
	}
	const build = (node: PhrasingContent): Node => {
		const range = offsets(node);
		const src = range ? run.source.slice(range[0] - run.start, range[1] - run.start) : "";
		if (node.type === "text") {
			const span = doc.createElement("span");
			span.dataset.mdSrc = src;
			span.dataset.mdText = span.textContent = textOf(node.value);
			return span;
		}
		if (node.type === "html" && /^<br\s*\/?>$/i.test(node.value.trim())) {
			const br = doc.createElement("br");
			br.dataset.mdSrc = src;
			br.dataset.mdAtom = "";
			return br;
		}
		const link =
			(node.type === "link" || node.type === "linkReference") && src.startsWith("[") && node.children.length > 0;
		if (
			ATOMIC.has(node.type) ||
			!("children" in node) ||
			node.children.length === 0 ||
			(node.type === "link" && !link)
		) {
			const chip = doc.createElement(node.type === "inlineCode" ? "code" : "span");
			chip.dataset.mdSrc = src;
			chip.dataset.mdAtom = node.type;
			chip.setAttribute("contenteditable", "false");
			chip.textContent =
				node.type === "inlineCode" ? node.value : node.type === "link" ? src.replace(/^<|>$/g, "") : src;
			if (node.type === "break") chip.replaceChildren(doc.createElement("br"));
			return chip;
		}
		const children = node.children as PhrasingContent[];
		const inner = spanOf(children);
		const element = doc.createElement(INLINE_TAGS[node.type] ?? "span");
		if (range && inner) {
			element.dataset.mdOpen = run.source.slice(range[0] - run.start, inner[0] - run.start);
			element.dataset.mdClose = run.source.slice(inner[1] - run.start, range[1] - run.start);
		}
		if (link) {
			element.dataset.mdLink = "";
			if (node.type === "link") element.title = node.url;
		}
		for (const child of children) element.append(build(child));
		return element;
	};
	for (const node of run.nodes) host.append(build(node));
}

/** Text a person typed, escaped so it reads back as the same text. */
export function escapeText(text: string, run: Pick<Run, "kind" | "eol" | "prefix">, atLineStart: boolean): string {
	let out = text.replace(/[\\`*_[\]<~]/g, "\\$&").replace(/&(?=#?[A-Za-z0-9]+;)/g, "\\&");
	if (run.kind === "cell") out = out.replace(/\|/g, "\\|");
	return out
		.split("\n")
		.map((line, i) =>
			i > 0 || atLineStart
				? line.replace(/^([ \t]*)([#>+\-=]|\d+(?=[.)]))/, (_, s: string, m: string) =>
						/^\d/.test(m) ? `${s}${m}\\` : `${s}\\${m}`,
					)
				: line,
		)
		.join(run.kind === "cell" ? "<br>" : run.eol + run.prefix);
}

/** The run's source as the page now shows it. */
export function serializeRun(host: HTMLElement, run: Run): string {
	if (run.kind === "code")
		return textOf(host.textContent ?? "")
			.split("\n")
			.join(run.eol);
	let lineStart = run.kind === "text";
	let needsPrefix = false;
	const emit = (text: string): string => {
		if (text.length > 0) {
			lineStart = /\n$/.test(text) && run.kind === "text";
			needsPrefix = lineStart;
		}
		return text;
	};
	const newline = (): string => {
		lineStart = run.kind === "text";
		needsPrefix = false;
		return run.kind === "cell" ? "<br>" : run.kind === "heading" ? " " : run.eol + run.prefix;
	};
	const children = (element: Node): string => [...element.childNodes].map(walk).join("");
	const walk = (node: Node): string => {
		if (node.nodeType === 3) {
			const value = textOf(node.nodeValue ?? "").replace(/\u00a0/g, " ");
			if (!value) return "";
			const out = (needsPrefix ? run.prefix : "") + escapeText(value, run, lineStart);
			lineStart = false;
			needsPrefix = false;
			return out;
		}
		if (node.nodeType !== 1) return "";
		const el = node as HTMLElement;
		const data = el.dataset;
		if (data.mdAtom !== undefined && data.mdSrc !== undefined) return emit(data.mdSrc);
		if (data.mdText !== undefined && data.mdSrc !== undefined) {
			return [...el.childNodes].every(c => c.nodeType === 3) && el.textContent === data.mdText
				? emit(data.mdSrc)
				: children(el);
		}
		if (data.mdOpen !== undefined && data.mdClose !== undefined) {
			const inner = children(el);
			return inner ? `${data.mdOpen}${inner}${data.mdClose}` : "";
		}
		const tag = el.tagName.toLowerCase();
		const mark = WRAP_MARKS[tag];
		if (mark) {
			const inner = children(el);
			return inner ? `${mark}${inner}${mark}` : "";
		}
		if (tag === "code") {
			const text = (el.textContent ?? "").replace(/\n/g, " ");
			if (!text) return "";
			const fence = "`".repeat(Math.max(0, ...(text.match(/`+/g) ?? []).map(ticks => ticks.length)) + 1);
			const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
			return emit(`${needsPrefix ? run.prefix : ""}${fence}${pad}${text}${pad}${fence}`);
		}
		if (tag === "br") return newline();
		if (tag === "div" || tag === "p") return (el.previousSibling ? newline() : "") + children(el);
		return children(el);
	};
	return children(host);
}

/** Whether a code run's text would end its fence early: such text stays out of the source. */
export function closesFence(text: string, fenceLine: string): boolean {
	const fence = FENCE.exec(fenceLine)?.[1];
	if (!fence) return false;
	const closing = closingFenceRe(fence);
	return text.split(/\r?\n/).some(line => closing.test(line));
}
