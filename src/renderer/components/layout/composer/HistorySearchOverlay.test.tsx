/** Ctrl+R history search: its results are listbox options the field drives, never tab stops of their own. */

import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { quietBots } from "../../../dev-harness/fixture-quiet-bot";
import { I18nProvider } from "../../../lib/i18n";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
});
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};

const { createRoot } = await import("react-dom/client");
const { HistorySearchOverlay } = await import("./HistorySearchOverlay");
const { useBotsStore } = await import("../../../stores/bots");
const { useInputHistoryStore } = await import("../../../stores/input-history");

let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
});

async function mount(cwd: string) {
	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			createElement(
				I18nProvider,
				null,
				createElement(HistorySearchOverlay, { cwd, onSelect: vi.fn(), onClose: vi.fn() }),
			),
		);
	});
}

describe("HistorySearchOverlay", () => {
	it("labels the current project and results while searching by the original bot folder", async () => {
		const cwd = "/fixture/.momo/bots/모모-2";
		const state = useBotsStore.getState().state;
		onTestFinished(() => useBotsStore.setState({ state }));
		const bot = { ...quietBots("/sessions/home.jsonl", true)[0]!, name: "모모", folder: cwd };
		useBotsStore.setState({ state: { ...state, bots: [bot] } });
		const previous = useInputHistoryStore.getState().search;
		onTestFinished(() => useInputHistoryStore.setState({ search: previous }));
		const search = vi.fn(async () => [{ prompt: "status", ts: 1, cwd }]);
		useInputHistoryStore.setState({ search });

		await mount(cwd);
		expect(search).toHaveBeenCalledWith("", expect.any(Number), cwd, expect.anything(), undefined);
		expect(document.querySelector('div[title="모모"]')?.textContent).toBe("모모");
		expect(document.querySelector("[role=option]")?.getAttribute("title")).toBe("모모");
		await act(async () => document.querySelector<HTMLElement>('[data-tab-id="all"]')?.click());
		expect(document.querySelector("[role=option]")?.textContent).toContain("모모");
		expect(document.body.textContent).not.toContain("모모-2");
	});

	it("lists every result as an option the field drives, none a tab stop", async () => {
		const rows = ["fix the sidebar", "run the checks", "ship it"].map((prompt, index) => ({
			prompt,
			ts: index + 1,
			cwd: "/project",
		}));
		useInputHistoryStore.setState({ search: vi.fn(async () => rows) } as never);
		await mount("/project");
		const options = Array.from(document.querySelectorAll("[role=option]"));
		expect(options).toHaveLength(3);
		expect(options.map(option => option.getAttribute("tabindex"))).toEqual(["-1", "-1", "-1"]);
		expect(options.map(option => option.getAttribute("aria-selected"))).toEqual(["true", "false", "false"]);
		expect(options.some(option => option.className.includes("hover:"))).toBe(false);
	});
});
