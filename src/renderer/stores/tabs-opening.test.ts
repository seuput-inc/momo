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
import { writeTranscriptSnapshot } from "../lib/transcript-snapshot";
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
		const home = {
			cwd: "/bot",
			localBot: "b",
			botHome: { id: "b", rotate: false },
			expects: "/bot/home.jsonl",
		} as const;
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

describe("the person's newest pick", () => {
	const real = (tabId: string, patch: Partial<IpcTabInfo> = {}): IpcTabInfo => ({
		tabId,
		cwd: "/p",
		status: "starting",
		kind: "agent",
		...patch,
	});
	const layout = { axis: "columns", ratio: 0.5, first: { tabId: "home" }, second: { tabId: "side" } } as const;

	it("stays on screen when a list already holds its real tab and still names the one before it", async () => {
		const first = open("/s/a.jsonl");
		const a = active().id;
		answers[0]?.resolve({ tabId: a, cwd: "/p" });
		await first;
		void open("/s/b.jsonl");
		const b = active().id;
		list = [real("home"), real(a, { active: true, visible: true }), real(b, { sessionPath: "/s/b.jsonl" })];
		await state().reconcileTabs();
		expect(state().activeTabId).toBe(b);
		expect(active().opening).toBeUndefined();
		// The tab is real now, and main's next list may still be from before it was routed.
		await state().reconcileTabs();
		expect(state().activeTabId).toBe(b);
	});

	it("keeps its own layout over a list asked before main heard of it, and takes main's afterwards", async () => {
		useTabsStore.setState(now => ({
			tabs: [
				...now.tabs,
				...["side", "next"].map(
					(id): SessionTab => ({ id, cwd: "/p", status: "ready", kind: "agent", unreadDone: false }),
				),
			],
		}));
		const seen = { visible: true, split: layout };
		list = [real("home", { active: true, ...seen }), real("side", { visible: true }), real("next")];
		const asked = Promise.withResolvers<IpcTabInfo[]>();
		vi.spyOn(window.omp.tabs, "list").mockReturnValueOnce(asked.promise);
		const reading = state().reconcileTabs();
		await state().switchTab("next");
		asked.resolve(list);
		await reading;
		expect(state()).toMatchObject({ activeTabId: "next", split: null });
		// Asked with nothing on its way, main's layout is the one that holds.
		await state().reconcileTabs();
		expect(state().split).toMatchObject(layout);
	});

	it("keeps the panes it closed, moved or resized over a list asked before main heard of it", async () => {
		const seen = { visible: true, split: layout };
		const both = [real("home", { active: true, ...seen }), real("side", { visible: true })];
		const pane = (id: string): SessionTab => ({ id, cwd: "/p", status: "ready", kind: "agent", unreadDone: false });
		const moved = { axis: "rows", first: { tabId: "side" }, second: { tabId: "home" } };
		for (const [change, split] of [
			[() => state().removePane("side"), null],
			[() => state().movePane("home", "side", "bottom"), moved],
			[async () => state().setSplitRatio(0.7), { ...layout, ratio: 0.7 }],
		] as const) {
			useTabsStore.setState({ tabs: ["home", "side"].map(pane), activeTabId: "home", split: layout });
			list = both;
			// Main's answer to an earlier route: it knows the split on screen.
			await state().reconcileTabs();
			const asked = Promise.withResolvers<IpcTabInfo[]>();
			vi.spyOn(window.omp.tabs, "list").mockReturnValueOnce(asked.promise);
			const reading = state().reconcileTabs();
			await change();
			asked.resolve(both);
			await reading;
			expect(state().activeTabId).toBe("home");
			if (split) expect(state().split).toMatchObject(split);
			else expect(state().split).toBeNull();
		}
	});

	it("takes main's panes back when main refused the change", async () => {
		useTabsStore.setState(now => ({
			tabs: [...now.tabs, { id: "side", cwd: "/p", status: "ready", kind: "agent", unreadDone: false }],
			split: layout,
		}));
		list = [real("home", { active: true, visible: true, split: layout }), real("side", { visible: true })];
		await state().reconcileTabs();
		setActive.mockResolvedValueOnce(false);
		const setView = vi.spyOn(window.omp.tabs, "setView").mockResolvedValueOnce(false);
		await state().removePane("side");
		expect(state().split).toMatchObject(layout);

		setView.mockResolvedValueOnce(false);
		await state().movePane("home", "side", "bottom");
		expect(state().split).toEqual(layout);

		vi.useFakeTimers();
		try {
			setView.mockResolvedValueOnce(false);
			state().setSplitRatio(0.7);
			expect(state().split?.ratio).toBe(0.7);
			await vi.advanceTimersByTimeAsync(300);
			expect(state().split).toEqual(layout);
		} finally {
			vi.useRealTimers();
		}
	});

	it("shows the tab alone again when main refused its first view pane, and asks for that pane no more", async () => {
		list = [real("home", { active: true, visible: true })];
		await state().reconcileTabs();
		const setView = vi.spyOn(window.omp.tabs, "setView").mockResolvedValueOnce(false);
		await state().openPaneView("files", "right");
		expect(setView).toHaveBeenCalledTimes(1);
		expect(setView.mock.calls[0]?.[2]).toBeDefined();
		expect(state()).toMatchObject({ activeTabId: "home", split: null });
	});

	it("is not left for a start tab when the last real tab goes on the host while it opens", async () => {
		const opened = open("/s/b.jsonl");
		const b = active().id;
		await state().applyTabList([], ["home"]);
		expect(state().activeTabId).toBe(b);
		expect(ids()).toEqual([b]);
		// The session on its way in is the window's tab: nothing else was asked for.
		expect(spawn).toHaveBeenCalledTimes(1);
		list = [];
		answers[0]?.resolve({ tabId: b, cwd: "/p" });
		expect(await opened).toBe(b);
		expect(state().activeTabId).toBe(b);
	});

	it("gives way to a start tab after all when it does not open and nothing else is left", async () => {
		const opened = open("/s/b.jsonl");
		await state().applyTabList([], ["home"]);
		list = [];
		answers[0]?.resolve(null);
		await settle();
		answers[1]?.resolve({ tabId: "start", cwd: "/p" });
		expect(await opened).toBeNull();
		expect(state().activeTabId).toBe("start");
		expect(ids()).toEqual(["start"]);
	});

	it("is not left for the start tab either when it is made while that one opens", async () => {
		const applied = state().applyTabList([], ["home"]);
		await settle();
		expect(spawn).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ placeholder: true }));
		void open("/s/b.jsonl");
		const b = active().id;
		list = [];
		answers[0]?.resolve({ tabId: "start", cwd: "/p" });
		await applied;
		expect(state().activeTabId).toBe(b);
		expect(ids()).toEqual([b, "start"]);
	});

	it("is not left for the owner's tab of an older pick a host refused, which takes the closed one's chip", async () => {
		const first = open("/s/a.jsonl");
		const a = active().id;
		answers[0]?.resolve({ tabId: a, cwd: "/p" });
		await first;
		void open("/s/b.jsonl");
		const b = active().id;
		list = [real("home"), real("owner", { shared: true, sessionPath: "/s/a.jsonl" })];
		await state().applyTabList(list, [a], { tabId: "owner" });
		expect(state().activeTabId).toBe(b);
		expect(ids()).toEqual(["home", b, "owner"]);
		expect(state().tabs.find(tab => tab.id === "owner")?.stripVisible).toBe(true);
	});

	it("is not left either when it is made while the owner's tab is read", async () => {
		const first = open("/s/a.jsonl");
		const a = active().id;
		list = [real("home"), real("owner", { shared: true, sessionPath: "/s/a.jsonl" })];
		const asked = Promise.withResolvers<IpcTabInfo[]>();
		vi.spyOn(window.omp.tabs, "list").mockReturnValueOnce(asked.promise).mockReturnValueOnce(asked.promise);
		const applied = state().applyTabList(list, [a], { tabId: "owner" });
		await settle();
		void open("/s/b.jsonl");
		const b = active().id;
		asked.resolve(list);
		await applied;
		expect(state().activeTabId).toBe(b);
		answers[0]?.resolve({ tabId: a, cwd: "/p" });
		await first;
		expect(state().activeTabId).toBe(b);
	});

	it("goes to the owner's tab when the refused pick is the one on screen", async () => {
		const first = open("/s/a.jsonl");
		const a = active().id;
		answers[0]?.resolve({ tabId: a, cwd: "/p" });
		await first;
		list = [real("home"), real("owner", { shared: true, sessionPath: "/s/a.jsonl" })];
		await state().applyTabList(list, [a], { tabId: "owner" });
		expect(state().activeTabId).toBe("owner");

		// An older host opened it under an id of its own, which this window never listed.
		void open("/s/c.jsonl");
		list = [...list, real("other", { shared: true, sessionPath: "/s/c.jsonl" })];
		await state().applyTabList(list, ["host-id"], { tabId: "other" });
		expect(state().activeTabId).toBe("other");
	});
});

