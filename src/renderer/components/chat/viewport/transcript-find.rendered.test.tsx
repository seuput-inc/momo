/**
 * Find's rule, enforced over generated conversations (find-text.ts, find-match.ts): find matches the text the reader
 * sees in each prompt and reply. For every visible word and for phrases that cross each kind of boundary (bold, a
 * link, inline code, inline code that wraps, a block's edge), the count over rows drawn off screen and the marks in
 * the mounted row must both be exactly the occurrences in the visible text, as an independent reference counts them,
 * and each mark must cover exactly the query's text. Reasoning and tool rows are not a prompt's or a reply's text:
 * their words count and mark nothing (`.momo/rules/composer.md` › Find).
 */
import { DOMParser, parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import * as controls from "../../common";
import type { Row } from "../chat-stream-utils";
import { MessageBubble } from "../MessageBubble";
import { tabFindQuery } from "./find-query";
import { partSpans, type VisiblePart, visibleParts } from "./find-text";
import TranscriptFindBar from "./TranscriptFindBar";
import { findHits, prepareFind, rowFindTexts } from "./transcript-find";

const { document, window, Event, HTMLElement, Element, Node, Text } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	Text,
	DOMParser,
	IS_REACT_ACT_ENVIRONMENT: true,
});

beforeAll(() => prepareFind());

it("paints the input before reading rows and cancels a superseded search", async () => {
	let bar!: controls.FindBarProps;
	const field = vi.spyOn(controls, "FindBar").mockImplementation(props => {
		bar = props;
		return <span>{props.status}</span>;
	});
	vi.useFakeTimers();
	vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(callback, 16));
	vi.stubGlobal("cancelAnimationFrame", clearTimeout);
	const root = createRoot(document.createElement("div"));
	const row: Row = {
		kind: "message",
		message: { role: "user", content: "apricot", timestamp: 1 },
	};
	const rows = [row];
	const access = vi.fn(() => row);
	Object.defineProperty(rows, 0, { get: access });
	const showRow = vi.fn();
	try {
		await act(async () =>
			root.render(
				<I18nProvider>
					<TranscriptFindBar
						tabId="tab"
						rows={rows}
						rowKeys={["prompt"]}
						firstRowInView={() => 0}
						showRow={showRow}
						scrollBy={() => {}}
						scrollerRef={{ current: null }}
						focusField={{ current: null }}
						onClose={() => {}}
						mountedKey="prompt"
					/>
				</I18nProvider>,
			),
		);
		await act(() => bar.onQuery("a"));
		expect(bar.query).toBe("a");
		expect(access).not.toHaveBeenCalled();
		await act(async () => vi.advanceTimersByTime(20));
		await act(() => bar.onQuery("apple"));
		expect(access).not.toHaveBeenCalled();
		await act(async () => vi.advanceTimersByTime(20));
		await act(async () => vi.advanceTimersByTime(150));
		expect(access).toHaveBeenCalled();
		expect(bar.canStep).toBe(false);
		expect(showRow).not.toHaveBeenCalled();
		await act(() => bar.onQuery("apricot"));
		await act(async () => vi.advanceTimersByTime(20));
		await act(async () => vi.advanceTimersByTime(150));
		expect(bar.status).toBe("1/1");
		expect(showRow).toHaveBeenCalledWith(0);
		await act(() => bar.onQuery(""));
		await act(() => bar.onQuery("apricot"));
		expect(tabFindQuery("tab")).toBe("");
		await act(async () => vi.advanceTimersByTime(20));
		expect(tabFindQuery("tab")).toBe("apricot");
	} finally {
		await act(async () => root.unmount());
		vi.useRealTimers();
		vi.unstubAllGlobals();
		field.mockRestore();
	}
});

// ── The reference: an independent statement of what a reader would call an occurrence ──────────────────────────────

/** Whole-text normalisation, written apart from find-match.ts's per-cluster one. */
function referenceFold(text: string): string {
	return text
		.normalize("NFKD")
		.toLowerCase()
		.replaceAll("ς", "σ")
		.replaceAll("ı", "i")
		.replaceAll("i̇", "i")
		.replace(/\s+/gu, " ");
}

/** A character that continues the one before it: a combining mark, a Hangul vowel or final, a skin tone, a joiner. */
const CONTINUES = /^(?:\p{M}|[\u1161-\u11ff]|\u200d|\ufe0f|[\u{1f3fb}-\u{1f3ff}])/u;

