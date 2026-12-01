import { parseHTML } from "linkedom";
import { describe, expect, it } from "vitest";
import { type Block, type Run, readDocument, renderRun, replaceRun, serializeRun, toggleTask } from "./rich-markdown";

const { document } = parseHTML("<html><body></body></html>");

/** Every construct the Rich view shows, with the spellings a re-written file would lose. */
const SAMPLE = [
	"---",
	"title: Notes",
	"---",
	"",
	"Setext Title",
	"============",
	"",
	"##   Spaced *heading*   ##",
	"",
	'Some __strong__ and _em_ text, `code`, ~~gone~~, a\\*literal\\*, [link](https://example.com "t"),',
	"<https://auto.example> www.literal.example ![pic](p.png) &amp; <kbd>K</kbd>  ",
	"hard break above and a soft",
	"break here.",
	"",
	"| Left | Center |  Right |",
	"|:-----|:------:|-------:|",
	"| a<br>b | **x** |   |",
	"|  pipe \\| here  | `c` | 3 |",
	"",
	"* star item",
	"* [ ] open task",
	"+ [X] done task",
	"",
	"3) third",
	"4) fourth",
	"   continued",
	"",
	"> quote *line*",
	"> second line",
	">",
	"> > nested",
	"",
	"~~~python",
	"print('hi')",
	"",
	"~~~",
	"",
	"    indented code",
	"",
	'<div align="center">html block</div>',
	"",
	"***",
	"",
	"[ref]: https://example.com",
	"",
	"Trailing paragraph without a newline",
].join("\n");

function allRuns(blocks: readonly Block[]): Run[] {
	const runs: Run[] = [];
	const walk = (list: readonly Block[]) => {
		for (const block of list) {
			if (block.type === "heading" || block.type === "paragraph" || block.type === "code") runs.push(block.run);
			else if (block.type === "quote") walk(block.children);
			else if (block.type === "list") for (const item of block.items) walk(item.children);
			else if (block.type === "table") for (const row of block.rows) runs.push(...row);
		}
	};
	walk(blocks);
	return runs;
}

function host(run: Run): HTMLElement {
	const element = document.createElement("div") as unknown as HTMLElement;
	renderRun(element, run);
	return element;
}

function variants(source: string): Array<[string, string]> {
	return [
		["LF", source],
		["CRLF", source.replace(/\n/g, "\r\n")],
		["no final newline", source.replace(/\n+$/, "")],
	];
}

