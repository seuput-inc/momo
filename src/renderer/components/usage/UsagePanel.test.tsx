import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UsageReport } from "../../../shared/rpc-types";
import type { UsageHistory, UsageOverview, UsageSort } from "../../../shared/usage-overview";
import { I18nProvider } from "../../lib/i18n";
import { cliEntry, DAY, HOUR, ompEntry, overviewOf, usageWindow } from "../../test-support/usage-overview";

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
let reports: UsageReport[] = [];
let history: UsageHistory = { samples: [], sinceMs: 0 };
const overviewCall = vi.fn(async (_sort?: UsageSort) => overview);
const historyCall = vi.fn(async (_request?: { key?: string; sinceMs?: number }) => history);
const getUsage = vi.fn(async (_refresh?: boolean) => ({
	type: "response",
	command: "get_usage",
	success: true,
	data: { reports },
}));
const prefsSet = vi.fn(async (_key: string, _value: unknown) => {});
Reflect.set(window, "omp", {
	rpc: { getUsage },
	prefs: { get: vi.fn(async () => undefined), set: prefsSet },
	usage: { overview: overviewCall, history: historyCall },
});

// The renderer module graph loads only after the fake window.omp transport exists.
const { createRoot } = await import("react-dom/client");
const { UsageStrip } = await import("./UsageStrip");
const { default: UsageDetails } = await import("./UsageDetails");
const { useUsageOverviewStore } = await import("../../stores/usage-overview");
const { resetUsageOverviewFeedForTest } = await import("../../hooks/use-usage-overview");
const { useSessionStore } = await import("../../stores/session");
const { useTabsStore } = await import("../../stores/tabs");
const { useUiStore } = await import("../../stores/ui");
const { useModelStore } = await import("../../stores/model");

let root: Root;
let container: HTMLElement;

/** Lets pending promise continuations and timers run. */
async function settle(): Promise<void> {
	for (let i = 0; i < 4; i++) await act(async () => new Promise<void>(resolve => setTimeout(resolve, 0)));
}

async function mount(element: React.ReactElement): Promise<void> {
	useSessionStore.setState({ status: "ready" });
	useTabsStore.setState({
		tabs: [{ id: "t1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false }],
		activeTabId: "t1",
	});
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => root.render(<I18nProvider>{element}</I18nProvider>));
	await settle();
}

const strip = () => container.querySelector<HTMLButtonElement>("[data-status-usage]");
const panel = () => document.body.querySelector('[data-usage-panel="popover"]');
const rows = () => [...(panel()?.querySelectorAll("[data-usage-entry]") ?? [])];
const click = async (element: Element | null | undefined) => {
	await act(async () => (element as unknown as { click: () => void } | null)?.click());
	await settle();
};

async function openPopover(): Promise<void> {
	await mount(<UsageStrip />);
	await click(strip());
}

/** The screenshot's four: Claude Code weekly 51 % with Fable 14 %, Codex 5h 6 %, a failed read, an expired sign-in. */
function screenshot(): UsageOverview {
	return overviewOf(
		[
			cliEntry(
				"acct_claude",
				"Claude Code",
				[usageWindow("7d", 0.51, 5 * DAY + 22 * HOUR), usageWindow("7d:fable", 0.14, 5 * DAY + 22 * HOUR)],
				{
					plan: { tier: "max", label: "Max" },
				},
			),
			cliEntry("acct_codex", "Codex", [usageWindow("5h", 0.06, 29 * DAY)], {
				backend: { kind: "provider_cli", provider: "codex" },
				provider: "codex",
				plan: { tier: "free", label: "Free" },
			}),
			ompEntry("opencode-go", "dev@example.com", [], { state: { state: "refresh_failed", message: "503" } }),
			ompEntry("cursor", "dev@example.com", [], { state: { state: "auth_expired" } }),
		],
		3,
	);
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	for (const node of [...document.body.childNodes]) node.remove();
	resetUsageOverviewFeedForTest();
	useUsageOverviewStore.getState().reset();
	useSessionStore.getState().reset();
	useModelStore.setState({ providers: [] });
	overview = overviewOf([]);
	reports = [];
	history = { samples: [], sinceMs: 0 };
	vi.clearAllMocks();
});

