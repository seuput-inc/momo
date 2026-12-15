import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UsageReport } from "../../../shared/rpc-types";
import type { UsageHistory, UsageOverview, UsageRefreshRequest, UsageSort } from "../../../shared/usage-overview";
import { I18nProvider } from "../../lib/i18n";
import { flush } from "../../test-support/clock";
import {
	antigravityEntry,
	antigravityWindows,
	cliEntry,
	DAY,
	HOUR,
	ompEntry,
	overviewOf,
	usageWindow,
} from "../../test-support/usage-overview";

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
const refreshCall = vi.fn(async (_request?: UsageRefreshRequest) => overview);
const historyCall = vi.fn(async (_request?: { key?: string; sinceMs?: number }) => history);
const getUsage = vi.fn(async (_refresh?: boolean) => ({
	type: "response",
	command: "get_usage",
	success: true,
	data: { reports },
}));
const prefsSet = vi.fn(async (_key: string, _value: unknown) => {});
const prefsGet = vi.fn(async (_key?: string): Promise<unknown> => undefined);
Reflect.set(window, "omp", {
	rpc: { getUsage },
	prefs: { get: prefsGet, set: prefsSet },
	usage: { overview: overviewCall, history: historyCall, refresh: refreshCall },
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
const { setFocusedSessionRuntime } = await import("../../stores/session-runtime-context");
const { AccountUsageNotes, AccountUsageWindows } = await import("../settings/accounts/AccountUsageLimits");

let root: Root;
let container: HTMLElement;

type TestTab = ReturnType<typeof useTabsStore.getState>["tabs"][number];
const LOCAL_TAB = { id: "t1", cwd: "/w", status: "ready", kind: "agent", unreadDone: false } as TestTab;

async function mount(element: React.ReactElement, tab: TestTab = LOCAL_TAB): Promise<void> {
	useSessionStore.setState({ status: "ready" });
	useTabsStore.setState({ tabs: [tab], activeTabId: tab.id });
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => root.render(<I18nProvider>{element}</I18nProvider>));
	await flush();
}

const strip = () => container.querySelector<HTMLButtonElement>("[data-status-usage]");
const panel = () => document.body.querySelector('[data-usage-panel="popover"]');
const rows = () => [...(panel()?.querySelectorAll("[data-usage-entry]") ?? [])];
const click = async (element: Element | null | undefined) => {
	await act(async () => (element as unknown as { click: () => void } | null)?.click());
	await flush();
};

async function openPopover(): Promise<void> {
	await mount(<UsageStrip />);
	await click(strip());
}

const detailPanel = () => document.body.querySelector("[data-usage-detail-panel]");

/** Clicks a row and waits for its detail panel's chunk to load. */
async function openDetail(row: Element | null | undefined): Promise<Element | null> {
	await click(row?.querySelector("button"));
	await act(async () => vi.dynamicImportSettled());
	return detailPanel();
}

function withAntigravity(): UsageOverview {
	const base = screenshot();
	return overviewOf([...base.entries.slice(0, 2), antigravityEntry(), ...base.entries.slice(2)], 4);
}

function withGeminiUltra(): UsageOverview {
	const accountLabel = "Isolated OMP profile · #abcdef";
	return overviewOf(
		[
			screenshot().entries[1]!,
			ompEntry("omp", "", [], {
				accountLabel,
				state: { state: "refresh_failed", message: "no_report" },
			}),
			ompEntry("google-ai-ultra", "gemini@example.com", [usageWindow("7d", 0.62, 2 * DAY)], {
				accountLabel,
				plan: { tier: "ultra", label: "Ultra" },
			}),
			antigravityEntry(),
			screenshot().entries[0]!,
		],
		4,
	);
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
	setFocusedSessionRuntime(null);
	Reflect.deleteProperty(window.omp as object, "accountTarget");
	useUsageOverviewStore.getState().reset();
	useSessionStore.getState().reset();
	useModelStore.setState({ providers: [] });
	overview = overviewOf([]);
	reports = [];
	history = { samples: [], sinceMs: 0 };
	vi.clearAllMocks();
	prefsGet.mockResolvedValue(undefined);
});

