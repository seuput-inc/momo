import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { HostView } from "../../../../shared/ipc-types";
import type { UsageOverview } from "../../../../shared/usage-overview";
import { resourceUsageFixture } from "../../../dev-harness/fixture-resources";
import { I18nProvider } from "../../../lib/i18n";
import { useModelStore } from "../../../stores/model";
import { useRemoteStore } from "../../../stores/remote";
import { useSessionStore } from "../../../stores/session";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { useTabsStore } from "../../../stores/tabs";
import { useUpdaterStore } from "../../../stores/updater";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { ompEntry, overviewOf, usageWindow } from "../../../test-support/usage-overview";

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
	sessions: {
		use: vi.fn(async (view?: unknown) =>
			view === "workspaces" ? resourceUsageFixture() : { snapshot: null, scanning: false },
		),
		act: vi.fn(async () => ({ kind: "ptyClosed" })),
	},
});

const { createRoot } = await import("react-dom/client");
await import("./StatusBarSegments");
const { StatusBar } = await import("./StatusBar");
const { resetUsageOverviewFeedForTest } = await import("../../../hooks/use-usage-overview");

let root: Root;
let container: HTMLElement;

/** Two sign-ins of the registered OMP account: Claude at 42 % of its 5h window, ChatGPT at 90 % of its week. */
function twoSignIns(): UsageOverview {
	return overviewOf([
		ompEntry("anthropic", "anthropic@example.com", [usageWindow("5h", 0.42), usageWindow("7d", 0.1)], {
			active: true,
		}),
		ompEntry("openai-codex", "openai-codex@example.com", [usageWindow("5h", 0.05), usageWindow("7d", 0.9)]),
	]);
}

function host(deviceId: string, state: HostView["state"]): HostView {
	return { deviceId, name: deviceId, state } as HostView;
}

async function mount(botChatId?: string): Promise<void> {
	useSessionStore.setState({ status: "ready" });
	useTabsStore.setState({
		tabs: [{ id: "t1", botChatId, cwd: "/w", status: "ready", kind: "agent", unreadDone: false }],
		activeTabId: "t1",
	});
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () =>
		root.render(
			<I18nProvider>
				<StatusBar sessionStats />
			</I18nProvider>,
		),
	);
	for (let i = 0; i < 3; i++) await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	useSidebarFolds.getState().reset();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	useRemoteStore.getState().reset();
	useUpdaterStore.setState({ status: { state: "idle" } });
	resetUsageOverviewFeedForTest();
	useUsageOverviewStore.getState().reset();
	vi.useRealTimers();
	vi.restoreAllMocks();
});

