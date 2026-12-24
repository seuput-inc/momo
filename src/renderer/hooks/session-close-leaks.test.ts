/**
 * Sessions opened, shown and closed for as long as the window lives leave nothing behind by tab, and only bounded
 * copies by session (#1006): what a module keeps goes with the tab, at once.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { SessionInfo } from "../../shared/ipc-types";
import type { AgentMessage } from "../../shared/rpc-types";
import { setFindQuery, tabFindQuery } from "../components/chat/viewport/find-query";
import { deleteSessionFromGui } from "../lib/command-registry";
import { resetSnapshotsForTest, SPILL_ENTRIES, SPILL_MAX_CHARS, snapshots } from "../lib/snapshot-cache";
import { resetStoredTailsForTest, storedTail, storedTailsForTest, TAIL_KEPT } from "../lib/stored-tail";
import { askTabAccount, resetTabAccounts, useTabAccounts } from "../lib/tab-accounts";
import { readTranscriptSnapshot, writeTranscriptSnapshot } from "../lib/transcript-snapshot";
import { useAccountsStore } from "../stores/accounts";
import { sessionListFeed } from "../stores/session-list";
import { sessionRuntime } from "../stores/session-runtime-context";
import { CLOSED_TAB_IDS_KEPT, isTabClosed, type SessionTab, useTabsStore } from "../stores/tabs";
import { installTranscriptSeeding, retryPendingTabs, transcriptProbe } from "./session-hydration";

const tab = (id: string): SessionTab => ({
	id,
	cwd: "/p",
	status: "ready",
	kind: "agent",
	sessionPath: `/s/${id}.jsonl`,
	unreadDone: false,
});
const rows = (id: string, chars = 40): AgentMessage[] => [
	{ role: "user", content: [{ type: "text", text: `${id} ${"x".repeat(chars)}` }], timestamp: 1, entryId: id },
];
const identity = (id: string) => ({ sessionPath: `/s/${id}.jsonl` });
let uninstall = () => {};

beforeEach(() => {
	const stored = new Map<string, string>();
	vi.stubGlobal("localStorage", {
		get length() {
			return stored.size;
		},
		key: (index: number) => [...stored.keys()][index] ?? null,
		getItem: (key: string) => stored.get(key) ?? null,
		setItem: (key: string, value: string) => void stored.set(key, value),
		removeItem: (key: string) => void stored.delete(key),
	});
	resetSnapshotsForTest();
	resetStoredTailsForTest();
	resetTabAccounts();
	transcriptProbe.clear();
	vi.stubGlobal("window", {
		addEventListener: () => {},
		removeEventListener: () => {},
		setTimeout,
		clearTimeout,
		omp: {
			sessions: { tail: vi.fn(async (path: string) => ({ sessionPaths: [path], messages: rows(path) })) },
			tabs: { close: vi.fn(async () => true), list: vi.fn(async () => ({ tabs: [] })) },
			rpc: {
				command: vi.fn(async () => ({ success: true })),
				commandForTab: vi.fn(async () => ({ success: true, data: { reports: [] } })),
			},
		},
	});
	useTabsStore.setState({ tabs: [tab("stays")], activeTabId: "stays" });
	uninstall = installTranscriptSeeding();
});

afterEach(() => {
	uninstall();
	resetStoredTailsForTest();
	resetSnapshotsForTest();
	vi.unstubAllGlobals();
});

async function round(name: string, count: number): Promise<string[]> {
	const ids = Array.from({ length: count }, (_, i) => `${name}-${i}`);
	useTabsStore.setState(state => ({ tabs: [...state.tabs, ...ids.map(tab)] }));
	for (const id of ids) {
		writeTranscriptSnapshot(identity(id), rows(id));
		void storedTail(`/s/${id}.jsonl`);
		askTabAccount(id);
		setFindQuery(id, "needle");
		retryPendingTabs.add(id);
		useAccountsStore.setState(state => ({
			selectionByTab: { ...state.selectionByTab, [id]: { accountId: "a", modelId: "m", subProvider: null } },
		}));
	}
	await Promise.resolve();
	return ids;
}

it("keeps nothing by tab id once its tab closed, round after round", async () => {
	for (let turn = 0; turn < 5; turn++) {
		const ids = await round(`r${turn}`, 30);
		expect(storedTailsForTest()).toBe(TAIL_KEPT);
		expect(snapshots().spilled().entries).toBeGreaterThan(0);
		for (const id of ids) await useTabsStore.getState().closeTab(id);
		expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["stays"]);
		expect([...transcriptProbe.keys()]).toEqual(["stays"]);
		expect(retryPendingTabs.size).toBe(0);
		expect(storedTailsForTest()).toBe(0);
		expect(snapshots().spilled()).toEqual({ entries: 0, chars: 0 });
		expect(useAccountsStore.getState().selectionByTab).toEqual({});
		expect(useTabAccounts.getState().accounts).toEqual({});
		for (const id of ids) {
			expect(sessionRuntime(id)).toBeNull();
			expect(tabFindQuery(id)).toBe("");
			expect(isTabClosed(id)).toBe(true);
		}
	}
});

it("never takes a closed session's rows back into memory when the storage lets them go", async () => {
	const [first = ""] = await round("a", 1);
	await useTabsStore.getState().closeTab(first);
	expect(readTranscriptSnapshot(identity(first))).not.toBeNull();
	await round("b", 20);
	expect(readTranscriptSnapshot(identity(first))).toBeNull();
	// Opened again, it is kept like any other.
	const [again = ""] = await round("a", 1);
	await round("c", 20);
	expect(readTranscriptSnapshot(identity(again))).not.toBeNull();
});

it("holds the memory copies of many open sessions under both limits", async () => {
	useTabsStore.setState(state => ({
		tabs: [...state.tabs, ...Array.from({ length: 150 }, (_, i) => tab(`big-${i}`))],
	}));
	for (let i = 0; i < 150; i++) writeTranscriptSnapshot(identity(`big-${i}`), rows(`big-${i}`, 180_000));
	const held = snapshots().spilled();
	expect(held.entries).toBeLessThanOrEqual(SPILL_ENTRIES);
	expect(held.chars).toBeLessThanOrEqual(SPILL_MAX_CHARS);
	expect(held.chars).toBeGreaterThan(SPILL_MAX_CHARS / 2);
});

it("forgets a deleted session's rows on its own computer, and only once it is deleted", async () => {
	const path = "/s/gone.jsonl";
	const here = { sessionPath: path };
	const there = { sessionPath: path, device: "host" };
	for (const each of [here, there]) writeTranscriptSnapshot(each, rows("gone"));
	const remove = vi.fn(async () => {});
	Object.assign(window.omp.sessions, { delete: remove, listShared: vi.fn(async () => ({ sessions: [] })) });
	const feed = sessionListFeed("global", "host");

	// No tab holds it: the close says nothing of the computer, and a refused delete keeps the rows.
	remove.mockRejectedValueOnce(new Error("[session_running] busy"));
	await useTabsStore.getState().closeDeletedSession(path, undefined);
	await expect(feed.deleteSession(path)).rejects.toThrow("busy");
	expect(readTranscriptSnapshot(here)).not.toBeNull();
	expect(readTranscriptSnapshot(there)).not.toBeNull();

	await feed.deleteSession(path);
	expect(remove).toHaveBeenLastCalledWith(path, "host");
	expect(readTranscriptSnapshot(there)).toBeNull();
	expect(readTranscriptSnapshot(here)).not.toBeNull();
});

it("forgets a deleted conversation under every name a tab showed it by", async () => {
	// The catalog's row of a closed native conversation (`catalog.rs` `row`): its journal under every name, no `viewPath`.
	const path = "momo-journal:codex:j";
	const row = { path, id: path, sessionRef: path } as SessionInfo;
	const tabs = ["native-1", "momo-pending-1", path].map(sessionPath => ({ sessionPath, device: "names" }));
	const others = [
		{ sessionPath: "native-1", device: undefined },
		{ sessionPath: "native-2", device: "names" },
	];
	for (const tab of [...tabs, ...others]) writeTranscriptSnapshot(tab, rows("named"));
	const remove = vi.fn(async (): Promise<unknown> => ({ sessionPaths: ["momo-pending-1", path, "native-1"] }));
	Object.assign(window.omp.sessions, { delete: remove, listShared: vi.fn(async () => ({ sessions: [] })) });
	const feed = sessionListFeed("global", "names");
	feed.store.setState({ sessions: [row] });
	await feed.deleteSession(path);
	expect(tabs.map(readTranscriptSnapshot)).toEqual([null, null, null]);
	// The same id on this computer and another conversation of that one keep their rows.
	for (const other of others) expect(readTranscriptSnapshot(other)).not.toBeNull();

	// A paired computer from before that answer sends nothing: the names the row knows still go.
	for (const older of [null, undefined, {}]) {
		writeTranscriptSnapshot({ sessionPath: path, device: "names" }, rows("named"));
		remove.mockResolvedValueOnce(older);
		feed.store.setState({ sessions: [row] });
		await feed.deleteSession(path);
		expect(readTranscriptSnapshot({ sessionPath: path, device: "names" })).toBeNull();
	}
});

it("forgets every name the host answers when the focused tab's own session is deleted", async () => {
	const names = ["momo-pending-2", "native-2"].map(sessionPath => ({ sessionPath, device: "names" }));
	const open: SessionTab = { ...tab("focused"), sessionPath: "momo-pending-2", device: "names" };
	useTabsStore.setState({ tabs: [tab("stays"), open], activeTabId: "focused" });
	for (const name of names) writeTranscriptSnapshot(name, rows("named"));
	const remove = vi.fn(async () => ({ sessionPaths: ["momo-pending-2", "native-2"] }));
	Object.assign(window.omp.sessions, { delete: remove });
	Object.assign(window.omp.tabs, { list: vi.fn(async () => []) });
	Object.assign(window, { confirm: () => true });
	await deleteSessionFromGui();
	expect(remove).toHaveBeenCalledTimes(1);
	expect(names.map(readTranscriptSnapshot)).toEqual([null, null]);
});

it("remembers the newest closed tabs only", async () => {
	const ids = await round("many", CLOSED_TAB_IDS_KEPT + 5);
	for (const id of ids) await useTabsStore.getState().closeTab(id);
	expect(isTabClosed(ids[4] ?? "")).toBe(false);
	expect(ids.slice(5).every(isTabClosed)).toBe(true);
	// It opens and closes 1,005 real tabs: 1.5 s on a Mac, 5.8 s on a busy runner.
}, 30_000);
