/**
 * A session picked in the sidebar that no tab held stayed invisible until main answered the open, seconds on a busy
 * computer: no selection, no rows, then everything at once (#1009). Its tab now shows in the frame of the pick, under
 * the id main then takes, and goes again when the open fails or the person closes it. A tab also keeps its rows when
 * main only gives the same conversation another name.
 */
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { IpcSpawnTabPayload, IpcSpawnTabResult, IpcTabInfo, IpcTabStatusPayload } from "../../shared/ipc-types";
import type { AgentMessage, RpcCommand } from "../../shared/rpc-types";
import { installTranscriptSeeding } from "../hooks/session-hydration";
import { resetSnapshotsForTest } from "../lib/snapshot-cache";
import { resetStoredTailsForTest } from "../lib/stored-tail";
import type { ComposerStore } from "./composer";
import type { MessagesStore } from "./messages";
import { focusedSessionRuntime, sessionRuntime, sessionRuntimeStore } from "./session-runtime-context";
import { ensureTabRuntime } from "./tab-runtime";
import { isTabClosed, type SessionTab, useTabsStore } from "./tabs";
import { useToastStore } from "./toast";

const row = (text: string): AgentMessage => ({
	role: "user",
	content: [{ type: "text", text }],
	timestamp: 1,
});

let list: IpcTabInfo[] = [];
let answers: Array<PromiseWithResolvers<IpcSpawnTabResult | null>> = [];
let spawn: Mock<(payload: IpcSpawnTabPayload) => Promise<IpcSpawnTabResult | null>>;
let openBotChat: Mock<(...args: unknown[]) => Promise<IpcSpawnTabResult | null>>;
const setActive = vi.fn(async (_id: string) => true);
const close = vi.fn(async (_id: string) => true);
const reorder = vi.fn(async (_ids: string[]) => true);
const openInNewWindow = vi.fn(async () => true);
/** The names the host gives the rows it read; the one asked for unless a test says so. */
let names: string[] | undefined;
let uninstall = () => {};

const state = () => useTabsStore.getState();
const active = () => state().tabs.find(tab => tab.id === state().activeTabId) as SessionTab;
const ids = () => state().tabs.map(tab => tab.id);
const rows = (id: string) =>
	sessionRuntimeStore<MessagesStore>(id, "messages")
		?.getState()
		.messages.map(message => (message.content as { text: string }[])[0]?.text);
const composer = (id: string) => sessionRuntimeStore<ComposerStore>(id, "composer")?.getState() as ComposerStore;
const open = (sessionPath: string, args: object = {}) => state().openTab({ cwd: "/p", sessionPath, ...args });
const push = (tabId: string, patch: Partial<IpcTabStatusPayload> = {}) =>
	state().applyTabStatus({ tabId, cwd: "/p", status: "starting", kind: "agent", ...patch });
async function settle(): Promise<void> {
	for (let i = 0; i < 60; i++) await Promise.resolve();
}

beforeEach(() => {
	list = [{ tabId: "home", cwd: "/p", status: "ready", kind: "agent", active: true }];
	answers = [];
	names = undefined;
	const answer = () => {
		const next = Promise.withResolvers<IpcSpawnTabResult | null>();
		answers.push(next);
		return next.promise;
	};
	spawn = vi.fn(answer);
	openBotChat = vi.fn(answer);
	for (const mock of [setActive, close, reorder, openInNewWindow]) mock.mockClear();
	resetSnapshotsForTest();
	resetStoredTailsForTest();
	const commandForTab = async (_tabId: string, command: RpcCommand) => ({
		type: "response",
		command: command.type,
		success: command.type !== "get_transcript_page",
		data: command.type === "get_state" ? { sessionId: "sid", isStreaming: false, todoPhases: [] } : {},
		error: "not read here",
	});
	vi.stubGlobal("window", {
		omp: {
			tabs: { list: async () => list, spawn, openBotChat, close, setActive, setView: async () => true, reorder },
			sessions: {
				openInNewWindow,
				tail: async (path: string) => ({ sessionPaths: names ?? [path], messages: [row(`rows of ${path}`)] }),
			},
			rpc: { command: async () => ({ success: true }), commandForTab, liveStop: async () => ({ success: true }) },
		},
	});
	state().reset();
	useToastStore.setState({ toasts: [] });
	useTabsStore.setState({
		tabs: [{ id: "home", cwd: "/p", status: "ready", kind: "agent", unreadDone: false }],
		activeTabId: "home",
		listed: true,
	});
	ensureTabRuntime("home");
	uninstall = installTranscriptSeeding();
});

afterEach(() => {
	uninstall();
	state().reset();
	resetSnapshotsForTest();
	resetStoredTailsForTest();
	vi.unstubAllGlobals();
});

