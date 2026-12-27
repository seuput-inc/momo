import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import type { RpcContextReportResult, RpcResponse } from "../../../../shared/rpc-types";
import { I18nProvider, translate } from "../../../lib/i18n";
import { motionMs } from "../../../lib/motion";
import { useForkHandoffStore } from "../../../stores/fork-handoff";
import { useMessagesStore } from "../../../stores/messages";
import { useModelStore } from "../../../stores/model";
import { useSessionStore } from "../../../stores/session";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { advance, useTimeoutClock } from "../../../test-support/clock";

const reportWithoutWindow: RpcContextReportResult = {
	contextWindow: 0,
	model: "mimo-v2.6-pro",
	breakdown: {
		anchored: false,
		contextWindow: 0,
		usedTokens: 16_000,
		systemPromptTokens: 1_000,
		systemContextTokens: 200,
		instructionFilesTokens: 0,
		systemToolsTokens: 6_400,
		skillsTokens: 300,
		messagesTokens: 8_100,
	},
};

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

// linkedom has no focus model: record what `focus()` reached so the keyboard route can be asserted.
let focused: unknown = null;
Object.defineProperty(HTMLElement.prototype, "focus", {
	configurable: true,
	value(this: unknown) {
		focused = this;
	},
});
Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused });
// linkedom's selector engine has no :focus-visible; every focus here is a keyboard landing (what Tooltip asks).
const nativeMatches = HTMLElement.prototype.matches;
Object.defineProperty(HTMLElement.prototype, "matches", {
	configurable: true,
	value(this: HTMLElement, selector: string) {
		return selector === ":focus-visible" || nativeMatches.call(this, selector);
	},
});

const report: RpcContextReportResult = {
	contextWindow: 1_000_000,
	model: "test-model",
	breakdown: {
		anchored: true,
		contextWindow: 1_000_000,
		usedTokens: 161_900,
		systemPromptTokens: 1_000,
		systemContextTokens: 200,
		instructionFilesTokens: 900,
		systemToolsTokens: 6_400,
		skillsTokens: 300,
		messagesTokens: 153_100,
	},
};

const getContextReport: Mock<() => Promise<RpcResponse>> = vi.fn(async () => ({
	type: "response",
	command: "get_context_report",
	success: true,
	data: report,
}));
/** No `compaction.modelThresholds` in the live settings (no compaction point) unless a test says otherwise. */
let thresholdsKnown = false;
const getSettings = vi.fn(async () => ({
	type: "response",
	command: "get_settings",
	success: true,
	data: { values: thresholdsKnown ? { "compaction.modelThresholds": {} } : {} },
}));
const getCompactionPoints = vi.fn(async (_selector?: string) => ({
	type: "response",
	command: "get_compaction_points",
	success: true,
	data: {
		models: [{ selector: "acme/m", point: { tokens: 80_000, percent: 80, source: "default" } }],
		roles: [],
	},
}));
Object.assign(window, {
	omp: {
		rpc: { getContextReport, getSettings, getCompactionPoints },
		events: { onConfigUpdate: () => () => {} },
	},
});

const { createRoot } = await import("react-dom/client");
const { ContextUsagePopover } = await import("./ContextUsagePopover");

// Load the lazy panel before timing interactions, including on a cold transform cache.
await import("./ContextUsageDetails");

let container: HTMLElement;
let root: Root;

async function mount(): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<ContextUsagePopover />
			</I18nProvider>,
		);
	});
}

/** Past the exit-animation hold, when a closed overlay is finally unmounted. */
async function settleExit(): Promise<void> {
	await advance(motionMs("med") + 20);
}

afterEach(async () => {
	vi.useRealTimers();
	focused = null;
	await act(async () => root?.unmount());
	container?.remove();
	getContextReport.mockReset();
	thresholdsKnown = false;
	useMessagesStore.getState().reset();
	useModelStore.setState({ model: null, nativeBackend: false });
	useSessionStore.getState().reset();
	useTabsStore.setState({ tabs: [], activeTabId: null });
	useUiStore.getState().closeSessionOverlays();
});

