/**
 * Shell polish contracts found by the shell audit (e2e/shell-audit.e2e.ts):
 * the composer's model chip keeps a glyph once the narrow toolbar hides its
 * name, an empty composer never shows a scrollbar for a wrapped placeholder,
 * and the command palette and theme picker search through the shared
 * SearchField instead of a bare input with its own focus outline.
 */
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../../lib/i18n";
import { useSessionStore } from "../../../stores/session";
import { useUiStore } from "../../../stores/ui";
import { readStyles } from "../../../styles/stylesheet-test-source";
import { CommandPalette } from "../../dialogs/CommandPalette";
import { ThemePickerDialog } from "../../dialogs/ThemePickerDialog";

const { document, window, Event, CustomEvent, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.CustomEvent = CustomEvent;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};
if (typeof elementPrototype.attachEvent !== "function") elementPrototype.attachEvent = () => {};
if (typeof elementPrototype.detachEvent !== "function") elementPrototype.detachEvent = () => {};

const stylesheet = readStyles("components");
const inputArea = ["./InputArea.tsx", "./ComposerToolbar.tsx", "./ComposerField.tsx"]
	.map(path => readFileSync(new URL(path, import.meta.url), "utf8"))
	.join("\n");

/** Bodies of every `@container <query> { … }` block, braces balanced. */
function containerBlocks(query: string): string {
	const blocks: string[] = [];
	let from = 0;
	for (;;) {
		const start = stylesheet.indexOf(`@container ${query} {`, from);
		if (start === -1) return blocks.join("\n");
		let depth = 0;
		let end = start;
		for (; end < stylesheet.length; end++) {
			if (stylesheet[end] === "{") depth++;
			else if (stylesheet[end] === "}" && --depth === 0) break;
		}
		blocks.push(stylesheet.slice(start, end + 1));
		from = end + 1;
	}
}

/** Declarations of the top-level rule whose selector list is exactly `selector`. */
function topLevelRule(selector: string): string {
	const start = stylesheet.indexOf(`\n${selector} {`);
	if (start === -1) return "";
	return stylesheet.slice(start, stylesheet.indexOf("}", start));
}

describe("narrow composer toolbar", () => {
	it("keeps the model chip's glyph and folds its name last, by the toolbar's own width", () => {
		expect(inputArea).toMatch(/data-model-chip[\s\S]{0,600}<Cpu/);
		const narrow = containerBlocks("omp-toolbar (max-width: 320px)");
		expect(narrow).toMatch(/\.omp-composer-fold-4[^{]*\.omp-composer-model-label/);
		// The toolbar is its own container: nothing about it hangs on the workspace's width any more.
		expect(topLevelRule(".omp-composer-box:has(> .omp-composer-toolbar)")).toContain("container: omp-toolbar");
		for (const query of ["omp-workspace (max-width: 760px)", "omp-workspace (max-width: 560px)"])
			expect(containerBlocks(query)).not.toContain(".omp-composer");
	});

	it("folds the labels by the toolbar's width: run chip, glyphs, then the model's effort and name only when tight", () => {
		expect(containerBlocks("omp-toolbar (max-width: 660px)")).toContain(".omp-composer-fold-2");
		expect(containerBlocks("omp-toolbar (max-width: 620px)")).toContain(".omp-composer-glyphs");
		// A 490 px composer (the owner's screenshot, 4 Dec 2026) has room for the name and effort: neither folds there.
		for (const width of [620, 500, 440]) {
			const block = containerBlocks(`omp-toolbar (max-width: ${width}px)`);
			expect(block.replace(/html\[data-shell="phone"\][^{]*\{[^}]*\}/g, "")).not.toMatch(
				/\.omp-composer-effort|\.omp-composer-model-label/,
			);
		}
		expect(containerBlocks("omp-toolbar (max-width: 360px)")).toContain(".omp-composer-effort");
		expect(containerBlocks("omp-toolbar (max-width: 320px)")).toContain(".omp-composer-fold-4");
		// In between the name truncates: the chip and its cluster can shrink (Button's own `shrink-0` overridden).
		expect(inputArea).toMatch(/omp-composer-chip omp-composer-fold-4 min-w-0 max-w-64 shrink!/);
		expect(inputArea).toMatch(/omp-composer-send-cluster flex min-w-0 shrink /);
	});

	it("paints an active chip by data-active, never by a utility class", () => {
		expect(stylesheet).toMatch(
			/\.omp-composer-chip\[data-active\][\s\S]{0,120}background:\s*var\(--sc-accent-soft\)/,
		);
		expect(inputArea + readFileSync(new URL("./RunChip.tsx", import.meta.url), "utf8")).not.toContain(
			"bg-(--sc-accent-soft)",
		);
	});

	it("keeps an empty composer's placeholder on one clipped line", () => {
		expect(inputArea).toMatch(/<textarea[\s\S]{0,4000}omp-composer-input/);
		const rule = topLevelRule(".omp-composer-input:placeholder-shown");
		expect(rule).toContain("overflow: hidden");
		expect(rule).toContain("white-space: nowrap");
	});
});

let root: Root | undefined;
let container: HTMLElement | undefined;

async function render(node: React.ReactNode): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as unknown as Node);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root?.render(<I18nProvider>{node}</I18nProvider>);
	});
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	document.body.innerHTML = "";
	useUiStore.setState({ commandPaletteOpen: false, themePickerOpen: false });
	useSessionStore.getState().reset();
	vi.restoreAllMocks();
});

describe("picker search fields", () => {
	it("the command palette searches through the shared search field", async () => {
		useSessionStore.setState({ status: "ready" });
		Reflect.set(window, "omp", {
			rpc: {
				getAvailableCommands: vi.fn(async () => ({ type: "response", success: true, data: { commands: [] } })),
			},
		});
		useUiStore.setState({ commandPaletteOpen: true });
		await render(<CommandPalette />);
		const input = document.body.querySelector("input");
		expect(input?.getAttribute("type")).toBe("search");
		expect(input?.className).toContain("bg-(--sc-surface-input)");
	});

	it("the theme picker searches through the shared search field", async () => {
		Reflect.set(window, "omp", { prefs: { get: vi.fn(async () => undefined) } });
		useUiStore.setState({ themePickerOpen: true });
		await render(<ThemePickerDialog />);
		const input = document.body.querySelector("input");
		expect(input?.getAttribute("type")).toBe("search");
		expect(input?.className).toContain("bg-(--sc-surface-input)");
	});

	it.each(["BranchPickerDialog", "SessionPickerDialog"])("the %s searches through the shared search field", name => {
		const source = readFileSync(new URL(`../../dialogs/${name}.tsx`, import.meta.url), "utf8");
		expect(source).toContain("<SearchField");
		expect(source).not.toMatch(/<input\b/);
	});

	it("the import dialog switches source with shared Tabs and filters through the shared search field", () => {
		const source = readFileSync(new URL("../../dialogs/ImportForeignDialog.tsx", import.meta.url), "utf8");
		expect(source).toContain("<Tabs");
		expect(source).toContain("<SearchField");
		expect(source).toContain("<EmptyState");
		expect(source).not.toMatch(/<Input\b|aria-pressed=/);
	});

	it("the history search footer shows its keys as Kbd chips like the palette, not as one plain sentence", () => {
		const source = readFileSync(new URL("./HistorySearchOverlay.tsx", import.meta.url), "utf8");
		expect(source.match(/<Kbd shortcut=/g)?.length).toBeGreaterThanOrEqual(3);
		expect(source).not.toContain('t("input.history.hint")');
	});
});
