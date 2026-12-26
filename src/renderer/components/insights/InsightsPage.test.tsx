/**
 * Insights page: always every session (no scope to choose), its one toolbar with the paired computer's chip, and the
 * Usage tab's accounts. One session's figures are SessionInfoSheet.test.tsx's.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";
import type { SessionStats } from "../../../shared/rpc-types";
import { useModelStore } from "../../stores/model";
import { useRemoteStore } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { flushTimeout as flush } from "../../test-support/clock";
import { createDomRoot, mountWithI18n } from "../../test-support/dom-fixture";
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

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	useUiStore.setState({ destination: "session", insightsTab: "stats" });
	useSessionStore.getState().reset();
	useModelStore.setState({ providers: [] });
});

describe("InsightsPage", () => {
	it("opens on every session with no scope to choose, whether or not a session is connected", async () => {
		const omp = installOmp();
		useSessionStore.getState().setStatus("ready", "/repo");
		useUiStore.getState().openInsights("stats");
		await mount();
		expect(tab("This session")).toBeUndefined();
		expect(tab("All sessions")).toBeUndefined();
		// One name per concept: the page tab is not named after the dashboard's first section.
		expect(tab("Activity")?.getAttribute("aria-selected")).toBe("true");
		expect(tab("Overview")?.closest("[data-stats-nav]")).not.toBeNull();
		// The page never asks the attached session for its own figures.
		expect(omp.getSessionStats).not.toHaveBeenCalled();
		expect(omp.getContextInspect).not.toHaveBeenCalled();
	});

	it("keeps the ten sections and puts the view, the range and the sync in one toolbar", async () => {
		installOmp();
		await mount();
		const labels = (selector: string) =>
			[...document.querySelectorAll(`${selector} [role="tab"]`)].map(node => node.textContent?.trim());
		expect(labels("[data-stats-nav]")).toEqual([
			"Overview",
			"Models",
			"Providers",
			"Tools",
			"Costs",
			"Errors",
			"Frustration",
			"Gain",
			"Projects",
			"Requests",
		]);
		expect(labels("[data-insights-toolbar]")).toEqual([
			"Activity",
			"Usage",
			"1 hour",
			"24 hours",
			"7 days",
			"30 days",
			"90 days",
			"All time",
		]);
		expect(document.querySelector("[data-insights-toolbar] [data-stats-sync]")?.textContent).toContain("Sync");
	});

	it("names a paired computer by its chip in the toolbar, not by a banner over the page", async () => {
		installOmp();
		const deviceId = "host-1";
		const before = { tabs: useTabsStore.getState(), remote: useRemoteStore.getState() };
		useRemoteStore.setState({
			state: { hosts: [{ deviceId, name: "Work laptop", state: "online" }] },
		} as never);
		useTabsStore.setState({ tabs: [{ id: "tab-1", device: deviceId }], activeTabId: "tab-1" } as never);
		setFocusedSessionRuntime("tab-1");
		await mount();
		expect(document.querySelector("[data-insights-toolbar] [data-device-chip]")?.textContent).toContain(
			"Work laptop",
		);
		expect(document.body.textContent?.split("Work laptop")).toHaveLength(2);
		await act(async () => {
			useTabsStore.setState(before.tabs, true);
			useRemoteStore.setState(before.remote, true);
			setFocusedSessionRuntime(null);
		});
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
