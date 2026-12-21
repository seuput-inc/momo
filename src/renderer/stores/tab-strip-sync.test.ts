/**
 * The top strip follows the sessions that exist: a deleted session's tab leaves it, and one session never has two
 * tabs (opening it again focuses the one there; an extra one closes, or stays hidden while it works).
 */

import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { IpcSpawnTabPayload, IpcTabInfo, SessionInfo } from "../../shared/ipc-types";
import { tabKeepsWorking } from "../lib/tab-close";
import { useSessionStore } from "./session";
import { sessionListFeed } from "./session-list";
import {
	closableDuplicateTabs,
	createVanishedSessionTracker,
	type SessionFeedView,
	sessionFeedView,
	startTabStripSync,
} from "./tab-strip-sync";
import { duplicateSessionTabs, type SessionTab, stripTabsOf, useTabsStore } from "./tabs";

interface MockOmp {
	tabs: {
		list: Mock<() => Promise<IpcTabInfo[]>>;
		spawn: Mock<(payload: IpcSpawnTabPayload) => Promise<{ tabId: string } | null>>;
		close: Mock<(tabId: string) => Promise<boolean>>;
		reorder: Mock<(ids: string[]) => Promise<boolean>>;
		setActive: Mock<(tabId: string) => Promise<boolean>>;
		setView: Mock<(tabId: string, visibleTabIds: string[], split?: unknown) => Promise<boolean>>;
	};
}

function installMockOmp(): MockOmp {
	const omp: MockOmp = {
		tabs: {
			list: vi.fn(async () => []),
			spawn: vi.fn(async () => ({ tabId: "spawned" })),
			close: vi.fn(async () => true),
			reorder: vi.fn(async () => true),
			setActive: vi.fn(async () => true),
			setView: vi.fn(async () => true),
		},
	};
	(globalThis as Record<string, unknown>).window = {
		omp,
		close: vi.fn(),
		setTimeout,
		clearTimeout,
	} as unknown as Window & typeof globalThis;
	return omp;
}

function tab(id: string, overrides: Partial<SessionTab> = {}): SessionTab {
	return { kind: "agent", id, cwd: `/work/${id}`, status: "ready", unreadDone: false, ...overrides };
}

function row(path: string): SessionInfo {
	return { path, id: path, title: null, cwd: "/work", modified: 1, size: 1 } as unknown as SessionInfo;
}

const verified = (...paths: string[]): SessionFeedView =>
	sessionFeedView({ live: true, error: null, isLoading: false, sessions: paths.map(row) });

const idle = () => ({ activeTabId: useTabsStore.getState().activeTabId, streaming: false, compacting: false });

let omp: MockOmp;

beforeEach(() => {
	omp = installMockOmp();
});

afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
	useTabsStore.getState().reset();
	useSessionStore.getState().reset();
	for (const device of [undefined, "mini"])
		sessionListFeed("global", device).store.setState({ sessions: [], live: false, isLoading: true, error: null });
	delete (globalThis as Record<string, unknown>).window;
});