describe("ContextUsagePopover", () => {
	it("keeps the ring available before get_state has a reading and fills it from the requested report", async () => {
		useSessionStore.setState({ contextUsage: null, sessionId: "awaiting-usage", status: "ready" });
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		expect(trigger.getAttribute("aria-label")).toBe(translate("contextUsage.noReading"));
		expect(trigger.getAttribute("data-context-ring")).toBe("unknown");
		expect(trigger.querySelector("[data-context-arc]")).toBeNull();
		expect(getContextReport).not.toHaveBeenCalled();

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(getContextReport).toHaveBeenCalledTimes(1);
		expect(trigger.querySelector("[data-context-arc]")?.getAttribute("data-context-arc")).toBe("16");
		// The report is anchored (the backend measured it): said as it is, never as an estimate.
		expect(document.querySelector("[data-context-figure]")?.textContent).toBe("161.9k / 1.0M");
	});

	it("shows a reported window without claiming zero tokens before a measurement", async () => {
		getContextReport.mockResolvedValueOnce({
			type: "response",
			command: "get_context_report",
			success: true,
			data: { model: "test-model", contextWindow: 200_000 },
		});
		useSessionStore.setState({ contextUsage: null, sessionId: "unmeasured", status: "ready" });
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(trigger.querySelector("[data-context-arc]")).toBeNull();
		expect(document.querySelector("[data-context-figure]")?.textContent).toBe("– / 200.0k");
		expect(document.querySelector("#omp-context-usage-popover")?.textContent).not.toContain("0%");
	});

	it("keeps the measured reading visible when Core has no capacity for the model", async () => {
		// A host whose model list omits window metadata leaves Core with a locally
		// measured token count and no denominator. Collapsing the control to a bare
		// em dash hides the one number that is known and reads as a broken feature.
		getContextReport.mockResolvedValueOnce({
			type: "response",
			command: "get_context_report",
			success: true,
			data: reportWithoutWindow,
		} satisfies RpcResponse);
		useSessionStore.setState({
			contextUsage: { contextWindow: 0, percent: 0, tokens: 16_000 },
			sessionId: "unknown-window",
			status: "ready",
		});
		await mount();

		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		// A ring only: the reading is in the name and the breakdown, never beside the ring.
		expect(trigger.textContent).toBe("");
		expect(trigger.getAttribute("aria-label")).toBe(translate("contextUsage.ringUnknown", { used: "16.0k" }));
		expect(trigger.getAttribute("data-context-ring")).toBe("unknown");
		expect(trigger.querySelector("[data-context-arc]")).toBeNull();
		expect(container.textContent).not.toContain("0%");

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(getContextReport).toHaveBeenCalledTimes(1);
		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.textContent).toContain("Context window");
		expect(dialog?.textContent).toContain(`${translate("contextUsage.category.messages")}~8.1k`);
		// Shares of a window that does not exist would be invented numbers.
		expect(dialog?.textContent).not.toContain("%");
		// A bar filled with the used tokens alone reads as "full", so the
		// capacity-relative gauge is withheld rather than repurposed.
		expect(dialog?.querySelector('[role="progressbar"], [role="img"]')).toBeNull();
		expect(dialog?.textContent).toContain(translate("contextUsage.windowUnknown"));
	});

	it("keeps context usage to one control and reveals the native breakdown", async () => {
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 16.19, tokens: 161_900 },
			sessionId: "session-1",
			status: "ready",
		});
		await mount();

		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		expect(trigger.getAttribute("aria-label")).toBe(
			translate("contextUsage.ring", { percent: 16, used: "161.9k", window: "1.0M" }),
		);
		// The resting control is the ring alone; the share is in its name, the token counts in the popover.
		expect(trigger.textContent).toBe("");
		expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
		expect(document.querySelector("#omp-context-usage-popover")).toBeNull();

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(getContextReport).toHaveBeenCalledTimes(1);
		// A click pins it and it poses as a (non-modal) dialog like every other composer popover.
		expect(document.querySelector("#omp-context-usage-popover")?.getAttribute("role")).toBe("dialog");
		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.textContent).toContain("Context usage 16%");
		expect(dialog?.textContent).toContain("161.9k / 1.0M");
		expect(dialog?.textContent).not.toContain("~161.9k");
		// The used tokens are said once, in the header; what is left once, on the muted line under it.
		expect(dialog?.textContent?.match(/161\.9k/g)).toHaveLength(1);
		expect(dialog?.textContent?.match(/838\.1k/g)).toHaveLength(1);
		expect(dialog?.querySelector("[data-context-remaining]")?.textContent).toBe(
			translate("contextUsage.left", { tokens: "838.1k" }),
		);
		expect(dialog?.querySelector("[data-context-meter] [data-context-arc]")?.getAttribute("data-context-arc")).toBe(
			"16",
		);
		expect(dialog?.querySelectorAll("[data-context-category]")).toHaveLength(4);
		expect(dialog?.textContent).toContain("System context~1.5k<1%");
		expect(dialog?.textContent).toContain("Instruction files~900");
		expect(dialog?.textContent).toContain("Tools~6.4k");
		expect(dialog?.textContent).toContain(`${translate("contextUsage.category.messages")}~153.1k`);
		const bar = dialog?.querySelector('[role="progressbar"]');
		expect(bar?.getAttribute("aria-label")).toContain(translate("contextUsage.progress", { percent: 16 }));
		expect(bar?.getAttribute("aria-valuenow")).not.toBeNull();
	});

	it("keeps the ring readable without requesting a report while the session is offline", async () => {
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		expect(trigger.getAttribute("aria-label")).toBe(translate("contextUsage.noReading"));
		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(document.querySelector("[data-context-figure]")?.textContent).toBe("–");
		expect(getContextReport).not.toHaveBeenCalled();
	});

	it("reveals the same breakdown on hover without pinning a modal", async () => {
		useSessionStore.setState({
			contextUsage: { contextWindow: 100_000, percent: 10, tokens: 10_000 },
			sessionId: "session-hover",
			status: "ready",
		});
		await mount();

		vi.useFakeTimers();
		await act(async () => {
			container.querySelector("button")?.dispatchEvent(new Event("mouseover", { bubbles: true }));
		});
		// Orca's ring waits 150 ms, so a pointer crossing it toward the mic does not flash the breakdown.
		expect(document.querySelector("#omp-context-usage-popover")).toBeNull();
		await act(async () => vi.advanceTimersByTime(150));
		vi.useRealTimers();
		expect(document.querySelector("#omp-context-usage-popover")).not.toBeNull();
		// A hover alone is no dialog: App.tsx suppresses the app chords while one is in the tree.
		expect(document.querySelector("#omp-context-usage-popover")?.getAttribute("role")).toBe("group");
		expect(getContextReport).toHaveBeenCalledTimes(1);
	});

	it("opens nothing for a pointer that crosses the ring or an Escape before the delay, and a press keeps the composer's focus", async () => {
		useSessionStore.setState({
			contextUsage: { contextWindow: 100_000, percent: 10, tokens: 10_000 },
			sessionId: "session-cross",
			status: "ready",
		});
		await mount();
		vi.useFakeTimers();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		const popover = () => document.querySelector("#omp-context-usage-popover");
		await act(async () => {
			trigger.dispatchEvent(new Event("mouseover", { bubbles: true }));
			trigger.dispatchEvent(new Event("mouseout", { bubbles: true }));
		});
		await act(async () => vi.advanceTimersByTime(400));
		expect(popover()).toBeNull();
		await act(async () => {
			trigger.dispatchEvent(new Event("mouseover", { bubbles: true }));
			document.dispatchEvent(Object.assign(new Event("keydown", { bubbles: true }), { key: "Escape" }));
		});
		await act(async () => vi.advanceTimersByTime(400));
		expect(popover()).toBeNull();
		vi.useRealTimers();
		const press = new Event("mousedown", { bubbles: true, cancelable: true });
		await act(async () => {
			trigger.dispatchEvent(press);
		});
		expect(press.defaultPrevented).toBe(true);
	});

	it("never opens on keyboard focus, and closes once focus moves on to another control", async () => {
		useSessionStore.setState({
			contextUsage: { contextWindow: 100_000, percent: 10, tokens: 10_000 },
			sessionId: "session-focus",
			status: "ready",
		});
		await mount();
		vi.useFakeTimers();
		const outside = document.createElement("button");
		document.body.appendChild(outside);
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		/** One Tab press: focusout on the element left, focusin on the element reached. */
		const moveFocus = async (from: unknown, to: unknown) => {
			await act(async () => {
				const out = new Event("focusout", { bubbles: true });
				Object.defineProperty(out, "relatedTarget", { value: to });
				(from as HTMLElement | null)?.dispatchEvent(out);
				const into = new Event("focusin", { bubbles: true });
				Object.defineProperty(into, "relatedTarget", { value: from });
				(to as HTMLElement).dispatchEvent(into);
			});
		};
		const popover = () => document.querySelector("#omp-context-usage-popover");

		// Landing on the ring (Tab) shows nothing: three tab stops and a popover opening by itself were DI-23.
		await act(async () => trigger.focus());
		await moveFocus(outside, trigger);
		expect(trigger.getAttribute("aria-expanded")).toBe("false");
		expect(popover()).toBeNull();
		// Only the reading, as the tooltip: the ring's own words.
		expect(document.querySelector("[role=tooltip]")?.textContent).toBe(trigger.getAttribute("aria-label"));

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(trigger.getAttribute("aria-expanded")).toBe("true");
		// The breakdown says the same: no tooltip over it.
		expect(document.querySelector("[role=tooltip]")).toBeNull();
		const inside = [...(popover()?.querySelectorAll("button") ?? [])].at(-1);
		expect(inside).toBeDefined();
		await moveFocus(trigger, inside);
		await act(async () => vi.advanceTimersByTime(200));
		// Focus inside the breakdown keeps it open: its buttons are reachable by keyboard.
		expect(trigger.getAttribute("aria-expanded")).toBe("true");
		expect(popover()?.getAttribute("aria-hidden")).toBeNull();

		// Focus leaving for another control closes it at once, pinned or not.
		await moveFocus(inside, outside);
		expect(trigger.getAttribute("aria-expanded")).toBe("false");
		vi.useRealTimers();
		outside.remove();
	});

	it("opens with Enter or Space into the breakdown, Tab past its last control closes it, Escape returns to the ring", async () => {
		useTimeoutClock();
		useSessionStore.setState({
			contextUsage: { contextWindow: 100_000, percent: 10, tokens: 10_000 },
			sessionId: "session-keyboard",
			status: "ready",
		});
		await mount();
		const next = document.createElement("button");
		container.after(next as never);
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		trigger.focus();
		// A keyboard activation is a click with no pointer: detail 0.
		await act(async () => {
			const click = new Event("click", { bubbles: true, cancelable: true });
			Object.defineProperty(click, "detail", { value: 0 });
			trigger.dispatchEvent(click);
		});
		await act(() => vi.dynamicImportSettled());
		const popover = document.querySelector("#omp-context-usage-popover") as unknown as HTMLElement;
		const buttons = [...popover.querySelectorAll("button")] as unknown as HTMLButtonElement[];
		expect(document.activeElement).toBe(buttons[0]);

		// Tab on the last control: out to the control after the ring, popover closed.
		(buttons.at(-1) as HTMLButtonElement).focus();
		const tab = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(tab, "key", { value: "Tab" });
		await act(async () => buttons.at(-1)?.dispatchEvent(tab));
		expect(tab.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(next);
		expect(trigger.getAttribute("aria-expanded")).toBe("false");
		await settleExit();

		// Escape from inside returns focus to the ring.
		await act(async () => {
			const click = new Event("click", { bubbles: true, cancelable: true });
			Object.defineProperty(click, "detail", { value: 0 });
			trigger.dispatchEvent(click);
		});
		const reopened = document.querySelector("#omp-context-usage-popover")?.querySelector("button");
		expect(document.activeElement).toBe(reopened);
		const escapeKey = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(escapeKey, "key", { value: "Escape" });
		await act(async () => document.dispatchEvent(escapeKey));
		expect(document.activeElement).toBe(trigger);
		next.remove();
	});

	it("without a compaction point warns at 80% of the window and turns danger at 95%", async () => {
		useSessionStore.setState({
			contextUsage: { contextWindow: 100_000, percent: 80, tokens: 80_000 },
			sessionId: "session-ring",
			status: "ready",
		});
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		expect(trigger.getAttribute("data-context-ring")).toBe("warning");
		await act(async () =>
			useSessionStore.setState({ contextUsage: { contextWindow: 100_000, percent: 95, tokens: 95_000 } }),
		);
		expect(trigger.getAttribute("data-context-ring")).toBe("danger");
		await act(async () =>
			useSessionStore.setState({ contextUsage: { contextWindow: 100_000, percent: 40, tokens: 40_000 } }),
		);
		expect(trigger.getAttribute("data-context-ring")).toBe("ok");
	});

	it("fills its arc by the used share, turns warning near the compaction point and danger at it, and names the point", async () => {
		thresholdsKnown = true;
		useModelStore.setState({ model: { provider: "acme", id: "m", name: "Model" } as never });
		useSessionStore.setState({
			contextUsage: { contextWindow: 200_000, percent: 20, tokens: 40_000 },
			sessionId: "session-compaction",
			status: "ready",
		});
		await mount();
		await act(async () => {});
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		const arc = () => trigger.querySelector("[data-context-arc]");
		const dash = () => Number.parseFloat(arc()?.getAttribute("stroke-dasharray") ?? "0");
		expect(trigger.getAttribute("aria-label")).toBe(
			translate("contextUsage.ringCompacts", { percent: 20, used: "40.0k", window: "200.0k", point: "80.0k" }),
		);
		expect(trigger.textContent).toBe("");
		// The ring shows this model's point alone, so it asks for that one model, never the whole table.
		expect(getCompactionPoints.mock.calls).toEqual([["acme/m"]]);
		expect(arc()?.getAttribute("data-context-arc")).toBe("20");
		const quarter = dash();
		expect(trigger.getAttribute("data-context-ring")).toBe("ok");

		// 70k of a point at 80k: one more long turn may compact.
		await act(async () =>
			useSessionStore.setState({ contextUsage: { contextWindow: 200_000, percent: 35, tokens: 70_000 } }),
		);
		expect(trigger.getAttribute("data-context-ring")).toBe("warning");
		expect(arc()?.getAttribute("data-context-arc")).toBe("35");
		expect(dash()).toBeCloseTo(quarter * (35 / 20), 5);

		// At the point, though only 40% of the window is in use.
		await act(async () =>
			useSessionStore.setState({ contextUsage: { contextWindow: 200_000, percent: 40, tokens: 80_000 } }),
		);
		expect(trigger.getAttribute("data-context-ring")).toBe("danger");

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(document.querySelector("[data-context-compacts]")?.textContent).toBe(
			translate("contextUsage.compactsAt", { point: "80.0k" }),
		);
	});

	it("marks only an estimated reading with ~ (#250)", async () => {
		getContextReport.mockResolvedValueOnce({
			type: "response",
			command: "get_context_report",
			success: true,
			data: { ...report, breakdown: { ...report.breakdown, anchored: false } } as RpcContextReportResult,
		});
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 16.19, tokens: 161_900 },
			sessionId: "session-estimate",
			status: "ready",
		});
		await mount();
		await act(async () => (container.querySelector("button") as unknown as HTMLButtonElement).click());
		await act(() => vi.dynamicImportSettled());
		expect(document.querySelector("[data-context-figure]")?.textContent).toBe("~161.9k / 1.0M");
	});

	it("drops stock's compaction point once the tab moves to another backend (#250)", async () => {
		thresholdsKnown = true;
		useModelStore.setState({ model: { provider: "acme", id: "m", name: "Model" } as never, nativeBackend: false });
		useSessionStore.setState({
			contextUsage: { contextWindow: 200_000, percent: 40, tokens: 80_000 },
			sessionId: "session-switch-backend",
			status: "ready",
		});
		await mount();
		await act(async () => {});
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		expect(trigger.getAttribute("data-context-ring")).toBe("danger");

		// The same model id on a Claude Code / Codex / agy / direct API tab: stock's point no longer applies.
		await act(async () => useModelStore.setState({ nativeBackend: true }));
		expect(trigger.getAttribute("aria-label")).toBe(
			translate("contextUsage.ring", { percent: 40, used: "80.0k", window: "200.0k" }),
		);
		expect(trigger.getAttribute("data-context-ring")).toBe("ok");
		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(document.querySelector("[data-context-compacts]")).toBeNull();
	});

	it("closes a pinned popover from its trigger, Escape, and an outside pointer", async () => {
		useTimeoutClock();
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 16.19, tokens: 161_900 },
			sessionId: "session-close",
			status: "ready",
		});
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		expect(document.querySelector("#omp-context-usage-popover")).not.toBeNull();
		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		// The exit animation holds the element mounted for one more phase, so
		// "closed" is the honest assertion here: released ARIA state, the popover
		// hidden from assistive tech, and no unmount until the animation ends.
		expect(trigger.getAttribute("aria-expanded")).toBe("false");
		expect(document.querySelector("#omp-context-usage-popover")?.getAttribute("aria-hidden")).toBe("true");
		await settleExit();
		expect(document.querySelector("#omp-context-usage-popover")).toBeNull();

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		const escapeEvent = new Event("keydown", { bubbles: true, cancelable: true });
		Object.defineProperty(escapeEvent, "key", { value: "Escape" });
		await act(async () => document.dispatchEvent(escapeEvent));
		expect(document.querySelector("#omp-context-usage-popover")?.getAttribute("aria-hidden")).toBe("true");
		await settleExit();
		expect(document.querySelector("#omp-context-usage-popover")).toBeNull();
		// App.tsx aborts the active turn on an unclaimed Escape, so the popover has
		// to claim the keypress it consumed.
		expect(escapeEvent.defaultPrevented).toBe(true);

		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		await act(async () => document.dispatchEvent(new Event("pointerdown", { bubbles: true })));
		expect(document.querySelector("#omp-context-usage-popover")?.getAttribute("aria-hidden")).toBe("true");
		await settleExit();
		expect(document.querySelector("#omp-context-usage-popover")).toBeNull();
	});

	it("keeps the current total visible when the detailed report is unavailable", async () => {
		useMessagesStore.setState({
			messages: [
				{ role: "assistant", content: [], usage: { input: 30, output: 25, cacheRead: 50, cacheWrite: 20 } },
			],
		});

		getContextReport.mockRejectedValueOnce(new Error("sidecar unavailable"));
		useSessionStore.setState({
			contextUsage: { contextWindow: 272_000, percent: 64, tokens: 173_700 },
			sessionId: "session-fallback",
			status: "ready",
		});
		await mount();

		await act(async () => (container.querySelector("button") as unknown as HTMLButtonElement).click());
		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.textContent).toContain("Context usage 64%");
		expect(dialog?.textContent).toContain("~173.7k / 272.0k");
		expect(dialog?.textContent).toContain("The detailed breakdown is temporarily unavailable.");
		expect(dialog?.querySelector("dl")?.textContent).toBe("Input30Output25Cache read50Cache write20Cache hit50%");
	});

	it("opens the session info sheet from the compact usage popover", async () => {
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 16.19, tokens: 161_900 },
			sessionId: "session-report-link",
			status: "ready",
		});
		await mount();
		await act(async () => {
			(container.querySelector("button") as unknown as HTMLButtonElement).click();
			await Promise.resolve();
		});

		const reportButton = Array.from(document.querySelectorAll("button")).find(button =>
			button.textContent?.includes("See details"),
		);
		expect(reportButton).toBeDefined();
		await act(async () => reportButton?.click());
		expect(useUiStore.getState().sessionInfoOpen).toBe(true);
		useUiStore.getState().closeSessionInfo();
	});

	async function openPinned(): Promise<void> {
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 16.19, tokens: 161_900 },
			sessionId: "session-actions",
			status: "ready",
		});
		await mount();
		await act(async () => {
			(container.querySelector("button") as unknown as HTMLButtonElement).click();
			await Promise.resolve();
		});
	}

	function buttonNamed(label: string): HTMLButtonElement | undefined {
		return Array.from(document.querySelectorAll("button")).find(button => button.textContent?.includes(label)) as
			| HTMLButtonElement
			| undefined;
	}

	it("keeps compaction and the full report in bot Home without offering a handoff", async () => {
		useTabsStore.setState({
			activeTabId: "home",
			tabs: [{ id: "home", botChatId: "maple", cwd: "/bot", kind: "agent", status: "ready", unreadDone: false }],
		});
		await openPinned();
		expect(buttonNamed(translate("contextUsage.handoff"))).toBeUndefined();
		expect(buttonNamed(translate("contextUsage.compact"))).toBeDefined();
		expect(buttonNamed(translate("contextUsage.fullReport"))).toBeDefined();
	});

	it("hands the conversation off to a new session from the popover", async () => {
		await openPinned();
		await act(async () => buttonNamed(translate("contextUsage.handoff"))?.click());
		expect(useForkHandoffStore.getState().handoffDialogOpen).toBe(true);
		useForkHandoffStore.setState({ handoffDialogOpen: false });
	});

	it("compacts through stock's compact once, and not while a compaction runs", async () => {
		const compact = vi.fn(async () => ({ type: "response", command: "compact", success: true }));
		(window.omp.rpc as unknown as Record<string, unknown>).compact = compact;
		await openPinned();
		await act(async () => useSessionStore.setState({ isCompacting: true }));
		expect(buttonNamed(translate("contextUsage.compact"))?.disabled).toBe(true);
		await act(async () => useSessionStore.setState({ isCompacting: false }));
		await act(async () => {
			buttonNamed(translate("contextUsage.compact"))?.click();
			await Promise.resolve();
		});
		expect(compact).toHaveBeenCalledTimes(1);
	});

	it("names the backend's own compaction point, its whole window and a turn's sum on a native tab (#1012)", async () => {
		thresholdsKnown = true;
		const compact = vi.fn(async () => ({ type: "response", command: "compact", success: true }));
		(window.omp.rpc as unknown as Record<string, unknown>).compact = compact;
		useModelStore.setState({
			nativeBackend: true,
			model: { id: "claude-opus-5-6", name: "Opus 5.6", provider: "anthropic", contextWindow: 1_048_576 },
		});
		// The owner's popover: the turn resent the conversation three times, which the window never held at once.
		const usage = { input: 12_500, output: 2_700, cacheRead: 215_100, cacheWrite: 0, aggregate: true };
		const answer = (extra: object) =>
			useMessagesStore.setState({
				messages: [{ role: "assistant", content: [{ type: "text", text: "Done" }], usage: { ...usage, ...extra } }],
			});
		answer({});
		getContextReport.mockResolvedValue({
			type: "response",
			command: "get_context_report",
			success: true,
			data: { model: "claude-opus-5-6", contextWindow: 1_048_576 } satisfies RpcContextReportResult,
		});
		useSessionStore.setState({
			contextUsage: {
				contextWindow: 1_048_576,
				percent: 7.4,
				tokens: 77_600,
				anchored: true,
				compactAt: 967_000,
			},
			canCompact: true,
			sessionId: "native-point",
			status: "ready",
		});
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		expect(trigger.getAttribute("aria-label")).toBe(
			translate("contextUsage.ringCompacts", { percent: 7, used: "77.6k", window: "1.05M", point: "967.0k" }),
		);
		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.querySelector("[data-context-figure]")?.textContent).toBe("77.6k / 1.05M");
		expect(dialog?.querySelector("[data-context-left]")?.textContent).toBe(
			"971.0k left · Compacts automatically at 967.0k",
		);
		expect(dialog?.textContent).toContain(translate("contextUsage.lastTurn"));
		expect(dialog?.textContent).not.toContain(translate("contextUsage.lastRequest"));
		await act(async () => answer({ aggregate: undefined }));
		expect(dialog?.textContent).toContain(translate("contextUsage.lastRequest"));
		expect(getCompactionPoints).not.toHaveBeenCalled();
		expect(buttonNamed(translate("contextUsage.handoff"))).toBeUndefined();
		await act(async () => {
			buttonNamed(translate("contextUsage.compact"))?.click();
			await Promise.resolve();
		});
		expect(compact).toHaveBeenCalledTimes(1);
	});

	it("renders context breakdown cleanly on a backend that takes no compaction and hides the actions it lacks", async () => {
		thresholdsKnown = true;
		useModelStore.setState({
			nativeBackend: true,
			model: { id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google", contextWindow: 1_000_000 },
		});
		getContextReport.mockResolvedValueOnce({
			type: "response",
			command: "get_context_report",
			success: true,
			data: {
				model: "gemini-4-neon",
				contextWindow: 1_000_000,
				breakdown: {
					anchored: true,
					contextWindow: 1_000_000,
					usedTokens: 19_457,
					systemPromptTokens: 10_400,
					systemToolsTokens: 8_300,
					systemContextTokens: 357,
					instructionFilesTokens: 0,
					skillsTokens: 0,
					messagesTokens: 400,
				},
			} satisfies RpcContextReportResult,
		});
		useMessagesStore.setState({
			messages: [
				{
					role: "assistant",
					content: [{ type: "text", text: "Done" }],
					usage: { input: 2_361, output: 39, cacheRead: 17_057, cacheWrite: 0 },
				},
			],
		});
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 1.9457, tokens: 19_457 },
			canCompact: false,
			sessionId: "agy-session-1",
			status: "ready",
		});

		await mount();
		await act(async () => {
			(container.querySelector("button") as unknown as HTMLButtonElement).click();
			await Promise.resolve();
		});
		await act(() => vi.dynamicImportSettled());

		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.textContent).toContain("Context usage 2%");
		expect(dialog?.textContent).toContain("19.5k / 1.0M");
		expect(dialog?.textContent).not.toContain("~19.5k");
		expect(dialog?.textContent).not.toContain(translate("contextUsage.unavailable"));
		expect(dialog?.textContent).toContain(translate("contextUsage.category.system"));
		expect(dialog?.textContent).toContain(translate("contextUsage.category.tools"));
		expect(dialog?.textContent).toContain(translate("contextUsage.category.messages"));
		// Another backend is not asked for stock's compaction thresholds and shows no action it would refuse.
		expect(getCompactionPoints).not.toHaveBeenCalled();
		expect(buttonNamed(translate("contextUsage.compact"))).toBeUndefined();
		expect(buttonNamed(translate("contextUsage.handoff"))).toBeUndefined();
		expect(buttonNamed(translate("contextUsage.fullReport"))).toBeDefined();
	});

	it("replaces a pre-compaction estimate in an open popover with the latest single-call occupancy", async () => {
		const stale = {
			...report,
			breakdown: { ...report.breakdown, anchored: false, usedTokens: 1_400_000, messagesTokens: 1_400_000 },
		};
		getContextReport.mockResolvedValue({
			type: "response",
			command: "get_context_report",
			success: true,
			data: stale,
		});
		useSessionStore.setState({
			contextUsage: { tokens: 1_400_000, contextWindow: 1_000_000, percent: 100, anchored: false },
			sessionId: "agy-compaction",
			status: "ready",
		});
		await mount();
		const trigger = container.querySelector("button") as unknown as HTMLButtonElement;
		await act(async () => trigger.click());
		await act(() => vi.dynamicImportSettled());
		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.textContent).toContain("~1.4M / 1.0M");
		await act(async () =>
			useSessionStore.setState({
				contextUsage: { tokens: 338_000, contextWindow: 1_000_000, percent: 33.8, anchored: true },
			}),
		);
		expect(dialog?.querySelector("[data-context-figure]")?.textContent).toBe("338.0k / 1.0M");
		expect(dialog?.textContent).toContain("Context usage 34%");
		expect(dialog?.textContent).not.toContain("1.4M");
		expect(trigger.querySelector("[data-context-arc]")?.getAttribute("data-context-arc")).toBe("34");
	});

	it("holds each category's share to the window, never past 100% (#248)", async () => {
		useModelStore.setState({
			nativeBackend: true,
			model: { id: "gemini-4-neon", name: "Gemini 4 Neon", provider: "google", contextWindow: 1_000_000 },
		});
		getContextReport.mockResolvedValueOnce({
			type: "response",
			command: "get_context_report",
			success: true,
			data: {
				model: "gemini-4-neon",
				contextWindow: 1_000_000,
				breakdown: {
					anchored: false,
					contextWindow: 1_000_000,
					usedTokens: 1_073_300,
					systemPromptTokens: 3_300,
					systemToolsTokens: 0,
					systemContextTokens: 0,
					instructionFilesTokens: 0,
					skillsTokens: 0,
					messagesTokens: 1_070_000,
				},
			} satisfies RpcContextReportResult,
		});
		useSessionStore.setState({
			contextUsage: { contextWindow: 1_000_000, percent: 100, tokens: 1_073_300 },
			sessionId: "agy-over-window",
			status: "ready",
		});

		await mount();
		await act(async () => {
			(container.querySelector("button") as unknown as HTMLButtonElement).click();
			await Promise.resolve();
		});
		await act(() => vi.dynamicImportSettled());

		const dialog = document.querySelector("#omp-context-usage-popover");
		expect(dialog?.textContent).toContain(`${translate("contextUsage.category.messages")}~1.1M100%`);
		expect(dialog?.textContent).not.toContain("107%");
	});
});