describe("the status bar's usage strip", () => {
	it("shows each measured account's period and share, and a warning mark for each in trouble", async () => {
		overview = screenshot();
		await mount(<UsageStrip />);
		const chips = [...container.querySelectorAll("[data-usage-chip]")];
		expect(chips.map(chip => chip.getAttribute("data-usage-chip"))).toEqual(["acct_claude", "acct_codex"]);
		expect(chips[0]?.textContent).toBe("7D 51%");
		expect(chips[1]?.textContent).toBe("5H 6%");
		const attention = [...container.querySelectorAll("[data-usage-attention]")];
		expect(attention.map(mark => mark.getAttribute("data-usage-attention"))).toEqual([
			"auth_expired",
			"refresh_failed",
		]);
		expect(strip()?.textContent).not.toContain("Usage");
	});

	it("reads the saved mode again when it mounts after every usage surface was gone", async () => {
		overview = screenshot();
		await mount(<UsageStrip />);
		expect(useUsageOverviewStore.getState().mode).toBe("detailed");
		await act(async () => root.unmount());
		// Another window chose Compact while nothing here listened.
		prefsGet.mockResolvedValue({ mode: "compact", sort: { key: "usage", order: "desc" }, hidden: [] });
		await mount(<UsageStrip />);
		expect(useUsageOverviewStore.getState().mode).toBe("compact");
	});

	it("with no registered account shows an icon, and its popover offers to add one", async () => {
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
			"auth_expired",
			"ok",
			"refresh_failed",
		]);
		const claude = rows()[0];
		expect(claude?.querySelector("[data-usage-plan]")?.textContent).toContain("Max");
		expect(claude?.querySelector("[data-usage-reset]")?.textContent).toMatch(/^resets in 5d 2[12]h$/);
		expect([...(claude?.querySelectorAll("[data-usage-window]") ?? [])].map(w => w.textContent)).toEqual([
			"Weekly51%",
			"Fable14%",
		]);
		expect(rows()[3]?.querySelector("[data-usage-state]")?.textContent).toBe("Refresh failed");
		expect(rows()[1]?.querySelector("[data-usage-state]")?.textContent).toBe("Sign-in expired");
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
		// One line per row: the leading window's name, bar, share and countdown trail the title.
		expect(rows()[0]?.querySelector("[data-usage-compact]")?.textContent).toMatch(/Weekly51%5d 2[12]h/);
		expect(rows()[0]?.querySelector("[data-usage-reset]")).toBeNull();
		expect(prefsSet).toHaveBeenLastCalledWith("usagePopover", {
			mode: "compact",
			sort: { key: "usage", order: "desc" },
			hidden: [],
		});
	});

	it("groups Gemini Ultra with Antigravity A–Z in both modes without a stale profile row or warning", async () => {
		overview = withGeminiUltra();
		await openPopover();
		const google = () => panel()?.querySelector('[data-usage-company="Google"]');
		const gemini = () => google()?.querySelector('[data-usage-credential="gemini@example.com"]');
		for (const mode of ["detailed", "compact"]) {
			await click(panel()?.querySelector(`[data-usage-mode-option="${mode}"]`));
			expect([...(panel()?.querySelectorAll("[data-usage-company] h3") ?? [])].map(el => el.textContent)).toEqual([
				"Anthropic",
				"Google",
				"OpenAI",
			]);
			expect(google()?.querySelectorAll("[data-usage-entry]")).toHaveLength(2);
			expect(google()?.textContent).toContain("Antigravity");
			expect(gemini()?.textContent).toContain("Gemini Ultra");
			expect(gemini()?.querySelector("[data-usage-omp]")?.textContent).toBe("OMP");
			expect(gemini()?.textContent).toContain("62%");
			expect(panel()?.textContent).not.toMatch(/Isolated OMP profile|Refresh failed/);
			expect(container.querySelector("[data-usage-attention]")).toBeNull();
			expect(rows()).toHaveLength(4);
		}
		expect(gemini()?.querySelector("[data-usage-compact]")?.textContent).toMatch(/Weekly62%(?:1d 23h|2d)/);
		const detail = await openDetail(gemini());
		expect(detail?.textContent).toContain("gemini@example.com");
		expect(detail?.textContent).toContain("62%");
		expect(detail?.querySelector("[data-usage-omp]")?.textContent).toBe("OMP");
		expect(document.body.innerHTML).not.toContain("Isolated OMP profile");
	});

	it("orders services by company in name mode and keeps Google quotas separate", async () => {
		overview = overviewOf([
			screenshot().entries[1]!,
			ompEntry("google", "dev@example.com", [usageWindow("7d", 0.5, DAY)]),
			antigravityEntry(),
			screenshot().entries[0]!,
		]);
		await openPopover();
		const sort = () => panel()?.querySelector("[data-usage-sort]");
		await click(sort());
		await click(sort());
		expect(rows().map(row => row.querySelector("[data-provider-mark]")?.getAttribute("data-provider-mark"))).toEqual([
			"anthropic",
			"antigravity",
			"gemini",
			"openai",
		]);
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
			hidden: [],
		});
		await click(sort());
		expect(sort()?.getAttribute("data-usage-sort")).toBe("usage:desc");
	});

	it("refreshes: the core reads every account, the tab's omp probes again, the overview is read, and the arrow spins meanwhile", async () => {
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
		expect(refreshCall).toHaveBeenLastCalledWith({ sort: { key: "usage", order: "desc" }, force: true, exclude: [] });
		read.resolve();
		await flush();
		expect(panel()?.querySelector("[data-usage-refreshing]")).toBeNull();
		expect(overviewCall.mock.calls.length).toBeGreaterThan(before);
	});

	it("refreshes every account through the core even when the focused tab is a Claude Code or Antigravity tab", async () => {
		overview = withAntigravity();
		// A provider CLI tab has no omp to probe: its read fails, the core's read still runs.
		getUsage.mockRejectedValue(new Error("not an omp tab"));
		useTabsStore.setState({
			tabs: [{ id: "t2", cwd: "/w", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: "t2",
		});
		await openPopover();
		refreshCall.mockClear();
		await click(panel()?.querySelector("[data-usage-refresh]"));
		expect(refreshCall).toHaveBeenCalledWith(expect.objectContaining({ force: true }));
		expect(panel()?.querySelector("[data-usage-refreshing]")).toBeNull();
		getUsage.mockReset();
	});

	it("asks the core for a paced read of every account when it opens, without forcing it", async () => {
		overview = screenshot();
		await mount(<UsageStrip />);
		expect(refreshCall).toHaveBeenCalledWith({ sort: { key: "usage", order: "desc" }, exclude: [] });
		expect(refreshCall.mock.calls.some(([request]) => request?.force)).toBe(false);
	});

	it("opens a row's detail panel: an expired sign-in's state and Accounts, a failed read's cause", async () => {
		overview = screenshot();
		const openAccounts = vi.fn();
		useUiStore.setState({ openAccounts });
		await openPopover();
		const expired = await openDetail(rows()[1]);
		expect(expired?.querySelector("[data-usage-detail-state]")?.textContent).toBe("Sign-in expired");
		expect(rows()[1]?.getAttribute("data-usage-selected")).toBe("true");
		await click(expired?.querySelector("[data-usage-detail-manage] button"));
		expect(openAccounts).toHaveBeenCalledTimes(1);
		expect(strip()?.getAttribute("aria-expanded")).toBe("false");
		expect(useUsageOverviewStore.getState().detailKey).toBeNull();
		await click(strip());
		const failed = await openDetail(rows()[3]);
		expect(failed?.querySelector("[data-usage-detail-state]")?.textContent).toContain("503");
		// The open row closes its panel.
		await click(rows()[3]?.querySelector("button"));
		expect(detailPanel()).toBeNull();
	});

	it("says which omp reads a Google AI Ultra sign-in its omp could not measure, over earlier figures too", async () => {
		overview = overviewOf(
			[
				ompEntry("google-ai-ultra", "first", [usageWindow("7d", 0.4, 5 * DAY)], {
					state: { state: "refresh_failed", message: "omp_update:19.6.0" },
				}),
			],
			1,
		);
		await openPopover();
		// An omp the person has to update is no transient failure: earlier figures keep the row's state and the mark.
		// The row says so in two words in both modes (#603), never the vague "Refresh failed"; its tooltip, the status
		// bar's mark and the detail keep the whole reason.
		const reason = "Update omp to 19.6.0 or later to read this account's usage.";
		for (const mode of ["detailed", "compact"]) {
			await click(panel()?.querySelector(`[data-usage-mode-option="${mode}"]`));
			const state = rows()[0]?.querySelector("[data-usage-state]");
			expect(state?.textContent).toBe("Update required");
			expect(state?.getAttribute("data-usage-state")).toBe("refresh_failed");
		}
		const row = rows()[0];
		expect(row?.textContent).not.toContain("Refresh failed");
		// The row's tooltip on keyboard focus (linkedom knows no `:focus-visible`: this focus comes from the keyboard).
		const button = row?.querySelector("button") as HTMLElement;
		const matches = button.matches.bind(button);
		vi.spyOn(button, "matches").mockImplementation(selector => selector === ":focus-visible" || matches(selector));
		await act(async () => button.dispatchEvent(new Event("focusin", { bubbles: true })));
		expect(document.querySelector("[role=tooltip]")?.textContent).toBe(reason);
		await act(async () => button.dispatchEvent(new Event("focusout", { bubbles: true })));
		const mark = container.querySelector("[data-usage-attention]");
		expect(mark?.getAttribute("data-usage-attention")).toBe("refresh_failed");
		expect(mark?.getAttribute("title")).toMatch(/: Update required$/);
		const detail = await openDetail(row);
		expect(detail?.querySelector("[data-usage-detail-state]")?.textContent).toContain(reason);
	});

	it("asks for an omp update in plain words when the core names no version", async () => {
		overview = overviewOf(
			[ompEntry("google-ai-ultra", "first", [], { state: { state: "refresh_failed", message: "omp_update" } })],
			1,
		);
		await openPopover();
		const detail = await openDetail(rows()[0]);
		const text = detail?.querySelector("[data-usage-detail-state]")?.textContent;
		expect(text).toContain("Update omp to read this account's usage.");
		expect(text).not.toContain("{detail}");
		expect(text).not.toContain("to  or later");
	});

	it("opens a measured row's detail, the footer's details on every account, and manages accounts", async () => {
		overview = screenshot();
		const openInsights = vi.fn();
		const openAccounts = vi.fn();
		useUiStore.setState({ openInsights, openAccounts });
		await openPopover();
		const codex = await openDetail(rows()[2]);
		const window = codex?.querySelector("[data-usage-detail-window]");
		expect(window?.textContent).toMatch(/^5h6%2[89]d/);
		expect(window?.getAttribute("title")).toMatch(/^resets in 2[89]d/);
		expect(window?.querySelector('[role="progressbar"]')?.getAttribute("aria-valuetext")).toBe(
			`6% · ${window?.getAttribute("title")}`,
		);
		// One way to the history: the footer, never a link on each account.
		expect(codex?.querySelector("[data-usage-detail-history]")).toBeNull();
		await click(panel()?.querySelector("[data-usage-details] button"));
		expect(openInsights).toHaveBeenLastCalledWith("usage");
		expect(openInsights).toHaveBeenCalledTimes(1);
		expect(useUsageOverviewStore.getState().focusKey).toBeNull();
		await click(strip());
		await click(panel()?.querySelector("[data-usage-manage] button"));
		expect(openAccounts).toHaveBeenCalledTimes(1);
	});

	it("keeps Codex accounts A–Z in both modes through every provider sort", async () => {
		const labels = [
			"rlawlauddl@example.com",
			"seuput@example.com · #2fa2ad",
			"aisa15229524@example.com",
			"seuput@example.com · #a05040",
		];
		overview = overviewOf(
			labels.map((label, i) =>
				cliEntry(`codex-${i}`, label, [usageWindow("5h", 0.8 - i * 0.1)], {
					backend: { kind: "provider_cli", provider: "codex" },
					provider: "codex",
				}),
			),
		);
		await openPopover();
		await openDetail(rows()[0]);
		for (const mode of ["detailed", "compact"]) {
			await click(panel()?.querySelector(`[data-usage-mode-option="${mode}"]`));
			for (const sort of ["usage:desc", "usage:asc", "name:asc"]) {
				const toggle = panel()?.querySelector("[data-usage-sort]");
				expect(toggle?.getAttribute("data-usage-sort")).toBe(sort);
				expect(
					Array.from(detailPanel()!.querySelectorAll("[data-usage-account] h4"), el => el.textContent),
				).toEqual([labels[2], labels[0], labels[1], labels[3]]);
				await click(toggle);
			}
		}
	});

	it("keeps both compact countdowns and a separate usage toggle on each of four Codex accounts", async () => {
		overview = overviewOf(
			[0, 0.25, 0.78, 1].map((used, i) =>
				cliEntry(
					`codex-${i}`,
					`account${i}@example.com`,
					[usageWindow("5h", used, 4 * HOUR + 30_000), usageWindow("7d", 0.64, 5 * DAY + 8 * HOUR + 30_000)],
					{
						backend: { kind: "provider_cli", provider: "codex" },
						provider: "codex",
						plan: { tier: "team", label: "Team" },
						source: "codex_usage",
						fetchedAtMs: Date.now(),
					},
				),
			),
		);
		await openPopover();
		const detail = await openDetail(rows()[0]);
		const accounts = [...(detail?.querySelectorAll("[data-usage-account]") ?? [])];
		expect(accounts).toHaveLength(4);
		for (const [i, account] of accounts.entries()) {
			const name = account.querySelector("h4");
			expect(name?.textContent).toBe(`account${i}@example.com`);
			expect(name?.getAttribute("aria-description")).toBe("Updated just now · Read from ChatGPT");
			expect(account.textContent).not.toContain("Updated");
			expect(account.querySelector("[data-usage-plan]")?.textContent).toBe("Team");
			const windows = [...account.querySelectorAll("[data-usage-detail-window]")];
			expect(windows.map(w => w.textContent)).toEqual([`5h${[0, 25, 78, 100][i]}%4h`, "Weekly64%5d 8h"]);
		}
		await click(accounts[1]?.querySelector("[data-usage-toggle]"));
		expect(accounts[1]?.querySelector("[data-usage-detail-window]")).toBeNull();
		expect(detail?.querySelectorAll("[data-usage-detail-window]")).toHaveLength(6);
	});

	it("shows the focused Claude Code account once in both modes and one warning for its failed siblings", async () => {
		overview = overviewOf([
			cliEntry("work", "Claude Code (회사)", [], { state: { state: "refresh_failed", message: "http:503" } }),
			cliEntry("other", "Other", [], { state: { state: "auth_expired" } }),
			cliEntry("personal", "Claude Code (개인)", [usageWindow("5h", 0.4)]),
		]);
		await mount(<UsageStrip />, { ...LOCAL_TAB, accountId: "personal" });
		await click(strip());
		for (const mode of ["detailed", "compact"]) {
			await click(panel()?.querySelector(`[data-usage-mode-option="${mode}"]`));
			expect(rows()).toHaveLength(1);
			expect(rows()[0]?.textContent).toContain("40%");
			expect(strip()?.querySelectorAll("[data-usage-chip]")).toHaveLength(1);
			expect(strip()?.querySelectorAll("[data-usage-attention]")).toHaveLength(1);
		}
		const detail = await openDetail(rows()[0]);
		const accounts = [...(detail?.querySelectorAll("[data-usage-account]") ?? [])];
		expect(accounts).toHaveLength(3);
		expect(accounts[0]?.textContent).toMatch(/개인.*40%/);
		expect(accounts[1]?.textContent).toMatch(/회사.*Refresh failed.*503/);
		expect(accounts[2]?.textContent).toContain("Sign-in expired");
		await click(detail?.querySelector("[data-usage-detail-back]"));
		expect(detailPanel()).toBeNull();
	});

	it("shows the core's preferred available sibling ahead of a spent account and one with more headroom", async () => {
		overview = overviewOf([
			cliEntry("spent", "Spent", [usageWindow("7d", 1)], { nextAccountId: "routed" }),
			cliEntry("routed", "Routed", [usageWindow("7d", 0.17)], { nextAccountId: "other" }),
			cliEntry("other", "Other", [usageWindow("7d", 0.05)], { nextAccountId: "routed" }),
		]);
		await openPopover();
		expect(strip()?.querySelector("[data-usage-chip]")?.textContent).toContain("17%");
		expect(rows()[0]?.getAttribute("data-usage-entry")).toBe("routed");
	});

	it("skips expired, cooling-down and status-only exhausted accounts but allows a model-specific cap", async () => {
		overview = overviewOf([
			cliEntry("expired", "Expired", [usageWindow("7d", 0.01)], { state: { state: "auth_expired" } }),
			cliEntry("cooling", "Cooling", [usageWindow("7d", 0.02)], { cooldownUntilMs: Date.now() + HOUR }),
			cliEntry("spent", "Spent", [
				{ id: "5h", kind: "five_hour", label: "", status: "exhausted" },
				usageWindow("7d", 0.03),
			]),
			cliEntry("available", "Available", [usageWindow("7d", 0.17), usageWindow("7d:fable", 1)]),
		]);
		await openPopover();
		expect(rows()[0]?.getAttribute("data-usage-entry")).toBe("available");
		expect(strip()?.querySelectorAll("[data-usage-attention]")).toHaveLength(1);
	});

	it("keeps the focused account visible even when it is spent", async () => {
		overview = overviewOf([
			cliEntry("available", "Available", [usageWindow("7d", 0.17)]),
			cliEntry("focused", "Focused", [usageWindow("7d", 1)]),
		]);
		await mount(<UsageStrip />, { ...LOCAL_TAB, accountId: "focused" });
		expect(strip()?.querySelector("[data-usage-chip]")?.getAttribute("data-usage-chip")).toBe("focused");
	});

	it("falls back to the first entry in display order when every account is spent", async () => {
		overview = overviewOf([
			cliEntry("first", "First", [usageWindow("7d", 1)]),
			cliEntry("second", "Second", [usageWindow("5h", 1)]),
		]);
		await openPopover();
		expect(rows()[0]?.getAttribute("data-usage-entry")).toBe("first");
	});

	it("keeps a provider open when its representative changes and shows accounts with usage turned off", async () => {
		overview = overviewOf([
			cliEntry("first", "First", [usageWindow("5h", 0.1)]),
			cliEntry("second", "Second", [usageWindow("5h", 0.2)]),
		]);
		await openPopover();
		expect(rows()[0]?.getAttribute("data-usage-entry")).toBe("first");
		const detail = await openDetail(rows()[0]);
		await click(detail?.querySelector('[data-usage-account="first"] [data-usage-toggle]'));
		expect(rows()).toHaveLength(1);
		expect(rows()[0]?.getAttribute("data-usage-entry")).toBe("second");
		expect(strip()?.querySelector('[data-usage-chip="second"]')).not.toBeNull();
		expect(detailPanel()?.querySelectorAll("[data-usage-account]")).toHaveLength(2);
		expect(detailPanel()?.querySelector('[data-usage-account="first"] [data-usage-detail-state]')?.textContent).toBe(
			"Usage off",
		);
	});

	it("prefers the active sign-in and opens both full addresses, including the other sign-in's credits", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "dev@a.example", [usageWindow("5h", 0.4)], {
				credits: { kind: "monthlyCap", limitId: "anthropic:extra", remaining: 18.75, limit: 50, unit: "usd" },
			}),
			ompEntry("anthropic", "dev@b.example", [usageWindow("5h", 0.2)], { active: true }),
			ompEntry("openai-codex", "sam@example.com", [usageWindow("5h", 0.1)]),
		]);
		await openPopover();
		expect(rows()).toHaveLength(2);
		expect(rows()[0]?.getAttribute("data-usage-credential")).toBe("dev@b.example");
		const detail = await openDetail(rows()[0]);
		expect(detail?.textContent).toContain("dev@a.example");
		expect(detail?.textContent).toContain("dev@b.example");
		expect(detail?.textContent).not.toContain("sam@example.com");
		expect(detail?.querySelector("[data-account-credits]")?.textContent).toContain("18.75");
	});
});