describe("the desktop status bar", () => {
	it("leaves both the bot trigger and its menu item out of an ordinary session", async () => {
		await mount();
		expect(container.querySelector("[data-status-session]")).toBeNull();
		const menu = Object.assign(new Event("contextmenu", { bubbles: true, cancelable: true }), {
			clientX: 10,
			clientY: 10,
		});
		await act(async () => {
			container.querySelector("footer")?.dispatchEvent(menu as unknown as globalThis.Event);
		});
		expect(document.body.querySelectorAll('[role="menuitemcheckbox"]')).toHaveLength(4);
		expect(document.body.textContent).not.toContain("Bot status");
	});

	it.each(["contextmenu", "keydown"])("restores a hidden item from the empty footer by %s", async type => {
		useSidebarFolds.setState({
			statusHidden: { usage: true, resources: true, link: true, update: true, session: true },
		});
		await mount("bot");
		const bar = container.querySelector<HTMLElement>("footer[data-status-bar]");
		expect(bar?.getAttribute("tabindex")).toBe("0");
		expect(bar?.querySelector("button")).toBeNull();
		const event = Object.assign(new Event(type, { bubbles: true, cancelable: true }), {
			key: "F10",
			shiftKey: true,
			clientX: 10,
			clientY: 10,
		});
		await act(async () => {
			bar?.dispatchEvent(event as unknown as globalThis.Event);
		});
		const items = document.body.querySelectorAll<HTMLButtonElement>('[role="menuitemcheckbox"]');
		expect(items).toHaveLength(5);
		await act(async () => items[1].click());
		expect(bar?.querySelector("[data-status-resources]")).not.toBeNull();
	});

	it("shows each provider's weekly window, the paired computers' link and an update, and hides an item from its menu", async () => {
		overview = twoSignIns();
		useModelStore.setState({ providers: [] });
		useRemoteStore.setState({
			state: { hosts: [host("pc-b", "online"), host("pc-c", "offline")] } as never,
		});
		useUpdaterStore.setState({ status: { state: "downloaded", version: "0.144.0", mode: "automatic" } as never });
		await mount("bot");

		const usage = container.querySelector("[data-status-usage]");
		// Each sign-in by its mark and its weekly window's share, even before the catalog lists the provider.
		const chips = [...(usage?.querySelectorAll("[data-usage-chip]") ?? [])];
		expect(chips.map(chip => chip.textContent?.match(/\d+%/)?.[0])).toEqual(["10%", "90%"]);
		expect(container.querySelector("[data-status-link]")?.getAttribute("data-status-link")).toBe("warning");
		// The bar shows the count alone; the words stay in the tooltip and for assistive tech.
		expect(container.querySelector("[data-status-link]")?.textContent).toBe("1/2");
		expect(container.querySelector("[data-status-link]")?.getAttribute("aria-label")).toBe(
			"1/2 computers, pc-b: connected, pc-c: not connected",
		);
		expect(container.querySelector("[data-status-link]")?.getAttribute("title")).toBe(
			"1/2 computers\npc-b: connected\npc-c: not connected",
		);
		expect(container.querySelector("[data-status-update]")?.textContent).toContain("0.144.0");
		const stats = container.querySelector<HTMLButtonElement>("[data-status-session]");
		expect(stats?.getAttribute("aria-label")).toContain("Bot status");
		await act(async () => stats?.click());
		expect(document.body.querySelector('[role="dialog"][aria-label="Bot status"]')).not.toBeNull();
		await act(async () => stats?.click());

		const bar = container.firstElementChild as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(bar).find(name => name.startsWith("__reactProps$")) ?? "";
		const props = bar[propsKey] as { onContextMenu: (event: unknown) => void };
		await act(async () => props.onContextMenu({ preventDefault: () => {}, clientX: 10, clientY: 10 }));
		const items = [...document.body.querySelectorAll('[role="menuitemcheckbox"]')];
		expect(items.map(item => item.textContent)).toEqual([
			"Usage limits",
			"Resources",
			"Connected computers",
			"App update",
			"Bot status",
		]);
		expect(items.map(item => item.getAttribute("aria-checked"))).toEqual(["true", "true", "true", "true", "true"]);
		expect(container.querySelector("[data-status-resources]")).not.toBeNull();
		await act(async () => (items[2] as unknown as { click: () => void }).click());
		expect(useSidebarFolds.getState().statusHidden).toEqual({ link: true });
		expect(container.querySelector("[data-status-link]")).toBeNull();
	});

	it("opens Resources on the opaque raised surface, never the see-through floating glass", async () => {
		await mount();
		const trigger = container.querySelector<HTMLButtonElement>("[data-status-resources]");
		await act(async () => trigger?.click());
		const surface = document.body.querySelector('[role="dialog"][aria-label="Resources"] .omp-floating');
		expect(surface).not.toBeNull();
		const classes = (surface?.getAttribute("class") ?? "").split(/\s+/);
		expect(classes).toContain("bg-(--sc-surface-popover)");
		expect(classes).toContain("backdrop-blur-none");
		await act(async () => trigger?.click());
	});

	it("opens Resources from a provider CLI tab with no omp tab, reads live use, goes to the chat and stops reading", async () => {
		await mount();
		useTabsStore.setState({
			tabs: [
				{ id: "tab-1", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false },
				{ id: "tab-2", cwd: "/work/momo", status: "ready", kind: "agent", unreadDone: false },
			],
			activeTabId: "tab-1",
		});
		const switchTab = vi
			.spyOn(useTabsStore.getState(), "switchTab")
			.mockImplementation(async id => useTabsStore.setState({ activeTabId: id }));
		const use = (window as unknown as { omp: { sessions: { use: ReturnType<typeof vi.fn> } } }).omp.sessions.use;
		use.mockClear();
		// The popover's 2-second read runs on these timers: while it shows they fire, once it closes nothing does.
		vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
		// The popover's own chunk, loaded here first so its lazy view settles within the ticks below.
		await import("../../resources/ResourcesPopover");
		const trigger = container.querySelector<HTMLButtonElement>("[data-status-resources]");
		await act(async () => trigger?.click());
		for (let i = 0; i < 5; i++) await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
		expect(trigger?.getAttribute("aria-expanded")).toBe("true");
		expect(use).toHaveBeenCalledWith("workspaces");
		await act(async () => vi.advanceTimersByTime(2_000));
		expect(use.mock.calls.filter(call => call[0] === "workspaces").length).toBeGreaterThanOrEqual(2);
		const panel = document.body.querySelector('[role="dialog"][aria-label="Resources"]');
		expect(panel?.querySelector("[data-resources-memory]")).not.toBeNull();
		// This computer's row: memory in use of the machine's and what Momo holds, all from the read.
		const machine = panel?.querySelector("[data-resources-machine='local']");
		expect(machine?.querySelector("[data-resources-ram]")?.textContent).toBe("10.6/16 GB");
		expect(machine?.querySelector("[data-resources-momo]")?.textContent).toBe("2.9 GB");
		// The provider CLI chat (a `claude` lane, no omp) is listed under its workspace and goes to its tab.
		const workspace = panel?.querySelector<HTMLElement>(
			"[data-resource-workspace='/Users/me/.omp/wt/momo-settings-dark-mode'] button",
		);
		await act(async () => workspace?.click());
		const go = document.body.querySelector<HTMLButtonElement>("[data-resource-go='tab-2']");
		expect(go).not.toBeNull();
		await act(async () => go?.click());
		for (let i = 0; i < 3; i++) await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
		expect(switchTab).toHaveBeenCalledWith("tab-2");
		expect(trigger?.getAttribute("aria-expanded")).toBe("false");
		expect(document.body.querySelector("[data-resources-memory]")).toBeNull();
		const reads = use.mock.calls.length;
		await act(async () => vi.advanceTimersByTime(4_000));
		expect(use.mock.calls.length).toBe(reads);
	});

	it("opens a balance-only account without announcing a made-up usage percentage", async () => {
		overview = overviewOf([
			ompEntry("factory-droid", "factory-droid@example.com", [], {
				credits: { kind: "balance", limitId: "factory-droid:extra-balance", remaining: 17, unit: "usd" },
			}),
		]);
		await mount();
		const usage = container.querySelector<HTMLButtonElement>("[data-status-usage]");
		expect(usage?.getAttribute("aria-label")).toBeTruthy();
		expect(usage?.textContent).not.toContain("%");
		await act(async () => usage?.click());
		// The panel is its own chunk (UsageStrip's idleChunk): the first open may wait for it.
		await vi.waitFor(() => expect(document.body.querySelector('[data-usage-panel="popover"]')).not.toBeNull());
		expect(document.body.querySelector('[data-usage-panel="popover"] [data-account-credits]')?.textContent).toContain(
			"17",
		);
		await act(async () => usage?.click());
	});

	it("opens the usage popover over the bar, every sign-in listed, and a second click closes it", async () => {
		overview = twoSignIns();
		useModelStore.setState({ providers: [] });
		await mount();
		const usage = container.querySelector("[data-status-usage]") as unknown as { click: () => void } | null;
		expect(document.body.querySelector('[data-usage-panel="popover"]')).toBeNull();
		await act(async () => usage?.click());
		await vi.waitFor(() => expect(document.body.querySelector('[data-usage-panel="popover"]')).not.toBeNull());
		const panel = document.body.querySelector('[data-usage-panel="popover"]');
		expect(panel?.querySelectorAll("[data-usage-entry]")).toHaveLength(2);
		// The popover is the panel's fold: no fold toggle of its own, the footer still opens accounts.
		expect(panel?.querySelector("[data-sidebar-usage-toggle]")).toBeNull();
		expect(panel?.querySelector("[data-usage-manage]")).not.toBeNull();
		await act(async () => usage?.click());
		expect((usage as unknown as Element).getAttribute("aria-expanded")).toBe("false");
	});
});
