/**
 * A transcript asks its computer for the page above the loaded history when the reader's view comes near its top,
 * whichever way the view got there. A touch fling scrolls on after the finger lifted, so a phone reaches the top on
 * scroll events that arrive after `touchend` (H30: a paired phone's page loaded no older messages there).
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { createMessagesStore, useMessagesStore } from "../../stores/messages";
import { createSessionStore, useSessionStore } from "../../stores/session";
import { addRuntimeStore, type SessionRuntime, SessionRuntimeContext } from "../../stores/session-runtime-context";
import { useUiStore } from "../../stores/ui";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const frames = new Map<number, FrameRequestCallback>();
let frameId = 0;
const resizeTargets = new Map<Element, Set<() => void>>();
let height = 5000;
let viewport = 600;
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	requestAnimationFrame: (frame: FrameRequestCallback) => {
		frames.set(++frameId, frame);
		return frameId;
	},
	cancelAnimationFrame: (id: number) => {
		frames.delete(id);
	},
	ResizeObserver: class {
		constructor(private readonly notify: () => void) {}
		observe(element: Element) {
			const callbacks = resizeTargets.get(element) ?? new Set();
			callbacks.add(this.notify);
			resizeTargets.set(element, callbacks);
		}
		unobserve(element: Element) {
			resizeTargets.get(element)?.delete(this.notify);
		}
		disconnect() {
			for (const callbacks of resizeTargets.values()) callbacks.delete(this.notify);
		}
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
Object.assign(window, browser);
// linkedom lays nothing out: every box is a 400 × 600 view over 5000 px of rows, scrolled where a test puts it.
const scrollTops = new WeakMap<object, number>();
Object.defineProperties(HTMLElement.prototype, {
	offsetWidth: { configurable: true, get: () => 400 },
	offsetHeight: { configurable: true, get: () => 600 },
	clientWidth: { configurable: true, get: () => 400 },
	clientHeight: { configurable: true, get: () => viewport },
	scrollHeight: { configurable: true, get: () => height },
	scrollTo: {
		configurable: true,
		value(this: HTMLElement, { top = 0 }: ScrollToOptions) {
			this.scrollTop = Math.max(0, Math.min(top, height - viewport));
		},
	},
	scrollTop: {
		configurable: true,
		get(this: HTMLElement) {
			return scrollTops.get(this) ?? 0;
		},
		set(this: HTMLElement, top: number) {
			scrollTops.set(this, top);
		},
	},
	getBoundingClientRect: {
		configurable: true,
		value: () => ({ x: 0, y: 0, top: 0, bottom: 0, left: 0, right: 400, width: 400, height: 0 }),
	},
});

// Loaded after the DOM above is installed: react-dom and the transcript's modules read it as they load.
const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");
const { useTabsStore } = await import("../../stores/tabs");

const OLDER: AgentMessage = { role: "user", content: "older question", timestamp: 1, entryId: "older" };
const TAIL: AgentMessage[] = [
	{ role: "user", content: "newer question", timestamp: 2, entryId: "newer" },
	{ role: "assistant", content: [{ type: "text", text: "newer answer" }], timestamp: 3, entryId: "answer" },
];

const command = vi.fn(
	async (sent: RpcCommand): Promise<RpcResponse> => ({
		type: "response",
		command: sent.type,
		success: true,
		data: sent.type === "get_transcript_page" ? { messages: [OLDER], totalMessages: 3 } : null,
	}),
);
/** The pages of history the transcript asked its computer for. */
const pagesAsked = () => command.mock.calls.flatMap(([sent]) => (sent.type === "get_transcript_page" ? [sent] : []));

let root: Root | undefined;

/** A session's newest page on screen, following its tail, with a page of older history above it. */
async function mountTranscript(messages = TAIL, runtime: SessionRuntime | null = null): Promise<HTMLElement> {
	Object.assign(window, { omp: { rpc: { command } } });
	useMessagesStore.setState({ messages, prevCursor: messages === TAIL ? "page-above" : undefined });
	const host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
	return showTab(runtime);
}