describe("Antigravity's quota pools", () => {
	const spentThirdParty = { ...usageWindow("7d", 1), id: "7d:3p", group: "Claude/GPT" };
	const geminiWeek = { ...usageWindow("7d", 0.25), id: "7d:gemini", group: "Gemini" };
	const geminiHours = { ...usageWindow("5h", 0.1), id: "5h:gemini", group: "Gemini" };

	it.each([
		{ windows: [spentThirdParty, geminiWeek], expected: "7D 25%" },
		{ windows: [spentThirdParty, geminiHours], expected: "5H 10%" },
		{ windows: [spentThirdParty, geminiHours, { ...geminiWeek, used: 0 }], expected: "7D 0%" },
		{ windows: [spentThirdParty], expected: "7D 100%" },
	])("shows $expected when Claude/GPT is exhausted", async ({ windows, expected }) => {
		overview = overviewOf([antigravityEntry(windows)]);
		await mount(<UsageStrip />);
		expect(strip()?.querySelector("[data-usage-chip]")?.textContent).toBe(expected);
	});

	it("ranks accounts by Gemini headroom and still follows the focused account", async () => {
		overview = overviewOf([
			{ ...antigravityEntry(antigravityWindows(["5h:3p"]), "5h:3p"), key: "third", accountId: "third" },
			{ ...antigravityEntry([{ ...geminiWeek, used: 0.6 }], "7d:gemini"), key: "other", accountId: "other" },
			antigravityEntry([spentThirdParty, geminiWeek]),
		]);
		await mount(<UsageStrip />);
		expect(strip()?.textContent).toBe("7D 25%");
		await act(() => useTabsStore.setState({ tabs: [{ ...LOCAL_TAB, accountId: "other" }] }));
		expect(strip()?.textContent).toBe("7D 60%");
	});

	it("keeps both pools in Insights", async () => {
		overview = overviewOf([antigravityEntry([spentThirdParty, geminiWeek])]);
		await mount(<UsageDetails />);
		expect(container.querySelector('[data-usage-card-window="7d:gemini"]')?.textContent).toContain("25%");
		expect(container.querySelector('[data-usage-card-window="7d:3p"]')?.textContent).toContain("100%");
	});

	it("shows the Gemini week in the strip and every window in the Detailed row and detail panel", async () => {
		overview = withAntigravity();
		await mount(<UsageStrip />);
		const chip = container.querySelector('[data-usage-chip="acct_agy"]');
		expect(chip?.textContent).toBe("7D 20%");
		await click(strip());
		const row = rows().find(item => item.getAttribute("data-usage-entry") === "acct_agy");
		expect([...(row?.querySelectorAll("[data-usage-window]") ?? [])].map(w => w.textContent)).toEqual([
			"Gemini Weekly20%",
			"Gemini 5h1%",
			"Claude/GPT Weekly50%",
			"Claude/GPT 5h0%",
		]);
		const detail = await openDetail(row);
		const windows = [...(detail?.querySelectorAll("[data-usage-detail-window]") ?? [])];
		expect(windows.map(w => w.getAttribute("data-usage-detail-window"))).toEqual([
			"7d:gemini",
			"5h:gemini",
			"7d:3p",
			"5h:3p",
		]);
		expect(windows[0]?.textContent).toMatch(/^Weekly20%5d [12]h$/);
		expect(windows[2]?.textContent).toMatch(/^Weekly50%2d [89]h$/);
		expect(windows[3]?.textContent).toBe("5h0%");
		expect(windows.map(w => w.querySelector('[role="progressbar"]')?.getAttribute("aria-label"))).toEqual([
			"Gemini Weekly",
			"Gemini 5h",
			"Claude/GPT Weekly",
			"Claude/GPT 5h",
		]);
		expect(detail?.querySelector("[data-usage-detail-windows]")?.textContent).toMatch(
			/^GeminiWeekly.*Claude\/GPTWeekly/,
		);
		expect(detail?.querySelector("h4")?.getAttribute("aria-description")).toBe("Updated 1m ago · Read by agy");
		expect(detail?.textContent).not.toContain("Read by agy");
	});

	it("Compact shows both pools' weekly windows, never the 5h ones, in the row; Detailed brings all four back", async () => {
		overview = withAntigravity();
		await openPopover();
		const row = () => rows().find(item => item.getAttribute("data-usage-entry") === "acct_agy");
		const chip = () => container.querySelector('[data-usage-chip="acct_agy"]');
		await click(panel()?.querySelector('[data-usage-mode-option="compact"]'));
		const lines = [...(row()?.querySelectorAll("[data-usage-compact-window]") ?? [])];
		expect(lines.map(line => line.getAttribute("data-usage-compact-window"))).toEqual(["7d:gemini", "7d:3p"]);
		expect(lines[0]?.textContent).toMatch(/^Gemini Weekly20%5d [12]h$/);
		expect(lines[1]?.textContent).toMatch(/^Claude\/GPT Weekly50%2d [89]h$/);
		expect(row()?.querySelectorAll('[role="progressbar"]')).toHaveLength(2);
		expect(row()?.textContent).not.toContain("5h");
		expect(chip()?.textContent).toBe("7D 20%");
		// The compact row still opens the account's detail panel, every window in it.
		const detail = await openDetail(row());
		expect(detail?.querySelectorAll("[data-usage-detail-window]")).toHaveLength(4);
		await click(panel()?.querySelector('[data-usage-mode-option="detailed"]'));
		expect(row()?.querySelectorAll("[data-usage-window]")).toHaveLength(4);
		expect(row()?.querySelector("[data-usage-compact]")).toBeNull();
		expect(chip()?.textContent).toBe("7D 20%");
	});

	it("Compact shows the one weekly pool an account reported, else its pools' other windows by name", async () => {
		useUsageOverviewStore.getState().setMode("compact");
		overview = overviewOf([antigravityEntry(antigravityWindows(["7d:gemini", "5h:gemini", "5h:3p"]), "7d:gemini")]);
		await openPopover();
		const compactIds = () =>
			[...(rows()[0]?.querySelectorAll("[data-usage-compact-window]") ?? [])].map(line =>
				line.getAttribute("data-usage-compact-window"),
			);
		const pools = () => container.querySelector("[data-usage-chip]")?.textContent;
		expect(compactIds()).toEqual(["7d:gemini"]);
		expect(pools()).toBe("7D 20%");
		await act(async () => root.unmount());
		overview = overviewOf([antigravityEntry(antigravityWindows(["5h:gemini", "5h:3p"]), "5h:gemini")]);
		await openPopover();
		expect(compactIds()).toEqual(["5h:gemini", "5h:3p"]);
		expect(pools()).toBe("5H 1%");
	});

	it("turns an account's usage off: out of the strip, never read, and back on from its panel", async () => {
		overview = withAntigravity();
		await openPopover();
		const row = () => rows().find(item => item.getAttribute("data-usage-entry") === "acct_agy");
		const detail = await openDetail(row());
		await click(detail?.querySelector('[data-usage-toggle="off"]'));
		expect(useUsageOverviewStore.getState().hidden).toEqual(["acct_agy"]);
		expect(prefsSet).toHaveBeenLastCalledWith("usagePopover", expect.objectContaining({ hidden: ["acct_agy"] }));
		expect(container.querySelector('[data-usage-chip="acct_agy"]')).toBeNull();
		expect(row()?.querySelector("[data-usage-state]")?.textContent).toBe("Usage off");
		expect(row()?.querySelector("[data-usage-window]")).toBeNull();
		await click(panel()?.querySelector("[data-usage-refresh]"));
		expect(refreshCall).toHaveBeenLastCalledWith(expect.objectContaining({ exclude: ["acct_agy"] }));
		await click(detailPanel()?.querySelector('[data-usage-toggle="on"]'));
		expect(useUsageOverviewStore.getState().hidden).toEqual([]);
	});
});