/** Occurrences of `query` in `visible`, never starting or ending inside a character. */
function referenceCount(visible: string, query: string): number {
	const text = referenceFold(visible);
	const needle = referenceFold(query);
	if (!needle.trim()) return 0;
	let count = 0;
	for (let at = text.indexOf(needle); at !== -1; ) {
		const end = at + needle.length;
		if (!CONTINUES.test(text.slice(at)) && !CONTINUES.test(text.slice(end))) {
			count++;
			at = text.indexOf(needle, end);
		} else at = text.indexOf(needle, at + 1);
	}
	return count;
}

// ── The corpus ───────────────────────────────────────────────────────────────────────────────────────────────────────

/** A deterministic generator (mulberry32), so a failure names a seed that reproduces it. */
function generator(seed: number) {
	let state = seed >>> 0;
	const next = () => {
		state = (state + 0x6d2b79f5) >>> 0;
		let value = state;
		value = Math.imul(value ^ (value >>> 15), value | 1);
		value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
		return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
	};
	const pick = <T,>(items: readonly T[]): T => items[Math.floor(next() * items.length)] as T;
	return { next, pick };
}

/** Words in every script the chat shows, Latin in composed and decomposed forms. No Markdown syntax in any. */
const WORDS = [
	// Korean
	"검색",
	"결과입니다",
	"강조",
	"목록",
	"대화창",
	// Latin with case folds and diacritics, composed and decomposed
	"Café",
	"CAFÉ",
	"naïve",
	"NAÏVE",
	"Straße",
	"résumé",
	"Zoë",
	"release",
	"Notes",
	"build",
	"MARKER",
	// Greek, with final sigma
	"ΦΩΣ",
	"φως",
	"ΟΔΟΣ",
	"λόγος",
	"ΣΟΦΟΣ",
	// Turkish, composed and decomposed capital dotted I
	"İzmir",
	"İzmir",
	"ılık",
	"IŞIK",
	"Iğdır",
	// emoji
	"🚀",
	"👍🏽",
	"😀",
];

interface Block {
	markdown: string;
	visible: string;
}

type Gen = ReturnType<typeof generator>;

/** Every inline and block kind the corpus drew, so the test proves it covered each. */
const drawnKinds = new Set<string>();

const words = (gen: Gen, count: number) => Array.from({ length: count }, () => gen.pick(WORDS));

/** An inline run: plain words, bold, italic, a link, inline code, and inline code that wraps onto the next line. */
function inline(gen: Gen): Block {
	const parts: Block[] = [];
	for (let i = 0; i < 4; i++) {
		const [a = "x", b = "y"] = words(gen, 2);
		const kind = gen.pick(["plain", "bold", "italic", "link", "code", "wrap"] as const);
		drawnKinds.add(`inline:${kind}`);
		if (kind === "plain") parts.push({ markdown: a, visible: a });
		if (kind === "bold") parts.push({ markdown: `**${a}**`, visible: a });
		if (kind === "italic") parts.push({ markdown: `*${a}*`, visible: a });
		if (kind === "link")
			parts.push({ markdown: `[${a} ${b}](https://example.com/hidden-${i})`, visible: `${a} ${b}` });
		if (kind === "code") parts.push({ markdown: `\`${a}\``, visible: a });
		if (kind === "wrap") parts.push({ markdown: `\`${a}\n${b}\``, visible: `${a} ${b}` });
	}
	return { markdown: parts.map(p => p.markdown).join(" "), visible: parts.map(p => p.visible).join(" ") };
}

/** One block of every kind the chat draws. */
function block(gen: Gen): Block {
	const kind = gen.pick(["paragraph", "heading", "list", "listCode", "code", "table", "quote"] as const);
	drawnKinds.add(`block:${kind}`);
	const line = () => inline(gen);
	switch (kind) {
		case "paragraph":
			return line();
		case "heading": {
			const text = words(gen, 2).join(" ");
			return { markdown: `## ${text}`, visible: text };
		}
		case "list": {
			const [a, b, c] = [line(), line(), line()];
			return {
				markdown: `- ${a.markdown}\n  - ${b.markdown}\n- ${c.markdown}`,
				visible: `${a.visible}\n${b.visible}\n${c.visible}`,
			};
		}
		case "listCode": {
			const [a = "x", b = "y"] = words(gen, 2);
			const item = line();
			return {
				markdown: `- ${item.markdown}\n\n  \`\`\`sh\n  ${a} ${b}\n  \`\`\``,
				visible: `${item.visible}\n${a} ${b}`,
			};
		}
		case "code": {
			const [a = "x", b = "y", c = "z"] = words(gen, 3);
			return { markdown: `\`\`\`\n# ${a} ${b}\n${c}\n\`\`\``, visible: `# ${a} ${b}\n${c}` };
		}
		case "table": {
			const [h1 = "a", h2 = "b", c1 = "c", c2 = "d"] = words(gen, 4);
			return {
				markdown: `| ${h1} | ${h2} |\n| --- | --- |\n| ${c1} | ${c2} |`,
				visible: `${h1}\n${h2}\n${c1}\n${c2}`,
			};
		}
		case "quote": {
			const text = line();
			return { markdown: `> ${text.markdown}`, visible: text.visible };
		}
	}
}

