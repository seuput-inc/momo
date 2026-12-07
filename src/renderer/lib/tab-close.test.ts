/**
 * The close-a-tab rules every entry point shares (chip ×, ⌘W, File → Close Tab):
 * work that would die with the tab arms the inline confirm first, a
 * worktree-bound tab detours to the cleanup prompt, the last tab hands the
 * keystroke to the window, and an idle tab closes at once.
 */

import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { IpcSpawnTabPayload, IpcTabInfo } from "../../shared/ipc-types";
import { useReviewNotesStore } from "../stores/review-notes";
import { useSessionStore } from "../stores/session";
import { type SessionTab, stripTabsOf, useTabsStore } from "../stores/tabs";
import { useToastStore } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import { translate } from "./i18n";
import {
	closeActiveTab,
	closeOtherTabs,
	closeSessionTab,
	dismissStripTab,
	performTabClose,
	tabNeedsCloseConfirm,
} from "./tab-close";

interface MockOmp {
	tabs: {
		list: Mock<() => Promise<IpcTabInfo[]>>;
		spawn: Mock<(payload: IpcSpawnTabPayload) => Promise<{ tabId: string } | null>>;
		close: Mock<(tabId: string) => Promise<boolean>>;
		setActive: Mock<(tabId: string) => Promise<boolean>>;
		setView: Mock<(tabId: string, visibleTabIds: string[], split?: unknown) => Promise<boolean>>;
	};
}

function installMockOmp(): MockOmp {
	const omp: MockOmp = {
		tabs: {
			list: vi.fn(async () => []),
			spawn: vi.fn(async () => ({ tabId: "t9" })),
			close: vi.fn(async () => true),
			setActive: vi.fn(async () => true),
			setView: vi.fn(async () => true),
		},
	};
	(globalThis as Record<string, unknown>).window = {
		omp,
		close: vi.fn(),
	} as unknown as Window & typeof globalThis;
	return omp;
}

function tab(id: string, overrides: Partial<SessionTab> = {}): SessionTab {
	return { kind: "agent", id, cwd: `/work/${id}`, status: "ready", unreadDone: false, ...overrides };
}

let omp: MockOmp;

beforeEach(() => {
	omp = installMockOmp();
});

afterEach(() => {
	vi.restoreAllMocks();
	delete (globalThis as Record<string, unknown>).window;
	useTabsStore.getState().reset();
	useSessionStore.getState().reset();
	useUiStore.setState({ armedCloseTab: null, worktreeClosePrompt: null });
});

describe("tabNeedsCloseConfirm", () => {
	const idle = { activeTabId: "a", streaming: false, compacting: false };

	it("arms any tab whose run, compaction, or boot is still in flight", () => {
		expect(tabNeedsCloseConfirm(tab("a", { status: "running" }), idle)).toBe(true);
		expect(tabNeedsCloseConfirm(tab("a", { status: "ready", compacting: true }), idle)).toBe(true);
		expect(tabNeedsCloseConfirm(tab("a", { status: "starting" }), idle)).toBe(true);
	});

	it("arms the foreground tab from the live stream the status push has not reported yet", () => {
		expect(tabNeedsCloseConfirm(tab("a"), { activeTabId: "a", streaming: true, compacting: false })).toBe(true);
		// …and only the foreground one: a background tab's run arrives as
		// status "running", so the active-tab stream says nothing about it.
		expect(tabNeedsCloseConfirm(tab("b"), { activeTabId: "a", streaming: true, compacting: false })).toBe(false);
	});

	it("leaves settled tabs alone", () => {
		expect(tabNeedsCloseConfirm(tab("a"), idle)).toBe(false);
		expect(tabNeedsCloseConfirm(tab("a", { unreadDone: true }), idle)).toBe(false);
		expect(tabNeedsCloseConfirm(tab("a", { status: "error" }), idle)).toBe(false);
		// A restored tab with no process cannot lose work; ⌘W must close it flat.
		expect(tabNeedsCloseConfirm(tab("a", { status: "asleep" }), idle)).toBe(false);
	});
});

