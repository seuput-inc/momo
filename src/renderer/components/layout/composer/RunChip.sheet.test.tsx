/**
 * The Run sheet's one-line rule, on the phone and in the desktop popover alike (it is the same content): every row is
 * a label and its control on ONE line, so no row carries a visible description (`data-setting-desc`) or a paragraph;
 * each explanation sits behind an (i) glyph (`data-setting-info`, its text kept in the DOM). The switches are tiles two to
 * a row (`data-switch-grid`, two columns), and the choices are segmented rows.
 * How the lines measure on a real phone is in e2e/phone-run-sheet.e2e.ts.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcResponse } from "../../../../shared/rpc-types";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useAutopilotStore } from "../../../stores/autopilot";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { useSettingsStore } from "../../../stores/settings";
import { useUiStore } from "../../../stores/ui";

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
	setAutoCompaction: vi.fn(),
	setAutoRetry: vi.fn(),
	setSetting: vi.fn(async () => ok("set_setting", {})),
	setPrewalk: vi.fn(async (enabled: boolean) => ok("set_prewalk", { enabled })),
	setSteeringMode: vi.fn(async () => ok("set_steering_mode", {})),
	setInterruptMode: vi.fn(async () => ok("set_interrupt_mode", {})),
	getState: vi.fn(async () =>
		ok("get_state", {
			autoCompactionEnabled: true,
			autoRetryEnabled: true,
			steeringMode: "one-at-a-time",
			interruptMode: "immediate",
		}),
	),
	getDelegation: vi.fn(async () => ok("get_delegation", { mode: "assisted" })),
	setDelegation: vi.fn(async (mode: string) => ok("set_delegation", { mode })),
	getSettings: vi.fn(async () =>
		ok("get_settings", {
			extendedContextModel: "acme/big",
			extendedContextSupported: true,
			values: { extendedContext: false },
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

async function openSheet(): Promise<Element> {
	useSessionStore.setState({ sessionId: "s1", status: "ready" });
	useModelStore.setState({
		model: { provider: "acme", id: "big" },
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
	rpc.getSettings.mockReset();
	vi.clearAllMocks();
	useUiStore.getState().closeRunSettings();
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
			"cmd.prewalk.desc",
			"input.more.steeringAllDesc",
			"input.more.interruptImmediateDesc",
			"input.delegation.note",
			"input.approval.yolo.desc",
		]) {
			expect(text, key).toContain(translate(key));
		}
		expect(sheet.querySelectorAll("[data-setting-info]").length).toBeGreaterThanOrEqual(9);
	});

	it("has no title row: approval is the first line, the dialog named by its label (#259)", async () => {
		const sheet = await openSheet();
		expect(sheet.getAttribute("aria-label")).toBe(translate("input.runSettings.title"));
		const title = translate("input.runSettings.title");
		const headings = Array.from(sheet.querySelectorAll("h1, h2, h3, [role=heading]"));
		expect(headings.filter(heading => heading.textContent?.trim() === title)).toEqual([]);
		const body = sheet.querySelector("[data-approval-mode]")?.parentElement;
		expect(body?.firstElementChild?.hasAttribute("data-approval-mode")).toBe(true);
	});

	it("lays the switches out as icon tiles, two to a row, each with its (i) glyph", async () => {
		const sheet = await openSheet();
		const grids = Array.from(sheet.querySelectorAll("[data-switch-grid]"));
		// Speed and the four manual choices are immediately available.
		expect(grids).toHaveLength(2);
		// Two columns, the left a tenth wider so the Korean labels on Windows' face are not cut (RunSettings TILE_COLUMNS).
		for (const grid of grids) expect(grid.className).toContain("grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]");
		const tiles = Array.from(sheet.querySelectorAll("[data-switch-tile]"));
		expect(tiles).toHaveLength(7);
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
		expect(sheet.textContent).toContain(translate("input.runSettings.modelRoles"));
		expect(sheet.querySelector("[data-approval-mode] [role=radiogroup]")).not.toBeNull();
		expect(sheet.querySelector("[data-delegation-section] [role=radiogroup]")).not.toBeNull();
	});

	it("ends every row in its (i), so the glyphs stand in one column", async () => {
		const sheet = await openSheet();
		const rows = Array.from(sheet.querySelectorAll("[data-switch-tile], [data-choice-row]"));
		expect(rows.length).toBeGreaterThan(0);
		for (const row of rows) {
			const controls = row.querySelectorAll("[role=switch], [role=radiogroup], select, [data-setting-info]");
			expect(controls[controls.length - 1]?.hasAttribute("data-setting-info")).toBe(true);
		}
	});

	it("starts focus on the current approval so the arrow keys work immediately", async () => {
		const focused: Element[] = [];
		const focus = vi
			.spyOn(HTMLElement.prototype as unknown as { focus: () => void }, "focus")
			.mockImplementation(function (this: Element) {
				focused.push(this);
			});
		try {
			await openSheet();
		} finally {
			focus.mockRestore();
		}
		const landed = focused.at(-1);
		expect(landed?.getAttribute("data-approval-option")).toBe(useSettingsStore.getState().approvalMode);
		expect(landed?.getAttribute("aria-checked")).toBe("true");
	});
});

function sessionSwitch(sheet: Element, key: string) {
	const tile = Array.from(sheet.querySelectorAll("[data-switch-tile]")).find(el =>
		el.textContent?.includes(translate(key)),
	);
	const control = tile?.querySelector<HTMLElement>("[role=switch]");
	if (!control) throw new Error(`Missing switch ${key}`);
	return control;
}

describe("manual run settings", () => {
	it.each([false, true])("hides Extended when only the global setting (%s) is known", async extendedContext => {
		rpc.getSettings.mockResolvedValueOnce(ok("get_settings", { values: { extendedContext } }));
		const sheet = await openSheet();
		expect(sheet.textContent).not.toContain(translate("input.runSettings.extendedDesc"));
		expect(rpc.setSetting).not.toHaveBeenCalled();
	});

	it.each([false, undefined, "true"])(
		"requires explicit support even for the matching model (%s)",
		async supported => {
			rpc.getSettings.mockResolvedValueOnce(
				ok("get_settings", {
					extendedContextModel: "acme/big",
					extendedContextSupported: supported,
					values: { extendedContext: true },
				}),
			);
			const sheet = await openSheet();
			expect(sheet.textContent).not.toContain(translate("input.runSettings.extendedDesc"));
		},
	);

	it("drops Extended immediately after switching to a fixed context window", async () => {
		const sheet = await openSheet();
		expect(sessionSwitch(sheet, "input.runSettings.extended")).toBeTruthy();
		const fixed = Promise.withResolvers<RpcResponse>();
		rpc.getSettings.mockReturnValueOnce(fixed.promise);
		await act(async () =>
			useModelStore.setState({ model: { provider: "acme", id: "fixed", contextWindow: 128000 } }),
		);
		expect(sheet.textContent).not.toContain(translate("input.runSettings.extendedDesc"));
		await act(async () => fixed.resolve(ok("get_settings", { values: { extendedContext: true } })));
		expect(sheet.textContent).not.toContain(translate("input.runSettings.extendedDesc"));
	});

	it("ignores support reported for the same model id from another provider", async () => {
		rpc.getSettings.mockResolvedValueOnce(
			ok("get_settings", {
				extendedContextModel: "other/big",
				extendedContextSupported: true,
				values: { extendedContext: true },
			}),
		);
		const sheet = await openSheet();
		expect(sheet.textContent).not.toContain(translate("input.runSettings.extendedDesc"));
	});

	it("reads and updates extended context alone when the host offers it", async () => {
		const sheet = await openSheet();
		expect(rpc.getSettings).toHaveBeenCalledWith(["extendedContext"]);
		const control = sessionSwitch(sheet, "input.runSettings.extended");
		expect(control.getAttribute("aria-checked")).toBe("false");
		rpc.getSettings.mockResolvedValueOnce(
			ok("get_settings", {
				extendedContextModel: "acme/big",
				extendedContextSupported: true,
				values: { extendedContext: true },
			}),
		);
		await act(async () => control.click());
		expect(rpc.setSetting).toHaveBeenCalledWith("extendedContext", true);
		expect(control.getAttribute("aria-checked")).toBe("true");
	});

	it("keeps the three session choices when extended context is unavailable", async () => {
		rpc.getSettings.mockResolvedValueOnce(
			ok("get_settings", { extendedContextModel: "acme/big", extendedContextSupported: true, values: {} }),
		);
		const sheet = await openSheet();
		expect(sheet.querySelectorAll("[data-switch-grid]")[1]?.querySelectorAll("[data-switch-tile]")).toHaveLength(3);
		expect(sheet.textContent).not.toContain(translate("input.runSettings.extendedDesc"));
	});

	it.each([true, false])("leaves automatic settings untouched when enabled is %s", async enabled => {
		const initial = useSettingsStore.getState();
		expect(initial.autoCompaction).toBe(true);
		expect(initial.autoRetry).toBe(true);
		if (!enabled) useSettingsStore.setState({ autoCompaction: false, autoRetry: false });
		const sheet = await openSheet();
		expect(sheet.textContent).not.toMatch(
			/Advanced|Compaction|Compact at|Auto-retry|고급|자동 압축|압축 시점|자동 재시도/i,
		);
		expect(sheet.querySelector("[data-context-size], [data-composer-modes-section]")).toBeNull();
		expect(rpc.compactionLimits).not.toHaveBeenCalled();
		expect(rpc.getSettings).not.toHaveBeenCalledWith(expect.arrayContaining(["compaction.modelThresholds"]));
		expect(rpc.setAutoCompaction).not.toHaveBeenCalled();
		expect(rpc.setAutoRetry).not.toHaveBeenCalled();
		expect(rpc.setSetting).not.toHaveBeenCalled();
		expect(useSettingsStore.getState()).toMatchObject({ autoCompaction: enabled, autoRetry: enabled });
	});

	it("exposes Prewalk, Batch steers and Interrupt immediately and applies each choice", async () => {
		const sheet = await openSheet();
		const press = (key: string) => act(async () => sessionSwitch(sheet, key).click());
		await press("cmd.prewalk");
		expect(rpc.setPrewalk).toHaveBeenCalledWith(true);
		expect(useSessionStore.getState().prewalkArmed).toBe(true);
		await press("input.more.steeringAll");
		expect(rpc.setSteeringMode).toHaveBeenCalledWith("one-at-a-time");
		await press("input.more.interruptImmediate");
		expect(rpc.setInterruptMode).toHaveBeenCalledWith("wait");
		expect(rpc.setAutoRetry).not.toHaveBeenCalled();
		expect(rpc.setAutoCompaction).not.toHaveBeenCalled();
	});
});

describe("Run settings stay separate from session modes", () => {
	it("shows only the approval shield, with the settings name and current approval available to assistive tech", async () => {
		useSettingsStore.setState({ approvalMode: "write" });
		await openSheet();
		const trigger = container.querySelector("[data-run-settings-trigger]");
		expect(trigger?.hasAttribute("data-icon-button")).toBe(true);
		expect(trigger?.textContent).toBe("");
		expect(trigger?.querySelectorAll("svg")).toHaveLength(1);
		expect(trigger?.getAttribute("aria-label")).toContain(translate("input.runSettings.title"));
		expect(trigger?.getAttribute("aria-label")).toContain(translate("input.approval.write"));
		await act(async () => useSettingsStore.setState({ approvalMode: "yolo" }));
		expect(trigger?.querySelector(".lucide-shield-alert")).not.toBeNull();
		expect(trigger?.getAttribute("aria-label")).toContain(translate("input.approval.yolo"));
	});

	it("never adds a mode tab or form, even when a goal or live run arrives after opening", async () => {
		const sheet = await openSheet();
		const trigger = container.querySelector("[data-run-settings-trigger]");
		const check = () => {
			expect(trigger?.textContent).toBe("");
			expect(trigger?.getAttribute("aria-label")).not.toMatch(/Goal|Autopilot|목표|오토파일럿/);
			expect(
				sheet.querySelector(
					"[data-composer-modes-section], [data-tab-id=goal], [data-tab-id=autopilot], [data-autopilot-sheet], [data-autopilot-run]",
				),
			).toBeNull();
			expect(sheet.textContent).not.toMatch(/Goal|Autopilot|목표|오토파일럿/);
			expect(sheet.querySelector("[data-approval-mode]")).not.toBeNull();
		};
		check();
		await act(async () =>
			useSessionStore.setState({ goal: { objective: "Ship it" }, goalState: { status: "active" } }),
		);
		await act(() => vi.dynamicImportSettled());
		check();
		await act(async () => useAutopilotStore.getState().apply({ active: true, state: "running", cycle: 1 }));
		await act(() => vi.dynamicImportSettled());
		check();
	});
});