describe("the status bar's usage strip", () => {
	it("shows each measured account's share, reset and model cap, and a warning mark for each in trouble", async () => {
		overview = screenshot();
		await mount(<UsageStrip />);
		const chips = [...container.querySelectorAll("[data-usage-chip]")];
		expect(chips.map(chip => chip.getAttribute("data-usage-chip"))).toEqual(["acct_claude", "acct_codex"]);
		expect(chips[0]?.textContent).toMatch(/51%5d 2[12]h· 14% Fable/);
		expect(chips[1]?.textContent).toContain("6%");
		const attention = [...container.querySelectorAll("[data-usage-attention]")];
		expect(attention.map(mark => mark.getAttribute("data-usage-attention"))).toEqual([
			"refresh_failed",
			"auth_expired",
		]);
		expect(strip()?.textContent).toMatch(/^Usage/);
	});

	it("drops the countdowns, then every account but the first, as the window narrows", async () => {
		overview = screenshot();
		await mount(<UsageStrip />);
		const chips = [...container.querySelectorAll("[data-usage-chip]")];
		expect(chips[0]?.className).not.toContain("max-[720px]:hidden");
		expect(chips[1]?.className).toContain("max-[720px]:hidden");
		expect(chips[0]?.querySelector("[data-usage-chip-model]")?.className).toContain("max-[960px]:hidden");
		expect(chips[0]?.querySelector('[role="progressbar"]')?.parentElement?.getAttribute("class")).toContain(
			"max-[560px]:hidden",
		);
	});

	it("with no registered account shows its label alone, and its popover offers to add one", async () => {
		overview = overviewOf([], 0);
		await openPopover();
		expect(container.querySelectorAll("[data-usage-chip]")).toHaveLength(0);
		expect(panel()?.querySelector("[data-usage-mode-option]")).toBeNull();
		const openAccounts = vi.fn();
		useUiStore.setState({ openAccounts });
		const add = [...(panel()?.querySelectorAll("button") ?? [])].find(button => button.textContent === "Add account");
		await click(add);
		expect(openAccounts).toHaveBeenCalled();
	});
});