async function showTab(runtime: SessionRuntime | null) {
	await act(async () =>
		root?.render(
			<I18nProvider>
				<SessionRuntimeContext.Provider value={runtime}>
					<ChatStream />
				</SessionRuntimeContext.Provider>
			</I18nProvider>,
		),
	);
	const scroller = document.querySelector<HTMLElement>(".omp-transcript-scroll");
	if (!scroller) throw new Error("the transcript did not mount");
	// Linkedom's stylesheet declarations preserve !important; its inline style proxy does not.
	const sheet = document.createElement("style");
	sheet.textContent = ".scroller { overflow-y: auto; }";
	const rule = sheet.sheet?.cssRules[0];
	if (!rule || !("style" in rule)) throw new Error("missing scroller declaration");
	Object.defineProperty(scroller, "style", { value: rule.style });
	await paint();
	return scroller;
}

async function fire(target: HTMLElement, type: string, init: Record<string, unknown> = {}): Promise<void> {
	await act(async () => {
		target.dispatchEvent(Object.assign(new Event(type, { bubbles: true, cancelable: true }), init));
	});
}

/** The view moves to `top`, as the browser reports it. */
async function scrollTo(scroller: HTMLElement, top: number): Promise<void> {
	scroller.scrollTop = top;
	await fire(scroller, "scroll");
}

