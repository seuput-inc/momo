import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { readStyles } from "../../../styles/stylesheet-test-source";
import { liveBlocks, splitLiveLines } from "./live-lines";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
// React DOM must initialize after linkedom globals; static imports initialize it too early.
const { createRoot } = await import("react-dom/client");
const { BashRenderer, isSilentCommand, parseBashResult, sameLiveBlock } = await import("./BashRenderer");

let root: Root | undefined;
let container: HTMLElement;
async function mount(element: ReactElement) {
	if (!root) {
		container = document.createElement("div") as unknown as HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container as unknown as Element);
	}
	await act(async () => root?.render(<I18nProvider>{element}</I18nProvider>));
}
afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	container?.remove();
});
const result = (text: string, details: Record<string, unknown> = {}) => ({
	content: [{ type: "text", text }],
	details,
});
const numbered = (from: number, to: number) => Array.from({ length: to - from }, (_, index) => `line ${from + index}`);
const live = (text: string, toolCallId?: string) => (
	<BashRenderer
		livePreview
		isPartial
		toolCallId={toolCallId}
		args={{ command: "bun run build" }}
		result={undefined}
		partialResult={result(text)}
	/>
);
const shownLines = () => [...container.querySelectorAll(".omp-bash-line")].map(line => line.textContent);
const arrivalMarks = () =>
	[...container.querySelectorAll(".omp-bash-line")].map(line => line.hasAttribute("data-arrived"));

