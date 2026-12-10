/**
 * #252: a tab stuck on "Updating…" with old rows. A hydration of a hidden tab asks the tail with `ifVersion` (the rows
 * it holds); while that read is in flight the tab dehydrates (its rows dropped) and, shown again, seeds its last
 * snapshot page (`restoredAt` set) and joins the same read. The host's `unchanged` answer vouched for rows the store
 * no longer held: the seed stayed under the hint and the live rows never came.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentMessage, RpcCommand } from "../../shared/rpc-types";
import { resetSnapshotsForTest } from "../lib/snapshot-cache";
import { dehydrateTab, rehydrateTabOnFocus } from "../lib/tab-dehydration";
import { resetTabDehydrationStateForTest } from "../lib/tab-dehydration-state";
import type { MessagesStore } from "../stores/messages";
import type { SessionStore } from "../stores/session";
import { deleteSessionRuntime, sessionRuntimeStore, setFocusedSessionRuntime } from "../stores/session-runtime-context";
import { ensureTabRuntime } from "../stores/tab-runtime";
import { type SessionTab, useTabsStore } from "../stores/tabs";
import { hydrateTabSession } from "./session-hydration";

function rows(prefix: string, count: number): AgentMessage[] {
	return Array.from({ length: count }, (_, index) => ({
		role: "user",
		entryId: `${prefix}-${index}`,
		content: [{ type: "text", text: `${prefix} ${index}` }],
		timestamp: 1_000 + index,
	}));
}

const live = rows("live", 4);
let pageRequests: RpcCommand[] = [];
let releaseFirstPage: (() => void) | null = null;

function installWindow(): void {
	const storage = new Map<string, string>();
	const localStorageMock = {
		get length() {
			return storage.size;
		},
		key: (i: number) => [...storage.keys()][i] ?? null,
		getItem: (k: string) => storage.get(k) ?? null,
		setItem: (k: string, v: string) => {
			storage.set(k, v);
		},
		removeItem: (k: string) => {
			storage.delete(k);
		},
		clear: () => storage.clear(),
	};
	const commandForTab = vi.fn(async (_tabId: string, cmd: RpcCommand) => {
		if (cmd.type === "get_state")
			return {
				type: "response",
				command: "get_state",
				success: true,
				data: { sessionId: "sid-b", isStreaming: false, todoPhases: [] },
			};
		if (cmd.type === "get_transcript_page") {
			pageRequests.push(cmd);
			if ("ifVersion" in cmd && cmd.ifVersion) {
				// The read the hidden tab's hydration sent: answered after the tab was dropped and shown again.
				await new Promise<void>(resolve => {
					releaseFirstPage = resolve;
				});
				return {
					type: "response",
					command: "get_transcript_page",
					success: true,
					data: { unchanged: true, version: cmd.ifVersion },
				};
			}
			return {
				type: "response",
				command: "get_transcript_page",
				success: true,
				data: { messages: live, version: "v-live" },
			};
		}
		return { type: "response", command: cmd.type, success: true, data: {} };
	});
	Object.defineProperty(globalThis, "localStorage", { value: localStorageMock, configurable: true, writable: true });
	Object.defineProperty(globalThis, "window", {
		value: {
			localStorage: localStorageMock,
			omp: {
				rpc: {
					command: vi.fn(async () => ({ type: "response", command: "noop", success: true, data: {} })),
					commandForTab,
				},
			},
		},
		configurable: true,
		writable: true,
	});
}

const tabs: SessionTab[] = [
	{ id: "a", cwd: "/a", status: "ready", kind: "agent", sessionPath: "/s/a.jsonl", unreadDone: false },
	{ id: "b", cwd: "/b", status: "ready", kind: "agent", sessionPath: "/s/b.jsonl", unreadDone: false },
];

function holdRows(tabId: string, messages: AgentMessage[], tailVersion: string): void {
	ensureTabRuntime(tabId);
	sessionRuntimeStore<SessionStore>(tabId, "session")?.setState({
		status: "ready",
		sessionId: `sid-${tabId}`,
		sessionFile: `/s/${tabId}.jsonl`,
		isStreaming: false,
	});
	sessionRuntimeStore<MessagesStore>(tabId, "messages")?.setState({
		messages,
		tailVersion,
		restoredAt: null,
		pageError: null,
	});
}

async function settle(): Promise<void> {
	for (let i = 0; i < 20; i++) await Promise.resolve();
}

beforeEach(() => {
	pageRequests = [];
	releaseFirstPage = null;
	resetSnapshotsForTest();
	resetTabDehydrationStateForTest();
	installWindow();
	useTabsStore.setState({ tabs, activeTabId: "a", split: null, rememberedSplits: [] });
	setFocusedSessionRuntime(null);
});

afterEach(() => {
	deleteSessionRuntime("a");
	deleteSessionRuntime("b");
	resetTabDehydrationStateForTest();
	resetSnapshotsForTest();
	useTabsStore.setState({ tabs: [], activeTabId: null, split: null, rememberedSplits: [] });
});

describe("a tail read answered `unchanged` after its rows were replaced (#252)", () => {
	it("reads the live rows when the tab was dropped and seeded from its snapshot meanwhile", async () => {
		holdRows("a", rows("a", 2), "v-a");
		holdRows("b", rows("old", 3), "v-old");
		const hydration = hydrateTabSession("b");
		await settle();
		expect(pageRequests).toHaveLength(1);
		expect(pageRequests[0]).toMatchObject({ ifVersion: "v-old" });

		// Hidden and idle: its rows go (written to the snapshot first); shown again, the snapshot paints at once.
		expect(dehydrateTab("b")).toBe(true);
		useTabsStore.setState({ activeTabId: "b" });
		rehydrateTabOnFocus("b");
		const store = sessionRuntimeStore<MessagesStore>("b", "messages");
		expect(store?.getState().restoredAt).not.toBeNull();
		expect(store?.getState().messages.map(message => message.entryId)).toEqual(["old-0", "old-1", "old-2"]);

		releaseFirstPage?.();
		await hydration;

		expect(pageRequests).toHaveLength(2);
		expect(pageRequests[1]).not.toHaveProperty("ifVersion");
		expect(store?.getState().restoredAt).toBeNull();
		expect(store?.getState().messages.map(message => message.entryId)).toEqual(live.map(message => message.entryId));
		expect(store?.getState().tailVersion).toBe("v-live");
	});

	it("reads the live rows when the tab was dropped meanwhile and nothing was seeded", async () => {
		holdRows("a", rows("a", 2), "v-a");
		holdRows("b", rows("old", 3), "v-old");
		const hydration = hydrateTabSession("b");
		await settle();
		expect(dehydrateTab("b")).toBe(true);
		resetSnapshotsForTest();

		releaseFirstPage?.();
		await hydration;

		const store = sessionRuntimeStore<MessagesStore>("b", "messages");
		expect(store?.getState().messages.map(message => message.entryId)).toEqual(live.map(message => message.entryId));
	});

	it("keeps the rows it holds when they are still the ones the read asked about", async () => {
		holdRows("b", rows("old", 3), "v-old");
		const before = sessionRuntimeStore<MessagesStore>("b", "messages")?.getState().messages;
		const hydration = hydrateTabSession("b");
		await settle();
		releaseFirstPage?.();
		await hydration;

		expect(pageRequests).toHaveLength(1);
		expect(sessionRuntimeStore<MessagesStore>("b", "messages")?.getState().messages).toBe(before);
	});
});
