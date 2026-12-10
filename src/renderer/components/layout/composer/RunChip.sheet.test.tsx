/**
 * The Run sheet's one-line rule, on the phone and in the desktop popover alike (it is the same content): every row is
 * a label and its control on ONE line, so no row carries a visible description (`data-setting-desc`) or a paragraph;
 * each explanation sits behind an (i) glyph (`data-setting-info`, its text kept in the DOM). The switches are tiles two to
 * a row (`data-switch-grid`, two columns), the choices are segmented rows, and the compaction point is one line with its
 * value in the label. How the lines measure on a real phone is in e2e/phone-run-sheet.e2e.ts.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AutopilotStatus } from "../../../../../resources/gui-bridge/modes/autopilot-contracts";
import type { RpcResponse } from "../../../../shared/rpc-types";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useAutopilotStore } from "../../../stores/autopilot";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { useSettingsStore } from "../../../stores/settings";

const { document, window, Event, HTMLElement, Element, Node, PointerEvent } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	PointerEvent,
	IS_REACT_ACT_ENVIRONMENT: true,
});
(globalThis as Record<string, unknown>).requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);
(window as unknown as Record<string, unknown>).innerHeight = 900;
(window as unknown as Record<string, unknown>).innerWidth = 390;
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};

const ok = (command: string, data: unknown): RpcResponse => ({ type: "response", command, success: true, data });
const rpc = {
	getGoal: vi.fn(async () => ok("get_goal", { enabled: false, status: "none" })),
	getDelegation: vi.fn(async () => ok("get_delegation", { mode: "assisted" })),
	setDelegation: vi.fn(async (mode: string) => ok("set_delegation", { mode })),
	getSettings: vi.fn(async () =>
		ok("get_settings", {
			values: { "compaction.modelThresholds": {}, extendedContext: false },
			provenance: {},
		}),
	),
	compactionLimits: vi.fn(async () => ok("compaction_limits", { models: [], roles: [] })),
	getGitStatus: vi.fn(async () => ok("get_git_status", { isRepo: true })),
};
const events = new Proxy({}, { get: () => vi.fn(() => () => {}) });
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { rpc, prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) }, events },
});

const { createRoot } = await import("react-dom/client");
const { RunChip } = await import("./RunChip");

let container: HTMLElement;
let root: Root;

async function openSheet(options: { openAdvanced?: boolean } = {}): Promise<Element> {
	useSessionStore.setState({ sessionId: "s1", status: "ready" });
	useModelStore.setState({
		model: { provider: "acme", id: "big" } as never,
		fastModeEnabled: true,
		ultrafastSupported: true,
		slowModeSupported: true,
		availableThinkingLevels: ["low", "medium", "high"],
		thinkingLevel: "medium",
		thinkingConfigured: "auto",
	});
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<RunChip />
			</I18nProvider>,
		);
	});
	await act(async () => (container.querySelector("[data-run-settings-trigger]") as HTMLElement).click());
	await act(() => vi.dynamicImportSettled());
	// Advanced starts closed; open it so every row is on screen.
	if (options.openAdvanced !== false) {
		const advanced = Array.from(document.querySelectorAll("button")).find(
			button => button.textContent?.trim() === translate("input.runSettings.advanced"),
		) as HTMLElement | undefined;
		if (advanced?.getAttribute("aria-expanded") !== "true") {
			await act(async () => advanced?.click());
			await act(() => vi.dynamicImportSettled());
		}
	}
	// The Context rows read the settings first.
	await act(async () => {
		await new Promise(resolve => setTimeout(resolve, 0));
	});
	const sheet = document.querySelector('[role="dialog"]');
	if (!sheet) throw new Error("the Run sheet did not open");
	return sheet;
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	document.body.innerHTML = "";
	useModelStore.getState().reset();
	useSettingsStore.getState().reset();
	useSessionStore.getState().reset();
	useAutopilotStore.getState().reset();
	vi.clearAllMocks();
});

describe("the Run sheet is one line per row", () => {
	it("shows no description under any row: no visible description, no paragraph, an (i) glyph for each explanation", async () => {
		const sheet = await openSheet();
		expect(sheet.querySelectorAll("[data-setting-desc]")).toHaveLength(0);
		expect(sheet.querySelectorAll("p")).toHaveLength(0);
		// The explanations are still there: in the (i) glyphs' text, never as a visible line.
		const text = sheet.textContent ?? "";
		for (const key of [
			"input.runSettings.fastDesc",
			"input.runSettings.slowDescSession",
			"input.runSettings.ultrafastDesc",
			"input.runSettings.extendedDesc",
			"input.more.autoCompactDesc",
			"input.more.autoRetryDesc",
			"cmd.prewalk.desc",
			"input.more.steeringAllDesc",
			"input.more.interruptImmediateDesc",
			"input.delegation.note",
			"input.approval.yolo.desc",
		]) {
			expect(text, key).toContain(translate(key));
		}
		expect(sheet.querySelectorAll("[data-setting-info]").length).toBeGreaterThanOrEqual(11);
	});

	it("has no title row: the Mode section is the first line, the dialog named by its label (#259)", async () => {
		const sheet = await openSheet({ openAdvanced: false });
		expect(sheet.getAttribute("aria-label")).toBe(translate("input.runSettings.title"));
		const title = translate("input.runSettings.title");
		const headings = Array.from(sheet.querySelectorAll("h1, h2, h3, [role=heading]"));
		expect(headings.filter(heading => heading.textContent?.trim() === title)).toEqual([]);
		const body = sheet.querySelector("[data-composer-modes-section]")?.parentElement;
		expect(body?.firstElementChild?.hasAttribute("data-composer-modes-section")).toBe(true);
	});

	it("lays the switches out as icon tiles, two to a row, each with its (i) glyph", async () => {
		const sheet = await openSheet();
		const grids = Array.from(sheet.querySelectorAll("[data-switch-grid]"));
		// Speed (Fast, Slow, Ultrafast) and Advanced (Auto-compact, Extended, Auto-retry, Prewalk, Steer, Interrupt).
		expect(grids).toHaveLength(2);
		// Two columns, the left a tenth wider so the Korean labels on Windows' face are not cut (RunSettings TILE_COLUMNS).
		for (const grid of grids) expect(grid.className).toContain("grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]");
		const tiles = Array.from(sheet.querySelectorAll("[data-switch-tile]"));
		expect(tiles).toHaveLength(9);
		expect(sheet.querySelector("[data-switch-field]")).toBeNull();
		for (const tile of tiles) {
			expect(tile.querySelector("[data-setting-icon] svg")).not.toBeNull();
			expect(tile.querySelector("[data-setting-info]")).not.toBeNull();
			expect(tile.querySelector("[role=switch]")).not.toBeNull();
			// One line: the label truncates instead of wrapping.
			expect(tile.querySelector("label span.truncate")).not.toBeNull();
		}
		expect(grids[0]?.querySelectorAll("[data-switch-tile]")).toHaveLength(3);
	});

	it("keeps approval and delegation as one segmented row each instead of a select and a caption", async () => {
		const sheet = await openSheet();
		expect(sheet.querySelectorAll("[data-choice-row]")).toHaveLength(2);
		// Thinking lives in the model picker beside its model, never here (the owner's call, 3 Dec 2026).
		expect(sheet.querySelector("[data-thinking-level]")).toBeNull();
		expect(sheet.textContent).not.toContain(translate("input.runSettings.thinking"));
		// Mode, tool approval, Advanced and Model roles stay.
		expect(sheet.querySelector("[data-composer-modes-section]")).not.toBeNull();
		expect(sheet.textContent).toContain(translate("input.runSettings.advanced"));
		expect(sheet.textContent).toContain(translate("input.runSettings.modelRoles"));
		expect(sheet.querySelector("[data-approval-mode] [role=radiogroup]")).not.toBeNull();
		expect(sheet.querySelector("[data-delegation-section] [role=radiogroup]")).not.toBeNull();
		// The only select left is the compaction point's, one line with its value in the label.
		const selects = sheet.querySelectorAll("select");
		expect(selects).toHaveLength(1);
		const row = sheet.querySelector("[data-context-size]");
		expect(row?.textContent).toContain(translate("input.runSettings.contextLimit"));
		expect(row?.querySelector("[data-setting-info]")).not.toBeNull();
	});

	it("ends every row in its (i), so the glyphs stand in one column", async () => {
		const sheet = await openSheet();
		const rows = Array.from(sheet.querySelectorAll("[data-switch-tile], [data-choice-row], [data-context-size]"));
		expect(rows.length).toBeGreaterThan(0);
		for (const row of rows) {
			const controls = row.querySelectorAll("[role=switch], [role=radiogroup], select, [data-setting-info]");
			expect(controls[controls.length - 1]?.hasAttribute("data-setting-info")).toBe(true);
		}
	});

	it("starts focus on the Mode section's tab, not an (i) whose tooltip covers the tabs", async () => {
		const focused: Element[] = [];
		const focus = vi
			.spyOn(HTMLElement.prototype as unknown as { focus: () => void }, "focus")
			.mockImplementation(function (this: Element) {
				focused.push(this);
			});
		try {
			await openSheet({ openAdvanced: false });
		} finally {
			focus.mockRestore();
		}
		const landed = focused.at(-1);
		expect(landed?.getAttribute("role")).toBe("tab");
		expect(landed?.closest("[data-composer-modes-section]")).not.toBeNull();
	});
});

describe("Advanced", () => {
	it("starts closed even when a value in it differs from the default", async () => {
		useSettingsStore.setState({ interruptMode: "immediate", autoRetry: false });
		await openSheet({ openAdvanced: false });
		const advanced = Array.from(document.querySelectorAll("button")).find(
			button => button.textContent?.trim() === translate("input.runSettings.advanced"),
		);
		expect(advanced?.getAttribute("aria-expanded")).toBe("false");
		expect(advanced?.parentElement?.querySelector("[data-switch-grid]")).toBeNull();
	});
});

describe("the Mode section opened before the tab's run state arrived", () => {
	const running: AutopilotStatus = {
		active: true,
		state: "running",
		cycle: 1,
		now: { n: 1, area: "design", startedAt: 1 },
		branch: "autopilot/2026-10-20",
	};
	const selectedTab = () => document.querySelector('[role="tab"][aria-selected="true"]')?.textContent ?? "";

	it("shows the run once it is known, so its controls (open the screen, End) are there", async () => {
		await openSheet({ openAdvanced: false });
		expect(selectedTab()).toBe("");
		expect(document.querySelector("[data-autopilot-sheet]")).toBeNull();
		// Goal and Autopilot are the only modes; Plan mode was removed.
		const tabNames = Array.from(document.querySelectorAll('[role="tab"]')).map(tab => tab.textContent ?? "");
		expect(tabNames).toEqual([translate("input.modes.tab.goal"), translate("input.modes.tab.autopilot")]);
		await act(async () => useAutopilotStore.getState().apply(running));
		await act(() => vi.dynamicImportSettled());
		expect(selectedTab()).toContain(translate("input.modes.tab.autopilot"));
		expect(document.querySelector("[data-autopilot-open-screen]")).not.toBeNull();
	});

	it("moves on from the run's Goal, which shows until the Autopilot state arrives", async () => {
		// A run is a Goal underneath: until its Autopilot state is known, the tab's mode reads as Goal.
		useSessionStore.setState({ goal: { objective: "Autopilot: keep developing" }, goalState: { status: "active" } });
		await openSheet({ openAdvanced: false });
		expect(selectedTab()).toContain(translate("input.modes.tab.goal"));
		await act(async () => useAutopilotStore.getState().apply(running));
		await act(() => vi.dynamicImportSettled());
		expect(selectedTab()).toContain(translate("input.modes.tab.autopilot"));
		expect(document.querySelector("[data-autopilot-open-screen]")).not.toBeNull();
	});

	it("keeps the tab the person picked meanwhile", async () => {
		await openSheet({ openAdvanced: false });
		const goal = Array.from(document.querySelectorAll('[role="tab"]')).find(tab =>
			tab.textContent?.includes(translate("input.modes.tab.goal")),
		) as HTMLElement | undefined;
		await act(async () => goal?.click());
		await act(async () => useAutopilotStore.getState().apply(running));
		expect(selectedTab()).toContain(translate("input.modes.tab.goal"));
	});
});