/** The frames and tasks a received page waits for before it lands (`loadOlderTranscript`). */
async function paint(): Promise<void> {
	for (let round = 0; round < 6; round++)
		await act(async () => {
			const due = [...frames.values()];
			frames.clear();
			for (const frame of due) frame(0);
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
	frames.clear();
	resizeTargets.clear();
	height = 5000;
	viewport = 600;
	command.mockClear();
	vi.restoreAllMocks();
	vi.useRealTimers();
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useTabsStore.setState({ tabs: [] });
	useUiStore.setState({ transcriptDetail: "compact" });
});

describe("older history at the top of a transcript", () => {
	it("is asked for when a touch fling reaches the top after the finger lifted", async () => {
		const scroller = await mountTranscript();
		// The thumb drags the view off the tail and lifts; the fling carries the view on.
		await fire(scroller, "touchmove");
		await scrollTo(scroller, 3000);
		await fire(scroller, "touchend");
		expect(pagesAsked()).toEqual([]);

		await scrollTo(scroller, 120);
		expect(pagesAsked()).toMatchObject([{ cursor: "page-above" }]);
		await paint();
		expect(scroller.style.getPropertyValue("overflow-y")).toBe("auto");
		expect(scroller.style.getPropertyPriority("overflow-y")).toBe("");
		expect(useMessagesStore.getState().messages.map(message => message.entryId)).toEqual([
			"older",
			"newer",
			"answer",
		]);
	});

	it("is asked for when a wheel brings the view to the top", async () => {
		const scroller = await mountTranscript();
		await fire(scroller, "wheel", { deltaY: -120 });
		await scrollTo(scroller, 120);
		expect(pagesAsked()).toMatchObject([{ cursor: "page-above" }]);
	});

	it("is not asked for by a transcript that still follows its tail", async () => {
		// A loaded page shorter than the view sits at the top without the reader having gone there.
		const scroller = await mountTranscript();
		await scrollTo(scroller, 0);
		expect(pagesAsked()).toEqual([]);
	});
});

const historyRows: AgentMessage[] = Array.from({ length: 80 }, (_, i) => ({
	role: "user",
	content: `message ${i}`,
	entryId: `row-${i}`,
	timestamp: i + 1,
}));

describe("transcript subscriptions", () => {
	// Called once per virtualized transcript render, never by the independently updating live rows.
	const countRenders = async () =>
		vi.spyOn(await import("./viewport/ConversationNavigator"), "useConversationRailWake");

	it("scrolls without looking up every row's estimate again until the transcript changes", async () => {
		const { FrozenEstimates } = await import("./viewport/row-measurements");
		const estimates = vi.spyOn(FrozenEstimates.prototype, "get");
		const scroller = await mountTranscript(historyRows);
		expect(estimates).toHaveBeenCalled();
		estimates.mockClear();
		await fire(scroller, "wheel", { deltaY: -120 });
		await scrollTo(scroller, 1600);
		expect(estimates.mock.calls.length).toBe(0);
		await act(async () => useMessagesStore.setState({ messages: [...historyRows, ...TAIL] }));
		expect(estimates).toHaveBeenCalled();
		expect(scroller.scrollTop).toBe(1600);
	});

	it("keeps the reader in place without rendering the window for snapshots of the same reply", async () => {
		const renders = await countRenders();
		const update = (timestamp: number, text: string) => {
			const partial: AgentMessage = { role: "assistant", timestamp, content: [{ type: "text", text }] };
			useMessagesStore.getState().applyEvents([
				{
					type: "message_update",
					message: partial,
					assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "x", partial },
				},
			]);
		};
		useSessionStore.setState({ isStreaming: true });
		update(101, "reply");
		const scroller = await mountTranscript(historyRows);
		await fire(scroller, "wheel", { deltaY: -120 });
		// Settle the virtualizer's scroll-end debounce before counting store updates.
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		await scrollTo(scroller, 1600);
		await act(async () => {
			await vi.runOnlyPendingTimersAsync();
		});
		vi.useRealTimers();
		await paint();
		const reading = scroller.querySelector("[data-row-key]");
		const reply = scroller.querySelector('[data-transcript-kind="streaming"]');
		expect(reply?.textContent).toContain("reply");
		renders.mockClear();
		const text = "x".repeat(100);
		for (let i = 1; i <= text.length; i++) await act(async () => update(101, `reply${text.slice(0, i)}`));
		await paint();
		expect(reply?.textContent).toContain(`reply${text}`);
		expect(scroller.scrollTop).toBe(1600);
		expect(reading?.isConnected).toBe(true);
		expect(renders.mock.calls.length).toBe(0);
		await act(async () => update(102, "next reply"));
		expect(renders).toHaveBeenCalled();
		expect(reply?.isConnected).toBe(false);
		expect(scroller.querySelector('[data-transcript-kind="streaming"]')?.textContent).toContain("next reply");
	});

	it("keeps compact history out of read metadata updates and applies them in full detail", async () => {
		const renders = await countRenders();
		const scroller = await mountTranscript([
			{
				role: "assistant",
				timestamp: 1,
				content: [{ type: "toolCall", name: "read", id: "read-0", arguments: { path: "a.ts" } }],
			},
		]);
		expect(scroller.querySelector('[data-transcript-kind="process"]')).not.toBeNull();
		renders.mockClear();
		for (let i = 0; i < 100; i++)
			await act(async () =>
				useMessagesStore
					.getState()
					.applyEvents([{ type: "read_group_metadata", toolCallId: `read-${i}`, target: { path: "a.ts" } }]),
			);
		expect(useMessagesStore.getState().readTargets.size).toBe(100);
		expect(renders.mock.calls.length).toBe(0);
		await act(async () => useUiStore.setState({ transcriptDetail: "full" }));
		expect(renders).toHaveBeenCalled();
		expect(scroller.querySelector('[data-transcript-kind="readGroup"]')).not.toBeNull();
		await act(async () =>
			useMessagesStore.getState().applyEvents([{ type: "read_group_metadata", toolCallId: "read-0", target: null }]),
		);
		expect(scroller.querySelector('[data-transcript-kind="readGroup"]')).toBeNull();
	});

	it("skips tab title changes but still shows when the tab is resuming", async () => {
		const renders = await countRenders();
		const runtime: SessionRuntime = { tabId: "a", command, stores: new Map() };
		const tab = { id: "a", cwd: "/work", kind: "agent", status: "ready", unreadDone: false } as const;
		useTabsStore.setState({ tabs: [tab] });
		const scroller = await mountTranscript(TAIL, runtime);
		renders.mockClear();
		for (let i = 0; i < 100; i++)
			await act(async () => useTabsStore.setState({ tabs: [{ ...tab, title: `title ${i}` }] }));
		expect(renders.mock.calls.length).toBe(0);
		await act(async () => useTabsStore.setState({ tabs: [{ ...tab, resuming: true }] }));
		expect(renders).toHaveBeenCalled();
		expect(scroller.querySelector("[data-resuming]")).not.toBeNull();
	});

	it("lets the pending row switch from retry to compaction without rendering the list", async () => {
		const renders = await countRenders();
		useSessionStore.setState({
			retryInfo: { attempt: 1, maxAttempts: 2, delayMs: 0, errorMessage: "offline", startedAt: 0 },
		});
		const scroller = await mountTranscript();
		const row = scroller.querySelector('[data-transcript-kind="pending"]');
		expect(row?.textContent).toContain("offline");
		renders.mockClear();
		await act(async () =>
			useSessionStore.setState({
				retryInfo: null,
				compactionInfo: { reason: "manual", action: "compact", startedAt: Date.now() },
			}),
		);
		expect(row?.querySelector("[data-compaction-status]")).toBeTruthy();
		expect(renders).not.toHaveBeenCalled();
		await act(async () => useSessionStore.setState({ compactionInfo: null }));
		expect(row?.isConnected).toBe(false);
	});
});

