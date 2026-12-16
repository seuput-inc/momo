/**
 * GitHub-flavored structure in assistant markdown: footnotes whose refs and
 * backrefs reach their (prefixed) targets, task lists, table alignment,
 * alerts, heading anchors and in-document links, plain unlabeled fences,
 * mermaid source view, code wrap, streaming-safe fences, and the link
 * schemes the transcript opens (local://, mailto:).
 */
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { useUiStore } from "../stores/ui";
import { readStyles } from "../styles/stylesheet-test-source";
import { loadHljs } from "./highlight";
import { I18nProvider } from "./i18n";
import { loadWordFade, MarkdownRenderer, preloadMarkdownPipeline } from "./markdown";

// A diagram that never finishes drawing: the figure stays in its Preview/Code state. Left to mermaid, a
// slow or fast runner decides whether the render has already failed (and the figure given way to plain
// code) by the time the test looks.
vi.mock("mermaid", () => ({ default: { initialize: () => undefined, render: () => new Promise(() => undefined) } }));

beforeAll(async () => {
	await preloadMarkdownPipeline();
	// The streaming word fade is its own chunk; a page loads it with its first streaming reply.
	await loadWordFade();
	await loadHljs();
});

function html(content: string, streaming?: boolean): string {
	return renderToStaticMarkup(
		<I18nProvider>
			<MarkdownRenderer content={content} streaming={streaming} />
		</I18nProvider>,
	);
}

function doc(content: string, streaming?: boolean): Document {
	return parseHTML(`<html><body>${html(content, streaming)}</body></html>`).document as unknown as Document;
}

describe("footnotes", () => {
	it("keeps prefixed ids so refs and backrefs point at each other", () => {
		const page = doc("Claim[^src].\n\n[^src]: The source.");
		const ref = page.querySelector("sup a");
		expect(ref?.getAttribute("href")).toBe("#fn-src");
		expect(ref?.getAttribute("id")).toBe("user-content-fnref-src");
		expect(ref?.hasAttribute("data-footnote-ref")).toBe(true);
		const note = page.querySelector("section[data-footnotes] li");
		expect(note?.getAttribute("id")).toBe("user-content-fn-src");
		const back = note?.querySelector("a[data-footnote-backref]");
		expect(back?.getAttribute("href")).toBe("#fnref-src");
		expect(back?.getAttribute("aria-label")).toBeTruthy();
	});

	it("prefixes ids raw HTML brings, so nothing can shadow an app element", () => {
		const page = doc('<h2 id="omp">Title</h2>\n\n<a id="root" href="#x">x</a>');
		expect(page.querySelector("h2")?.getAttribute("id")).toBe("user-content-omp");
		expect(page.querySelector("a")?.getAttribute("id")).toBe("user-content-root");
	});
});

