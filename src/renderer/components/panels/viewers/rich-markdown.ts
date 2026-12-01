/**
 * The Files editor's Rich view of a Markdown file (#77 unit 11, F04): the file's source stays the one document
 * (`FileEditor`'s draft, saved through its one `fs.mutate` write), and the Rich view edits it in place.
 *
 * The source is read into blocks (remark with GFM). The text of each paragraph, heading, table cell and fenced code
 * block is one *run*: a source range the view edits as rendered text. An edit replaces only that run's range in the
 * source; every byte outside it (list markers, indentation, table pipes and alignment rows, fences, blank lines,
 * CRLF) stays as it was, and a run whose text did not change writes nothing, so opening the Rich view, or switching
 * back and forth without typing, never changes a byte. Inside a run each inline node keeps its exact source: an
 * untouched word, emphasis marker, link destination, `<br>` or escape is written back as it was read; only the text a
 * person changed is written anew (escaped so it stays text).
 *
 * A run the reader cannot tile exactly (a node without a position, a gap between siblings) and anything else (HTML
 * blocks, front matter, math, definitions, indented code) is shown as its source and edited in the Source view only.
 * Nothing here interprets HTML or follows a link: links are text with their destination as a tooltip, images and
 * inline HTML are shown as their source, and pasted content is inserted as plain text (`RichMarkdownEditor`).
 */
import type { Nodes, PhrasingContent, Root, RootContent, TableCell } from "mdast";
import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import { unified } from "unified";

export type RunKind = "text" | "heading" | "cell" | "code";

/** One editable range of the source. */
export interface Run {
	/** Where the run sits in the block tree; stable while the document's structure is. */
	path: string;
	kind: RunKind;
	start: number;
	end: number;
	/** `source.slice(start, end)` when the document was read. */
	source: string;
	/** The inline nodes the run shows (not for code). */
	nodes: PhrasingContent[];
	/** Code: its text, `\n`-separated. */
	code?: string;
	/** The line ending the document uses. */
	eol: string;
	/** What a new line inside the run starts with (a quote's `> `, a list item's indentation). */
	prefix: string;
	/** Text written into an empty run is followed by this (an empty fenced block's line end). */
	fill?: string;
	/** A fenced code run's opening fence line: text that would close it early is refused. */
	fence?: string;
	/** The run reads back exactly; one that does not is shown, never edited. */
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
	/** Every run by path. */
	runs: Map<string, Run>;
}

const parser = unified().use(remarkParse).use(remarkGfm);

export function eolOf(source: string): string {
	return source.includes("\r\n") ? "\r\n" : "\n";
}

/** The end of a leading YAML/TOML front matter block, or 0. */
function frontMatterEnd(source: string): number {
	const open = /^(---|\+\+\+)[ \t]*\r?\n/.exec(source);
	if (!open) return 0;
	const fence = open[1] ?? "---";
	const close = new RegExp(`\\r?\\n${fence === "---" ? "---" : "\\+\\+\\+"}[ \\t]*(\\r?\\n|$)`).exec(
		source.slice(open[0].length - 1),
	);
	return close ? open[0].length - 1 + close.index + close[0].length : 0;
}

function offsets(node: Nodes): [number, number] | null {
	const start = node.position?.start.offset;
	const end = node.position?.end.offset;
	return typeof start === "number" && typeof end === "number" ? [start, end] : null;
}

/** Whether `nodes` cover `[start, end)` exactly, recursively: every byte of the run belongs to one node. */
function tiles(nodes: readonly Nodes[], start: number, end: number): boolean {
	let at = start;
	for (const node of nodes) {
		const range = offsets(node);
		if (!range || range[0] !== at) return false;
		if ("children" in node && node.children.length > 0) {
			const first = offsets(node.children[0] as Nodes);
			const last = offsets(node.children[node.children.length - 1] as Nodes);
			if (!first || !last || first[0] < range[0] || last[1] > range[1]) return false;
			if (!tiles(node.children as Nodes[], first[0], last[1])) return false;
		}
		at = range[1];
	}
	return at === end;
}