describe("Insights › Usage", () => {
	it("uses service identities and the OMP badge for Google, never the internal profile name", async () => {
		overview = withGeminiUltra();
		overview.entries.push(
			ompEntry("openai-codex", "", [usageWindow("5h", 0.55)], {
				accountLabel: "Isolated OMP profile · #123456",
			}),
		);
		await mount(<UsageDetails />);
		const cards = [...container.querySelectorAll("[data-usage-card]")];
		expect(cards).toHaveLength(5);
		expect(cards.map(card => card.querySelector("h3")?.textContent)).toEqual([
			"Claude Code",
			"Antigravity",
			"Gemini Ultra",
			"Codex",
			"ChatGPT",
		]);
		expect(cards[2]?.querySelector("[data-usage-omp]")?.textContent).toBe("OMP");
		expect(cards[2]?.textContent).toContain("62%");
		expect(container.innerHTML).not.toContain("Isolated OMP profile");
	});

	it("orders Insights chips and cards by sign-in name, then ID, independent of usage", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "Account10", [], { key: "ten" }),
			ompEntry("anthropic", "account2", [], { key: "two-b", accountId: "b" }),
			ompEntry("anthropic", "Account2", [], { key: "two-a", accountId: "a" }),
			ompEntry("anthropic", "Account2", [], { key: "two-A", accountId: "a" }),
		]);
		await mount(<UsageDetails />);
		expect(
			Array.from(container.querySelectorAll("[data-usage-card]"), el => el.getAttribute("data-usage-card")),
		).toEqual(["two-A", "two-a", "two-b", "ten"]);
		expect(Array.from(container.querySelectorAll('[role="tab"]'), el => el.textContent).slice(1)).toEqual([
			expect.stringContaining("Account2"),
			expect.stringContaining("Account2"),
			expect.stringContaining("account2"),
			expect.stringContaining("Account10"),
		]);
	});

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
		const own = ompEntry("github-copilot", "copilot@example.com", [usageWindow("premium", 0.24)]);
		// The same sign-in label in a second profile does not confer access to
		// the focused tab's extra data or reset-pass controls.
		overview = overviewOf([own, { ...own, accountId: "other", key: "other/github-copilot" }]);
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
		await mount(<UsageDetails />, { ...LOCAL_TAB, accountId: own.accountId });
		const card = container.querySelector(`[data-usage-card="${own.key}"]`);
		expect(container.querySelector('[data-usage-card="other/github-copilot"] [data-usage-fact]')).toBeNull();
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

