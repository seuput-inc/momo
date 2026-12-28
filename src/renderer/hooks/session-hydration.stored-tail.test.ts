/**
 * A saved session opened while its agent starts showed nothing until that agent answered. Its newest stored rows now
 * paint first (`sessions.tail`), as a guess the live page replaces: never over another session, never over a read
 * transcript, and never as the read itself (#996).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand } from "../../shared/rpc-types";
import { resetSnapshotsForTest } from "../lib/snapshot-cache";
import { resetStoredTailsForTest } from "../lib/stored-tail";
import { dehydrateTab } from "../lib/tab-dehydration";
import { type MessagesStore, showsUnreadRows } from "../stores/messages";
import type { SessionStore } from "../stores/session";
import {
	deleteSessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
	setFocusedSessionRuntime,
} from "../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../stores/tabs";
import type { ToolsStore } from "../stores/tools";
import {
	holdsHydrationBaselineForTest,
	hydrateTabSession,
	installTranscriptSeeding,
	keepRowsForRestart,
	recoverTabSession,
	supersedeTabHydration,
} from "./session-hydration";

const PATH = "/s/saved.jsonl";

/** A stored row carries no entry id; the live page's does. */
function stored(prefix: string): AgentMessage[] {
	return [
		{ role: "user", content: [{ type: "text", text: `${prefix} prompt` }], timestamp: 1_000 },
		{
			role: "assistant",
			content: [{ type: "toolCall", id: "call-1", name: "bash", arguments: { command: "ls" } }],
			timestamp: 1_001,
		},
		{
			role: "toolResult",
			toolCallId: "call-1",
			toolName: "bash",
			isError: false,
			content: [{ type: "text", text: "a" }],
			timestamp: 1_002,
		},
	];
}
const live = stored("saved").map((row, index) => ({ ...row, entryId: `e-${index}` }));

let tail = Promise.withResolvers<AgentMessage[]>();
let page = Promise.withResolvers<void>();
/** Who the host says the rows belong to: the session asked for, unless its reference led to another. */
let names: string[] | undefined;
/** What the live page answers with; an `Error`: the read fails. */
let answered: { messages: AgentMessage[]; version: string; prevCursor?: string } | Error;
let state: { sessionId: string; messageCount?: number } = { sessionId: "sid" };
const readTail = vi.fn(async (path: string, _device?: string, _botId?: string) => {
	const messages = await tail.promise;
	return { sessionPaths: names ?? [path], messages };
});
let uninstall = () => {};

const tab = (patch: Partial<SessionTab> = {}): SessionTab => ({
	id: "t",
	cwd: "/p",
	status: "starting",
	kind: "agent",
	sessionPath: PATH,
	pendingSessionPath: PATH,
	unreadDone: false,
	...patch,
});
const show = (patch: Partial<SessionTab> = {}) => useTabsStore.setState({ tabs: [tab(patch)], activeTabId: "t" });
const messages = () => sessionRuntimeStore<MessagesStore>("t", "messages")!.getState();
const texts = () => messages().messages.map(row => row.entryId ?? (row.content as { text?: string }[])[0]?.text);
async function settle(): Promise<void> {
	for (let i = 0; i < 20; i++) await Promise.resolve();
}

beforeEach(() => {
	tail = Promise.withResolvers();
	page = Promise.withResolvers();
	names = undefined;
	state = { sessionId: "sid" };
	answered = { messages: live, version: "v" };
	readTail.mockReset();
	resetSnapshotsForTest();
	resetStoredTailsForTest();
	const commandForTab = vi.fn(async (_tabId: string, cmd: RpcCommand) => {
		const answer = (data: unknown) => ({ type: "response", command: cmd.type, success: true, data });
		if (cmd.type === "get_state") return answer({ ...state, isStreaming: false, todoPhases: [] });
		if (cmd.type !== "get_transcript_page") return answer({});
		await page.promise;
		if (answered instanceof Error) return { ...answer(undefined), success: false, error: answered.message };
		return answer(answered);
	});
	vi.stubGlobal("window", {
		omp: { sessions: { tail: readTail }, rpc: { command: vi.fn(async () => ({ success: true })), commandForTab } },
	});
	useTabsStore.setState({ tabs: [], activeTabId: null, split: null, rememberedSplits: [] });
	setFocusedSessionRuntime(null);
	uninstall = installTranscriptSeeding();
});

afterEach(() => {
	uninstall();
	deleteSessionRuntime("t");
	resetSnapshotsForTest();
	resetStoredTailsForTest();
	useTabsStore.setState({ tabs: [], activeTabId: null, split: null, rememberedSplits: [] });
	vi.unstubAllGlobals();
});