/**
 * What a new line in a run that starts at `start` begins with: the prefix of the run's own second line when it has
 * one (`> `, `  `), else its first line's lead-in with markers turned to spaces (`- [ ] ` → six spaces; `> ` stays).
 */
function continuation(source: string, start: number, end: number): string {
	const inner = source.slice(start, end);
	const second = /\r?\n([ \t>]*)/.exec(inner);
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
	};
}

function phrasingRun(
	source: string,
	eol: string,
	path: string,
	kind: "text" | "heading",
	node: { children: PhrasingContent[] } & Nodes,
): Run | null {
	const range = offsets(node);
	if (!range) return null;
	const children = node.children;
	if (children.length > 0) {
		const first = offsets(children[0] as Nodes);
		const last = offsets(children[children.length - 1] as Nodes);
		if (!first || !last) return { ...makeRun(source, eol, path, kind, range[0], range[0], []), editable: false };
		return makeRun(source, eol, path, kind, first[0], last[1], children);
	}
	// An empty ATX heading: text goes after its `#`s and one space.
	const lead = /^[ \t]*#{1,6}[ \t]?/.exec(source.slice(range[0], range[1]));
	const at = range[0] + (lead ? lead[0].length : 0);
	return { ...makeRun(source, eol, path, kind, at, at, []), editable: kind === "heading" && lead !== null };
}

function cellRun(source: string, eol: string, path: string, cell: TableCell): Run {
	const range = offsets(cell);
	if (!range) return { ...makeRun(source, eol, path, "cell", 0, 0, []), editable: false };
	if (cell.children.length > 0) {
		const first = offsets(cell.children[0] as Nodes);
		const last = offsets(cell.children[cell.children.length - 1] as Nodes);
		if (first && last) return makeRun(source, eol, path, "cell", first[0], last[1], cell.children);
	}
	// An empty cell (`|  |`): text goes after the pipe and one space.
	const text = source.slice(range[0], range[1]);
	const pipe = text.startsWith("|") ? 1 : 0;
	const space = /^[ \t]/.test(text.slice(pipe)) ? 1 : 0;
	const at = range[0] + pipe + space;
	return { ...makeRun(source, eol, path, "cell", at, at, []), editable: cell.children.length === 0 };
}

const FENCE = /^[ \t]{0,3}(`{3,}|~{3,})/;

function codeRun(source: string, eol: string, path: string, node: Nodes & { value: string }): Run | null {
	const range = offsets(node);
	if (!range) return null;
	const text = source.slice(range[0], range[1]);
	const open = FENCE.exec(text);
	const firstBreak = text.indexOf("\n");
	const shown = node.value.replace(/\r\n/g, "\n");
	const locked = (): Run => ({
		...makeRun(source, eol, path, "code", range[0], range[0], []),
		code: shown,
		editable: false,
	});
	if (!open || firstBreak < 0) return locked();
	const fence = open[1] ?? "```";
	const contentStart = range[0] + firstBreak + 1;
	const lastLine = range[0] + text.lastIndexOf("\n") + 1;
	const closing = new RegExp(`^[ \\t]{0,3}${fence[0] === "`" ? "`" : "~"}{${fence.length},}[ \\t]*$`);
	const closed = lastLine >= contentStart && closing.test(source.slice(lastLine, range[1]));
	let contentEnd = range[1];
	let fill: string | undefined;
	if (closed) {
		contentEnd = lastLine === contentStart ? contentStart : lastLine - (source[lastLine - 2] === "\r" ? 2 : 1);
		if (lastLine === contentStart) fill = eol;
	}
	const run: Run = {
		...makeRun(source, eol, path, "code", contentStart, contentEnd, []),
		code: shown,
		fence: text.slice(0, firstBreak).replace(/\r$/, ""),
		...(fill ? { fill } : {}),
	};
	// Inside a quote or a list the lines carry a prefix the value drops: shown, edited in Source.
	run.editable = run.source.replace(/\r\n/g, "\n") === shown;
	return run;
}