describe("a session no tab holds", () => {
	it("is on screen in the same task as the pick, its stored rows as soon as they are read, and main takes the id", async () => {
		const opened = open("/s/a.jsonl");
		// Nothing was awaited yet: this is the frame of the click.
		const shown = active();
		expect(shown).toMatchObject({ sessionPath: "/s/a.jsonl", status: "starting", opening: true });
		expect(shown.id).toMatch(/^[0-9a-f]{16}$/);
		expect(focusedSessionRuntime()?.tabId).toBe(shown.id);
		expect(spawn).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ tabId: shown.id }));
		await settle();
		expect(rows(shown.id)).toEqual(["rows of /s/a.jsonl"]);
		// Main does not know the tab: it is neither routed nor part of an order.
		expect(setActive).not.toHaveBeenCalled();

		const runtime = sessionRuntime(shown.id);
		push(shown.id, { sessionPath: "/s/a.jsonl" });
		expect(active()).toMatchObject({ id: shown.id });
		expect(active().ghost).toBeUndefined();
		answers[0]?.resolve({ tabId: shown.id, cwd: "/p" });
		expect(await opened).toBe(shown.id);
		// The same tab all along: nothing on screen was built anew.
		expect(sessionRuntime(shown.id)).toBe(runtime);
		expect(rows(shown.id)).toEqual(["rows of /s/a.jsonl"]);
		expect(ids()).toEqual(["home", shown.id]);
		expect(setActive.mock.calls).toEqual([[shown.id]]);
	});

	it("becomes real by the answer alone, before any status", async () => {
		const opened = open("/s/a.jsonl");
		const { id } = active();
		answers[0]?.resolve({ tabId: id, cwd: "/real" });
		expect(await opened).toBe(id);
		expect(active()).toMatchObject({ id, cwd: "/real", stripVisible: true, pendingSessionPath: "/s/a.jsonl" });
		expect(active().opening ?? active().ghost).toBeUndefined();
	});

	it("moves to the id an older host answers with, with what was typed meanwhile", async () => {
		const opened = open("/s/a.jsonl");
		const picture = active().id;
		composer(picture).setDraft("typed while it opened");
		push("tab-7", { sessionPath: "/s/a.jsonl" });
		answers[0]?.resolve({ tabId: "tab-7", cwd: "/p" });
		expect(await opened).toBe("tab-7");
		expect(ids()).toEqual(["home", "tab-7"]);
		expect(state().activeTabId).toBe("tab-7");
		expect(focusedSessionRuntime()?.tabId).toBe("tab-7");
		expect(composer("tab-7").draft).toBe("typed while it opened");
		expect(sessionRuntime(picture)).toBeNull();
	});

	it("gives way to the tab that already holds it", async () => {
		useTabsStore.setState(now => ({
			tabs: [...now.tabs, { id: "owner", cwd: "/p", status: "ready", kind: "agent", unreadDone: false }],
		}));
		const opened = open("momo-journal:codex:1");
		composer(active().id).setDraft("hello");
		answers[0]?.resolve({ tabId: null, ownerTabId: "owner" });
		expect(await opened).toBe("owner");
		expect(ids()).toEqual(["home", "owner"]);
		expect(state().activeTabId).toBe("owner");
		expect(composer("owner").draft).toBe("hello");
	});

	it.each([
		["main fails", () => answers[0]?.reject(new Error("no core"))],
		["main opens nothing", () => answers[0]?.resolve(null)],
		["another window holds it", () => answers[0]?.resolve({ tabId: null, ownerTabId: "elsewhere" })],
	])("goes back to the tab the person came from when %s", async (_why, answer) => {
		const opened = open("/s/a.jsonl");
		const picture = active().id;
		composer(picture).setDraft("not lost");
		answer();
		await opened;
		expect(ids()).toEqual(["home"]);
		expect(state().activeTabId).toBe("home");
		expect(sessionRuntime(picture)).toBeNull();
		// A frame of it that comes late makes no tab.
		push(picture);
		expect(ids()).toEqual(["home"]);
		// What was typed waits for the next try.
		void open("/s/a.jsonl");
		expect(composer(active().id).draft).toBe("not lost");
	});

	it("opens once however often it is picked, and the last of several picks stays on screen", async () => {
		const first = open("/s/a.jsonl");
		const a = active().id;
		const again = open("/s/a.jsonl");
		expect(spawn).toHaveBeenCalledTimes(1);
		const second = open("/s/b.jsonl");
		const b = active().id;
		expect(ids()).toEqual(["home", a, b]);
		// The answers come in any order.
		answers[1]?.resolve({ tabId: b, cwd: "/p" });
		expect(await second).toBe(b);
		answers[0]?.resolve({ tabId: a, cwd: "/p" });
		expect(await Promise.all([first, again])).toEqual([a, a]);
		expect(state().activeTabId).toBe(b);
		expect(setActive.mock.calls).toEqual([[b]]);
		await settle();
		expect([rows(a), rows(b)]).toEqual([["rows of /s/a.jsonl"], ["rows of /s/b.jsonl"]]);
	});

	it("can be left and come back to while it opens", async () => {
		const opened = open("/s/a.jsonl");
		const { id } = active();
		await state().switchTab("home");
		expect(state().activeTabId).toBe("home");
		await state().switchTab(id);
		expect(state().activeTabId).toBe(id);
		expect(setActive.mock.calls).toEqual([["home"]]);
		answers[0]?.resolve({ tabId: id, cwd: "/p" });
		await opened;
		expect(setActive.mock.calls).toEqual([["home"], [id]]);
	});

	it("closes at once when the person closes it, and main closes what it opened", async () => {
		const opened = open("/s/a.jsonl");
		const { id } = active();
		await state().closeTab(id);
		expect(ids()).toEqual(["home"]);
		expect(state().activeTabId).toBe("home");
		answers[0]?.resolve({ tabId: id, cwd: "/p" });
		expect(await opened).toBeNull();
		expect(close).toHaveBeenCalledExactlyOnceWith(id);
		expect(isTabClosed(id)).toBe(true);
		expect(ids()).toEqual(["home"]);
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("outlives a tab list read before main has it, a page's resync included", async () => {
		void open("/s/a.jsonl");
		const { id } = active();
		await settle();
		await state().reconcileTabs();
		await state().reconcileTabs({ resync: true });
		expect(ids()).toEqual(["home", id]);
		expect(state().activeTabId).toBe(id);
		expect(rows(id)).toEqual(["rows of /s/a.jsonl"]);
	});

	it("shows a bot's home chat it is expected to lead to, and drops those rows when it led elsewhere", async () => {
		const home = { cwd: "/bot", localBot: "b", botHome: { id: "b", rotate: false }, expects: "/bot/home.jsonl" };
		const opened = state().openTab(home);
		const { id } = active();
		expect(active().sessionPath).toBe("/bot/home.jsonl");
		expect(openBotChat).toHaveBeenCalledExactlyOnceWith("b", null, "home", id);
		await settle();
		expect(rows(id)).toEqual(["rows of /bot/home.jsonl"]);
		answers[0]?.resolve({ tabId: id, cwd: "/bot", sessionPath: "/bot/new.jsonl" });
		expect(await opened).toBe(id);
		expect(active().sessionPath).toBe("/bot/new.jsonl");
		expect(rows(id)).not.toContain("rows of /bot/home.jsonl");
	});
});