interface Case {
	name: string;
	message: AgentMessage;
	/** What the reader sees in the prompt or reply. */
	visible: string;
	/** Checked with the page's locale lower-casing as Turkish does ("I" to "ı"), as on a tr-TR system. */
	turkish?: true;
	/** Queries whose count must be the reference count; with `[query, n]`, also exactly `n`. */
	queries: (string | [string, number])[];
}

function generated(seed: number, role: "user" | "assistant"): Case {
	const gen = generator(seed);
	const blocks = Array.from({ length: 2 + Math.floor(gen.next() * 4) }, () => block(gen));
	const markdown = blocks.map(b => b.markdown).join("\n\n");
	const visible = blocks.map(b => b.visible).join("\n");
	const message = (
		role === "user"
			? { role, content: markdown, timestamp: seed }
			: { role, content: [{ type: "text", text: markdown }], stopReason: "stop", timestamp: seed }
	) as AgentMessage;
	// Every visible word, every pair and triple of neighbours (each kind of boundary lies between some two), and the
	// words in other cases and Unicode forms.
	const tokens = visible.split(/\s+/u).filter(Boolean);
	const queries = new Set<string>();
	for (const [i, token] of tokens.entries()) {
		queries.add(token);
		queries.add(token.toUpperCase());
		queries.add(token.normalize("NFC"));
		queries.add(token.normalize("NFD"));
		if (tokens[i + 1]) queries.add(`${token} ${tokens[i + 1]}`);
		if (tokens[i + 2]) queries.add(`${token} ${tokens[i + 1]} ${tokens[i + 2]}`);
	}
	return { name: `${role} seed ${seed}`, message, visible, queries: [...queries] };
}

/** The three searches the round-5 delta check found broken at 00cdea9, and the round-5 blockers. */
const FIXED: Case[] = [
	{
		name: "a sentence after a code block inside a list item",
		message: { role: "user", content: "- ```sh\n  echo hello\n  ```\n\nShip **release** notes today.", timestamp: 1 },
		visible: "echo hello\nShip release notes today.",
		queries: [
			["release notes", 1],
			["**release**", 0],
			["echo hello", 1],
		],
	},
	{
		name: "a phrase after inline code that wraps",
		message: { role: "user", content: "Use `run\ntest` again, and `id`.", timestamp: 2 },
		visible: "Use run test again, and id.",
		queries: [
			["test again", 1],
			["run test", 1],
			["and id.", 1],
		],
	},
	{
		name: "a decomposed Turkish city name",
		message: { role: "user", content: "İzmir", timestamp: 3 },
		visible: "İzmir",
		queries: [
			["İzmir", 1],
			["İzmir", 1],
			["izmir", 1],
		],
	},
	{
		name: "a code comment and a final sigma",
		message: {
			role: "assistant",
			content: [{ type: "text", text: "```python\n# build_marker\n```\n\nΤο ΦΩΣ, `__init__`." }],
			stopReason: "stop",
			timestamp: 4,
		},
		visible: "# build_marker\nΤο ΦΩΣ, __init__.",
		queries: [
			["# build_marker", 1],
			["φως", 1],
			["__init__", 1],
			["python", 0],
		],
	},
];

/** The round-5 delta check on 9b1b25d: a reply's raw HTML, and a closed <details> (counted, opened on a step to it). */
const HTML_CASES: Case[] = [
	{
		name: "an HTML block in a reply",
		message: {
			role: "assistant",
			content: [{ type: "text", text: "SpringAnchorHere\n\n<div><strong>springtide</strong> chart</div>" }],
			stopReason: "stop",
			timestamp: 7,
		},
		visible: "SpringAnchorHere\nspringtide chart",
		queries: [
			["springtide", 1],
			["springtide chart", 1],
			["<strong>", 0],
		],
	},
	{
		name: "a closed details element in a reply",
		message: {
			role: "assistant",
			content: [{ type: "text", text: "<details><summary>PublicHeader</summary><p>orchidHiddenBody</p></details>" }],
			stopReason: "stop",
			timestamp: 8,
		},
		visible: "PublicHeader\norchidHiddenBody",
		queries: [
			["orchidHiddenBody", 1],
			["PublicHeader", 1],
		],
	},
];

const FOLD_LINES = Array.from({ length: 30 }, (_, i) => `line ${i + 1} 검색 Café`);