describe("a saved session's stored rows while its agent starts", () => {
	it("paint before the agent answers, and the live page replaces them", async () => {
		show();
		expect(readTail).toHaveBeenCalledWith(PATH, undefined, undefined);
		tail.resolve(stored("saved"));
		await settle();
		expect(messages().messages).toHaveLength(3);
		expect(messages().restoredAt).not.toBeNull();
		// Only a read says what the session holds: the failure banner and the empty state still depend on it.
		expect(messages().historyRead).toBe(false);
		expect(messages().prevCursor).toBeUndefined();
		expect(sessionRuntimeStore<ToolsStore>("t", "tools")!.getState().finishedTools.get("call-1")?.status).toBe(
			"done",
		);
		const painted = messages().messages;

		show({ status: "ready" });
		page.resolve();
		await hydrateTabSession("t");
		expect(texts()).toEqual(["e-0", "e-1", "e-2"]);
		expect(messages()).toMatchObject({ restoredAt: null, historyRead: true });
		// The rows already on screen are the page's rows: none is drawn again.
		expect(messages().messages.every((row, index) => row === painted[index])).toBe(true);
	});

	it("of a bot's chat are asked for with the bot's name (#1009)", async () => {
		show({ sessionPath: "thread_home", pendingSessionPath: undefined, botChatId: "b1" });
		expect(readTail).toHaveBeenCalledExactlyOnceWith("thread_home", undefined, "b1");
		tail.resolve(stored("home"));
		await settle();
		expect(messages().messages).toHaveLength(3);
		expect(messages().historyRead).toBe(false);
	});

	it.each([
		{ status: "error" as const },
		{ status: "waiting" as const, device: "host" },
		{ status: "ready" as const, needsAccount: true },
	])("reads a blocked Home without waking it or changing its account action ($status)", async patch => {
		const home = { ...patch, sessionPath: "saved_home", pendingSessionPath: undefined, botChatId: "b1" };
		show(home);
		show(home);
		expect(readTail).toHaveBeenCalledExactlyOnceWith(
			"saved_home",
			"device" in patch ? patch.device : undefined,
			"b1",
		);
		tail.resolve(stored("home"));
		await settle();
		expect(messages().messages).toHaveLength(3);
		expect(useTabsStore.getState().tabs).toMatchObject([home]);
		expect(window.omp.rpc.commandForTab).not.toHaveBeenCalled();
		expect(window.omp.rpc.command).not.toHaveBeenCalled();
	});

	it("leaves an ordinary account error alone and asks once when its bot id arrives", async () => {
		const waiting = {
			status: "error" as const,
			needsAccount: true,
			sessionPath: "home",
			pendingSessionPath: undefined,
		};
		show(waiting);
		expect(readTail).not.toHaveBeenCalled();
		const home = { ...waiting, botChatId: "b1" };
		readTail.mockRejectedValueOnce(new Error("unavailable"));
		show(home);
		await settle();
		show(home);
		show({ ...home, status: "waiting" });
		expect(readTail).toHaveBeenCalledExactlyOnceWith("home", undefined, "b1");
		expect(messages().messages).toEqual([]);
	});

	it("retries an unscoped read once under its bot id and ignores another bot's late answer", async () => {
		const scoped = Promise.withResolvers<AgentMessage[]>();
		readTail
			.mockImplementationOnce(async path => ({ sessionPaths: [path], messages: await tail.promise }))
			.mockImplementationOnce(async path => ({ sessionPaths: [path], messages: await scoped.promise }));
		show();
		show({ status: "error", needsAccount: true, botChatId: "b1" });
		show({ status: "error", needsAccount: true, botChatId: "b1" });
		expect(readTail.mock.calls).toEqual([
			[PATH, undefined, undefined],
			[PATH, undefined, "b1"],
		]);
		tail.resolve(stored("unscoped"));
		await settle();
		expect(messages().messages).toEqual([]);
		readTail.mockResolvedValueOnce({ sessionPaths: [PATH], messages: stored("second") });
		show({ status: "error", needsAccount: true, botChatId: "b2" });
		scoped.resolve(stored("first"));
		await settle();
		expect(readTail).toHaveBeenLastCalledWith(PATH, undefined, "b2");
		expect(texts()[0]).toBe("second prompt");
		expect(messages().messages).toHaveLength(3);
	});

	it("drops the delayed stored rows once the same Home has a running turn and reads its live page once", async () => {
		const home = { status: "error" as const, needsAccount: true, botChatId: "b1" };
		show(home);
		expect(readTail).toHaveBeenCalledTimes(1);
		sessionRuntimeStore<SessionStore>("t", "session")!.setState({ isStreaming: true });
		show({ status: "running", botChatId: "b1" });
		tail.resolve(stored("late"));
		await settle();
		expect(messages().messages).toEqual([]);
		expect(sessionRuntimeStore<SessionStore>("t", "session")!.getState().isStreaming).toBe(true);
		show({ status: "ready", botChatId: "b1" });
		page.resolve();
		await hydrateTabSession("t");
		expect(texts()).toEqual(["e-0", "e-1", "e-2"]);
		expect(readTail).toHaveBeenCalledTimes(1);
	});

	it("give way to a page asked before they came", async () => {
		show();
		show({ status: "ready" });
		const hydration = hydrateTabSession("t");
		await settle();
		tail.resolve(stored("older"));
		await settle();
		expect(messages().messages).toHaveLength(3);
		page.resolve();
		await hydration;
		expect(texts()).toEqual(["e-0", "e-1", "e-2"]);
		expect(messages().restoredAt).toBeNull();
	});

	it("never land over a transcript that was read, or that failed to be", async () => {
		show();
		show({ status: "ready" });
		page.resolve();
		await hydrateTabSession("t");
		tail.resolve(stored("late"));
		await settle();
		expect(texts()).toEqual(["e-0", "e-1", "e-2"]);

		sessionRuntimeStore<MessagesStore>("t", "messages")!.setState({ messages: [], pageError: "gone" });
		tail = Promise.withResolvers();
		resetStoredTailsForTest();
		show({ sessionPath: "/s/other.jsonl", pendingSessionPath: undefined });
		tail.resolve(stored("other"));
		await settle();
		expect(messages()).toMatchObject({ messages: [], pageError: "gone" });
	});

	it("never land in a tab that moved to another session or closed", async () => {
		show();
		show({ sessionPath: "/s/other.jsonl", pendingSessionPath: "/s/other.jsonl", status: "ready" });
		tail.resolve(stored("saved"));
		await settle();
		expect(messages().messages).toEqual([]);

		useTabsStore.setState({ tabs: [], activeTabId: null });
		deleteSessionRuntime("t");
		await settle();
		expect(useTabsStore.getState().tabs).toEqual([]);
	});

	it("are read for a waiting tab on screen only, and not for a restart under the reader", async () => {
		useTabsStore.setState({ tabs: [tab(), tab({ id: "front", status: "ready" })], activeTabId: "front" });
		expect(readTail).not.toHaveBeenCalled();
		show({ status: "ready" });
		show({ status: "starting" });
		expect(readTail).not.toHaveBeenCalled();
		// A tab of a paired computer waits a round trip for its route before its own read starts.
		useTabsStore.setState({ tabs: [], activeTabId: null });
		show({ status: "ready", device: "host" });
		expect(readTail).toHaveBeenCalledWith(PATH, "host", undefined);
	});

	it("leave the tab waiting when the host has none", async () => {
		show({ device: "host" });
		expect(readTail).toHaveBeenCalledWith(PATH, "host", undefined);
		tail.reject(new Error("Unknown session method"));
		await settle();
		expect(messages()).toMatchObject({ messages: [], restoredAt: null, pageError: null });
	});

	it("stay a guess when the page fails: the failure shows, and the next read brings the whole transcript", async () => {
		show();
		tail.resolve(stored("saved"));
		await settle();
		show({ status: "ready" });
		answered = new Error("refused");
		page.resolve();
		await hydrateTabSession("t");
		// The last rows stay readable, never as the whole conversation: a failure with Retry, and still owed a read.
		expect(messages()).toMatchObject({ restoredAt: null, pageError: "refused", historyRead: false });
		expect(messages().messages).toHaveLength(3);
		expect(showsUnreadRows(messages())).toBe(true);

		// The page starts inside the seeded rows and names what lies above: the seed never stands in for it.
		answered = { messages: live.slice(1), version: "v", prevCursor: "older" };
		await hydrateTabSession("t");
		expect(texts()).toEqual(["e-1", "e-2"]);
		expect(messages()).toMatchObject({ pageError: null, historyRead: true, prevCursor: "older" });
		expect(showsUnreadRows(messages())).toBe(false);

		// A read transcript whose next read fails keeps its rows without a word, as before.
		answered = new Error("refused");
		await hydrateTabSession("t");
		expect(messages()).toMatchObject({ pageError: null, historyRead: true, prevCursor: "older" });
	});

	it("of the conversation before a model switch never paint in the tab of the one after it", async () => {
		// The sidebar's reference still names journal A; the host resolved the open to B's own id.
		const reference = "momo-journal:codex:a";
		const b = { sessionPath: "native-b", pendingSessionPath: reference };
		names = [reference, "native-a"];
		show(b);
		expect(readTail).toHaveBeenCalledWith(reference, undefined, undefined);
		tail.resolve(stored("a"));
		await settle();
		expect(messages().messages).toEqual([]);

		resetStoredTailsForTest();
		useTabsStore.setState({ tabs: [], activeTabId: null });
		names = ["momo-journal:claude_code:b", "native-b"];
		show(b);
		await settle();
		expect(messages().messages).toHaveLength(3);
	});
});