function blocksOf(
	source: string,
	eol: string,
	nodes: readonly RootContent[],
	prefix: string,
	skipUntil: number,
): Block[] {
	const blocks: Block[] = [];
	nodes.forEach((node, index) => {
		const key = `${prefix}b${index}`;
		const range = offsets(node);
		if (range && range[1] <= skipUntil) return;
		switch (node.type) {
			case "heading": {
				const run = phrasingRun(source, eol, key, "heading", node);
				if (run) blocks.push({ type: "heading", key, depth: node.depth, run });
				return;
			}
			case "paragraph": {
				const run = phrasingRun(source, eol, key, "text", node);
				if (run) blocks.push({ type: "paragraph", key, run });
				return;
			}
			case "blockquote":
				blocks.push({ type: "quote", key, children: blocksOf(source, eol, node.children, `${key}.`, 0) });
				return;
			case "list":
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
							const head = source.slice(itemRange[0], firstChild ? firstChild[0] : itemRange[1]);
							const mark = /\[([ xX])\]/.exec(head);
							if (mark) task = { checked: item.checked, at: itemRange[0] + mark.index + 1 };
						}
						return { key: itemKey, task, children: blocksOf(source, eol, item.children, `${itemKey}.`, 0) };
					}),
				});
				return;
			case "code": {
				const run = codeRun(source, eol, key, node);
				if (run) blocks.push({ type: "code", key, lang: node.lang ?? null, run });
				return;
			}
			case "table":
				blocks.push({
					type: "table",
					key,
					align: node.align ?? [],
					rows: node.children.map((row, r) =>
						row.children.map((cell, c) => cellRun(source, eol, `${key}.r${r}c${c}`, cell)),
					),
				});
				return;
			case "thematicBreak":
				blocks.push({ type: "rule", key });
				return;
			default:
				blocks.push({ type: "raw", key, text: range ? source.slice(range[0], range[1]) : "" });
		}
	});
	return blocks;
}

function collect(blocks: readonly Block[], runs: Map<string, Run>): void {
	for (const block of blocks) {
		switch (block.type) {
			case "heading":
			case "paragraph":
			case "code":
				runs.set(block.run.path, block.run);
				break;
			case "quote":
				collect(block.children, runs);
				break;
			case "list":
				for (const item of block.items) collect(item.children, runs);
				break;
			case "table":
				for (const row of block.rows) for (const run of row) runs.set(run.path, run);
				break;
		}
	}
}