describe("whose usage and when it is read", () => {
	it("refreshes a paired computer's accounts through that computer when the focused tab runs there", async () => {
		overview = withAntigravity();
		const remoteOverview = vi.fn(async (_sort?: UsageSort) => overview);
		const remoteRefresh = vi.fn(async (_request?: UsageRefreshRequest) => overview);
		const accountTarget = vi.fn((_device: string) => ({
			usageOverview: remoteOverview,
			usageRefresh: remoteRefresh,
		}));
		Reflect.set(window.omp as object, "accountTarget", accountTarget);
		// A Provider CLI tab running on the paired computer "dev-b", focused.
		setFocusedSessionRuntime("t9");
		await mount(<UsageStrip />, { ...LOCAL_TAB, id: "t9", device: "dev-b" } as TestTab);
		await click(strip());
		expect(useUsageOverviewStore.getState().device).toBe("dev-b");
		refreshCall.mockClear();
		overviewCall.mockClear();
		remoteRefresh.mockClear();
		await click(panel()?.querySelector("[data-usage-refresh]"));
		expect(accountTarget).toHaveBeenCalledWith("dev-b");
		expect(remoteRefresh).toHaveBeenCalledWith(expect.objectContaining({ force: true }));
		expect(remoteOverview).toHaveBeenCalled();
		// This computer's core is not asked to read its own accounts for it.
		expect(refreshCall).not.toHaveBeenCalled();
		expect(overviewCall).not.toHaveBeenCalled();
	});

	it("never has the tab's omp probe an OMP account whose usage is off", async () => {
		overview = overviewOf([
			ompEntry("anthropic", "work", [usageWindow("5h", 0.3)], { active: true }),
			cliEntry("acct_claude", "Claude Code", [usageWindow("7d", 0.2)]),
		]);
		useUsageOverviewStore.setState({ hidden: ["acct_omp"] });
		await mount(<UsageStrip />, { ...LOCAL_TAB, accountId: "acct_omp" });
		await click(strip());
		getUsage.mockClear();
		await click(panel()?.querySelector("[data-usage-refresh]"));
		expect(getUsage).not.toHaveBeenCalledWith(true);
		expect(refreshCall).toHaveBeenLastCalledWith(expect.objectContaining({ force: true, exclude: ["acct_omp"] }));
		// On again: the tab's omp probes it.
		useUsageOverviewStore.getState().setHidden("acct_omp", false);
		await click(panel()?.querySelector("[data-usage-refresh]"));
		expect(getUsage).toHaveBeenCalledWith(true);
	});

	it("still has the tab's omp probe its own OMP account when only another OMP account's usage is off", async () => {
		// Two OMP profiles, each signed in where its own tabs ran: A's usage is off, the focused tab runs on B.
		overview = overviewOf([
			ompEntry("anthropic", "a@work", [usageWindow("5h", 0.3)], {
				key: "acct_omp_a/anthropic/a@work",
				accountId: "acct_omp_a",
				active: true,
			}),
			ompEntry("anthropic", "b@home", [usageWindow("5h", 0.4)], {
				key: "acct_omp_b/anthropic/b@home",
				accountId: "acct_omp_b",
				active: true,
			}),
		]);
		useUsageOverviewStore.setState({ hidden: ["acct_omp_a"] });
		await mount(<UsageStrip />, { ...LOCAL_TAB, accountId: "acct_omp_b" });
		await click(strip());
		getUsage.mockClear();
		await click(panel()?.querySelector("[data-usage-refresh]"));
		expect(getUsage).toHaveBeenCalledWith(true);
		expect(refreshCall).toHaveBeenLastCalledWith(expect.objectContaining({ force: true, exclude: ["acct_omp_a"] }));
	});

	it("never polls the tab's omp from Insights › Usage while the tab's own OMP account has its usage off", async () => {
		overview = overviewOf([ompEntry("anthropic", "work", [usageWindow("5h", 0.3)], { active: true })]);
		useUsageOverviewStore.setState({ hidden: ["acct_omp"] });
		await mount(<UsageDetails />, { ...LOCAL_TAB, accountId: "acct_omp" });
		await act(() => vi.dynamicImportSettled());
		expect(container.querySelector("[data-usage-details-view]")).not.toBeNull();
		expect(getUsage).not.toHaveBeenCalled();
	});

	it("reads a paired computer's usage history from that computer when its tab is focused", async () => {
		overview = withAntigravity();
		const remoteHistory = vi.fn(async (_request?: { key?: string; sinceMs?: number }) => ({
			samples: [{ atMs: Date.now() - HOUR, key: "acct_agy", window: "7d:3p", used: 0.4 }],
			sinceMs: 0,
		}));
		const accountTarget = vi.fn((_device: string) => ({
			usageOverview: vi.fn(async (_sort?: UsageSort) => overview),
			usageRefresh: vi.fn(async (_request?: UsageRefreshRequest) => overview),
			usageHistory: remoteHistory,
		}));
		Reflect.set(window.omp as object, "accountTarget", accountTarget);
		setFocusedSessionRuntime("t9");
		await mount(<UsageDetails />, { ...LOCAL_TAB, id: "t9", device: "dev-b" } as TestTab);
		await act(() => vi.dynamicImportSettled());
		expect(useUsageOverviewStore.getState().device).toBe("dev-b");
		expect(accountTarget).toHaveBeenCalledWith("dev-b");
		expect(remoteHistory).toHaveBeenCalled();
		expect(historyCall).not.toHaveBeenCalled();
	});

	it("draws no bars in Settings › Accounts for an account whose usage is off", async () => {
		const entries = [
			ompEntry("anthropic", "work", [usageWindow("5h", 0.3), usageWindow("7d", 0.6)], { active: true }),
		];
		const limits = () => (
			<AccountUsageWindows accountId="acct_omp" scope={{ entries, accounts: [], rotate: false }} />
		);
		await mount(limits());
		expect(container.querySelectorAll("[data-account-usage-window]").length).toBe(2);
		await act(async () => useUsageOverviewStore.getState().setHidden("acct_omp", true));
		await flush();
		expect(container.querySelectorAll("[data-account-usage-window]").length).toBe(0);
		expect(container.textContent).toContain("Usage off");
	});

	it("keeps an automatic read that lands after a newer read, in the order chosen meanwhile", async () => {
		const stale = [cliEntry("acct_a", "Alpha", [usageWindow("7d", 0.1)])];
		const fresh = [
			cliEntry("acct_a", "Alpha", [usageWindow("7d", 0.9)]),
			cliEntry("acct_b", "Beta", [usageWindow("7d", 0.2)]),
		];
		let book = stale;
		const peak = (entry: (typeof stale)[number]) => entry.windows[0]?.used ?? 0;
		const sorted = (sort?: UsageSort) =>
			overviewOf(
				[...book].sort((a, b) => (sort?.order === "asc" ? peak(a) - peak(b) : peak(b) - peak(a))),
				book.length,
			);
		overviewCall.mockImplementation(async sort => sorted(sort));
		const slow = Promise.withResolvers<void>();
		refreshCall.mockImplementationOnce(async request => {
			await slow.promise;
			book = fresh;
			return sorted(request?.sort);
		});
		const store = useUsageOverviewStore.getState;
		const auto = store().autoRefresh();
		// The person changes the order while the core is still reading: the new order's read answers the old book.
		await act(async () => store().cycleSort());
		await flush();
		expect(store().sort).toEqual({ key: "usage", order: "asc" });
		expect(store().overview?.entries.map(e => e.key)).toEqual(["acct_a"]);
		slow.resolve();
		await act(async () => auto);
		await flush();
		// The read's figures land, in the order chosen meanwhile.
		expect(store().overview?.entries.map(e => e.key)).toEqual(["acct_b", "acct_a"]);
		overviewCall.mockImplementation(async (_sort?: UsageSort) => overview);
	});

	it("preserves last-known-good figures without error copy or warning marks on transient refresh failures", async () => {
		const transientWithLkg = cliEntry("acct_claude", "Claude Code", [usageWindow("7d", 0.51, 5 * DAY)], {
			plan: { tier: "max", label: "Max" },
			state: { state: "refresh_failed", message: "rate_limited" },
		});
		const permanentWithLkg = cliEntry("acct_agy", "Antigravity", [usageWindow("7d:gemini", 0.2, 5 * DAY)], {
			backend: { kind: "provider_cli", provider: "antigravity" },
			provider: "antigravity",
			state: { state: "refresh_failed", message: "agy_update:1.5.22" },
		});
		const confirmedExpiredWithLkg = cliEntry("acct_codex", "Codex", [usageWindow("5h", 0.1, HOUR)], {
			backend: { kind: "provider_cli", provider: "codex" },
			provider: "codex",
			state: { state: "auth_expired" },
		});
		overview = overviewOf([transientWithLkg, permanentWithLkg, confirmedExpiredWithLkg], 3);
		await openPopover();

		// Status bar keeps Claude's 7D 51% without any attention triangle, while permanent/expired still warn.
		const claudeChip = container.querySelector('[data-usage-chip="acct_claude"]');
		expect(claudeChip?.textContent).toBe("7D 51%");
		const attentionMarks = [...container.querySelectorAll("[data-usage-attention]")].map(el =>
			el.getAttribute("data-usage-attention"),
		);
		expect(attentionMarks).toEqual(["refresh_failed", "auth_expired"]);

		// Popover row for Claude shows reset & 51%, NOT "Refresh failed".
		const claudeRow = rows().find(row => row.getAttribute("data-usage-entry") === "acct_claude");
		expect(claudeRow?.querySelector("[data-usage-state]")).toBeNull();
		expect(claudeRow?.textContent).toContain("51%");
		expect(claudeRow?.textContent).not.toContain("Refresh failed");

		// Detail panel for Claude suppresses transient failure text while keeping the window bars.
		const detail = await openDetail(claudeRow);
		expect(detail?.querySelector("[data-usage-detail-state]")).toBeNull();
		expect(detail?.textContent).toContain("51%");
		expect(detail?.textContent).not.toContain("Refresh failed");

		// Permanent setup failure (agy_update) and confirmed auth_expired still show their state text.
		const agyRow = rows().find(row => row.getAttribute("data-usage-entry") === "acct_agy");
		expect(agyRow?.querySelector("[data-usage-state]")?.textContent).toBe("Update required");
		const codexRow = rows().find(row => row.getAttribute("data-usage-entry") === "acct_codex");
		expect(codexRow?.querySelector("[data-usage-state]")?.textContent).toBe("Sign-in expired");

		// AccountUsageNotes/AccountUsageWindows in Settings › Accounts also suppress transient failure text over LKG bars.
		await act(async () => root.unmount());
		const accountScope = { entries: [transientWithLkg], accounts: [], rotate: false };
		await mount(
			<div>
				<AccountUsageNotes accountId="acct_claude" scope={accountScope} />
				<AccountUsageWindows accountId="acct_claude" scope={accountScope} />
			</div>,
		);
		expect(container.textContent).toContain("51%");
		expect(container.textContent).not.toContain("Refresh failed");
	});

	it("coalesces concurrent autoRefresh calls into a single core usage:refresh request", async () => {
		const gate = Promise.withResolvers<UsageOverview>();
		const snap = overviewOf([cliEntry("acct_claude", "Claude Code", [usageWindow("7d", 0.35)])]);
		refreshCall.mockImplementationOnce(async () => gate.promise);
		const store = useUsageOverviewStore.getState;
		const first = store().autoRefresh();
		const second = store().autoRefresh();
		const third = store().autoRefresh();
		expect(refreshCall).toHaveBeenCalledTimes(1);
		gate.resolve(snap);
		await Promise.all([first, second, third]);
		expect(store().overview?.entries[0]?.accountId).toBe("acct_claude");
	});
});