describe("live bash terminal", () => {
	it("reads a result once for the stage's silence check and its renderer", () => {
		const partial = result("compiling\n");
		// Each read parsed and stripped the whole output again: twice a frame for a running command.
		expect(parseBashResult(partial)).toBe(parseBashResult(partial));
		expect(isSilentCommand({ command: "bun run build" }, partial)).toBe(false);
		expect(isSilentCommand({ command: "bun run build" }, result("(no output)"))).toBe(true);
	});

	it("keeps every line of a long build log in the terminal, in order, to scroll back through and copy", async () => {
		const log = `${numbered(0, 2000).join("\n")}\nbuilding`;
		await mount(live(log));
		expect(shownLines()).toEqual(log.split("\n"));
		const grown = `${log} done\n${numbered(2000, 2010).join("\n")}\nlinking`;
		await mount(live(grown));
		expect(shownLines()).toEqual(grown.split("\n"));
		// Rows sit straight in the terminal, the open line last, as the caret's `:last-child` rule needs.
		const terminal = container.querySelector(".omp-bash-output > .whitespace-pre-wrap");
		expect(terminal?.children).toHaveLength(grown.split("\n").length);
		expect(terminal?.lastElementChild?.textContent).toBe("linking");
	});

	it("leaves a line that stays where it was drawn while the oldest leave a log past the inline cap", async () => {
		await mount(live(numbered(0, 3000).join("\n")));
		const before = new Map([...container.querySelectorAll(".omp-bash-line")].map(line => [line.textContent, line]));
		// Stock keeps the newest 50 KB: five lines leave the top as five arrive.
		const slid = numbered(5, 3005).join("\n");
		await mount(live(slid));
		expect(shownLines()).toEqual(slid.split("\n"));
		// Numbered by position, every row took the next row's text and all 3,000 drew again.
		const after = [...container.querySelectorAll(".omp-bash-line")];
		const moved = numbered(5, 3000).filter((line, index) => after[index] !== before.get(line));
		expect(moved).toEqual([]);
	});

	it("draws again only the block an update changed, never every line of the log", () => {
		const first = splitLiveLines(`${numbered(0, 1800).join("\n")}\ncompiling`);
		const next = splitLiveLines(`${first.text} done\nline 1800\npartial`, first);
		const props = (lines: typeof first, block: ReturnType<typeof liveBlocks>[number]) => ({
			lines: lines.lines,
			ids: lines.ids,
			from: block.from,
			to: block.to,
			tail: block.holdsTail ? lines.tail : null,
			tailId: lines.tailId,
			arrivedFrom: 0,
		});
		const before = new Map(liveBlocks(first).map(block => [block.key, props(first, block)]));
		const changed = liveBlocks(next).filter(block => {
			const previous = before.get(block.key);
			return !previous || !sameLiveBlock(previous, props(next, block));
		});
		// 1,800 lines in blocks of 64: only the open block draws again.
		expect(changed.map(block => block.key)).toEqual([liveBlocks(next).at(-1)?.key]);
	});

	it("marks as arrived only lines that came while the surface was on screen", async () => {
		await mount(<div className="omp-work-motion">{live("settled 1\nsettled 2\nopen")}</div>);
		await mount(<div className="omp-work-motion">{live("settled 1\nsettled 2\nopen line\nnew 1\nnew 2")}</div>);
		expect([...container.querySelectorAll(".omp-bash-line")].map(line => line.hasAttribute("data-arrived"))).toEqual([
			false,
			false,
			true,
			true,
			true,
		]);
	});

	it("starts another call's output afresh in the same surface: its lines are not numbered on from the last call's", async () => {
		await mount(<div className="omp-work-motion">{live("a 1\na 2\nopen", "call-a")}</div>);
		// The stage keeps one renderer while its step changes: the next command's lines that were already complete
		// when it took the stage play no arrival mark, as on a fresh mount; only its open line arrives.
		await mount(<div className="omp-work-motion">{live("b 1\nb 2\nb 3\nopen", "call-b")}</div>);
		expect(shownLines()).toEqual(["b 1", "b 2", "b 3", "open"]);
		expect(arrivalMarks()).toEqual([false, false, false, true]);
		await mount(<div className="omp-work-motion">{live("b 1\nb 2\nb 3\nopen line\nb 4", "call-b")}</div>);
		expect(arrivalMarks()).toEqual([false, false, false, true, true]);
	});

	it("starts afresh when live output shows again after the surface showed none", async () => {
		await mount(<div className="omp-work-motion">{live("x 1\nopen")}</div>);
		await mount(
			<div className="omp-work-motion">
				<BashRenderer args={{ command: "bun run build" }} result={result("x 1\nx 2")} />
			</div>,
		);
		await mount(<div className="omp-work-motion">{live("x 1\nx 2\nx 3\nopen")}</div>);
		expect(arrivalMarks()).toEqual([false, false, false, true]);
	});

	it("offers a dev server's link in the same commit the command ends", async () => {
		const output = "  VITE ready\n  ➜  Local:   http://localhost:5173/";
		const run = (isPartial: boolean) => (
			<BashRenderer
				livePreview
				isPartial={isPartial}
				toolCallId="dev"
				args={{ command: "bun run dev" }}
				result={isPartial ? undefined : result(output)}
				partialResult={result(output)}
			/>
		);
		await mount(run(true));
		// Not looked for while the command streams.
		expect(container.querySelector("[data-bash-open-preview]")).toBeNull();
		await mount(run(false));
		expect(container.querySelector("[data-bash-open-preview]")?.getAttribute("title")).toBe("http://localhost:5173/");
	});

	it("leaves scroll anchoring of a live log's lines to the stage that scrolls them", () => {
		// The stage turns anchoring off while it follows the newest line and on while the reader holds it
		// (stage-follow.ts): a rule on the lines' own box kept every line out of it, so the held view still moved.
		const css = readStyles("composer");
		const rules = [...css.matchAll(/([^{}]*\.omp-bash-(?:live|line|output)[^{}]*)\{([^}]*)\}/g)];
		expect(rules.length).toBeGreaterThan(0);
		expect(
			rules.filter(([, , body]) => body?.includes("overflow-anchor")).map(([, selector]) => selector?.trim()),
		).toEqual([]);
	});

	it("scrolls a live log only in the stage, while the transcript keeps its own capped box", async () => {
		await mount(live(numbered(0, 400).join("\n")));
		// A capped box inside the stage scrolled on its own, out of reach of the stage's follow and its reader.
		const output = container.querySelector(".omp-bash-output");
		expect(output?.className).not.toContain("overflow-auto");
		expect(output?.className).not.toContain("max-h-64");
		await act(async () => root?.unmount());
		root = undefined;
		container.remove();
		await mount(<BashRenderer args={{ command: "seq 400" }} result={result(numbered(0, 400).join("\n"))} />);
		expect(container.querySelector(".omp-bash-output")?.className).toContain("max-h-64 overflow-auto");
	});
});
