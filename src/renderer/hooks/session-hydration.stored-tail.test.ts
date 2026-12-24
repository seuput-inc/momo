/**
 * A saved session opened while its agent starts showed nothing until that agent answered. Its newest stored rows now
 * paint first (`sessions.tail`), as a guess the live page replaces: never over another session, never over a read
 * transcript, and never as the read itself (#996).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand } from "../../shared/rpc-types";
import { resetSnapshotsForTest } from "../lib/snapshot-cache";
import { resetStoredTailsForTest } from "../lib/stored-tail";
import type { MessagesStore } from "../stores/messages";
import { deleteSessionRuntime, sessionRuntimeStore, setFocusedSessionRuntime } from "../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../stores/tabs";
import type { ToolsStore } from "../stores/tools";
import { hydrateTabSession, installTranscriptSeeding, showsOwnSeed } from "./session-hydration";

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
const readTail = vi.fn((_path: string, _device?: string) => tail.promise);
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
	readTail.mockClear();
	resetSnapshotsForTest();
	resetStoredTailsForTest();
	const commandForTab = vi.fn(async (_tabId: string, cmd: RpcCommand) => {
		const answer = (data: unknown) => ({ type: "response", command: cmd.type, success: true, data });
		if (cmd.type === "get_state") return answer({ sessionId: "sid", isStreaming: false, todoPhases: [] });
		if (cmd.type !== "get_transcript_page") return answer({});
		await page.promise;
		return answer({ messages: live, version: "v" });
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
		expect(readTail).toHaveBeenCalledWith(PATH, undefined);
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
		expect(showsOwnSeed("t")).toBe(true);
		const painted = messages().messages;

		show({ status: "ready" });
		page.resolve();
		await hydrateTabSession("t");
		expect(texts()).toEqual(["e-0", "e-1", "e-2"]);
		expect(messages()).toMatchObject({ restoredAt: null, historyRead: true });
		// The rows already on screen are the page's rows: none is drawn again.
		expect(messages().messages.every((row, index) => row === painted[index])).toBe(true);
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
		expect(readTail).toHaveBeenCalledWith(PATH, "host");
	});

	it("leave the tab waiting when the host has none", async () => {
		show({ device: "host" });
		expect(readTail).toHaveBeenCalledWith(PATH, "host");
		tail.reject(new Error("Unknown session method"));
		await settle();
		expect(messages()).toMatchObject({ messages: [], restoredAt: null, pageError: null });
	});
});