describe("an open called off that led to another window's tab", () => {
	const owner = { tabId: "owner", cwd: "/p", status: "ready", kind: "agent", shared: true } as const;
	beforeEach(() => {
		list = [...list, { ...owner, sessionPath: "/s/a.jsonl" }];
	});

	it("lets go of the view it made, and of no other", async () => {
		for (const [joined, closed] of [
			[true, [["owner"]]],
			[undefined, []],
		] as const) {
			close.mockClear();
			const opened = open("/s/a.jsonl");
			await state().closeTab(active().id);
			answers.at(-1)?.resolve({ tabId: "owner", attached: true, ...(joined ? { joined } : {}) });
			expect(await opened).toBeNull();
			expect(close.mock.calls).toEqual(closed);
			expect(state().activeTabId).toBe("home");
		}
	});

	it("lets go of it when it is called off while the tab is read in", async () => {
		const opened = open("/s/a.jsonl");
		const { id } = active();
		const asked = Promise.withResolvers<IpcTabInfo[]>();
		vi.spyOn(window.omp.tabs, "list").mockReturnValueOnce(asked.promise);
		answers[0]?.resolve({ tabId: "owner", attached: true, joined: true });
		await settle();
		await state().closeTab(id);
		asked.resolve(list);
		expect(await opened).toBeNull();
		expect(close).toHaveBeenCalledExactlyOnceWith("owner");
		expect(ids()).toEqual(["home"]);
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("lets go of the view a refused host's push made for it", async () => {
		void open("/s/a.jsonl");
		const { id } = active();
		await state().closeTab(id);
		// The view comes in a plain list first, as any tab of the window does; one it had before is not the open's to end.
		await state().applyTabList(list);
		expect(ids()).toEqual(["home", "owner"]);
		await state().applyTabList(list, [id], { tabId: "owner" });
		expect(close).not.toHaveBeenCalled();
		expect(ids()).toEqual(["home", "owner"]);
		await state().applyTabList(list, [id], { tabId: "owner", joined: true });
		expect(close).toHaveBeenCalledExactlyOnceWith("owner");
		expect(state().activeTabId).toBe("home");
		expect(ids()).toEqual(["home"]);
	});

	it("keeps the view when the host closed the tab first and nobody called it off", async () => {
		const joined = { tabId: "owner", joined: true } as const;
		for (const next of [undefined, "side"]) {
			const side: SessionTab = { id: "side", cwd: "/p", status: "ready", kind: "agent", unreadDone: false };
			useTabsStore.setState(now => ({
				tabs: [...now.tabs.filter(tab => tab.id === "home"), side],
				activeTabId: "home",
			}));
			const opened = open("/s/a.jsonl");
			const { id } = active();
			// Main refused it by now: its route finds it gone before the list that says why.
			list = list.filter(info => info.tabId !== "owner");
			setActive.mockResolvedValueOnce(false);
			answers.at(-1)?.resolve({ tabId: id, cwd: "/p" });
			expect(await opened).toBeNull();
			expect(ids()).not.toContain(id);
			if (next) await state().switchTab(next);
			list = [...list, { ...owner, sessionPath: "/s/a.jsonl" }];
			await state().applyTabList(list);
			await state().applyTabList(list, [id], joined);
			expect(close).not.toHaveBeenCalled();
			// The window goes there only while the person did not go on to another tab; its chip stays either way.
			expect(state().activeTabId).toBe(next ?? "owner");
			expect(state().tabs.find(tab => tab.id === "owner")?.stripVisible).toBe(true);
		}
	});

	it("is through before the same session is asked for again", async () => {
		void open("/s/a.jsonl");
		await state().closeTab(active().id);
		const again = open("/s/a.jsonl");
		expect(active().opening).toBe(true);
		expect(spawn).toHaveBeenCalledTimes(1);
		answers[0]?.resolve({ tabId: "owner", attached: true, joined: true });
		await settle();
		expect(close).toHaveBeenCalledExactlyOnceWith("owner");
		expect(spawn).toHaveBeenCalledTimes(2);
		answers[1]?.resolve({ tabId: "owner", attached: true, joined: true });
		expect(await again).toBe("owner");
		expect(state().activeTabId).toBe("owner");
		expect(close).toHaveBeenCalledTimes(1);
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

	it("is still told from another one long after its rows were read", async () => {
		names = [ref];
		const tab = await shown(ref);
		// The answer is let go of: other sessions were read since, and its time is over.
		resetStoredTailsForTest();
		push(tab.id, { sessionId: "thread-2", sessionPath: "thread-2" });
		expect(sessionRuntime(tab.id)).not.toBe(tab.runtime);
		expect(rows(tab.id)).toEqual([]);
	});

	it("is told by the read its rows came from, not by a later one of a reference that leads elsewhere by now", async () => {
		names = [ref, "thread-1"];
		const tab = await shown(ref);
		answers[0]?.resolve({ tabId: tab.id, cwd: "/p" });
		await settle();
		await state().switchTab("home");
		// Its answer is let go of meanwhile, and the catalog's reference names another conversation now.
		resetStoredTailsForTest();
		names = [ref, "thread-2"];
		await state().switchTab(tab.id);
		await settle();
		expect(rows(tab.id)).toEqual(tab.rows);
		push(tab.id, { sessionId: "thread-2", sessionPath: "thread-2" });
		expect(sessionRuntime(tab.id)).not.toBe(tab.runtime);
		expect(rows(tab.id)).toEqual([]);
	});

	it("is told by the read also when a snapshot painted the rows", async () => {
		const kept = new Map<string, string>();
		vi.stubGlobal("localStorage", {
			get length() {
				return kept.size;
			},
			key: (at: number) => [...kept.keys()][at] ?? null,
			getItem: (key: string) => kept.get(key) ?? null,
			setItem: (key: string, value: string) => void kept.set(key, value),
			removeItem: (key: string) => void kept.delete(key),
		});
		resetSnapshotsForTest();
		writeTranscriptSnapshot({ sessionPath: ref }, [row("last time's rows")]);
		names = [ref];
		const tab = await shown(ref);
		expect(tab.rows).toEqual(["last time's rows"]);
		resetStoredTailsForTest();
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

	it.each(["status", "list"])(
		"keeps the conversation when Antigravity continues it under a new id (%s)",
		async via => {
			const chat = {
				status: "running",
				backend: { kind: "provider_cli", provider: "antigravity" },
				accountId: "agy",
				botChatId: via === "list" ? "bot" : undefined,
			} as const;
			push("home", { ...chat, sessionId: "full", sessionPath: "full" });
			const runtime = sessionRuntime("home");
			const messages = sessionRuntimeStore<MessagesStore>("home", "messages")!;
			messages.setState({ messages: [row("previous")], historyRead: true, liveMessages: [row("new question")] });
			const continued = { ...chat, sessionId: "next", sessionPath: "next", continuedFromId: "full" };
			if (via === "status") push("home", continued);
			else {
				list = [{ ...list[0], ...continued }];
				await state().reconcileTabs();
			}

			expect(sessionRuntime("home")).toBe(runtime);
			expect(rows("home")).toEqual(["previous"]);
			expect(messages.getState().liveMessages).toEqual([row("new question")]);
			expect(active().sessionId).toBe("next");

			// A fresh conversation on the same backend must still get its own stores.
			push("home", { ...chat, sessionId: "other", sessionPath: "other" });
			expect(sessionRuntime("home")).not.toBe(runtime);
			expect(rows("home")).toEqual([]);
		},
	);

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