describe("the usage popover", () => {
	it("lists every entry with its plan, reset and windows; a second click on the strip closes it", async () => {
		overview = screenshot();
		await openPopover();
		expect(panel()?.querySelector("h2")?.textContent).toBe("Usage · All agents");
		expect(rows().map(row => row.getAttribute("data-usage-entry-state"))).toEqual([
			"ok",
			"ok",
			"refresh_failed",
			"auth_expired",
		]);
		const claude = rows()[0];
		expect(claude?.querySelector("[data-usage-plan]")?.textContent).toContain("Max");
		expect(claude?.querySelector("[data-usage-reset]")?.textContent).toMatch(/^resets in 5d 2[12]h$/);
		expect([...(claude?.querySelectorAll("[data-usage-window]") ?? [])].map(w => w.textContent)).toEqual([
			"Weekly51%",
			"Fable14%",
		]);
		expect(rows()[2]?.querySelector("[data-usage-state]")?.textContent).toBe("Refresh failed");
		expect(rows()[3]?.querySelector("[data-usage-state]")?.textContent).toBe("Sign-in expired");
		await click(strip());
		expect(strip()?.getAttribute("aria-expanded")).toBe("false");
	});

	it("switches Detailed and Compact and remembers it", async () => {
		overview = screenshot();
		await openPopover();
		expect(panel()?.getAttribute("data-usage-mode")).toBe("detailed");
		await click(panel()?.querySelector('[data-usage-mode-option="compact"]'));
		expect(panel()?.getAttribute("data-usage-mode")).toBe("compact");
		expect(rows()[0]?.querySelector("[data-usage-detail]")).toBeNull();
		expect(rows()[0]?.querySelectorAll('[role="progressbar"]')).toHaveLength(1);
		expect(rows()[0]?.querySelector("[data-usage-compact]")?.textContent).toContain("51%");
		expect(prefsSet).toHaveBeenLastCalledWith("usagePopover", {
			mode: "compact",
			sort: { key: "usage", order: "desc" },
		});
	});

	it("cycles its order (most used, least used, by name), reads the overview in it and remembers it", async () => {
		overview = screenshot();
		await openPopover();
		const sort = () => panel()?.querySelector("[data-usage-sort]");
		const icon = () => sort()?.querySelector("svg")?.getAttribute("class") ?? "";
		expect(sort()?.getAttribute("data-usage-sort")).toBe("usage:desc");
		expect(icon()).toContain("arrow-down-wide-narrow");
		await click(sort());
		expect(sort()?.getAttribute("data-usage-sort")).toBe("usage:asc");
		expect(icon()).toContain("arrow-up-narrow-wide");
		expect(overviewCall).toHaveBeenLastCalledWith({ key: "usage", order: "asc" });
		await click(sort());
		expect(sort()?.getAttribute("data-usage-sort")).toBe("name:asc");
		expect(icon()).toContain("arrow-down-a-z");
		expect(prefsSet).toHaveBeenLastCalledWith("usagePopover", {
			mode: "detailed",
			sort: { key: "name", order: "asc" },
		});
		await click(sort());
		expect(sort()?.getAttribute("data-usage-sort")).toBe("usage:desc");
	});

	it("refreshes: the tab's omp probes again, the overview is read, and the arrow spins meanwhile", async () => {
		overview = screenshot();
		await openPopover();
		const read = Promise.withResolvers<void>();
		getUsage.mockImplementationOnce(async () => {
			await read.promise;
			return { type: "response", command: "get_usage", success: true, data: { reports } };
		});
		const before = overviewCall.mock.calls.length;
		await act(async () => {
			const refresh = panel()?.querySelector("[data-usage-refresh]") as unknown as { click: () => void } | null;
			refresh?.click();
		});
		expect(panel()?.querySelector("[data-usage-refreshing]")?.getAttribute("class")).toContain("animate-spin");
		expect(getUsage).toHaveBeenLastCalledWith(true);
		read.resolve();
		await settle();
		expect(panel()?.querySelector("[data-usage-refreshing]")).toBeNull();
		expect(overviewCall.mock.calls.length).toBeGreaterThan(before);
	});

	it("sends an expired sign-in to Accounts and retries a failed read in place", async () => {
		overview = screenshot();
		const openAccounts = vi.fn();
		useUiStore.setState({ openAccounts });
		await openPopover();
		await click(rows()[3]?.querySelector("button"));
		expect(openAccounts).toHaveBeenCalledTimes(1);
		expect(strip()?.getAttribute("aria-expanded")).toBe("false");
		await click(strip());
		await click(rows()[2]?.querySelector("button"));
		expect(getUsage).toHaveBeenLastCalledWith(true);
		expect(strip()?.getAttribute("aria-expanded")).toBe("true");
	});

	it("opens a measured row's usage in Insights, the footer's details on every account, and manages accounts", async () => {
		overview = screenshot();
		const openInsights = vi.fn();
		const openAccounts = vi.fn();
		useUiStore.setState({ openInsights, openAccounts });
		await openPopover();
		await click(rows()[1]?.querySelector("button"));
		expect(openInsights).toHaveBeenLastCalledWith("usage");
		expect(useUsageOverviewStore.getState().focusKey).toBe("acct_codex");
		await click(strip());
		await click(panel()?.querySelector("[data-usage-details] button"));
		expect(openInsights).toHaveBeenCalledTimes(2);
		expect(useUsageOverviewStore.getState().focusKey).toBeNull();
		await click(strip());
		await click(panel()?.querySelector("[data-usage-manage] button"));
		expect(openAccounts).toHaveBeenCalledTimes(1);
	});

	it("tells two sign-ins of one provider apart, marks the one in use and shows a balance", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "work@example.com", [usageWindow("5h", 0.4)], { active: true }),
			ompEntry("anthropic", "side@example.com", [usageWindow("5h", 0.2)], {
				credits: { kind: "monthlyCap", limitId: "anthropic:extra", remaining: 18.75, limit: 50, unit: "usd" },
			}),
		]);
		await openPopover();
		const [work, side] = rows();
		expect(work?.textContent).toContain("work");
		expect(side?.textContent).toContain("side");
		expect(panel()?.querySelectorAll("[data-usage-in-use]")).toHaveLength(1);
		expect(work?.querySelector("[data-usage-in-use]")).not.toBeNull();
		expect(side?.querySelector("[data-account-credits]")?.textContent).toContain("18.75");
		expect(work?.getAttribute("data-usage-credential")).toBe("work@example.com");
	});

	it("shows the whole address when two sign-ins of one provider share its local part", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "dev@a.example", [usageWindow("5h", 0.4)]),
			ompEntry("anthropic", "dev@b.example", [usageWindow("5h", 0.2)]),
			ompEntry("openai-codex", "sam@example.com", [usageWindow("5h", 0.1)]),
			ompEntry("openai-codex", "kim@example.com", [usageWindow("5h", 0.05)]),
		]);
		await openPopover();
		const text = rows().map(row => row.textContent ?? "");
		expect(text[0]).toContain("dev@a.example");
		expect(text[1]).toContain("dev@b.example");
		expect(text[2]).toContain("sam");
		expect(text[2]).not.toContain("sam@example.com");
	});
});

