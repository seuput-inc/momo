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

Reflect.set(window, "location", { search: "?shell=phone&input=touch" });

Reflect.set(window, "history", { pushState: vi.fn(), back: vi.fn() });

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
	useSessionStore.getState().reset();
});

describe("the phone sidebar's usage block", () => {
	it("shows provider shares in one button and opens account details on demand", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "work@example.com", [usageWindow("5h", 0.4)]),
			ompEntry("openai-codex", "sam@example.com", [usageWindow("7d", 0.7)]),
		]);
		const block = await mount();
		const toggle = block!.querySelector<HTMLButtonElement>("[data-sidebar-usage-toggle]")!;
		expect(toggle.textContent).toBe("5H 40%·7D 70%");
		expect(toggle.getAttribute("aria-expanded")).toBe("false");
		expect(document.querySelector("[data-usage-panel]")).toBeNull();
		expect(block!.querySelectorAll("button")).toHaveLength(1);
		await act(async () => toggle.click());
		// The panel is its own chunk (UsageStrip's idleChunk): the first open may wait for it.
		const panel = await vi.waitFor(() => {
			const found = document.querySelector('[data-action-sheet] [data-usage-panel="popover"]');
			if (!found) throw new Error("the usage panel has not drawn yet");
			return found;
		});
		expect(panel?.querySelectorAll("[data-usage-entry]")).toHaveLength(2);
		expect(panel?.querySelector("[data-usage-refresh]")).not.toBeNull();
		expect(panel?.querySelector("[data-usage-manage]")).not.toBeNull();
		await act(async () => toggle.click());
		expect(toggle.getAttribute("aria-expanded")).toBe("false");
	});

	it("follows Detailed / Compact: Antigravity's two weekly pools in Compact, all four windows in Detailed", async () => {
		overview = overviewOf([antigravityEntry()]);
		const block = await mount();
		await act(async () => block!.querySelector<HTMLButtonElement>("[data-sidebar-usage-toggle]")!.click());
		const row = () => document.querySelector('[data-usage-entry="acct_agy"]');
		expect(row()?.querySelectorAll("[data-usage-window]")).toHaveLength(4);
		const compact = document.querySelector('[data-usage-mode-option="compact"]') as unknown as { click: () => void };
		await act(async () => compact.click());
		const lines = [...(row()?.querySelectorAll("[data-usage-compact-window]") ?? [])];
		expect(lines.map(line => line.getAttribute("data-usage-compact-window"))).toEqual(["7d:gemini", "7d:3p"]);
		expect(row()?.querySelector("[data-usage-window]")).toBeNull();
	});
});