describe("task lists", () => {
	it("marks the list and its items so the bullet gives way to the checkbox", () => {
		const page = doc("- [x] done\n- [ ] next");
		expect(page.querySelector("ul")?.getAttribute("class")).toContain("contains-task-list");
		const items = page.querySelectorAll("li");
		expect(items).toHaveLength(2);
		for (const item of items) expect(item.getAttribute("class")).toContain("task-list-item");
	});

	it("keeps raw HTML from claiming any other class on lists", () => {
		const page = doc('<ul class="fixed inset-0"><li class="task-list-item absolute">x</li></ul>');
		expect(page.querySelector("ul")?.getAttribute("class") ?? "").not.toContain("fixed");
		expect(page.querySelector("li")?.getAttribute("class") ?? "").not.toContain("absolute");
	});

	// Measured on the harness (1400 px and 390 px, both themes): in the line, the box and its gap pushed an item's
	// words 6.6 px right of the bullet list above (x 375 against 368).
	it("starts an item's words where a bullet's start: the checkbox fills the list's gutter and no room in the line", () => {
		const css = readStyles("components").replace(/\/\*[\s\S]*?\*\//g, "");
		const rule = (selector: string): string => {
			const at = css.indexOf(`\n${selector} {`);
			expect(at, selector).toBeGreaterThan(-1);
			return css.slice(at, css.indexOf("}", at));
		};
		const em = (text: string, property: string): number[] => {
			const value = new RegExp(`\\s${property}:\\s*([^;]+);`).exec(text)?.[1] ?? "";
			return value.split(/\s+/).map(part => Number.parseFloat(part));
		};
		// A task list is indented like every list: no rule of its own, and the editorial one leaves none out.
		expect(css).not.toMatch(/\.contains-task-list\s*\{/);
		expect(css).not.toContain(":not(.contains-task-list)");
		const list = rule(".omp-transcript-editorial .markdown-body :is(ul, ol)");
		const box = rule('.markdown-body .task-list-item input[type="checkbox"]');
		expect(box).toMatch(/\sfloat:\s*inline-start;/);
		const [pull = Number.NaN, gap = Number.NaN] = em(box, "margin-inline");
		const [width = Number.NaN] = em(box, "width");
		// Pulled back by the gutter's width, and box + gap fill exactly that: the line starts at the item's edge.
		expect(-pull).toBeCloseTo(em(list, "padding-inline-start")[0] ?? Number.NaN, 5);
		expect(pull + width + gap).toBeCloseTo(0, 5);
	});
});

describe("tables", () => {
	it("aligns header and body cells as the delimiter row says", () => {
		const page = doc("| Name | Count | Note |\n|:-----|:-----:|-----:|\n| a | 1 | x |");
		const [left, center, right] = Array.from(page.querySelectorAll("th"));
		expect(left?.getAttribute("style") ?? "").toContain("text-align:left");
		expect(center?.getAttribute("style") ?? "").toContain("text-align:center");
		expect(right?.getAttribute("style") ?? "").toContain("text-align:right");
		expect(page.querySelectorAll("td")[2]?.getAttribute("style") ?? "").toContain("text-align:right");
		expect(center?.textContent).toBe("Count");
	});

	it("says how much text a cell holds, a wide glyph counting twice", () => {
		const latin = "The header row stays on one line while the cells wrap";
		const page = doc(
			[
				"| a | b | c | d | e |",
				"|---|---|---|---|---|",
				`| fits | ${latin} | **${"x".repeat(30)}** ${"y".repeat(30)} | 가로로 넘치는 표의 긴 메모 칸 | 짧은 칸 |`,
			].join("\n"),
		);
		const kinds = Array.from(page.querySelectorAll("td")).map(cell => cell.getAttribute("data-cell-text"));
		// 4, 52 and 61 letters; 13 Hangul and 4 spaces read as 30 letters wide, 3 and 1 as 7.
		expect(kinds).toEqual(["short", "long", "prose", "long", "short"]);
	});

	// Measured at 390 px in the harness's seven-column table: a 57-letter cell in a middle column stood three lines
	// at 14em (row 79 px) and two at 17em (57 px); a 90-letter note in the last column three at 20em, two at 22em.
	it("gives a long cell room to end in two lines on a phone, a cell out of view setting its row's height too", () => {
		const css = readStyles("components").replace(/\/\*[\s\S]*?\*\//g, "");
		const phone = css.slice(css.indexOf("@container omp-workspace (max-width: 600px) {\n\t.markdown-body td:not("));
		const minWidth = (kind: string): number =>
			Number(new RegExp(`td\\[data-cell-text="${kind}"\\] \\{\\s*min-width: ([\\d.]+)em;`).exec(phone)?.[1]);
		// A Latin letter averages half an em and a cell's padding takes 0.9em: 59 letters in two lines need 15.7em.
		expect(minWidth("long")).toBeGreaterThanOrEqual(59 / 2 / 2 + 0.9);
		// The widest cell still leaves the next column's edge on a 390 px screen (a 366 px column of 14 px text).
		expect(minWidth("prose")).toBeGreaterThan(minWidth("long"));
		expect(minWidth("prose") * 14).toBeLessThan(366 - 24);
	});

	// components.css keeps a phone's cell 7 em wide unless it is `short`: four short columns at 7 em each overflowed
	// a 390 px column, and a table whose text all fit drew the edge shade of one that scrolls.
	it("marks a cell by how much text it holds", () => {
		const prose = "This note runs well past sixty characters so the phone keeps it readable.";
		const page = doc(
			`| A | B | C | D | E | F |\n|---|---|---|---|---|---|\n| 2,156,302 | ✅ | 합격 완료 | 다크 라이트 테마 | Phone first screen JS sizes | ${prose} |\n|  | \`all\` | Prompt section | x | x | x |`,
		);
		const marks = Array.from(page.querySelectorAll("td")).map(cell => cell.getAttribute("data-cell-text"));
		// A wide (Hangul) letter counts as two: four of them are short, seven are not.
		expect(marks.slice(0, 6)).toEqual(["short", "short", "short", null, "long", "prose"]);
		// An empty cell and a code span are short; a two-word label of 14 letters is not.
		expect(marks.slice(6, 9)).toEqual(["short", "short", null]);
	});

	it("draws the scroll shade inside its cover and ends the last column at the table's edge", () => {
		const css = readFileSync(new URL("../styles/components.css", import.meta.url), "utf8");
		// The shade is one pixel short on every side: at full height it ran a device pixel past the cover on a block
		// of fractional height, a dash under the block's corner that came and went while the page scrolled.
		const shades = css.match(/var\(--sc-scroll-shade\) 1px, transparent\) (?:left|right) center \/ [^,;]+/g) ?? [];
		expect(shades).toHaveLength(2);
		for (const shade of shades) expect(shade).toMatch(/\/ 0\.75rem calc\(100% - 2px\) no-repeat scroll$/);
		expect(css).toMatch(
			/\.omp-transcript-editorial \.markdown-body :is\(th, td\):last-child \{\s*padding-inline-end: 0;/,
		);
		expect(css).toMatch(/\.markdown-body td:not\(\[data-cell-text="short"\]\) \{\s*min-width: 7em;/);
	});
});

describe("GitHub alerts", () => {
	it("renders the marker as a labeled alert and drops it from the body", () => {
		const page = doc("> [!WARNING]\n> Back up first.");
		const alert = page.querySelector("blockquote[data-alert='warning']");
		expect(alert).not.toBeNull();
		expect(alert?.querySelector("[data-alert-title]")?.textContent).toBe("Warning");
		expect(alert?.textContent).toContain("Back up first.");
		expect(alert?.textContent).not.toContain("[!WARNING]");
	});

	it("knows all five kinds, case-insensitively", () => {
		for (const kind of ["note", "tip", "important", "warning", "caution"]) {
			const page = doc(`> [!${kind}]\n> body`);
			expect(page.querySelector("blockquote")?.getAttribute("data-alert")).toBe(kind);
		}
	});

	it("leaves a marker that shares its line, and raw HTML attributes, as a plain quote", () => {
		expect(doc("> [!NOTE] inline\n> body").querySelector("blockquote")?.hasAttribute("data-alert")).toBe(false);
		expect(doc("> [!NOTE] **inline**\n> body").querySelector("blockquote")?.hasAttribute("data-alert")).toBe(false);
		const raw = doc('<blockquote data-alert="caution">raw</blockquote>');
		expect(raw.querySelector("blockquote")?.hasAttribute("data-alert")).toBe(false);
	});

	it("never sets quotes in italics", () => {
		expect(doc("> quoted").querySelector("blockquote")?.getAttribute("class") ?? "").not.toContain("italic");
	});
});

describe("heading anchors", () => {
	it("gives headings GitHub's ids, numbering repeats", () => {
		const page = doc("# Getting Started!\n\n## Getting Started\n\n### 설치 방법");
		const ids = Array.from(page.querySelectorAll("h1, h2, h3")).map(heading => heading.getAttribute("id"));
		expect(ids).toEqual(["user-content-getting-started", "user-content-getting-started-1", "user-content-설치-방법"]);
	});
});

describe("code fences", () => {
	it("leaves an unlabeled fence plain instead of guessing a language", () => {
		const page = doc("```\nconst x = 1;\nfunction f() { return x; }\n```");
		expect(page.querySelector("pre code")?.querySelector("[class^='hljs-']")).toBeNull();
		expect(page.body.textContent).toContain("Plain text");
		const labeled = doc("```ts\nconst x = 1;\n```");
		expect(labeled.querySelector("pre code")?.querySelector("[class^='hljs-']")).not.toBeNull();
	});

	it("offers a wrap toggle on markdown fences", () => {
		expect(doc("```ts\nconst x = 1;\n```").querySelector("[data-code-wrap]")).not.toBeNull();
	});

	it("keeps a streaming fence plain: no highlight, no diagram", () => {
		const page = doc("```ts\nconst x = 1;\n```\n\n```mermaid\ngraph TD\nA-->B\n```", true);
		expect(page.querySelector("pre code")?.querySelector("[class^='hljs-']")).toBeNull();
		expect(page.querySelector("[data-figure-mode]")).toBeNull();
		expect(page.body.textContent).toContain("graph TD");
	});

	it("draws the fence a stream ends inside as plain text in a light block, the full block once it closes", () => {
		const live = (content: string) =>
			parseHTML(
				`<html><body>${renderToStaticMarkup(
					<I18nProvider>
						<MarkdownRenderer codeLineNumbers content={content} streaming />
					</I18nProvider>,
				)}</body></html>`,
			).document as unknown as Document;
		const open = live("Intro\n\n```ts\nconst x = 1;\nconst y");
		const light = open.querySelector("[data-code-streaming]");
		expect(light?.querySelector("pre code")?.textContent).toBe("const x = 1;\nconst y");
		expect(light?.querySelector("[data-figure-title]")?.textContent).toBe("TypeScript");
		// No highlight, gutter or actions: each chunk changes one text node.
		expect(light?.querySelector("[class^='hljs-']")).toBeNull();
		expect(light?.querySelector('div[aria-hidden="true"]')).toBeNull();
		expect(light?.querySelector("button")).toBeNull();
		// A fence the same source already closed keeps its full block beside it.
		const both = live("```sh\nls\n```\n\n```ts\nconst y");
		expect(both.querySelectorAll("[data-code-streaming]")).toHaveLength(1);
		expect(both.querySelectorAll("[data-code-wrap]")).toHaveLength(1);
		expect(both.querySelector("[data-code-streaming]")?.textContent).toContain("const y");
		const closed = live("Intro\n\n```ts\nconst x = 1;\n```\n");
		expect(closed.querySelector("[data-code-streaming]")).toBeNull();
		expect(closed.querySelector("[data-code-wrap]")).not.toBeNull();
		expect(doc("Intro\n\n```ts\nconst x = 1;\nconst y").querySelector("[data-code-streaming]")).toBeNull();
	});
});

// ── Interactive (linkedom DOM) ─────────────────────────────────────────────

const dom = parseHTML('<html data-theme="dark"><body></body></html>');
let container: HTMLElement | undefined;
let root: Root | undefined;

async function mount(element: ReactElement): Promise<HTMLElement> {
	const globals = globalThis as Record<string, unknown>;
	Object.assign(globals, {
		document: dom.document,
		window: dom.window,
		Event: dom.Event,
		HTMLElement: dom.HTMLElement,
		Element: dom.Element,
		Node: dom.Node,
		MutationObserver: dom.MutationObserver,
		IS_REACT_ACT_ENVIRONMENT: true,
	});
	container = dom.document.createElement("div") as unknown as HTMLElement;
	dom.document.body.appendChild(container as never);
	root = createRoot(container);
	await act(async () => root?.render(<I18nProvider>{element}</I18nProvider>));
	return container;
}

async function click(element: Element | null | undefined): Promise<void> {
	if (!element) throw new Error("nothing to click");
	await act(async () => {
		element.dispatchEvent(new dom.window.Event("click", { bubbles: true, cancelable: true }) as unknown as Event);
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	root = undefined;
	container = undefined;
	useUiStore.setState({ filePreviewPath: null });
	Reflect.deleteProperty(dom.window, "omp");
});

function stubScroll(): Element[] {
	const scrolled: Element[] = [];
	const proto = dom.Element.prototype as unknown as { scrollIntoView?: () => void; focus?: () => void };
	proto.scrollIntoView = function (this: Element) {
		scrolled.push(this);
	};
	proto.focus ??= () => {};
	return scrolled;
}

describe("in-document links", () => {
	it("scrolls a footnote ref to its note and the backref back", async () => {
		const scrolled = stubScroll();
		const view = await mount(<MarkdownRenderer content={"Claim[^1].\n\n[^1]: The source."} />);
		await click(view.querySelector("a[data-footnote-ref]"));
		expect(scrolled.at(-1)?.getAttribute("id")).toBe("user-content-fn-1");
		await click(view.querySelector("a[data-footnote-backref]"));
		expect(scrolled.at(-1)?.getAttribute("id")).toBe("user-content-fnref-1");
	});

	it("scrolls a #heading link to the heading in the same message", async () => {
		const scrolled = stubScroll();
		const view = await mount(<MarkdownRenderer content={"See [setup](#setup-steps).\n\n## Setup steps\n\nDo it."} />);
		await click(view.querySelector('a[href="#setup-steps"]'));
		expect(scrolled.at(-1)?.tagName.toLowerCase()).toBe("h2");
	});
});

describe("link schemes", () => {
	it("opens a local:// link as the session file stock resolves", async () => {
		const resolveLocalUrl = vi.fn(async () => ({ success: true, data: { path: "/s/local/PLAN.md" } }));
		Object.assign(dom.window, { omp: { rpc: { resolveLocalUrl }, system: { openExternal: vi.fn() } } });
		const view = await mount(<MarkdownRenderer content="Read [the plan](local://PLAN.md)." />);
		const link = view.querySelector("a");
		expect(link?.getAttribute("href")).toBe("local://PLAN.md");
		await click(link);
		expect(resolveLocalUrl).toHaveBeenCalledWith("local://PLAN.md");
		expect(useUiStore.getState().filePreviewPath).toBe("/s/local/PLAN.md");
	});

	it("hands a mailto: link to the system", async () => {
		const openExternal = vi.fn();
		Object.assign(dom.window, { omp: { system: { openExternal } } });
		const view = await mount(<MarkdownRenderer content="Write to [dev](mailto:dev@example.com)." />);
		await click(view.querySelector("a"));
		expect(openExternal).toHaveBeenCalledWith("mailto:dev@example.com");
	});
});

describe("mermaid and wrap controls", () => {
	it("shows a mermaid fence's source on request", async () => {
		const view = await mount(<MarkdownRenderer content={"```mermaid\ngraph TD\n  A --> B\n```"} />);
		const code = view.querySelector('[data-figure-mode-button="code"]');
		await click(code);
		expect(view.querySelector(".omp-code-block")?.textContent).toContain("A --> B");
	});

	it("wraps long lines and steps the gutter aside", async () => {
		const view = await mount(<MarkdownRenderer codeLineNumbers content={"```ts\nconst x = 1;\n```"} />);
		expect(view.querySelector("pre[data-code-wrapped]")).toBeNull();
		await click(view.querySelector("[data-code-wrap]"));
		expect(view.querySelector("[data-code-wrap]")?.getAttribute("aria-pressed")).toBe("true");
		expect(view.querySelector("pre[data-code-wrapped]")).not.toBeNull();
		expect(view.querySelector('div[aria-hidden="true"]')).toBeNull();
	});
});

describe("list item numbers", () => {
	const values = (content: string) =>
		[...doc(content).querySelectorAll("ol > li")].map(li => [li.getAttribute("value"), li.textContent?.trim()]);

	it("keeps each typed number, as Orca's chat does, where CommonMark would count up from the first", () => {
		expect(values("1. one\n3. three\n7. seven")).toEqual([
			["1", "one"],
			["3", "three"],
			["7", "seven"],
		]);
	});

	it("counts a list that repeats one number up from it", () => {
		expect(values("1. a\n1. b\n1. c")).toEqual([
			[null, "a"],
			[null, "b"],
			[null, "c"],
		]);
		expect(values("2. a\n3. b")).toEqual([
			["2", "a"],
			["3", "b"],
		]);
	});
});

describe("streaming word fade", () => {
	const words = (content: string, fadeFrom?: number) => {
		const page = parseHTML(
			`<html><body>${renderToStaticMarkup(
				<I18nProvider>
					<MarkdownRenderer content={content} fadeFrom={fadeFrom} streaming />
				</I18nProvider>,
			)}</body></html>`,
		).document as unknown as Document;
		return {
			fading: [...page.querySelectorAll("[data-word]")].map(word => word.textContent),
			text: page.querySelector(".markdown-body")?.textContent,
			marked: page.querySelector(".markdown-body")?.hasAttribute("data-word-fade"),
		};
	};

	it("makes only the words from the fade window on elements, and keeps the text whole", () => {
		expect(words("Hello **brave** new 세계", 6)).toEqual({
			fading: ["brave", "new", "세", "계"],
			text: "Hello brave new 세계",
			marked: true,
		});
	});

	it("leaves a code span whole and draws no word elements without a window", () => {
		expect(words("Run `bun test` now", 0).fading).toEqual(["Run", "now"]);
		expect(words("Hello brave new")).toEqual({ fading: [], text: "Hello brave new", marked: false });
	});
});