describe("Insights › Usage", () => {
	it("shows every account's card, the resets ahead and the history; a chip focuses one account", async () => {
		overview = screenshot();
		const now = Date.now();
		history = {
			sinceMs: now - 7 * DAY,
			samples: [
				{ atMs: now - 2 * DAY, key: "acct_claude", window: "7d", used: 0.3 },
				{ atMs: now - HOUR, key: "acct_claude", window: "7d", used: 0.51 },
			],
		};
		await mount(<UsageDetails />);
		const view = container.querySelector("[data-usage-details-view]");
		expect(view?.querySelectorAll("[data-usage-card]")).toHaveLength(4);
		expect(view?.querySelector('[data-usage-card="acct_claude"]')?.textContent).toContain("Max");
		const schedule = [...(view?.querySelectorAll("[data-usage-schedule] li") ?? [])].map(li => li.textContent);
		expect(schedule[0]).toMatch(/Claude Code · Weekly/);
		expect(schedule.at(-1)).toMatch(/Codex · 5h/);
		expect(
			view?.querySelector('[data-usage-chart] [data-usage-series="acct_claude"]')?.getAttribute("points"),
		).toMatch(/\d+\.\d,\d+\.\d \d+\.\d,\d+\.\d/);
		expect(view?.querySelectorAll("[data-usage-log] tbody tr")).toHaveLength(2);
		expect(historyCall).toHaveBeenLastCalledWith(expect.not.objectContaining({ key: expect.anything() }));

		const codex = [...(view?.querySelectorAll('[role="tab"]') ?? [])].find(tab => tab.textContent === "Codex");
		await click(codex);
		expect(useUsageOverviewStore.getState().focusKey).toBe("acct_codex");
		expect(container.querySelectorAll("[data-usage-card]")).toHaveLength(1);
		expect(historyCall).toHaveBeenLastCalledWith(expect.objectContaining({ key: "acct_codex" }));
	});

	it("never shows the history of an account the overview does not list, nor its internal key", async () => {
		overview = screenshot();
		const now = Date.now();
		history = {
			sinceMs: now - 7 * DAY,
			samples: [
				{ atMs: now - 3 * HOUR, key: "acct_removed", window: "5h", used: 0.9 },
				{ atMs: now - 2 * HOUR, key: "acct_off/anthropic/old@example.com", window: "7d", used: 0.8 },
				{ atMs: now - HOUR, key: "acct_claude", window: "7d", used: 0.51 },
			],
		};
		await mount(<UsageDetails />);
		const view = container.querySelector("[data-usage-details-view]");
		const log = [...(view?.querySelectorAll("[data-usage-log] tbody tr") ?? [])];
		expect(log).toHaveLength(1);
		expect(log[0]?.textContent).toContain("Claude Code");
		expect(view?.textContent).not.toMatch(/acct_removed|acct_off|old@example\.com/);
		expect(view?.querySelectorAll("[data-usage-series]")).toHaveLength(1);
		// One sample draws a dot where a line needs two.
		expect(view?.querySelector('[data-usage-point="acct_claude"]')?.tagName.toLowerCase()).toBe("circle");
	});

	it("keeps what an OMP sign-in's own report adds: amounts in their unit and note-only figures", async () => {
		overview = overviewOf([ompEntry("github-copilot", "copilot@example.com", [usageWindow("premium", 0.24)])]);
		reports = [
			{
				provider: "github-copilot",
				fetchedAt: Date.now(),
				account: "copilot@example.com",
				notes: ["Overage balance: $12.50", "A provider explanation sentence."],
				limits: [
					{
						id: "github-copilot:premium",
						label: "Premium",
						used: 24,
						limit: 100,
						unit: "requests",
						notes: ["Overage requests: 17"],
					},
				],
			},
		];
		await mount(<UsageDetails />);
		const card = container.querySelector("[data-usage-card]");
		expect(card?.querySelector('[data-usage-fact="usage.note.overageBalance"] dd')?.textContent).toBe("$12.50");
		expect(
			card?.querySelector('[data-usage-card-window="premium"] [data-usage-fact="usage.note.overageRequests"] dd')
				?.textContent,
		).toBe("17");
		expect(card?.textContent).not.toContain("explanation sentence");
		expect(card?.querySelector('[data-usage-card-window="premium"]')?.textContent).toContain(
			"24 requests / 100 requests",
		);
	});

	it("offers to add an account when none is registered", async () => {
		overview = overviewOf([], 0);
		await mount(<UsageDetails />);
		expect(container.textContent).toContain("Add account");
		expect(container.querySelector("[data-usage-history]")).toBeNull();
	});
});
