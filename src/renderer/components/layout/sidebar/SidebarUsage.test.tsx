import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UsageOverview } from "../../../../shared/usage-overview";
import { I18nProvider } from "../../../lib/i18n";
import { antigravityEntry, ompEntry, overviewOf, usageWindow } from "../../../test-support/usage-overview";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

let overview: UsageOverview = overviewOf([]);
Reflect.set(window, "omp", {
	rpc: {
		getUsage: vi.fn(async () => ({ type: "response", command: "get_usage", success: true, data: { reports: [] } })),
	},
	prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
	usage: { overview: vi.fn(async () => overview), history: vi.fn(async () => ({ samples: [], sinceMs: 0 })) },
});

// The renderer module graph loads only after the fake window.omp transport exists.
const { createRoot } = await import("react-dom/client");
const { SidebarUsage } = await import("./SidebarUsage");
const { useSidebarFolds } = await import("../../../stores/sidebar-folds");
const { useSessionStore } = await import("../../../stores/session");
const { useUsageOverviewStore } = await import("../../../stores/usage-overview");
const { resetUsageOverviewFeedForTest } = await import("../../../hooks/use-usage-overview");

let root: Root;
let container: HTMLElement;

async function mount(): Promise<Element | null> {
	useSessionStore.setState({ status: "ready" });
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => root.render(<I18nProvider>{<SidebarUsage />}</I18nProvider>));
	for (let i = 0; i < 3; i++) await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
	return container.querySelector("[data-rail-pin='usage']");
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	resetUsageOverviewFeedForTest();
	useUsageOverviewStore.getState().reset();
	useSidebarFolds.getState().reset();
	useSessionStore.getState().reset();
});

describe("the phone sidebar's usage block", () => {
	it("draws the same usage panel as the desktop popover, without its title", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "work@example.com", [usageWindow("5h", 0.4)]),
			ompEntry("openai-codex", "sam@example.com", [usageWindow("7d", 0.7)]),
		]);
		const block = await mount();
		const panel = block?.querySelector('[data-usage-panel="sidebar"]');
		expect(panel?.querySelectorAll("[data-usage-entry]")).toHaveLength(2);
		expect(panel?.querySelector("h2")).toBeNull();
		expect(panel?.querySelector("[data-usage-manage]")).not.toBeNull();
	});

	it("follows Detailed / Compact: Antigravity's two weekly pools in Compact, all four windows in Detailed", async () => {
		overview = overviewOf([antigravityEntry()]);
		const block = await mount();
		const row = () => block?.querySelector('[data-usage-entry="acct_agy"]');
		expect(row()?.querySelectorAll("[data-usage-window]")).toHaveLength(4);
		const compact = block?.querySelector('[data-usage-mode-option="compact"]') as unknown as { click: () => void };
		await act(async () => compact.click());
		const lines = [...(row()?.querySelectorAll("[data-usage-compact-window]") ?? [])];
		expect(lines.map(line => line.getAttribute("data-usage-compact-window"))).toEqual(["7d:gemini", "7d:3p"]);
		expect(row()?.querySelector("[data-usage-window]")).toBeNull();
	});

	it("folds the whole block to its header and remembers it", async () => {
		overview = overviewOf([ompEntry("anthropic", "work@example.com", [usageWindow("5h", 0.4)])]);
		const block = await mount();
		const toggle = block?.querySelector("[data-sidebar-usage-toggle]") as unknown as { click: () => void };
		await act(async () => toggle.click());
		expect(useSidebarFolds.getState().usageCollapsed).toBe(true);
		expect(block?.querySelector("[data-usage-panel]")).toBeNull();
		expect(block?.getAttribute("data-collapsed")).toBe("true");
	});
});
