/**
 * Insights page: the explicit stats scope (This session vs All sessions)
 * driven by the ui store, the session figures from get_session_stats, the
 * disconnected empty state, and the Usage tab's no-quota state.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import type { SessionStats } from "../../../shared/rpc-types";
import { useModelStore } from "../../stores/model";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import { flushTimeout as flush } from "../../test-support/clock";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import { DAY, HOUR, ompEntry, overviewOf, usageWindow } from "../../test-support/usage-overview";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	// lib/chart reads theme tokens while rendering; linkedom has no computed styles.
	getComputedStyle: () => ({ getPropertyValue: () => "" }),
});
Object.assign(window, { setTimeout, clearTimeout, setInterval, clearInterval });

// Deferred until after the globals above: react-dom computes DOM support
// flags at evaluation time.
const { createRoot } = await import("react-dom/client");
const { InsightsPage } = await import("./InsightsPage");

const stats: SessionStats = {
	sessionId: "0199aa00-1111-7000-8000-000000000000",
	userMessages: 3,
	assistantMessages: 4,
	toolCalls: 9,
	toolResults: 9,
	totalMessages: 16,
	tokens: { input: 12_000, output: 3_400, reasoning: 800, cacheRead: 40_000, cacheWrite: 2_000, total: 58_200 },
	premiumRequests: 2,
	cost: 0.0635,
	routedModels: { "acme/acme-opus-5": 4 },
};

interface RpcMock {
	getSessionStats: Mock;
	getContextInspect: Mock;
	getUsage: Mock;
	getAdvisorStats: Mock;
}

function installOmp(): RpcMock {
	const mock: RpcMock = {
		getSessionStats: vi.fn(async () => ({
			type: "response",
			command: "get_session_stats",
			success: true,
			data: stats,
		})),
		getContextInspect: vi.fn(async () => ({
			type: "response",
			command: "get_context_inspect",
			success: true,
			data: {
				contextWindow: 200_000,
				model: "acme-opus-5",
				usedTokens: 0,
				anchored: false,
				categories: {
					systemPrompt: 0,
					systemContext: 0,
					memoryFiles: 0,
					builtinTools: 0,
					mcpTools: 0,
					extensionTools: 0,
					skills: 0,
					messages: 0,
				},
				entries: [],
			},
		})),
		getUsage: vi.fn(async () => ({ type: "response", command: "get_usage", success: true, data: { reports: [] } })),
		getAdvisorStats: vi.fn(async () => ({
			type: "response",
			command: "get_advisor_stats",
			success: false,
			error: "unknown command",
		})),
	};
	Object.assign(window, {
		omp: {
			rpc: mock,
			stats: { fetch: vi.fn(async () => ({ error: "not running" })) },
			// The page's title reads the sidebar's session list: this session is indexed with its first prompt only.
			sessions: {
				listShared: async () => ({ version: "test.1", sessions: await window.omp.sessions.list("global") }),
				list: vi.fn(async () => [
					{
						path: "/repo/a.jsonl",
						id: stats.sessionId,
						title: null,
						cwd: "/repo",
						created: "2026-01-01T00:00:00Z",
						modified: "2026-01-01T00:00:00Z",
						messageCount: 3,
						size: 10,
						status: "complete",
						firstMessage: "Build the Tally app",
					},
				]),
				delete: vi.fn(async () => {}),
				rename: vi.fn(async () => {}),
			},
			events: { onSessionsChanged: vi.fn(() => () => {}) },
		},
	});
	return mock;
}

interface TestElement {
	textContent: string | null;
	dispatchEvent: (event: object) => boolean;
	getAttribute: (name: string) => string | null;
	remove: () => void;
	closest: (selector: string) => unknown;
}

let container: HTMLElement;
let root: Root;

function mount(): Promise<void> {
	({ root, container } = createDomRoot(document, createRoot));
	return mountWithI18n(root, <InsightsPage />);
}

function tab(label: string): TestElement | undefined {
	return (Array.from(document.querySelectorAll('[role="tab"]')) as unknown as TestElement[]).find(
		element => element.textContent?.trim() === label,
	);
}

async function click(target: TestElement): Promise<void> {
	const event = new Event("click", { bubbles: true, cancelable: true });
	await dispatch(target, event);
	await flush();
}

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useUiStore.setState({ destination: "session", insightsTab: "stats", insightsStatsScope: "session" });
	useSessionStore.getState().reset();
	useModelStore.setState({ providers: [] });
});

describe("InsightsPage", () => {
	it("shows this session's figures under the This session scope", async () => {
		const omp = installOmp();
		useSessionStore.getState().setStatus("ready", "/repo");
		useSessionStore.setState({ sessionId: stats.sessionId });
		useUiStore.getState().openInsights("stats", "session");
		await mount();

		expect(tab("This session")?.getAttribute("aria-selected")).toBe("true");
		expect(omp.getSessionStats).toHaveBeenCalled();
		expect(omp.getContextInspect).toHaveBeenCalledWith(false);
		const text = document.body.textContent ?? "";
		expect(text).toContain("58.2k");
		expect(text).toContain("$0.06");
		expect(text).toContain("acme/acme-opus-5");
		expect(text).toContain("#0199aa00");
		// Named like the sidebar row, not "Untitled session".
		expect(document.querySelector("h2")?.textContent).toBe("Build the Tally app");
	});

	it.each([
		[{ cost: 0, costKnown: false }, "—"],
		[{ cost: 0, costKnown: true }, "$0"],
		[{ cost: 2.82, costKnown: true, costPartial: true }, "~$2.82"],
	])("shows %j consistently in the session overview and usage details", async (pricing, expected) => {
		const omp = installOmp();
		omp.getSessionStats.mockResolvedValue({ success: true, data: { ...stats, ...pricing } });
		useSessionStore.getState().setStatus("ready", "/repo");
		useSessionStore.setState({ sessionId: stats.sessionId });
		useUiStore.getState().openInsights("stats", "session");
		await mount();
		const label = document.querySelector('.omp-metric-card [title="Cost"]');
		expect(label?.parentElement?.querySelector("[data-metric-value]")?.textContent).toBe(expected);
		const cost = [...document.querySelectorAll("dt")].find(node => node.textContent === "Cost");
		expect(cost?.nextElementSibling?.textContent).toBe(expected);
	});

	it("shows premium requests only for a session that made some", async () => {
		const omp = installOmp();
		omp.getSessionStats.mockResolvedValue({
			type: "response",
			command: "get_session_stats",
			success: true,
			data: { ...stats, premiumRequests: 0 },
		});
		useSessionStore.getState().setStatus("ready", "/repo");
		useSessionStore.setState({ sessionId: stats.sessionId });
		useUiStore.getState().openInsights("stats", "session");
		await mount();
		expect(document.body.textContent).not.toContain("Premium requests");
	});

	it("shows the advisor's spend, calls and advisories with its share of the session's spend", async () => {
		const omp = installOmp();
		omp.getSessionStats.mockResolvedValue({
			type: "response",
			command: "get_session_stats",
			success: true,
			data: { ...stats, cost: 1.626 },
		});
		omp.getAdvisorStats.mockResolvedValue({
			type: "response",
			command: "get_advisor_stats",
			success: true,
			data: {
				configured: true,
				active: true,
				subscription: false,
				cost: 0.454,
				calls: 7,
				tokens: { input: 1000, output: 200, cacheRead: 5000, total: 6200 },
				advisories: { total: 3, other: 0, blocker: 0, concern: 2, nit: 1 },
				advisors: [{ name: "default", status: "running", model: "acme/acme-opus-5", calls: 7, cost: 0.454 }],
			},
		});
		useSessionStore.getState().setStatus("ready", "/repo");
		useSessionStore.setState({ sessionId: stats.sessionId });
		useUiStore.getState().openInsights("stats", "session");
		await mount();

		const section = document.querySelector("[data-advisor-insights]");
		expect(section).not.toBeNull();
		const text = section?.textContent ?? "";
		expect(text).toContain("Advisor");
		expect(text).toContain("$0.45");
		expect(text).toContain("21.8% of this session's spend");
		expect(text).toContain("Model calls");
		expect(text).toContain("Advisories");
		expect(text).toContain("Concern 2 · Nit 1");

		// A partial bill cannot establish the advisor's share of the whole session.
		omp.getSessionStats.mockResolvedValue({ success: true, data: { ...stats, costPartial: true } });
		await act(async () => useSessionStore.setState({ statsPulse: 1 }));
		expect(section?.textContent).toContain("$0.45");
		expect(section?.textContent).not.toContain("of this session's spend");
	});

	it("leaves the advisor section out when the advisor cannot be read or never ran", async () => {
		const omp = installOmp();
		useSessionStore.getState().setStatus("ready", "/repo");
		useUiStore.getState().openInsights("stats", "session");
		await mount();
		expect(omp.getAdvisorStats).toHaveBeenCalled();
		expect(document.querySelector("[data-advisor-insights]")).toBeNull();

		omp.getAdvisorStats.mockResolvedValue({
			type: "response",
			command: "get_advisor_stats",
			success: true,
			data: {
				configured: false,
				active: false,
				subscription: false,
				cost: 0,
				calls: 0,
				tokens: { input: 0, output: 0, cacheRead: 0, total: 0 },
				advisories: { total: 0, other: 0, blocker: 0, concern: 0, nit: 0 },
				advisors: [],
			},
		});
		await act(async () => root.unmount());
		container.remove();
		await mount();
		expect(document.querySelector("[data-advisor-insights]")).toBeNull();
	});

	it("lets this session's columns shrink below their longest unbreakable value", async () => {
		installOmp();
		useSessionStore.getState().setStatus("ready", "/repo");
		useUiStore.getState().openInsights("stats", "session");
		await mount();

		const heading = [...document.querySelectorAll("h3")].find(node => node.textContent === "Active context tokens");
		// An implicit `auto` track grows to the widest min-content (a session id, a file path), so at
		// 800px the whole page scrolled sideways; a minmax(0, 1fr) track keeps it in the column.
		expect(heading?.closest("section")?.parentElement?.className).toContain("grid-cols-[minmax(0,1fr)]");
	});

	it("explains a missing session and switches scope to all sessions from the store", async () => {
		installOmp();
		useUiStore.getState().openInsights("stats", "session");
		await mount();
		expect(document.body.textContent).toContain("No session connected");

		await click(tab("All sessions")!);
		expect(useUiStore.getState().insightsStatsScope).toBe("all");
		expect(document.body.textContent).toContain("Overview");
		// One name per concept: the page tab is not named after the dashboard's first section.
		expect(tab("Activity")?.getAttribute("aria-selected")).toBe("true");
		expect(tab("Overview")?.closest("[data-stats-nav]")).not.toBeNull();
	});

	it("lands the Usage tab on the core's overview of every registered account, loaded as its own chunk", async () => {
		const omp = installOmp();
		const now = Date.now();
		Object.assign(window.omp, {
			prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) },
			usage: {
				overview: vi.fn(async () =>
					overviewOf([
						ompEntry("anthropic", "work@example.com", [usageWindow("7d", 0.8, 4 * DAY + 3 * HOUR + 30_000)], {
							fetchedAtMs: now - 10_000,
						}),
						ompEntry("anthropic", "home@example.com", [usageWindow("5h", 0.25)], { active: true }),
					]),
				),
				history: vi.fn(async () => ({ samples: [], sinceMs: now - 7 * DAY })),
			},
		});
		useSessionStore.getState().setStatus("ready", "/repo");
		useUiStore.getState().openInsights("usage");
		await mount();
		for (let i = 0; i < 200 && !document.querySelector("[data-usage-details-view]"); i++) await flush();
		expect(omp.getUsage).toHaveBeenLastCalledWith(false);
		const card = (credential: string) =>
			document.querySelector(
				`[data-usage-card="acct_omp/anthropic/${credential}"]`,
			) as unknown as TestElement | null;
		expect(card("work@example.com")?.textContent).toContain("Weekly");
		expect(card("work@example.com")?.textContent).toContain("resets in 4d 3h");
		expect(card("work@example.com")?.textContent).toMatch(/Updated 1[0-2]s ago/);
		expect(card("work@example.com")?.textContent).not.toContain("In use");
		expect(card("home@example.com")?.textContent).toContain("In use");
		// The refresh sits at the end of the page's tab row: the tab's omp probes again, then the overview is read.
		const reads = (window.omp.usage.overview as Mock).mock.calls.length;
		await act(async () => document.querySelector<HTMLButtonElement>("[data-usage-refresh]")?.click());
		await flush();
		expect(omp.getUsage).toHaveBeenLastCalledWith(true);
		expect((window.omp.usage.overview as Mock).mock.calls.length).toBeGreaterThan(reads);
	});
});