async function grow(scroller: HTMLElement) {
	height += 420;
	await fire(scroller, "scroll");
	const canvas = scroller.querySelector(".omp-transcript-canvas");
	if (!canvas) throw new Error("missing canvas");
	await act(async () => {
		for (const notify of resizeTargets.get(canvas) ?? []) notify();
	});
}

describe("following the latest message", () => {
	it("follows delayed hydration, layout growth, viewport shrink and appended rows", async () => {
		const scroller = await mountTranscript([]);
		await act(async () => useMessagesStore.setState({ messages: historyRows }));
		await paint();
		expect(scroller.scrollTop).toBe(height - viewport);
		await grow(scroller);
		expect(scroller.scrollTop).toBe(height - viewport);
		viewport -= 150;
		await act(async () => {
			for (const notify of resizeTargets.get(scroller) ?? []) notify();
		});
		expect(scroller.scrollTop).toBe(height - viewport);
		height += 250;
		await act(async () => useMessagesStore.setState({ messages: [...historyRows, ...TAIL] }));
		await paint();
		expect(scroller.scrollTop).toBe(height - viewport);
	});

	/** The elements of the three newest messages: a user's row is keyed by its time. */
	const lastRows = (scroller: HTMLElement) =>
		historyRows
			.slice(-3)
			.map(row => scroller.querySelector<HTMLElement>(`[data-row-key="message-user-${row.timestamp}"]`));

	it("shows the end of a session's first rows in the commit that brings them, before any frame", async () => {
		const scroller = await mountTranscript([]);
		await act(async () => useMessagesStore.setState({ messages: historyRows }));
		expect(scroller.scrollTop).toBe(height - viewport);
		for (const row of lastRows(scroller)) expect(row).not.toBeNull();
	});

	it("keeps the rows on screen mounted while the whole page replaces the stored rows it ends with", async () => {
		const scroller = await mountTranscript(historyRows.slice(40));
		const shown = lastRows(scroller);
		expect(shown.every(row => row?.isConnected)).toBe(true);
		height += 4000;
		await act(async () => useMessagesStore.setState({ messages: historyRows }));
		// Before any frame: the view already stands at the end again, over the same elements.
		expect(scroller.scrollTop).toBe(height - viewport);
		expect(lastRows(scroller).every((row, i) => row === shown[i])).toBe(true);
		await paint();
		expect(lastRows(scroller).every((row, i) => row === shown[i])).toBe(true);
	});

	it.each(["state", "status"])("keeps the reader's place on a provider continuation (%s first)", async first => {
		const runtime: SessionRuntime = { tabId: "home", command, stores: new Map() };
		const tab = {
			id: runtime.tabId,
			cwd: "/work",
			kind: "agent",
			status: "running",
			unreadDone: false,
			backend: { kind: "provider_cli", provider: "antigravity" },
		} as const;
		useTabsStore.setState({ tabs: [{ ...tab, sessionId: "full" }] });
		useSessionStore.setState({ sessionId: "full" });
		const scroller = await mountTranscript(historyRows, runtime);
		await fire(scroller, "wheel", { deltaY: -120 });
		await scrollTo(scroller, 1600);
		const shown = scroller.querySelector("[data-row-key]");
		expect(shown).not.toBeNull();
		const state = () => useSessionStore.setState({ sessionId: "next", isStreaming: true });
		const status = () => useTabsStore.setState({ tabs: [{ ...tab, sessionId: "next", continuedFromId: "full" }] });
		for (const deliver of first === "state" ? [state, status] : [status, state]) {
			await act(async () => deliver());
			await paint();
			expect(shown?.isConnected).toBe(true);
			expect(scroller.scrollTop).toBe(1600);
		}
		await act(async () => {
			useTabsStore.setState({ tabs: [{ ...tab, sessionId: "unrelated" }] });
			useSessionStore.setState({ sessionId: "unrelated" });
		});
		expect(scroller.isConnected).toBe(false);
	});

	it.each([true, false])("restores the tab after many new rows with pinned=%s", async pinned => {
		const scroller = await mountTranscript(historyRows.slice(0, 40));
		if (!pinned) {
			await fire(scroller, "wheel", { deltaY: -120 });
			await scrollTo(scroller, 750);
		}
		const other: SessionRuntime = { tabId: "other", command, stores: new Map() };
		const messages = createMessagesStore();
		messages.setState({ messages: TAIL });
		addRuntimeStore(other, "messages", messages);
		addRuntimeStore(other, "session", createSessionStore());
		const delayed = useSessionStore.getState().prepareTranscriptPin();
		const second = await showTab(other);
		expect(second.scrollTop).toBe(height - viewport);
		expect(useSessionStore.getState().transcriptView?.pinned).toBe(pinned);
		useMessagesStore.setState({ messages: historyRows });
		height += 3000;
		const back = await showTab(null);
		await act(async () => delayed());
		expect(back.scrollTop).toBe(pinned ? height - viewport : 750);
		await grow(back);
		expect(back.scrollTop).toBe(pinned ? height - viewport : 750);
	});

	it.each([
		["wheel", { deltaY: -120 }, ""],
		["keydown", { key: "PageUp" }, ""],
		["pointerdown", { clientX: 399 }, "pointerup"],
		["touchmove", {}, "touchend"],
	] as const)("respects %s until the reader scrolls back down", async (type, init, end) => {
		const scroller = await mountTranscript(historyRows);
		await fire(scroller, type, init);
		await scrollTo(scroller, 3200);
		if (end) await fire(scroller, end);
		await grow(scroller);
		expect(scroller.scrollTop).toBe(3200);
		await fire(scroller, "wheel", { deltaY: 2000 });
		await scrollTo(scroller, height - viewport);
		await grow(scroller);
		// TanStack defers a write during touch momentum until overflow is restored.
		await paint();
		expect(scroller.scrollTop).toBe(height - viewport);
	});

	it("rejoins when a downward touch fling reaches the end after release", async () => {
		const scroller = await mountTranscript(historyRows);
		await fire(scroller, "wheel", { deltaY: -120 });
		await scrollTo(scroller, 2000);
		await fire(scroller, "touchmove");
		await fire(scroller, "pointercancel", { pointerType: "touch" });
		await scrollTo(scroller, 3000);
		await fire(scroller, "touchend");
		await scrollTo(scroller, height - viewport);
		await grow(scroller);
		await paint();
		expect(scroller.scrollTop).toBe(height - viewport);
	});

	it("keeps a short upward drag even within live-edge slack", async () => {
		const scroller = await mountTranscript(historyRows);
		await fire(scroller, "pointerdown", { clientX: 399 });
		await scrollTo(scroller, 4390);
		await fire(scroller, "pointerup");
		await grow(scroller);
		expect(scroller.scrollTop).toBe(4390);
	});

	it("reclaims the tail on send even after a wheel up", async () => {
		const scroller = await mountTranscript(historyRows);
		await fire(scroller, "wheel", { deltaY: -120 });
		await scrollTo(scroller, 1600);
		const accepted = useSessionStore.getState().prepareTranscriptPin();
		await act(async () => accepted());
		expect(scroller.scrollTop).toBe(height - viewport);
		const delayed = useSessionStore.getState().prepareTranscriptPin();
		await fire(scroller, "wheel", { deltaY: -120 });
		await scrollTo(scroller, 1600);
		await act(async () => delayed());
		await grow(scroller);
		expect(scroller.scrollTop).toBe(1600);
		const resend = useSessionStore.getState().prepareTranscriptPin();
		await act(async () => resend());
		expect(scroller.scrollTop).toBe(height - viewport);
		await grow(scroller);
		expect(scroller.scrollTop).toBe(height - viewport);
	});
});