describe("vanished sessions (a deleted session's tab leaves the strip)", () => {
	it("names a tab only once its session was in a verified list and then is missing from one", () => {
		const tracker = createVanishedSessionTracker();
		const tabs = [tab("a", { sessionPath: "/s/a.jsonl" }), tab("new", { sessionPath: "/s/new.jsonl" })];

		// Not indexed yet, or a list that is not verified: nothing is gone.
		expect(tracker.observe(tabs, new Map([["", verified("/s/a.jsonl")]]))).toEqual([]);
		expect(tracker.observe(tabs, new Map([["", { verified: false, paths: new Set<string>() }]]))).toEqual([]);
		// a was seen; now the verified list lacks it. new was never seen there, so it stays.
		expect(tracker.observe(tabs, new Map([["", verified()]]))).toEqual(["a"]);
	});

	it("reads a paired host's tab against that host's list, and a tab that switched sessions is not its old one", () => {
		const tracker = createVanishedSessionTracker();
		const remote = tab("r", { device: "mini", sessionPath: "/h/worker.jsonl" });
		const feeds = (hostPaths: string[]) =>
			new Map([
				["", verified("/h/worker.jsonl")],
				["mini", verified(...hostPaths)],
			]);
		expect(tracker.observe([remote], feeds(["/h/worker.jsonl"]))).toEqual([]);
		expect(tracker.observe([{ ...remote, sessionPath: "/h/other.jsonl" }], feeds([]))).toEqual([]);
		expect(tracker.observe([remote], feeds([]))).toEqual([]);
		// Seen again under the old path, then gone from the host's peer snapshot.
		expect(tracker.observe([remote], feeds(["/h/worker.jsonl"]))).toEqual([]);
		expect(tracker.observe([remote], feeds([]))).toEqual(["r"]);
	});

	it("closes the tab of a session deleted elsewhere (a paired host's merged worker) after the grace", async () => {
		vi.useFakeTimers();
		const host = sessionListFeed("global", "mini").store;
		host.setState({ sessions: [row("/h/aside.jsonl")], live: true, isLoading: false, error: null });
		useTabsStore.setState({
			tabs: [tab("home"), tab("aside", { device: "mini", sessionPath: "/h/aside.jsonl" })],
			activeTabId: "home",
			listed: true,
		});
		const stop = startTabStripSync(tabKeepsWorking, idle, 100);
		try {
			host.setState({ sessions: [] });
			await vi.advanceTimersByTimeAsync(150);
			expect(omp.tabs.close).toHaveBeenCalledWith("aside", undefined, { rejectIfBusy: true });
			expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["home"]);
		} finally {
			stop();
		}
	});

	it("keeps the tab when the session comes back within the grace (a list that briefly lagged)", async () => {
		vi.useFakeTimers();
		const local = sessionListFeed("global").store;
		local.setState({ sessions: [row("/s/a.jsonl")], live: true, isLoading: false, error: null });
		useTabsStore.setState({
			tabs: [tab("a", { sessionPath: "/s/a.jsonl" }), tab("b")],
			activeTabId: "b",
			listed: true,
		});
		const stop = startTabStripSync(tabKeepsWorking, idle, 100);
		try {
			local.setState({ sessions: [] });
			await vi.advanceTimersByTimeAsync(50);
			local.setState({ sessions: [row("/s/a.jsonl")] });
			await vi.advanceTimersByTimeAsync(200);
			expect(omp.tabs.close).not.toHaveBeenCalled();
			expect(useTabsStore.getState().tabs).toHaveLength(2);
		} finally {
			stop();
		}
	});

	it("hides, never stops, a deleted session's tab that is still running", async () => {
		vi.useFakeTimers();
		const local = sessionListFeed("global").store;
		local.setState({ sessions: [row("/s/a.jsonl")], live: true, isLoading: false, error: null });
		useTabsStore.setState({
			tabs: [tab("a", { sessionPath: "/s/a.jsonl", status: "running" }), tab("b")],
			activeTabId: "b",
			listed: true,
		});
		const stop = startTabStripSync(tabKeepsWorking, idle, 100);
		try {
			local.setState({ sessions: [] });
			await vi.advanceTimersByTimeAsync(150);
			expect(omp.tabs.close).not.toHaveBeenCalled();
			expect(stripTabsOf(useTabsStore.getState()).map(entry => entry.id)).toEqual(["b"]);
			// Once its run ends, the hidden tab of the deleted session closes.
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(entry => (entry.id === "a" ? { ...entry, status: "ready" } : entry)),
			}));
			await vi.advanceTimersByTimeAsync(150);
			expect(omp.tabs.close).toHaveBeenCalledWith("a", undefined, { rejectIfBusy: true });
			expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["b"]);
		} finally {
			stop();
		}
	});
});