describe("dismissStripTab (the top strip's ×)", () => {
	it("hides a running tab from the strip without stopping, closing or asking", async () => {
		useTabsStore.setState({ tabs: [tab("a", { status: "running" }), tab("b")], activeTabId: "a" });

		expect(await dismissStripTab("a")).toBe("hidden");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(useUiStore.getState().armedCloseTab).toBeNull();
		expect(useToastStore.getState().toasts).toEqual([]);
		const state = useTabsStore.getState();
		expect(state.activeTabId).toBe("b");
		expect(state.tabs.map(entry => entry.id)).toEqual(["a", "b"]);
		expect(stripTabsOf(state).map(entry => entry.id)).toEqual(["b"]);

		// The sidebar's pick (or any focus) brings it back to the strip, still the same live tab.
		await useTabsStore.getState().switchTab("a");
		const back = useTabsStore.getState();
		expect(back.tabs.find(entry => entry.id === "a")?.stripHidden).toBeUndefined();
		expect(stripTabsOf(back).map(entry => entry.id)).toEqual(["a", "b"]);
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("hides a remote (paired host) tab still at work or waiting on an answer instead of closing it", async () => {
		useTabsStore.setState({
			tabs: [tab("r", { device: "mini", status: "starting" }), tab("q", { awaitingInput: "input" }), tab("b")],
			activeTabId: "b",
		});

		expect(await dismissStripTab("r")).toBe("hidden");
		expect(await dismissStripTab("q")).toBe("hidden");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(stripTabsOf(useTabsStore.getState()).map(entry => entry.id)).toEqual(["b"]);
	});

	it("hides a worktree tab instead of opening the cleanup prompt", async () => {
		useTabsStore.setState({
			tabs: [
				tab("a", {
					sessionPath: "/s/a.jsonl",
					worktree: { name: "fix", branch: "omp/gui/fix", baseCwd: "/work/base", path: "/wt/gui-fix-1234567" },
				}),
				tab("b"),
			],
			activeTabId: "a",
		});

		expect(await dismissStripTab("a")).toBe("hidden");
		expect(useUiStore.getState().worktreeClosePrompt).toBeNull();
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("closes an idle tab outright with no confirm; its session stays in the sidebar", async () => {
		useTabsStore.setState({ tabs: [tab("a", { sessionPath: "/s/a.jsonl" }), tab("b")], activeTabId: "a" });

		expect(await dismissStripTab("a")).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("a"));
		expect(useUiStore.getState().armedCloseTab).toBeNull();
	});

	it("keeps the empty new-tab cleanup: an unstarted tab closes rather than hiding where no row could find it", async () => {
		useTabsStore.setState({ tabs: [tab("new", { unstarted: true }), tab("b")], activeTabId: "new" });

		expect(await dismissStripTab("new")).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("new"));
		expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["b"]);
	});

	it("does nothing to the strip's only tab", async () => {
		useTabsStore.setState({ tabs: [tab("a", { status: "running" })], activeTabId: "a", listed: true });

		expect(await dismissStripTab("a")).toBe("nothing");
		expect(useTabsStore.getState().tabs[0]?.stripHidden).toBeUndefined();
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});
});

describe("closeActiveTab", () => {
	it("hands ⌘W to the window at the single-tab floor", async () => {
		useTabsStore.setState({ tabs: [tab("only")], activeTabId: "only", listed: true });

		expect(closeSessionTab("only")).toBe("nothing");
		expect(window.close).not.toHaveBeenCalled();
		expect(closeActiveTab()).toBe("window");
		expect(window.close).toHaveBeenCalledTimes(1);
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(useTabsStore.getState().tabs).toHaveLength(1);
	});

	it("arms a live tab on the first press and closes it on the second", async () => {
		useTabsStore.setState({ tabs: [tab("a", { status: "running" }), tab("b")], activeTabId: "a" });

		expect(closeActiveTab()).toBe("armed");
		expect(useUiStore.getState().armedCloseTab).toEqual({ tabId: "a" });
		expect(omp.tabs.close).not.toHaveBeenCalled();

		expect(closeActiveTab()).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("a"));
		expect(useUiStore.getState().armedCloseTab).toBeNull();
		expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["b"]);
	});

	it("arms a tab with unsent review notes, and its second press drops a sessionless tab's notes with it", async () => {
		useTabsStore.setState({ tabs: [tab("a"), tab("b")], activeTabId: "a" });
		useReviewNotesStore
			.getState()
			.add({ owner: "|t:a", anchor: { kind: "diff", path: "x.ts", lines: null }, body: "n" });

		expect(closeActiveTab()).toBe("armed");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(closeActiveTab()).toBe("closed");
		await vi.waitFor(() => expect(useReviewNotesStore.getState().notes).toEqual([]));
		expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["b"]);
	});

	it("routes a worktree tab's close to the cleanup prompt instead of dropping the checkout", async () => {
		useTabsStore.setState({
			tabs: [
				tab("a", {
					worktree: { name: "fix", branch: "omp/gui/fix", baseCwd: "/work/base", path: "/wt/gui-fix-1234567" },
				}),
				tab("b"),
			],
			activeTabId: "a",
		});

		expect(closeActiveTab()).toBe("worktree-prompt");
		expect(useUiStore.getState().worktreeClosePrompt).toEqual({ tabId: "a" });
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(useTabsStore.getState().tabs).toHaveLength(2);
	});

	it("closes a worktree.onStart tab straight away: main applies worktree.onExit", async () => {
		useTabsStore.setState({
			tabs: [
				tab("a", {
					worktree: {
						name: "wt/20261009-120000",
						branch: "wt/20261009-120000",
						baseCwd: "/work/base",
						path: "/wt/wt-20261009-120000-1234567",
						lifecycle: true,
					},
				}),
				tab("b"),
			],
			activeTabId: "a",
		});

		expect(closeActiveTab()).toBe("closed");
		expect(useUiStore.getState().worktreeClosePrompt).toBeNull();
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("a"));
	});

	it("closes an idle tab with no confirm interlude", async () => {
		useTabsStore.setState({ tabs: [tab("a"), tab("b")], activeTabId: "a" });

		expect(closeActiveTab()).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("a"));
	});

	it("does nothing without an active tab", () => {
		useTabsStore.setState({ tabs: [tab("a")], activeTabId: null });

		expect(closeActiveTab()).toBe("nothing");
		expect(window.close).not.toHaveBeenCalled();
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("does NOT close the window when one TAB_STATUS beat the first tabs.list: 1 live tab + ghosts (P2-6)", () => {
		useTabsStore.setState({
			tabs: [tab("live"), tab("g1", { ghost: true }), tab("g2", { ghost: true })],
			activeTabId: "live",
			listed: false,
		});

		expect(closeActiveTab()).toBe("nothing");
		expect(window.close).not.toHaveBeenCalled();
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(useTabsStore.getState().tabs).toHaveLength(3);

		// A single live tab before the first list, with no ghost, is not known to be the last one either.
		useTabsStore.setState({ tabs: [tab("live")], activeTabId: "live", listed: false });
		expect(closeActiveTab()).toBe("nothing");
		expect(window.close).not.toHaveBeenCalled();

		// Listed, but a ghost of last launch is still unclaimed: still not the window's last tab.
		useTabsStore.setState({ tabs: [tab("live"), tab("g1", { ghost: true })], activeTabId: "live", listed: true });
		expect(closeActiveTab()).toBe("nothing");
		expect(window.close).not.toHaveBeenCalled();
	});

	it("does NOT close the window while ghost tabs are still restoring at startup (P2-6)", () => {
		useTabsStore.setState({
			tabs: [tab("g1", { ghost: true }), tab("g2", { ghost: true })],
			activeTabId: "g1",
		});

		expect(closeActiveTab()).toBe("nothing");
		expect(window.close).not.toHaveBeenCalled();
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});
});