describe("the same conversation under another name", () => {
	const ref = "momo-journal:codex:11111111-1111-4111-8111-111111111111";
	async function shown(sessionPath: string) {
		void open(sessionPath);
		await settle();
		const { id } = active();
		return { id, runtime: sessionRuntime(id), rows: rows(id) };
	}

	it("keeps the rows when main names a tab opened by its catalog reference", async () => {
		names = [ref, "thread-1"];
		const tab = await shown(ref);
		push(tab.id, { sessionId: "thread-1", sessionPath: "thread-1" });
		expect(sessionRuntime(tab.id)).toBe(tab.runtime);
		expect(rows(tab.id)).toEqual(tab.rows);
		// The row the person picked goes by the reference until the next list: it still finds the tab.
		void open(ref);
		expect(ids()).toEqual(["home", tab.id]);
	});

	it("drops them when the reference led on to another conversation", async () => {
		names = [ref];
		const tab = await shown(ref);
		push(tab.id, { sessionId: "thread-2", sessionPath: "thread-2" });
		expect(sessionRuntime(tab.id)).not.toBe(tab.runtime);
		expect(rows(tab.id)).toEqual([]);
	});

	it("keeps the rows and the draft when a new CLI conversation gets its real id", () => {
		push("home", { status: "running", sessionId: "momo-pending-1", sessionPath: "momo-pending-1" });
		const runtime = sessionRuntime("home");
		sessionRuntimeStore<MessagesStore>("home", "messages")?.setState({ messages: [row("first prompt")] });
		composer("home").setDraft("next");
		push("home", {
			status: "running",
			sessionId: "real-1",
			sessionPath: "real-1",
			previousPendingId: "momo-pending-1",
		});
		expect(sessionRuntime("home")).toBe(runtime);
		expect(rows("home")).toEqual(["first prompt"]);
		expect(composer("home").draft).toBe("next");
		// Another conversation is one, whatever provisional id it had.
		push("home", {
			status: "running",
			sessionId: "real-2",
			sessionPath: "real-2",
			previousPendingId: "momo-pending-9",
		});
		expect(sessionRuntime("home")).not.toBe(runtime);
	});

	it("keeps the rows while the core lets the file go, but not for another account's new file", () => {
		push("home", { sessionId: "s", sessionPath: "/s/a.jsonl", accountId: "one" });
		const runtime = sessionRuntime("home");
		push("home", { sessionId: "s", sessionPath: null, accountId: "one" });
		push("home", { sessionId: "s", sessionPath: "/s/a.jsonl", accountId: "one" });
		expect(sessionRuntime("home")).toBe(runtime);
		push("home", { sessionId: "s", sessionPath: null, accountId: "two" });
		expect(sessionRuntime("home")).not.toBe(runtime);
	});
});