const SPECIAL: Case[] = [
	{
		name: "a folded long prompt",
		message: { role: "user", content: `${FOLD_LINES.join("\n")}\nlast φως 🚀`, timestamp: 5 },
		visible: `${FOLD_LINES.join("\n")}\nlast φως 🚀`,
		queries: [["last φως", 1], ["line 30", 1], ["검색 café", 30], "line 1"],
	},
	{
		name: "a reply with reasoning and a tool row",
		message: {
			role: "assistant",
			content: [
				{ type: "thinking", thinking: "reasoningonlyword thought" },
				{ type: "toolCall", id: "call-1", name: "bash", arguments: { command: "echo toolonlyword" } },
				{ type: "text", text: "The visible reply." },
			],
			stopReason: "stop",
			timestamp: 6,
		} as AgentMessage,
		visible: "The visible reply.",
		queries: [
			["reasoningonlyword", 0],
			["toolonlyword", 0],
			["visible reply", 1],
		],
	},
];

const CASES: Case[] = [
	...FIXED,
	...HTML_CASES,
	...SPECIAL,
	...Array.from({ length: 80 }, (_, i) => generated(1000 + i, i % 2 === 0 ? "user" : "assistant")),
];

// ── Drawing and checking ─────────────────────────────────────────────────────────────────────────────────────────────

const mounted: (() => Promise<void>)[] = [];
afterAll(async () => {
	for (const unmount of mounted) await unmount();
});

async function draw(message: AgentMessage): Promise<HTMLElement> {
	const container = document.createElement("div");
	document.body.appendChild(container);
	const root = createRoot(container);
	await act(async () => {
		root.render(
			<I18nProvider>
				<MessageBubble message={message} />
			</I18nProvider>,
		);
	});
	mounted.push(async () => {
		await act(async () => root.unmount());
		container.remove();
	});
	return container;
}

/** The text a mark covers: the part's text between its two ends. */
function markedText(part: VisiblePart, span: ReturnType<typeof partSpans>[number]): string {
	const offset = ([node, at]: [Text, number]) => (part.pieces.find(piece => piece.node === node)?.start ?? -1) + at;
	return part.text.slice(offset(span.start), offset(span.end));
}

let checked = 0;

/** The page's locale case mapping as a tr-TR system has it ("I" to "ı"), for one test: find must not depend on it. */
function turkishLocale(): void {
	const lower = String.prototype.toLocaleLowerCase;
	const upper = String.prototype.toLocaleUpperCase;
	vi.spyOn(String.prototype, "toLocaleLowerCase").mockImplementation(function (this: string) {
		return lower.call(this, "tr");
	});
	vi.spyOn(String.prototype, "toLocaleUpperCase").mockImplementation(function (this: string) {
		return upper.call(this, "tr");
	});
}
afterEach(() => {
	vi.restoreAllMocks();
});

describe("find matches exactly the text a reader sees", () => {
	for (const testCase of CASES) {
		it(testCase.name, async () => {
			if (testCase.turkish) {
				turkishLocale();
				expect("I".toLocaleLowerCase()).toBe("ı");
			}
			const element = await draw(testCase.message);
			const row: Row = { kind: "message", message: testCase.message };
			const live = visibleParts(element);
			// A row drawn off screen reads as the mounted row does.
			expect(rowFindTexts(row)).toEqual(live.map(part => part.text));
			const wrong: string[] = [];
			for (const entry of testCase.queries) {
				const [query, exact] = typeof entry === "string" ? [entry, undefined] : entry;
				const expected = exact ?? referenceCount(testCase.visible, query);
				if (exact !== undefined && referenceCount(testCase.visible, query) !== exact)
					wrong.push(`reference "${query}": ${referenceCount(testCase.visible, query)}, case says ${exact}`);
				const counted = findHits([row], query).length;
				const spans = live.flatMap(part => partSpans(part, query).map(span => markedText(part, span)));
				const offMark = spans.filter(text => referenceFold(text).trim() !== referenceFold(query).trim());
				if (counted !== expected || spans.length !== expected || offMark.length > 0)
					wrong.push(
						`"${query}": visible ${expected}, counted ${counted}, marked ${spans.length} ${JSON.stringify(offMark)}`,
					);
				checked++;
			}
			expect(wrong).toEqual([]);
		});
	}

	it("checked every query of the corpus", () => {
		expect(CASES.length).toBe(88);
		expect(checked).toBeGreaterThan(4000);
		expect([...drawnKinds].sort()).toEqual(
			[
				"block:code",
				"block:heading",
				"block:list",
				"block:listCode",
				"block:paragraph",
				"block:quote",
				"block:table",
				"inline:bold",
				"inline:code",
				"inline:italic",
				"inline:link",
				"inline:plain",
				"inline:wrap",
			].sort(),
		);
	});
});