export function readDocument(source: string): RichDocument {
	const eol = eolOf(source);
	const matter = frontMatterEnd(source);
	const tree = parser.parse(source) as Root;
	const blocks = blocksOf(source, eol, tree.children, "", matter);
	if (matter > 0) blocks.unshift({ type: "raw", key: "matter", text: source.slice(0, matter).replace(/\r?\n$/, "") });
	const runs = new Map<string, Run>();
	collect(blocks, runs);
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
					if (item.key === itemKey) return item;
					const found = find(item.children);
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

function textOf(value: string): string {
	return value.replace(/\r\n?/g, "\n");
}

/** Fills `host` with the run's inline nodes (or a code run's text). Never parses HTML: every node is built. */
export function renderRun(host: HTMLElement, run: Run): void {
	const doc = host.ownerDocument;
	host.replaceChildren();
	if (run.kind === "code") {
		host.append(doc.createTextNode(run.code ?? ""));
		return;
	}
	const source = (node: Nodes): string => {
		const range = offsets(node);
		return range ? run.source.slice(range[0] - run.start, range[1] - run.start) : "";
	};
	const build = (node: PhrasingContent): Node => {
		const src = source(node);
		if (node.type === "text") {
			const span = doc.createElement("span");
			span.dataset.mdSrc = src;
			span.dataset.mdText = textOf(node.value);
			span.textContent = textOf(node.value);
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
			// Shown as its source and kept whole: code spans, images, inline HTML, autolinks, breaks.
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
		const first = offsets(children[0] as Nodes);
		const last = offsets(children[children.length - 1] as Nodes);
		const range = offsets(node);
		const tag =
			node.type === "strong" ? "strong" : node.type === "emphasis" ? "em" : node.type === "delete" ? "del" : "span";
		const element = doc.createElement(tag);
		if (range && first && last) {
			element.dataset.mdOpen = run.source.slice(range[0] - run.start, first[0] - run.start);
			element.dataset.mdClose = run.source.slice(last[1] - run.start, range[1] - run.start);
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
	const lines = out.split("\n");
	return lines
		.map((line, index) =>
			index > 0 || atLineStart
				? line.replace(/^([ \t]*)([#>+\-=]|\d+(?=[.)]))/, (_, space: string, mark: string) =>
						/^\d/.test(mark) ? `${space}${mark}\\` : `${space}\\${mark}`,
					)
				: line,
		)
		.join(run.kind === "cell" ? "<br>" : run.eol + run.prefix);
}

/** The run's source as the page now shows it. */
export function serializeRun(host: HTMLElement, run: Run): string {
	if (run.kind === "code") {
		const text = (host.textContent ?? "").replace(/\r\n?/g, "\n");
		return text.split("\n").join(run.eol);
	}
	// A paragraph's run starts a line; text after a hard break starts one too and, re-written, takes the run's prefix.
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
	const walk = (node: Node): string => {
		if (node.nodeType === 3) {
			const value = (node.nodeValue ?? "").replace(/\r\n?/g, "\n").replace(/\u00a0/g, " ");
			if (!value) return "";
			const out = (needsPrefix ? run.prefix : "") + escapeText(value, run, lineStart);
			lineStart = false;
			needsPrefix = false;
			return out;
		}
		if (node.nodeType !== 1) return "";
		const element = node as HTMLElement;
		const data = element.dataset;
		if (data.mdAtom !== undefined && data.mdSrc !== undefined) return emit(data.mdSrc);
		if (data.mdText !== undefined && data.mdSrc !== undefined) {
			const onlyText = [...element.childNodes].every(child => child.nodeType === 3);
			if (onlyText && element.textContent === data.mdText) return emit(data.mdSrc);
			return children(element);
		}
		const tag = element.tagName.toLowerCase();
		if (data.mdOpen !== undefined && data.mdClose !== undefined) {
			const inner = children(element);
			return inner.length > 0 ? `${data.mdOpen}${inner}${data.mdClose}` : "";
		}
		const wrap = (mark: string) => {
			const inner = children(element);
			return inner.length > 0 ? `${mark}${inner}${mark}` : "";
		};
		switch (tag) {
			case "b":
			case "strong":
				return wrap("**");
			case "i":
			case "em":
				return wrap("*");
			case "s":
			case "strike":
			case "del":
				return wrap("~~");
			case "code": {
				const text = (element.textContent ?? "").replace(/\n/g, " ");
				if (!text) return "";
				const longest = Math.max(0, ...(text.match(/`+/g) ?? []).map(ticks => ticks.length));
				const fence = "`".repeat(longest + 1);
				const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
				return emit(`${needsPrefix ? run.prefix : ""}${fence}${pad}${text}${pad}${fence}`);
			}
			case "br":
				return newline();
			case "div":
			case "p":
				return (element.previousSibling ? newline() : "") + children(element);
			default:
				return children(element);
		}
	};
	const children = (element: Node): string => [...element.childNodes].map(walk).join("");
	return [...host.childNodes].map(walk).join("");
}

/** Whether a code run's text would end its fence early: such text stays out of the source. */
export function closesFence(text: string, fenceLine: string): boolean {
	const fence = FENCE.exec(fenceLine)?.[1];
	if (!fence) return false;
	const mark = fence[0] === "`" ? "`" : "~";
	const closing = new RegExp(`^[ \\t]{0,3}\\${mark}{${fence.length},}[ \\t]*$`);
	return text.split(/\r?\n/).some(line => closing.test(line));
}