describe("one tab per session", () => {
	it.each([undefined, "studio"])("reuses an id-only native session on %s and keeps its first slot", async device => {
		const sessionId = "thread_home";
		const saved = tab("saved", { device, sessionId, cwd: "/bots/스풋게임즈" });
		const side = tab("side", { device, sessionPath: "thread_side", cwd: saved.cwd });
		useTabsStore.setState({ tabs: [saved, side], activeTabId: "side", listed: true });
		expect(await useTabsStore.getState().openTab({ device, sessionPath: sessionId })).toBe("saved");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		const live = tab("live", { device, sessionPath: sessionId, status: "running" });
		const state = { tabs: [saved, side, live], activeTabId: "live", split: null };
		expect(stripTabsOf(state).map(entry => entry.id)).toEqual(["live", "side"]);
		expect(stripTabsOf({ ...state, activeTabId: "side" }).map(entry => entry.id)).toEqual(["saved", "side"]);
	});

	it("shows one chip for two tabs of the same session, by file (any spelling) or session id, per computer", () => {
		const state = {
			tabs: [
				tab("a", { sessionPath: "/s/macro.jsonl" }),
				tab("b"),
				tab("a2", { sessionPath: "/s//./macro.jsonl" }),
				tab("c", { sessionId: "sid-1" }),
				tab("c2", { sessionId: "sid-1", sessionPath: "/s/c.jsonl" }),
				tab("remote", { device: "mini", sessionPath: "/s/macro.jsonl" }),
			],
			activeTabId: "a2",
			split: null,
		};
		// The focused copy stands for the session in its original slot. The same path on another computer is distinct.
		expect(stripTabsOf(state).map(entry => entry.id)).toEqual(["a2", "b", "c", "remote"]);
		expect(stripTabsOf({ ...state, activeTabId: "b" }).map(entry => entry.id)).toEqual(["a", "b", "c", "remote"]);
		expect(duplicateSessionTabs(state).map(entry => [entry.tab.id, entry.keeper.id])).toEqual([
			["a", "a2"],
			["c2", "c"],
		]);
	});

	it("closes an idle extra tab but only hides one still at work", () => {
		const state = {
			tabs: [
				tab("a", { sessionPath: "/s/macro.jsonl" }),
				tab("a2", { sessionPath: "/s/macro.jsonl" }),
				tab("a3", { sessionPath: "/s/macro.jsonl", status: "running" }),
			],
			activeTabId: "a",
			split: null,
		};
		const live = { activeTabId: "a", streaming: false, compacting: false };
		expect(closableDuplicateTabs(state, entry => tabKeepsWorking(entry, live)).map(entry => entry.id)).toEqual([
			"a2",
		]);
	});

	it("opening a session this window already shows focuses its tab instead of spawning a second one", async () => {
		useTabsStore.setState({
			tabs: [tab("macro", { sessionPath: "/s/macro.jsonl", stripHidden: true }), tab("b")],
			activeTabId: "b",
			listed: true,
		});

		const opened = await useTabsStore.getState().openTab({ sessionPath: "/s/macro.jsonl", cwd: "/work" });

		expect(opened).toBe("macro");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		const state = useTabsStore.getState();
		expect(state.activeTabId).toBe("macro");
		expect(state.tabs).toHaveLength(2);
		// A tab the × had only hidden is back on the strip.
		expect(stripTabsOf(state).map(entry => entry.id)).toEqual(["macro", "b"]);
	});

	it("the same file on another computer is another session and opens its own tab", async () => {
		useTabsStore.setState({
			tabs: [tab("macro", { sessionPath: "/s/macro.jsonl" })],
			activeTabId: "macro",
			listed: true,
		});
		await useTabsStore.getState().openTab({ sessionPath: "/s/macro.jsonl", device: "mini" });
		expect(omp.tabs.spawn).toHaveBeenCalledOnce();
	});

	it("closes an existing duplicate tab in the background sync", async () => {
		vi.useFakeTimers();
		useTabsStore.setState({
			tabs: [tab("a", { sessionPath: "/s/macro.jsonl" }), tab("a2", { sessionPath: "/s/macro.jsonl" }), tab("b")],
			activeTabId: "a",
			listed: true,
		});
		const stop = startTabStripSync(tabKeepsWorking, idle, 100);
		try {
			await vi.advanceTimersByTimeAsync(10);
			expect(omp.tabs.close).toHaveBeenCalledWith("a2");
			expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["a", "b"]);
		} finally {
			stop();
		}
	});

	it("never drops a visible session in favor of an older background runtime", () => {
		const state = {
			tabs: [
				tab("worker", { stripVisible: false, sessionId: "same", status: "running" }),
				tab("mine", { sessionId: "same" }),
				tab("b"),
			],
			activeTabId: "b",
			split: null,
		};
		expect(closableDuplicateTabs(state, entry => tabKeepsWorking(entry, idle()))).toEqual([]);
	});

	it("does not reveal another running copy of the same session when × dismisses its chip", async () => {
		const copy = { sessionId: "same", status: "running" as const };
		useTabsStore.setState({ tabs: [tab("one", copy), tab("two", copy), tab("b")], activeTabId: "one", listed: true });
		await useTabsStore.getState().hideTabFromStrip("one");
		expect(stripTabsOf(useTabsStore.getState()).map(entry => entry.id)).toEqual(["b"]);
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("keeps the session's slot when the focused copy outlives an earlier duplicate", async () => {
		useTabsStore.setState({
			tabs: [tab("a", { sessionId: "same" }), tab("b"), tab("a2", { sessionId: "same" })],
			activeTabId: "a2",
			listed: true,
		});
		const stop = startTabStripSync(tabKeepsWorking, idle, 100);
		try {
			await vi.waitFor(() => expect(omp.tabs.reorder).toHaveBeenCalledWith(["a2", "b"]));
			expect(omp.tabs.close).toHaveBeenCalledWith("a");
			expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["a2", "b"]);
		} finally {
			stop();
		}
	});
});