describe("performTabClose", () => {
	it("keeps rejectIfBusy for a worktree tab: the cleanup prompt carries it, as a plain close does", async () => {
		const worktree = { name: "fix", branch: "omp/gui/fix", baseCwd: "/work/base", path: "/wt/gui-fix-1234567" };
		useTabsStore.setState({ tabs: [tab("a", { worktree }), tab("b")], activeTabId: "b" });

		expect(performTabClose(tab("a", { worktree }), { rejectIfBusy: true })).toBe("worktree-prompt");
		expect(useUiStore.getState().worktreeClosePrompt).toEqual({ tabId: "a", rejectIfBusy: true });
		expect(omp.tabs.close).not.toHaveBeenCalled();

		expect(performTabClose(tab("b"), { rejectIfBusy: true })).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("b", undefined, { rejectIfBusy: true }));
	});

	it("clears a pending arm left on another tab before closing", async () => {
		useTabsStore.setState({ tabs: [tab("a"), tab("b")], activeTabId: "a" });
		useUiStore.getState().armCloseTab("a");

		expect(performTabClose(tab("b"))).toBe("closed");
		expect(useUiStore.getState().armedCloseTab).toBeNull();
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("b"));
	});

	it("closes a local Provider CLI temp chat tab cleanly via X, Cmd+W, and Sidebar close (P1-2)", async () => {
		const claudeChat = tab("t-claude", {
			kind: "chat",
			backend: { kind: "provider_cli", provider: "claude_code" },
			sessionPath: "277bc529-d93a-421b-8f06-a35b3235d9c0",
		});
		const mainTab = tab("t-main");

		// Via X button (closeSessionTab):
		useTabsStore.setState({ tabs: [mainTab, claudeChat], activeTabId: "t-claude" });
		expect(closeSessionTab("t-claude")).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("t-claude"));
		expect(useTabsStore.getState().tabs.map(t => t.id)).toEqual(["t-main"]);

		// Via Cmd+W (closeActiveTab):
		omp.tabs.close.mockClear();
		const claudeChat2 = tab("t-claude-2", {
			kind: "chat",
			backend: { kind: "provider_cli", provider: "claude_code" },
			sessionPath: "momo-pending-0a1b",
		});
		useTabsStore.setState({ tabs: [mainTab, claudeChat2], activeTabId: "t-claude-2" });
		expect(closeActiveTab()).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("t-claude-2"));
		expect(useTabsStore.getState().tabs.map(t => t.id)).toEqual(["t-main"]);

		// Via Sidebar "Close session" (performTabClose):
		omp.tabs.close.mockClear();
		const claudeChat3 = tab("t-claude-3", {
			kind: "chat",
			backend: { kind: "provider_cli", provider: "claude_code" },
		});
		useTabsStore.setState({ tabs: [mainTab, claudeChat3], activeTabId: "t-claude-3" });
		expect(performTabClose(claudeChat3)).toBe("closed");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("t-claude-3"));
		expect(useTabsStore.getState().tabs.map(t => t.id)).toEqual(["t-main"]);
	});

	it("surfaces a localized info toast instead of silent no-op if performTabClose hits last-tab refusal (P1-2)", async () => {
		useTabsStore.setState({ tabs: [tab("only")], activeTabId: "only" });
		expect(performTabClose(tab("only"))).toBe("closed");
		await vi.waitFor(() =>
			expect(useToastStore.getState().toasts.map(t => t.message)).toContain(translate("tabs.cannotCloseLastTab")),
		);
	});
});

describe("closeOtherTabs", () => {
	it("closes every idle tab but the kept one and leaves running and worktree tabs open", async () => {
		useTabsStore.setState({
			tabs: [
				tab("keep"),
				tab("idle"),
				tab("running", { status: "running" }),
				tab("wt", { worktree: { name: "fix", branch: "omp/gui/fix", baseCwd: "/w", path: "/wt/fix" } }),
				tab("idle2"),
			],
			activeTabId: "idle",
		});

		expect(await closeOtherTabs("keep")).toBe(2);
		expect(useTabsStore.getState().tabs.map(entry => entry.id)).toEqual(["keep", "running", "wt"]);
		expect(omp.tabs.close.mock.calls.map(([id]) => id)).toEqual(["idle", "idle2"]);
		expect(useTabsStore.getState().activeTabId).toBe("keep");
	});
});
