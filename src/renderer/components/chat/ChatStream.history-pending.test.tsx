/**
 * What a pane without rows draws. A conversation whose transcript is still being read keeps the shape of one
 * (`TranscriptSkeleton`), never the "What should we build?" of a new chat (#996); a new session draws that at once, and
 * a failed read says so. `e2e/transcript-after-rename.e2e.ts` holds the read still in the built app.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import type { SidecarStatus } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { type SessionRuntime, SessionRuntimeContext } from "../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../stores/tabs";

const hydrate = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("../../hooks/session-hydration", async original => ({
	...(await original<typeof import("../../hooks/session-hydration")>()),
	hydrateTabSession: hydrate,
}));

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	requestAnimationFrame: () => 0,
	cancelAnimationFrame: () => {},
	ResizeObserver: class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
};
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	...browser,
});
Object.assign(window, browser, { omp: { rpc: { command: vi.fn(async () => ({ success: true, data: null })) } } });

// Loaded after the DOM above is installed: react-dom and the transcript's modules read it as they load.
const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");

let root: Root | undefined;

async function show(tab: Partial<SessionTab>, status: SidecarStatus = "ready"): Promise<void> {
	useTabsStore.setState({
		tabs: [{ id: "t", cwd: "/work", status: "ready", kind: "agent", unreadDone: false, ...tab }],
		activeTabId: "t",
	});
	useSessionStore.setState({ status });
	const host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
	const runtime: SessionRuntime = { tabId: "t", command: vi.fn(), stores: new Map() };
	await act(async () =>
		root?.render(
			<I18nProvider>
				<SessionRuntimeContext.Provider value={runtime}>
					<ChatStream />
				</SessionRuntimeContext.Provider>
			</I18nProvider>,
		),
	);
}

const shown = () => ({
	start: document.querySelector(".omp-empty-canvas") !== null,
	reading: document.querySelector('[data-testid="transcript-skeleton"]') !== null,
	failed: document.querySelector('[data-testid="transcript-history-status"][role="alert"]') !== null,
});
const START = { start: true, reading: false, failed: false };
const READING = { start: false, reading: true, failed: false };
const FAILED = { start: false, reading: false, failed: true };

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useTabsStore.setState({ tabs: [], activeTabId: null });
});

it.each(["starting", "ready", "asleep", "restarting"] as const)(
	"keeps the shape of a conversation while its transcript is read (%s)",
	async status => {
		await show({ sessionPath: "/s/a.jsonl" }, status);
		expect(shown()).toEqual(READING);
	},
);

it.each(["error", "waiting"] as const)(
	"shows saved rows without an update in progress on a bot awaiting an account (%s)",
	async status => {
		await show({ sessionPath: "saved", botChatId: "ada", needsAccount: true, status }, status);
		await act(async () =>
			useMessagesStore.setState({
				messages: [{ role: "user", content: "Last stored row", timestamp: 1 }],
				restoredAt: 1,
			}),
		);
		const updating = () => document.querySelector('[data-testid="transcript-history-status"]');
		expect(updating()).toBeNull();
		expect(useMessagesStore.getState().restoredAt).toBe(1);
		await act(async () => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => ({ ...tab, needsAccount: false, status: "ready" as const })),
			}));
			useSessionStore.setState({ status: "ready" });
		});
		expect(updating()).not.toBeNull();
	},
);

it("draws the start screen once the read says the conversation is empty", async () => {
	await show({ sessionPath: "/s/a.jsonl" });
	expect(shown()).toEqual(READING);
	await act(async () => useMessagesStore.setState({ historyRead: true }));
	expect(shown()).toEqual(START);
});

it("says a failed first read, with neither the start screen nor the shape of rows to come", async () => {
	await show({ sessionPath: "/s/a.jsonl" });
	await act(async () => useMessagesStore.setState({ pageError: "refused" }));
	expect(shown()).toEqual(FAILED);
});

it.each([
	["no read brought", {}],
	// The empty page a restarted agent answered with, over rows that were read before and have older ones above.
	["that wait for a restarted agent's page", { historyRead: true, restoredAt: 1, prevCursor: "older" }],
])("reads the transcript again, not an older page, when Retry stands over rows %s", async (_name, held) => {
	await show({ sessionPath: "/s/a.jsonl" });
	hydrate.mockClear();
	await act(async () =>
		useMessagesStore.setState({
			messages: [{ role: "user", content: "Last stored row", timestamp: 1 }],
			pageError: "refused",
			...held,
		}),
	);
	const status = document.querySelector('[data-testid="transcript-history-status"][role="alert"]');
	const retry = status?.querySelector("button");
	expect(retry).toBeTruthy();
	await act(async () => retry?.dispatchEvent(new Event("click", { bubbles: true })));
	expect(hydrate).toHaveBeenCalledWith("t");
});

it.each([
	["without a file", {}, "ready"],
	["whose omp just named its file", { sessionPath: "/s/new.jsonl", unstarted: true }, "ready"],
	["that is the window's start tab", { sessionPath: "/s/new.jsonl", placeholder: true }, "ready"],
	["whose omp still starts", { unstarted: true }, "starting"],
] as const)("draws the start screen of a new session %s at once", async (_name, tab, status) => {
	await show(tab, status);
	expect(shown()).toEqual(START);
});

it("waits for the conversation a new tab is about to open", async () => {
	await show({ unstarted: true, pendingSessionPath: "/s/a.jsonl" });
	expect(shown()).toEqual(READING);
});

it.each(["error", "exited"] as const)("promises no history of a session that ended (%s)", async status => {
	await show({ sessionPath: "/s/a.jsonl" }, status);
	expect(shown()).toEqual({ start: false, reading: false, failed: false });
});