describe("rows on screen", () => {
	const page200 = (from: number, count: number): AgentMessage[] =>
		Array.from({ length: count }, (_, i) => ({
			role: "user",
			content: [{ type: "text", text: `row ${from + i}` }],
			timestamp: from + i,
			entryId: `r-${from + i}`,
		}));
	/** Every state the pane went through: none of them may be empty (#1009). */
	function watch(): () => number {
		let fewest = messages().messages.length + messages().liveMessages.length;
		const stop = sessionRuntimeStore<MessagesStore>("t", "messages")!.subscribe(state => {
			fewest = Math.min(fewest, state.messages.length + state.liveMessages.length);
		});
		return () => {
			stop();
			return fewest;
		};
	}
	async function read(rows: AgentMessage[], prevCursor?: string): Promise<void> {
		answered = { messages: rows, version: "v", prevCursor };
		page.resolve();
		await hydrateTabSession("t");
	}
	beforeEach(() => {
		state = { sessionId: "sid", messageCount: 3 };
		show({ status: "ready" });
	});

	it("stay through a restart of the agent, the older pages the reader loaded included, until its page replaces them", async () => {
		await read(page200(100, 50), "older");
		const store = sessionRuntimeStore<MessagesStore>("t", "messages")!;
		store.getState().prependPage({ messages: page200(50, 50), prevCursor: "oldest" } as never);
		store.setState({ streamingText: "half a sen" });
		const fewest = watch();
		show({ status: "starting" });
		expect(keepRowsForRestart("t")).toBe(true);
		expect(messages().messages).toHaveLength(100);
		expect(messages().streamingText).toBe("");
		expect(showsUnreadRows(messages())).toBe(true);
		show({ status: "ready" });
		await read(page200(100, 51), "older");
		expect(fewest()).toBe(100);
		expect(texts()).toHaveLength(101);
		expect(messages()).toMatchObject({ restoredAt: null, prevCursor: "oldest", historyRead: true });
	});

	it("are not kept for a tab with no saved session: nothing brings those back", () => {
		useTabsStore.setState({
			tabs: [tab({ status: "starting", sessionPath: undefined, pendingSessionPath: undefined })],
			activeTabId: "t",
		});
		sessionRuntimeStore<MessagesStore>("t", "messages")!.setState({ messages: page200(0, 2) });
		expect(keepRowsForRestart("t")).toBe(false);
	});

	it("outlive an empty page of an agent that has not replayed its journal, and take the next one", async () => {
		vi.useFakeTimers();
		try {
			await read(live);
			keepRowsForRestart("t");
			const fewest = watch();
			state = { sessionId: "sid", messageCount: 0 };
			await read([]);
			expect(texts()).toEqual(["e-0", "e-1", "e-2"]);
			answered = { messages: page200(0, 4), version: "w" };
			await vi.advanceTimersByTimeAsync(600);
			expect(fewest()).toBe(3);
			expect(texts()).toEqual(["r-0", "r-1", "r-2", "r-3"]);
			expect(messages().restoredAt).toBeNull();
		} finally {
			vi.useRealTimers();
		}
	});

	it("of a run that just ended outlive the empty page of a restarted agent", async () => {
		vi.useFakeTimers();
		try {
			sessionRuntimeStore<MessagesStore>("t", "messages")!.setState({ messages: [], liveMessages: live });
			keepRowsForRestart("t");
			const fewest = watch();
			state = { sessionId: "sid", messageCount: 0 };
			await read([]);
			expect(messages().liveMessages).toHaveLength(3);
			answered = { messages: live, version: "w" };
			await vi.advanceTimersByTimeAsync(600);
			expect(fewest()).toBe(3);
			expect(texts()).toEqual(["e-0", "e-1", "e-2"]);
			expect(messages().liveMessages).toEqual([]);
		} finally {
			vi.useRealTimers();
		}
	});

	it("never go for an empty page the session's own count speaks against, however often it comes", async () => {
		await read(page200(100, 50), "older");
		const store = sessionRuntimeStore<MessagesStore>("t", "messages")!;
		store.getState().prependPage({ messages: page200(50, 50), prevCursor: "oldest" } as never);
		const fewest = watch();
		for (const said of [3, 3, 3, undefined, 3]) {
			state = { sessionId: "sid", messageCount: said };
			await read([]);
		}
		expect(fewest()).toBe(100);
		// It reads as the failure it is, and the probe goes on asking.
		expect(messages().pageError).not.toBeNull();
		expect(showsUnreadRows(messages())).toBe(true);
		await read(page200(100, 51), "older");
		expect(texts()).toHaveLength(101);
		expect(messages()).toMatchObject({ restoredAt: null, pageError: null, prevCursor: "oldest" });
	});

	it("go only once three answers in a row say a restarted agent's session is empty", async () => {
		await read(live);
		keepRowsForRestart("t");
		const fewest = watch();
		for (const said of [3, 3, 0, 0, 3, 0, undefined, 0, 0]) {
			state = { sessionId: "sid", messageCount: said };
			await read([]);
		}
		// A page that failed, and another restart, are no answer of this agent either.
		answered = new Error("refused");
		await hydrateTabSession("t");
		state = { sessionId: "sid", messageCount: 0 };
		await read([]);
		await read([]);
		// The same for one the recovery after a dropped link made, which leaves the pane as it is.
		answered = new Error("refused");
		expect(await recoverTabSession("t")).toBe(false);
		await read([]);
		await read([]);
		keepRowsForRestart("t");
		await read([]);
		await read([]);
		expect(fewest()).toBe(3);
		await read([]);
		expect(messages().messages).toEqual([]);
	});

	it("go when the session really is empty: cleared, another one, or empty by both answers after a restart", async () => {
		await read(live);
		state = { sessionId: "sid", messageCount: 0 };
		await read([]);
		expect(messages().messages).toEqual([]);

		await read(live);
		state = { sessionId: "other", messageCount: 2 };
		await read([]);
		expect(messages().messages).toEqual([]);

		state = { sessionId: "other", messageCount: 3 };
		await read(live);
		keepRowsForRestart("t");
		state = { sessionId: "other", messageCount: 0 };
		for (const kept of [3, 3, 0]) {
			await read([]);
			expect(messages().messages).toHaveLength(kept);
		}
	});
});