describe("the Rich view of a Markdown file", () => {
	it.each(variants(SAMPLE))("reads every run back byte for byte (%s)", (_name, source) => {
		const runs = allRuns(readDocument(source).blocks);
		expect(runs.length).toBeGreaterThan(15);
		for (const run of runs) {
			expect(run.source).toBe(source.slice(run.start, run.end));
			if (!run.editable) continue;
			// What the page shows, read back untouched, is the run's own source.
			expect(serializeRun(host(run), run), run.path).toBe(run.source);
			// And writing it back changes nothing.
			expect(replaceRun(source, run.path, run.source)).toBe(source);
		}
	});

	it("keeps every structure editable that the view edits", () => {
		const runs = allRuns(readDocument(SAMPLE).blocks);
		const locked = runs.filter(run => !run.editable).map(run => run.path);
		// Only the indented code block (its lines carry the indentation the value drops) is shown, not edited.
		expect(locked).toEqual([
			readDocument(SAMPLE).blocks.find(block => block.type === "code" && block.lang === null)?.key,
		]);
		const raw = readDocument(SAMPLE).blocks.filter(block => block.type === "raw");
		expect(raw.map(block => (block.type === "raw" ? block.text : ""))).toEqual([
			"---\ntitle: Notes\n---",
			'<div align="center">html block</div>',
			"[ref]: https://example.com",
		]);
	});

	it("changes only the bytes of the edited text", () => {
		for (const [name, source] of variants(SAMPLE)) {
			const doc = readDocument(source);
			const cell = [...doc.runs.values()].find(run => run.kind === "cell" && run.source === "**x**");
			expect(cell?.path, name).toMatch(/\.r1c1$/);
			const view = host(cell as Run);
			const strong = view.querySelector("strong span") as HTMLElement;
			strong.textContent = "x|y";
			const text = serializeRun(view, cell as Run);
			expect(text).toBe("**x\\|y**");
			const next = replaceRun(source, (cell as Run).path, text) as string;
			expect(next).toBe(source.replace("| **x** |", "| **x\\|y** |"));
		}
	});

	it("writes typed text into an empty table cell between its pipes", () => {
		const source = "| a | b |\r\n|---|---|\r\n| 1 |  |\r\n";
		const doc = readDocument(source);
		expect(doc.runs.get("b0.r1c1")?.editable).toBe(true);
		expect(replaceRun(source, "b0.r1c1", "new")).toBe("| a | b |\r\n|---|---|\r\n| 1 | new |\r\n");
	});

	it("turns a typed line break into the paragraph's own line prefix and CRLF", () => {
		const source = "> quote *line*\r\n> second line\r\n";
		const run = readDocument(source).runs.get("b0.b0") as Run;
		expect(run.prefix).toBe("> ");
		const view = host(run);
		const last = view.lastChild as HTMLElement;
		last.textContent = `${last.textContent}\nthird # not a heading`;
		const text = serializeRun(view, run);
		expect(text).toBe("quote *line*\r\n> second line\r\n> third # not a heading");
		expect(replaceRun(source, "b0.b0", text)).toBe("> quote *line*\r\n> second line\r\n> third # not a heading\r\n");
	});

	it("escapes typed Markdown so it stays text", () => {
		const source = "Plain\n";
		const run = readDocument(source).runs.get("b0") as Run;
		const view = host(run);
		(view.firstChild as HTMLElement).textContent = "# not *a* [heading] <b>&amp;";
		const next = replaceRun(source, "b0", serializeRun(view, run)) as string;
		expect(next).toBe("\\# not \\*a\\* \\[heading\\] \\<b>\\&amp;\n");
		const again = readDocument(next);
		expect(again.blocks[0]?.type).toBe("paragraph");
	});

	it("writes bold and italic a person applied, and keeps a typed <br> in a cell", () => {
		const source = "| a |\n|---|\n| b |\n\nword\n";
		const para = readDocument(source).runs.get("b1") as Run;
		const view = host(para);
		const bold = document.createElement("b");
		bold.textContent = "big";
		view.append(document.createTextNode(" "), bold as unknown as Node);
		expect(replaceRun(source, "b1", serializeRun(view, para))).toBe("| a |\n|---|\n| b |\n\nword **big**\n");

		const cell = readDocument(source).runs.get("b0.r1c0") as Run;
		const cellView = host(cell);
		cellView.append(document.createElement("br") as unknown as Node, document.createTextNode("c") as unknown as Node);
		expect(replaceRun(source, "b0.r1c0", serializeRun(cellView, cell))).toBe("| a |\n|---|\n| b<br>c |\n\nword\n");
	});

	it("never builds a link, an image or HTML the page could follow or run", () => {
		const run = readDocument(SAMPLE).runs.get(
			allRuns(readDocument(SAMPLE).blocks).find(each => each.source.startsWith("Some"))?.path ?? "",
		) as Run;
		const view = host(run);
		expect(view.querySelectorAll("a, img, kbd, script, iframe").length).toBe(0);
		const link = view.querySelector("[data-md-link]") as HTMLElement;
		expect(link.title).toBe("https://example.com");
		expect(view.textContent).toContain("![pic](p.png)");
		expect(view.textContent).toContain("<kbd>");
	});

	it("turns a task box with one byte", () => {
		const source = "* [ ] open\r\n+ [X] done\r\n";
		const open = toggleTask(source, "b0.i0") as string;
		expect(open).toBe("* [x] open\r\n+ [X] done\r\n");
		expect(toggleTask(source, "b1.i0")).toBe("* [ ] open\r\n+ [ ] done\r\n");
		expect(toggleTask(source, "b9.i0")).toBeNull();
	});

	it("edits a fenced block's code and refuses text that would close it", () => {
		const source = "```js\r\nlet a = 1;\r\n```\r\n\r\n```\r\n```\r\n";
		const doc = readDocument(source);
		const code = doc.runs.get("b0") as Run;
		expect(code.source).toBe("let a = 1;");
		const view = host(code);
		view.textContent = "let a = 2;\nlet b = 3;";
		expect(replaceRun(source, "b0", serializeRun(view, code))).toBe(
			"```js\r\nlet a = 2;\r\nlet b = 3;\r\n```\r\n\r\n```\r\n```\r\n",
		);
		expect(replaceRun(source, "b0", "x\r\n```")).toBeNull();
		// An empty block gets the line end its closing fence needs.
		expect(replaceRun(source, "b1", "new")).toBe("```js\r\nlet a = 1;\r\n```\r\n\r\n```\r\nnew\r\n```\r\n");
	});
});