describe("the rows a read started from", () => {
	const ids = Array.from({ length: 40 }, (_, i) => `hidden-${i}`);
	const held = () =>
		ids.filter(id => {
			const runtime = sessionRuntime(id);
			return runtime !== null && holdsHydrationBaselineForTest(runtime);
		});
	const open = () => {
		page = Promise.withResolvers();
		useTabsStore.setState({
			tabs: [
				tab({ id: "front", status: "ready", sessionPath: "/s/front.jsonl", pendingSessionPath: undefined }),
				...ids.map(id =>
					tab({ id, status: "ready", sessionPath: `/s/${id}.jsonl`, pendingSessionPath: undefined }),
				),
			],
			activeTabId: "front",
		});
	};
	afterEach(() => {
		for (const id of [...ids, "front"]) deleteSessionRuntime(id);
	});

	it("are let go of once it landed or failed, so hidden tabs that gave up their rows hold none", async () => {
		open();
		for (const result of [answered, new Error("refused")]) {
			answered = result;
			page = Promise.withResolvers();
			const reads = ids.map(id => hydrateTabSession(id));
			await settle();
			expect(held()).toHaveLength(ids.length);
			page.resolve();
			await Promise.all(reads);
			expect(held()).toEqual([]);
		}
		for (const id of ids) {
			expect(dehydrateTab(id)).toBe(true);
			expect(sessionRuntimeStore<MessagesStore>(id, "messages")!.getState().messages).toEqual([]);
		}
		expect(held()).toEqual([]);
	});

	it("go with a read that is called off, and an older read never takes a newer one's", async () => {
		open();
		const [first = "", second = ""] = ids;
		const off = hydrateTabSession(first);
		await settle();
		supersedeTabHydration(first);
		expect(held()).toEqual([]);

		const older = page;
		const old = hydrateTabSession(second);
		await settle();
		page = Promise.withResolvers();
		const newer = hydrateTabSession(second);
		await settle();
		older.resolve();
		await Promise.all([off, old]);
		expect(held()).toEqual([second]);
		page.resolve();
		await newer;
		expect(held()).toEqual([]);
	});
});
