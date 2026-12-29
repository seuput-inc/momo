/**
 * tabs store contract tests:
 * - boot GET_TABS reconciliation (initial sidecar = tab 0, never duplicated)
 * - switchTab snapshots the current tab's session-scoped slices (messages,
 *   session meta, todos, subagents, queue, model, composer draft), restores
 *   the target's bundle for instant paint, fires SET_ACTIVE_TAB BEFORE
 *   hydrate, then hydrates from the target sidecar
 * - closeTab keeps ≥1 tab and activates a neighbor when the active tab closes
 * - applyTabStatus stamps unreadDone on background run completion
 * - useSessionTabs completes the open-in-new-tab flow (pending session path
 *   applied on the tab's first ready push while active)
 *
 * Harness: linkedom + react-dom (same as use-rpc-events.test.tsx) — the hook
 * test needs React; store tests just reuse the globals.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, type Mock, onTestFinished, vi } from "vitest";
import type { AgentCloseAnswer, AgentControlViewEvent } from "../../shared/agent-control";
import type {
	IpcSignIn,
	IpcSpawnTabPayload,
	IpcSpawnTabResult,
	IpcTabInfo,
	IpcTabStatusPayload,
} from "../../shared/ipc-types";
import type {
	AgentMessage,
	ExtensionUIRequest,
	ModelInfo,
	RpcResponse,
	RpcSessionState,
	SubagentSnapshot,
	TodoPhase,
} from "../../shared/rpc-types";
import {
	leafKey,
	readSplitNode,
	type SplitLayout,
	type SplitPlacement,
	splitLeaves,
	splitTabIds,
} from "../../shared/split-layout";
import { openBotChat, openBotHome } from "../components/bots/bot-launch";
import { attachTabSession, hydrateSession, hydrateTabSession, refreshSessionState } from "../hooks/use-rpc-events";
import { I18nProvider, translate } from "../lib/i18n";
import { showSettingsOf } from "../lib/settings-device";
import { resetSnapshotsForTest } from "../lib/snapshot-cache";
import { focusStripAt } from "../lib/strip-tabs";
import { closeTabsInScope, dismissStripTab } from "../lib/tab-close";
import { installTabHistory, useTabHistoryStore } from "../lib/tab-history";
import { acceptsActiveTabEvents } from "../lib/tab-routing";
import { readTabSnapshot, tabSnapshotEntry } from "../lib/tab-snapshot";
import { readUnreadMarks, UNREAD_MARKS_KEY } from "../lib/unread-marks";
import { reportLatency } from "../test-support/interaction-latency";
import { routeCommands } from "../test-support/route-commands";
import { useBotsStore } from "./bots";
import { type ComposerStore, useComposerStore } from "./composer";
import { type ExtensionUiStore, useExtensionUiStore } from "./extension-ui";
import { useForkHandoffStore } from "./fork-handoff";
import { type MessagesStore, transcriptRows, useMessagesStore } from "./messages";
import { useModelStore } from "./model";
import { type QueueStore, useQueueStore } from "./queue";
import { useRemoteStore } from "./remote";
import { type SessionStore, useSessionStore } from "./session";
import {
	SessionRuntimeProvider,
	sessionRuntime,
	sessionRuntimeStore,
	setFocusedSessionRuntime,
} from "./session-runtime-context";
import { useSidebarPrefs } from "./sidebar-prefs";
import { useSubagentsStore } from "./subagents";
import { READY_WAIT_CAP_MS, tabReady } from "./tab-ready-gate";
import { beginModelRequest, ensureTabRuntime } from "./tab-runtime";
import * as tabsModule from "./tabs";
import {
	endTabSignIn,
	isTabClosed,
	pushTabExtensionUiRequest,
	restoreTabComposer,
	restoreTabExtensionUiRequests,
	type SessionTab,
	settleTabExtensionUiRequests,
	statusPushTabsForTest,
	stripTabsOf,
	tabChipLabel,
	tabChipParts,
	tabDisplayParts,
	tabDisplayTitle,
	useSessionTabs,
	useTabsStore,
} from "./tabs";
import { useToastStore } from "./toast";
import { useTodoStore } from "./todo";
import { useToolsStore } from "./tools";
import { useUiStore } from "./ui";

// A web page and the desktop differ in what the tabs store keeps (lib/unread-marks.ts); `webMode.on` picks one.
const webMode = vi.hoisted(() => ({ on: false }));
vi.mock("../web/runtime", () => ({ webRuntime: () => (webMode.on ? {} : null), setWebRuntime: () => {} }));

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

function ok(data: unknown): RpcResponse {
	return { type: "response", command: "test", success: true, data };
}

function serverState(overrides: Partial<RpcSessionState> = {}): RpcSessionState {
	return {
		sessionId: "srv",
		sessionName: null,
		sessionFile: null,
		cwd: "/srv",
		isStreaming: false,
		isCompacting: false,
		contextUsage: null,
		messageCount: 0,
		queuedMessageCount: 0,
		todoPhases: [],
		...overrides,
	} as RpcSessionState;
}

function msg(text: string): AgentMessage {
	return { role: "user", content: [{ type: "text", text }], timestamp: 1 } as AgentMessage;
}

function tabInfo(tabId: string, cwd: string, status: IpcTabInfo["status"] = "ready"): IpcTabInfo {
	return { tabId, cwd, status, kind: "agent" };
}

interface MockOmp {
	tabs: {
		list: Mock<() => Promise<IpcTabInfo[]>>;
		spawn: Mock<(payload: IpcSpawnTabPayload) => Promise<IpcSpawnTabResult | null>>;
		openBotChat: Mock<(id: string, sessionPath: string | null) => Promise<IpcSpawnTabResult | null>>;
		close: Mock<(tabId: string) => Promise<boolean>>;
		setActive: Mock<(tabId: string) => Promise<boolean>>;
		setView: Mock<
			(tabId: string, ids: string[], split?: SplitLayout, remembered?: SplitLayout[]) => Promise<boolean>
		>;
		answerAgentClose: Mock<(answer: AgentCloseAnswer) => Promise<void>>;
		reorder: Mock<(ids: string[]) => Promise<boolean>>;
	};
	events: {
		onTabStatus: Mock<(callback: (payload: IpcTabStatusPayload) => void) => () => void>;
	};
	rpc: {
		getState: Mock<() => Promise<RpcResponse>>;
		getTranscriptPage: Mock<() => Promise<RpcResponse>>;
		getSubagents: Mock<() => Promise<RpcResponse>>;
		getGoal: Mock<() => Promise<RpcResponse>>;
		getQueue: Mock<() => Promise<RpcResponse>>;
		switchSession: Mock<(sessionPath: string) => Promise<RpcResponse>>;
		setSubagentSubscription: Mock<(level: string) => Promise<RpcResponse>>;
	};
}

type TabStatusHandler = (payload: IpcTabStatusPayload) => void;

function installMockOmp(): { omp: MockOmp; emitTabStatus: TabStatusHandler } {
	let tabStatusHandler: TabStatusHandler = () => {};
	const omp: MockOmp = {
		tabs: {
			list: vi.fn(async () => []),
			spawn: vi.fn(async () => null),
			openBotChat: vi.fn(async () => null),
			close: vi.fn(async () => true),
			setActive: vi.fn(async () => true),
			setView: vi.fn(async () => true),
			answerAgentClose: vi.fn(async () => {}),
			reorder: vi.fn(async () => true),
		},
		events: {
			onTabStatus: vi.fn((callback: TabStatusHandler) => {
				tabStatusHandler = callback;
				return () => {};
			}),
		},
		rpc: routeCommands({
			getState: vi.fn(async () => ok(serverState())),
			getTranscriptPage: vi.fn(async () => ok({ messages: [], totalMessages: 0 })),
			getSubagents: vi.fn(async () => ok({ subagents: [] })),
			getGoal: vi.fn(async () => ok({ enabled: false })),
			getQueue: vi.fn(async () => ok({ steering: [], followUp: [] })),
			switchSession: vi.fn(async () => ok({})),
			setSubagentSubscription: vi.fn(async () => ok({})),
		}),
	};
	(window as unknown as { omp: MockOmp }).omp = omp;
	return { omp, emitTabStatus: payload => tabStatusHandler(payload) };
}

/** Seed two tabs without going through spawn: t0 active, t1 background. */
function seedTabs(active: "t0" | "t1" | "t2" = "t0"): void {
	useTabsStore.setState({
		tabs: [
			{ kind: "agent", id: "t0", cwd: "/alpha", status: "ready", unreadDone: false },
			{ kind: "agent", id: "t1", cwd: "/beta", status: "ready", unreadDone: false },
			{ kind: "agent", id: "t2", cwd: "/gamma", status: "ready", unreadDone: false },
		],
		activeTabId: active,
		bundles: new Map(),
	});
	for (const tabId of ["t0", "t1", "t2"]) ensureTabRuntime(tabId);
	setFocusedSessionRuntime(active);
}

/** Fill the live stores with t0's recognizable session state. */
function fillLiveStores(tag: string): void {
	useSessionStore.setState({
		sessionId: `s-${tag}`,
		sessionName: `Session ${tag}`,
		cwd: `/${tag}`,
		isStreaming: false,
		status: "ready",
		goal: { objective: `goal-${tag}` },
	});
	useMessagesStore.setState({ messages: [msg(`hello-${tag}`)] });
	useTodoStore.getState().setPhases([{ name: `phase-${tag}`, tasks: [] } as TodoPhase]);
	useQueueStore.setState({
		steering: [{ id: `q-${tag}`, text: `steer-${tag}`, editable: true, timestamp: 1 }],
		followUp: [],
	});
	useSubagentsStore.setState({
		subagents: new Map<string, SubagentSnapshot>([
			[`a-${tag}`, { id: `a-${tag}`, index: 1, agent: "worker", status: "running", lastUpdate: 1, kind: "sub" }],
		]),
	});
	useModelStore.setState({
		model: { provider: "p", id: `m-${tag}` } as ModelInfo,
		fastModeEnabled: true,
	});
	useComposerStore.getState().setDraft(`draft-${tag}`);
	useComposerStore
		.getState()
		.setImages([
			{ content: { type: "image", data: `image-${tag}`, mimeType: "image/png" }, preview: `preview-${tag}` },
		]);
	useExtensionUiStore.getState().pushRequest({
		type: "extension_ui_request",
		id: `ui-${tag}`,
		method: "confirm",
		title: `Confirm ${tag}`,
		message: `Message ${tag}`,
	});
	useExtensionUiStore.getState().pushRequest({
		type: "extension_ui_request",
		id: `status-${tag}`,
		method: "setStatus",
		statusKey: `status-${tag}`,
		statusText: `Status ${tag}`,
	});
	useExtensionUiStore.getState().pushRequest({
		type: "extension_ui_request",
		id: `widget-${tag}`,
		method: "setWidget",
		widgetKey: `widget-${tag}`,
		widgetLines: [`Widget ${tag}`],
	});
}

let omp: MockOmp;
let emitTabStatus: TabStatusHandler;

function resetAll(): void {
	useTabsStore.getState().reset();
	useComposerStore.getState().reset();
	useSessionStore.getState().reset();
	useMessagesStore.getState().reset();
	useTodoStore.getState().reset();
	useQueueStore.setState({ steering: [], followUp: [] });
	useSubagentsStore.getState().reset();
	useModelStore.getState().reset();
	useToolsStore.getState().reset();
	useExtensionUiStore.getState().clearAll();
	useUiStore.getState().closeSessionOverlays();
	useUiStore.getState().closeMissingFolder();
	useUiStore.getState().closeDestination();
	useForkHandoffStore.getState().closeHandoffDialog();
}

afterEach(() => {
	resetAll();
	useTabHistoryStore.setState(useTabHistoryStore.getInitialState());
	vi.restoreAllMocks();
	({ omp, emitTabStatus } = installMockOmp());
});

({ omp, emitTabStatus } = installMockOmp());

describe("tabs store boot reconciliation", () => {
	it("keeps a model across a restart of the same chat without borrowing it for another account or chat", () => {
		const { applyTabStatus } = useTabsStore.getState();
		const tab = {
			kind: "agent",
			tabId: "home",
			cwd: "/alpha",
			status: "ready",
			sessionId: "one",
			accountId: "owner",
		} as const;
		const modelId = "gemini-4-neon";
		applyTabStatus({ ...tab, modelId });
		applyTabStatus({ ...tab, status: "restarting", modelId: "@default" });
		expect(useTabsStore.getState().tabs[0].modelId).toBe(modelId);
		applyTabStatus({ ...tab, accountId: "other", modelId: "@default" });
		expect(useTabsStore.getState().tabs[0].modelId).toBeUndefined();
		applyTabStatus({ ...tab, modelId });
		applyTabStatus({ ...tab, sessionId: "two", modelId: "@default" });
		expect(useTabsStore.getState().tabs[0].modelId).toBeUndefined();
	});

	it("adopts the window's initial sidecar as tab 0 and never duplicates it", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);

		await useTabsStore.getState().reconcileTabs();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0"]);
		expect(useTabsStore.getState().activeTabId).toBe("t0");

		// Reconcile again (and after a status push that pre-created the entry):
		// merge is by tabId, so the initial sidecar appears exactly once.
		await useTabsStore.getState().reconcileTabs();
		expect(useTabsStore.getState().tabs).toHaveLength(1);

		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", title: "Alpha" });
		await useTabsStore.getState().reconcileTabs();
		const tabs = useTabsStore.getState().tabs;
		expect(tabs).toHaveLength(1);
		expect(tabs[0]?.title).toBe("Alpha");
	});

	it("keeps a tab's ready status when a tab list asked before its ready push answers after it", async () => {
		// Cold start: the window lists its tabs while tab 0's omp starts; the answer still says `starting` and no file.
		const answer = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(answer.promise);
		const reconciled = useTabsStore.getState().reconcileTabs();
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "starting" });
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "ready",
			sessionId: "s-new",
			sessionPath: "/sessions/new.jsonl",
		});
		const runtime = sessionRuntime("t0");
		answer.resolve([{ ...tabInfo("t0", "/alpha", "starting"), sessionPath: null, active: true, viewerCount: 2 }]);
		await reconciled;

		expect(useTabsStore.getState().tabs).toEqual([
			expect.objectContaining({ id: "t0", status: "ready", sessionPath: "/sessions/new.jsonl", viewerCount: 2 }),
		]);
		expect(sessionRuntime("t0")).toBe(runtime);
		expect(sessionRuntimeStore<SessionStore>("t0", "session")?.getState().status).toBe("ready");
	});

	it("keeps renderer-known tabs the reply misses and re-converges active on reload", async () => {
		seedTabs("t1");
		// Main knows only two of three tabs (the third spawned mid-reply).
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), tabInfo("t1", "/beta")]);

		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		// >1 tabs after a renderer reload: main re-converges to the renderer's pick.
		expect(omp.tabs.setActive).toHaveBeenCalledWith("t1");
	});

	it("restores main's persisted active tab when renderer state is empty", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), { ...tabInfo("t1", "/beta"), active: true }]);

		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1"]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(omp.tabs.setActive).toHaveBeenCalledWith("t1");
	});

	it("retains the restored transcript path before session metadata arrives", async () => {
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/alpha"), sessionPath: "/sessions/restored.jsonl", active: true },
		]);

		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().tabs[0]).toMatchObject({
			id: "t0",
			sessionPath: "/sessions/restored.jsonl",
		});
	});

	it("invalidates a parked bundle when boot reconciliation observes a replacement session", async () => {
		seedTabs();
		fillLiveStores("old");
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "ready",
			title: "Old",
			sessionId: "s-old",
		});
		await useTabsStore.getState().switchTab("t1");
		const oldRuntime = sessionRuntime("t0");
		expect(oldRuntime).not.toBeNull();
		omp.tabs.list.mockResolvedValue([
			{ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", title: null, sessionId: "s-new" },
			tabInfo("t1", "/beta"),
			tabInfo("t2", "/gamma"),
		]);

		await useTabsStore.getState().reconcileTabs();

		expect(sessionRuntime("t0")).not.toBe(oldRuntime);
		expect(useTabsStore.getState().tabs[0]).toMatchObject({ sessionId: "s-new", title: undefined });
	});

	it("forgets a background tab's deleted session: no file, id or title survives", () => {
		seedTabs();
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t1",
			cwd: "/beta",
			status: "asleep",
			sessionPath: "/sessions/beta.jsonl",
			sessionId: "s-beta",
			title: "Beta title",
		});
		// Main reports the tab holds no session file any more.
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "asleep", sessionPath: null });
		const tab = useTabsStore.getState().tabs.find(entry => entry.id === "t1");
		expect(tab).toMatchObject({ sessionPath: undefined, sessionId: undefined, title: undefined });
	});

	it("follows the tab's automatic title: set, kept by a push without one, cleared by null and by another session", () => {
		seedTabs();
		const status = (extra: Record<string, unknown>) =>
			useTabsStore
				.getState()
				.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "s1", ...extra });
		const auto = () => useTabsStore.getState().tabs.find(tab => tab.id === "t0")?.autoTitle;
		status({ title: "Release prep", autoTitle: "Fix login bug" });
		expect(auto()).toBe("Fix login bug");
		status({});
		expect(auto()).toBe("Fix login bug");
		status({ autoTitle: null });
		expect(auto()).toBeNull();
		status({});
		expect(auto()).toBeNull();
		status({ autoTitle: "Fix login bug" });
		status({ sessionId: "s2", title: null });
		expect(auto()).toBeUndefined();
	});

	it.each(["status", "list", "receipt first", "file released"])(
		"keeps the conversation and draft when a retried account switch replaces the session (%s)",
		async via => {
			seedTabs();
			const original = { ...tabInfo("t0", "/alpha"), accountId: "one", sessionId: "s-old", sessionPath: "/old" };
			const next = { ...original, accountId: "two", sessionId: "srv", sessionPath: "/new" };
			const { applyTabStatus, reconcileTabs } = useTabsStore.getState();
			applyTabStatus(original);
			fillLiveStores("old");
			const composer = sessionRuntimeStore<ComposerStore>("t0", "composer");
			beginModelRequest("t0", "two").settle(false);
			const retry = beginModelRequest("t0", "two");
			if (via === "list") {
				omp.tabs.list.mockResolvedValue([{ ...next, active: true }]);
				await reconcileTabs();
			} else {
				// The pool can announce the new account before the candidate's file.
				if (via === "receipt first") retry.settle(true);
				applyTabStatus({ ...original, accountId: "two", sessionPath: via === "file released" ? null : "/old" });
				if (via === "file released") retry.settle(true);
				applyTabStatus(next);
			}
			if (via === "status" || via === "list") {
				await expect(ensureTabRuntime("t0").command({ type: "prompt", message: "too early" })).rejects.toThrow(
					"model_selection_unconfirmed",
				);
				retry.settle(true);
			}
			await hydrateTabSession("t0");
			expect(useComposerStore.getState().draft).toBe("draft-old");
			expect(sessionRuntimeStore("t0", "composer")).toBe(composer);
			const visible = () => {
				const state = useMessagesStore.getState();
				return transcriptRows(state.messages, state.liveMessages, state.handoff);
			};
			expect(visible()).toEqual([msg("hello-old")]);
			expect(useMessagesStore.getState().messages).toEqual([]);
			expect(useQueueStore.getState().steering).toEqual([]);
			useMessagesStore.getState().appendMessage(msg("next"));
			expect(visible()).toEqual([msg("hello-old"), msg("next")]);
			applyTabStatus({ ...next, sessionId: "unrelated", sessionPath: "/other" });
			expect(useComposerStore.getState().draft).toBe("");
			expect(visible()).toEqual([]);
		},
	);

	it.each([
		{ kind: "provider_cli", provider: "claude_code" },
		{ kind: "provider_cli", provider: "codex" },
		{ kind: "provider_cli", provider: "antigravity" },
		{ kind: "direct_api", provider: "open_ai" },
		{ kind: "omp" },
	] as const)("shows the previous turn once after switching from stock OMP to %j", async backend => {
		seedTabs();
		const { applyTabStatus } = useTabsStore.getState();
		const tab = tabInfo("t0", "/alpha");
		applyTabStatus({ ...tab, backend: { kind: "omp" }, accountId: "one", sessionId: "before" });
		const turn: AgentMessage[] = [msg("question"), { ...msg("reply"), role: "assistant", timestamp: 2 }];
		useMessagesStore.setState({ messages: turn });
		useComposerStore.getState().setDraft("next");
		// Lane::on_agent_started seeds the new journal for CLI and Direct API accounts.
		const journal = backend.kind === "omp" ? [] : turn;
		omp.rpc.getState.mockResolvedValue(ok(serverState({ backend })));
		omp.rpc.getTranscriptPage.mockResolvedValue(ok({ messages: journal, totalMessages: journal.length }));
		const request = beginModelRequest("t0", "two");
		applyTabStatus({ ...tab, backend, accountId: "two", sessionId: "srv" });
		request.settle(true);
		await hydrateTabSession("t0");
		const { messages, liveMessages, handoff } = useMessagesStore.getState();
		const visible = transcriptRows(messages, liveMessages, handoff);
		expect(visible).toHaveLength(2);
		expect(visible).toEqual(turn);
		expect(messages).toEqual(journal);
		expect(useComposerStore.getState().draft).toBe("next");
	});

	it.each(["pending", "confirmed"])("discards a %s account handoff on switch_session", async phase => {
		seedTabs();
		const { applyTabStatus } = useTabsStore.getState();
		const tab = tabInfo("t0", "/alpha");
		applyTabStatus({ ...tab, accountId: "one", sessionId: "s-old" });
		fillLiveStores("old");
		const request = beginModelRequest("t0", "two");
		if (phase === "confirmed") request.settle(true);
		const reply = await ensureTabRuntime("t0").command({ type: "switch_session", sessionPath: "/other" });
		expect(reply.success).toBe(true);
		applyTabStatus({ ...tab, accountId: "two", sessionId: "other", sessionPath: "/other" });
		expect(useMessagesStore.getState().handoff).toEqual([]);
		expect(useComposerStore.getState().draft).toBe("");
	});

	it.each(["refused", "different account", "different folder", "different device"])(
		"does not carry a draft to an unrelated replacement (%s)",
		scenario => {
			seedTabs();
			const original = { ...tabInfo("t0", "/alpha"), accountId: "one", sessionId: "s-old" };
			const { applyTabStatus } = useTabsStore.getState();
			applyTabStatus(original);
			fillLiveStores("old");
			const pick = beginModelRequest("t0", "two");
			if (scenario === "refused") pick.settle(false);
			applyTabStatus({
				...original,
				sessionId: "another",
				accountId: scenario === "different account" ? "three" : "two",
				cwd: scenario === "different folder" ? "/beta" : original.cwd,
				device: scenario === "different device" ? "peer" : undefined,
			});
			expect(useComposerStore.getState().draft).toBe("");
			expect(useMessagesStore.getState().handoff).toEqual([]);
		},
	);

	it("retains unsent input when restarting an unpersisted session changes its identity", () => {
		seedTabs();
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "before-restart" });
		useComposerStore.getState().setDraft("unsent recovery draft");
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "starting",
			sessionId: "before-restart",
		});
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "after-restart" });
		expect(useComposerStore.getState()).toMatchObject({
			draft: "unsent recovery draft",
			sending: false,
		});
	});

	it("keeps the draft when a snapshot of the process being restarted lands during the restart", async () => {
		seedTabs();
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "before-restart" });
		useComposerStore.getState().setDraft("unsent recovery draft");
		// A hydration of the old process (a large transcript after a turn ends) is still in flight.
		const oldState = Promise.withResolvers<RpcResponse>();
		omp.rpc.getState.mockReturnValueOnce(oldState.promise);
		const stale = hydrateTabSession("t0");
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "starting",
			sessionId: "before-restart",
		});
		// The new process's ready must fetch afresh, never join the old process's read.
		const newState = Promise.withResolvers<RpcResponse>();
		omp.rpc.getState.mockReturnValueOnce(newState.promise);
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "before-restart" });
		const fresh = attachTabSession("t0");
		oldState.resolve(ok(serverState({ sessionId: "before-restart" })));
		await stale;
		expect(omp.rpc.getState).toHaveBeenCalledTimes(2);
		// Main pushes the id the new process reports before it hands that get_state back.
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "after-restart" });
		newState.resolve(ok(serverState({ sessionId: "after-restart" })));
		await fresh;
		expect(useComposerStore.getState().draft).toBe("unsent recovery draft");
	});

	it("keeps the draft when an agent_start re-sync of the process being restarted lands during the restart", async () => {
		seedTabs();
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "before-restart" });
		useSessionStore.setState({ sessionId: "before-restart" });
		useComposerStore.getState().setDraft("unsent recovery draft");
		const oldState = Promise.withResolvers<RpcResponse>();
		omp.rpc.getState.mockReturnValueOnce(oldState.promise);
		const stale = refreshSessionState("t0");
		// TAB_STATUS starting lands before the full status channel resets the session store.
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "starting",
			sessionId: "before-restart",
		});
		oldState.resolve(ok(serverState({ sessionId: "before-restart" })));
		await stale;
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "after-restart" });
		expect(useComposerStore.getState().draft).toBe("unsent recovery draft");
	});

	it("keeps the draft when a runtime-less hydration of the process being restarted lands during the restart", async () => {
		// Boot race: the active tab has no runtime yet, so hydration takes the legacy path.
		useTabsStore.setState({
			tabs: [
				{ kind: "agent", id: "t0", cwd: "/alpha", status: "ready", sessionId: "before-restart", unreadDone: false },
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		setFocusedSessionRuntime("t0");
		const oldState = Promise.withResolvers<RpcResponse>();
		omp.rpc.getState.mockReturnValueOnce(oldState.promise);
		const stale = hydrateSession();
		expect(sessionRuntime("t0")).toBeNull();
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "starting",
			sessionId: "before-restart",
		});
		useComposerStore.getState().setDraft("unsent recovery draft");
		oldState.resolve(ok(serverState({ sessionId: "before-restart" })));
		await stale;
		expect(useSessionStore.getState().sessionId).toBe("");
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready", sessionId: "after-restart" });
		expect(useComposerStore.getState().draft).toBe("unsent recovery draft");
	});
});

describe("tabs store switch", () => {
	it("openTab spawns in the current cwd, registers the tab, and switches to it", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);
		await useTabsStore.getState().reconcileTabs();
		useSessionStore.setState({ cwd: "/alpha" });
		omp.tabs.spawn.mockResolvedValue({ tabId: "t1" });

		const tabId = await useTabsStore.getState().openTab();

		expect(tabId).toBe("t1");
		expect(omp.tabs.spawn).toHaveBeenCalledWith({ cwd: "/alpha", sessionPath: undefined, kind: "agent" });
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1"]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
	});

	it("opens a plain new tab in Work from a bot before its registry has loaded (#1096)", async () => {
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/bots/maple"), botChatId: "maple" }]);
		await useTabsStore.getState().reconcileTabs();
		omp.tabs.spawn.mockResolvedValue({ tabId: "plain", cwd: "/work" });

		expect(await useTabsStore.getState().openTab()).toBe("plain");
		expect(omp.tabs.spawn).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({ cwd: undefined, kind: "agent", defaultWorkspace: true }),
		);
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
	});

	it.each([undefined, "studio"])("reserves only the bot folder on its own host (%s, #1096)", async device => {
		const bot = {
			id: "maple",
			device,
			name: "Maple",
			folder: "/private/tmp/bots/maple",
			home: "thread_home",
			sessions: ["thread_home", "/s/old.jsonl"],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: null,
			createdAt: "2026-12-01T00:00:00Z",
		};
		const previous = useBotsStore.getState().state;
		onTestFinished(() => useBotsStore.setState({ state: previous }));
		useBotsStore.setState({ state: { bots: [bot], items: [] } });
		const cwd = "/tmp/bots/maple";
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", cwd), device }]);
		await useTabsStore.getState().reconcileTabs();
		const { openTab } = useTabsStore.getState();
		expect(await openTab({ cwd, device })).toBeNull();
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.homeOnly"));
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();

		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "plain", cwd: "/work" });
		expect(await openTab({ device })).toBe("plain");
		expect(omp.tabs.spawn).toHaveBeenCalledExactlyOnceWith({ defaultWorkspace: true, kind: "agent", device });

		const worktree = { name: "worker", branch: "worker", baseCwd: "/project", path: "/project/tree" };
		for (const [tabId, args] of [
			["old", { cwd, sessionPath: "/s/old.jsonl", device }],
			["elsewhere", { cwd, device: device ? undefined : "studio" }],
			["worker", { cwd: worktree.path, worktree, device }],
		] as const) {
			omp.tabs.spawn.mockResolvedValueOnce({ tabId, cwd: args.cwd });
			expect(await openTab(args)).toBe(tabId);
			expect(omp.tabs.spawn).toHaveBeenLastCalledWith({
				...args,
				kind: "agent",
				...("sessionPath" in args && { tabId: expect.any(String) }),
			});
		}
	});

	it("keeps the resolved home when a pathless starting status beats the open response", async () => {
		seedTabs();
		const bot = { id: "bot", folder: "/bots/스풋게임즈", home: "thread_home" };
		omp.tabs.openBotChat.mockImplementationOnce(async () => {
			useTabsStore.getState().applyTabStatus({ ...tabInfo("home", bot.folder, "starting"), sessionPath: null });
			return { tabId: "home", sessionPath: bot.home };
		});
		expect(await openBotHome(bot)).toBe("home");
		await useTabsStore.getState().switchTab("t0");
		expect(await openBotHome(bot)).toBe("home");
		expect(omp.tabs.openBotChat).toHaveBeenCalledOnce();
		expect(stripTabsOf(useTabsStore.getState()).map(tab => tab.id)).toEqual(["t0", "t1", "t2", "home"]);
	});

	it("explains a bot home launch refusal when no account is connected", async () => {
		seedTabs();
		omp.tabs.openBotChat.mockRejectedValueOnce(new Error("[needs_account] No account connected."));
		expect(await openBotChat({ id: "bot", folder: "/bot" }, null)).toBeNull();
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("ipcError.needs_account"));
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
	});

	it.each([undefined, "peer"].flatMap(device => [false, true].map(home => ({ device, home }))))(
		"reuses the host's B tab while its path still reads A ($device, home=$home, #881)",
		async ({ device, home }) => {
			seedTabs("t1");
			const previous = "/s/A.jsonl";
			const current = "/s/B.jsonl";
			const bot = {
				id: "bot",
				folder: "/alpha",
				device,
				home: current,
				sessions: [current],
				sessionAliases: { [previous]: current },
			};
			useTabsStore.setState(({ tabs }) => ({
				tabs: tabs.map(tab => (tab.id === "t0" ? { ...tab, device, sessionPath: previous } : tab)),
			}));
			const list = [
				{ ...tabInfo("t0", bot.folder), device, sessionPath: current },
				tabInfo("t1", "/beta"),
				tabInfo("t2", "/gamma"),
			];
			omp.tabs.list.mockResolvedValue(list);
			if (device) {
				const remote = vi.spyOn(useRemoteStore, "getState").mockReturnValue({
					...useRemoteStore.getState(),
					state: {
						...useRemoteStore.getState().state!,
						hosts: [{ deviceId: device, name: "Desk", state: "online", platform: "darwin" }],
					},
				});
				onTestFinished(() => remote.mockRestore());
				omp.tabs.spawn.mockResolvedValueOnce({ tabId: "request" });
			} else {
				omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: "t0", attached: true });
			}
			const opened = await (home ? openBotHome(bot) : openBotChat(bot, current));
			if (device) {
				expect(omp.tabs.spawn).toHaveBeenCalledExactlyOnceWith(
					expect.objectContaining({
						device,
						...(home ? { botHome: { id: bot.id, rotate: false } } : { sessionPath: current }),
					}),
				);
				// A second peer view of the same host session redirects to the existing viewer.
				expect(opened).toBe("request");
				expect(useTabsStore.getState().tabs.some(tab => tab.id === opened)).toBe(true);
				await useTabsStore.getState().applyTabList(list, ["request"], { tabId: "t0" });
				expect(useTabsStore.getState().activeTabId).toBe("t0");
				// The delayed tab_status, not the viewer list, updates the session path.
				useTabsStore.getState().applyTabStatus(list[0]!);
			} else {
				expect(omp.tabs.openBotChat).toHaveBeenCalledExactlyOnceWith(
					bot.id,
					...(home ? [null, "home"] : [current, undefined]),
					expect.any(String),
				);
				expect(opened).toBe("t0");
			}
			expect(useTabsStore.getState().activeTabId).toBe("t0");
			expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
			expect(useTabsStore.getState().tabs[0]?.sessionPath).toBe(current);
		},
	);

	it("opens a local bot in the host-selected folder, focuses same-window live tabs without error, and never falls back to a regular open on external conflict", async () => {
		seedTabs();
		omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: "bot-tab", cwd: "/bot" });
		const bot = { id: "bot", folder: "/caller" };
		expect(await openBotChat(bot, null)).toBe("bot-tab");
		expect(omp.tabs.openBotChat).toHaveBeenCalledWith("bot", null, "home", undefined);
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "bot-tab")?.cwd).toBe("/bot");
		await useTabsStore.getState().switchTab("t1");
		// A session NOT held in this window (e.g. held in another window or external omp) surfaces occupied
		// and never falls back to an ordinary tabs.spawn.
		omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: null, refusal: "bot-chat-occupied" });
		expect(await openBotChat(bot, "/elsewhere")).toBeNull();
		expect(omp.tabs.openBotChat).toHaveBeenLastCalledWith("bot", "/elsewhere", undefined, expect.any(String));
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.launch.occupied"));

		// A session already open in a live tab of THIS window focuses cleanly and exits Settings without error.
		useToastStore.setState({ toasts: [] });
		omp.tabs.openBotChat.mockClear();
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t0" ? { ...tab, sessionPath: "/s" } : tab)),
		}));
		useUiStore.getState().openSettings("general");
		expect(await openBotChat(bot, "/s")).toBe("t0");
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useToastStore.getState().toasts).toEqual([]);

		// Same active tab while on Settings (and matching a Windows/macOS path alias) also exits Settings cleanly.
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t0" ? { ...tab, sessionPath: "C:\\Users\\Alice\\.omp\\bot-home.jsonl" } : tab,
			),
		}));
		useUiStore.getState().openSettings("general");
		expect(await openBotChat(bot, "c:/users/alice/.omp/bot-home.jsonl")).toBe("t0");
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useToastStore.getState().toasts).toEqual([]);

		// Even when main reports same-window `owned` (e.g. a symlink alias only main resolved), openBotChat
		// focuses that tab and exits Settings without showing the occupied toast.
		useUiStore.getState().openSettings("general");
		omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: null, ownerTabId: "t0", ownerWinId: 1, refusal: "owned" });
		expect(await openBotChat(bot, "/symlink-alias/bot-home.jsonl")).toBe("t0");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useToastStore.getState().toasts).toEqual([]);

		// A shared/hosted view (`shared: true`) in this window is NOT owned by this window: openBotChat MUST
		// still route through Main so cross-window / hosted ownership checks are never bypassed.
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t0" ? { ...tab, sessionPath: "/shared-bot-chat.jsonl", shared: true } : tab,
			),
			activeTabId: "t1",
		}));
		omp.tabs.openBotChat.mockClear();
		omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: null, refusal: "bot-chat-occupied" });
		expect(await openBotChat(bot, "/shared-bot-chat.jsonl")).toBeNull();
		expect(omp.tabs.openBotChat).toHaveBeenCalledWith("bot", "/shared-bot-chat.jsonl", undefined, expect.any(String));
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.launch.occupied"));

		// A dormant (`asleep`) or unopened bot chat clicked via a path alias resolves back to the bot's exact
		// registered session path before calling Main's openBotChat (so Rust `chat_pins` exact lookup matches).
		useToastStore.setState({ toasts: [] });
		const botWithRegistered = {
			id: "bot",
			folder: "/private/var/bots/ada",
			home: "/private/var/bots/ada/home.jsonl",
			sessions: ["/private/var/bots/ada/home.jsonl"],
		};
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t0"
					? { ...tab, sessionPath: "/private/var/bots/ada/home.jsonl", status: "asleep", shared: undefined }
					: tab,
			),
			activeTabId: "t1",
		}));
		omp.tabs.openBotChat.mockClear();
		omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: "bot-woken", cwd: botWithRegistered.folder });
		expect(await openBotChat(botWithRegistered, "/var/bots/ada/home.jsonl")).toBe("bot-woken");
		expect(omp.tabs.openBotChat).toHaveBeenCalledWith(
			"bot",
			"/private/var/bots/ada/home.jsonl",
			undefined,
			expect.any(String),
		);
		// Ordinary legacy sessions returned by openBotChat MUST NOT be stamped speculatively with `botChatId`:
		// `botChatId` comes solely from Main's authoritative tab info (`reconcileTabs` / `TAB_STATUS`).
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "bot-woken")?.botChatId).toBeUndefined();
		omp.tabs.list.mockResolvedValueOnce([
			{ ...tabInfo("bot-woken", botWithRegistered.folder), botChatId: "bot", active: true },
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "bot-woken")?.botChatId).toBe("bot");
	});

	it("opens Work as an agent in the main-owned default workspace", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);
		await useTabsStore.getState().reconcileTabs();
		useSessionStore.setState({ cwd: "/alpha" });
		omp.tabs.spawn.mockResolvedValue({ tabId: "t-work", cwd: "/Users/test/.omp/work" });

		const tabId = await useTabsStore.getState().openTab({ work: true });

		expect(tabId).toBe("t-work");
		expect(omp.tabs.spawn).toHaveBeenCalledWith({
			cwd: undefined,
			sessionPath: undefined,
			kind: "agent",
			defaultWorkspace: true,
			worktree: undefined,
		});
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t-work")?.cwd).toBe("/Users/test/.omp/work");
	});

	it("hydrates a fresh tab when its ready push beats full route wiring", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);
		await useTabsStore.getState().reconcileTabs();
		useSessionStore.setState({ cwd: "/alpha", status: "ready" });
		omp.tabs.spawn.mockResolvedValue({ tabId: "t1" });
		const route = Promise.withResolvers<boolean>();
		omp.tabs.setActive.mockReturnValueOnce(route.promise);

		const opening = useTabsStore.getState().openTab({ kind: "chat" });
		await Promise.resolve();
		await Promise.resolve();
		expect(omp.tabs.setActive).toHaveBeenCalledWith("t1");

		// The light per-tab channel reports ready before main finishes attaching
		// the full active-tab channel, so no full ready event will replay.
		useTabsStore.getState().applyTabStatus({ kind: "chat", tabId: "t1", cwd: "/alpha", status: "ready" });
		route.resolve(true);
		await opening;

		expect(useSessionStore.getState().status).toBe("ready");
		expect(useSessionStore.getState().sessionId).toBe("srv");
		expect(omp.rpc.getState).toHaveBeenCalled();
	});

	it("keeps shortcuts live when a new tab opens while the boot reconcile's route is in flight", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);
		const bootRoute = Promise.withResolvers<boolean>();
		omp.tabs.setActive.mockReturnValueOnce(bootRoute.promise);
		const booting = useTabsStore.getState().reconcileTabs();
		await vi.waitFor(() => expect(omp.tabs.setActive).toHaveBeenCalledWith("t0"));

		// ⌘T lands before main answers the boot route: the switch to t1 begins behind it.
		omp.tabs.spawn.mockResolvedValue({ tabId: "t1" });
		const opening = useTabsStore.getState().openTab();
		await vi.waitFor(() => expect(useTabsStore.getState().activeTabId).toBe("t1"));
		expect(acceptsActiveTabEvents()).toBe(false);

		bootRoute.resolve(true);
		await booting;
		await opening;

		expect(omp.tabs.setActive).toHaveBeenLastCalledWith("t1");
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		// The switch settled on t1, so the keymap (which refuses chords while a route is unsettled) takes ⌘, again.
		expect(acceptsActiveTabEvents()).toBe(true);
	});

	it("reports a failed spawn as an error toast without mutating the tab list", async () => {
		seedTabs();
		omp.tabs.spawn.mockResolvedValue(null);

		const tabId = await useTabsStore.getState().openTab();

		expect(tabId).toBeNull();
		expect(useTabsStore.getState().tabs).toHaveLength(3);
		expect(useToastStore.getState().toasts.some(toast => toast.variant === "error")).toBe(true);
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(omp.tabs.setActive).not.toHaveBeenCalledWith("t5");
	});

	it("surfaces a kind-mismatch refusal as an error toast and adds no tab", async () => {
		seedTabs();
		omp.tabs.spawn.mockResolvedValue({ tabId: null, refusal: "kind-mismatch" });

		const tabId = await useTabsStore.getState().openTab({ sessionPath: "/sessions/agent.jsonl", kind: "chat" });

		expect(tabId).toBeNull();
		expect(useTabsStore.getState().tabs).toHaveLength(3);
		expect(useToastStore.getState().toasts.some(toast => toast.variant === "error")).toBe(true);
		expect(omp.tabs.setActive).not.toHaveBeenCalledWith("t5");
	});

	it("opens the missing-folder sheet for a session whose folder disk care saved, and restoring opens it there", async () => {
		seedTabs();
		useToastStore.setState({ toasts: [] });
		const saved = { id: "sv1", branch: "omp/agent/x", removedAt: 1_800_000_000_000 };
		omp.tabs.spawn.mockResolvedValueOnce({
			tabId: null,
			refusal: "folder-missing",
			folder: "/wt/gui-agent-x",
			saved,
		});

		expect(await useTabsStore.getState().openTab({ sessionPath: "/sessions/worktree.jsonl" })).toBeNull();
		expect(useUiStore.getState().missingFolder).toEqual({
			sessionPath: "/sessions/worktree.jsonl",
			folder: "/wt/gui-agent-x",
			saved,
		});
		expect(useToastStore.getState().toasts).toEqual([]);
		expect(omp.tabs.spawn).toHaveBeenCalledTimes(1);

		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "t5" });
		await useTabsStore.getState().openTab({ sessionPath: "/sessions/worktree.jsonl", restoreSaved: true });
		expect(omp.tabs.spawn.mock.calls[1]?.[0]).toMatchObject({
			sessionPath: "/sessions/worktree.jsonl",
			restoreSaved: true,
		});
	});

	it("opens the sheet with nothing saved to restore, naming the paired device, and toasts nothing", async () => {
		seedTabs();
		useToastStore.setState({ toasts: [] });
		omp.tabs.spawn.mockResolvedValue({ tabId: null, refusal: "folder-missing", folder: "/wt/gui-agent-y" });

		expect(
			await useTabsStore.getState().openTab({ sessionPath: "/sessions/gone.jsonl", device: "dev-1" }),
		).toBeNull();
		expect(useUiStore.getState().missingFolder).toEqual({
			sessionPath: "/sessions/gone.jsonl",
			device: "dev-1",
			folder: "/wt/gui-agent-y",
		});
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("says a restore that failed, and keeps the sheet open to try again", async () => {
		seedTabs();
		const saved = { id: "sv1", branch: "omp/agent/x", removedAt: 1 };
		omp.tabs.spawn.mockResolvedValue({ tabId: null, refusal: "folder-missing", folder: "/wt/gui-agent-x", saved });

		await useTabsStore.getState().openTab({ sessionPath: "/sessions/worktree.jsonl", restoreSaved: true });
		expect(useUiStore.getState().missingFolder?.saved).toEqual(saved);
		expect(useToastStore.getState().toasts.some(toast => toast.message.includes("/wt/gui-agent-x"))).toBe(true);
	});

	it("an owned refusal naming a tab of this window it has not listed yet switches to that tab, never asks for another window", async () => {
		// A web page's open: its own window already holds the session (a tab main restored while the page loaded).
		seedTabs();
		const openInNewWindow = vi.fn(async () => true);
		Object.assign(omp, { sessions: { openInNewWindow } });
		omp.tabs.spawn.mockResolvedValue({ tabId: null, refusal: "owned", ownerTabId: "t9", ownerWinId: -1 });
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/alpha"), active: true, visible: true },
			tabInfo("t1", "/beta"),
			tabInfo("t2", "/gamma"),
			{ ...tabInfo("t9", "/delta"), sessionPath: "/sessions/held.jsonl" },
		]);

		const tabId = await useTabsStore.getState().openTab({ sessionPath: "/sessions/held.jsonl" });

		expect(tabId).toBe("t9");
		expect(useTabsStore.getState().activeTabId).toBe("t9");
		expect(openInNewWindow).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).toHaveBeenCalledTimes(1);
	});

	it("fires SET_ACTIVE_TAB before hydrating from the target sidecar", async () => {
		seedTabs();

		await useTabsStore.getState().switchTab("t1");

		expect(omp.tabs.setActive).toHaveBeenCalledWith("t1");
		expect(omp.rpc.getState).toHaveBeenCalled();
		const setActiveOrder = omp.tabs.setActive.mock.invocationCallOrder[0];
		const getStateOrder = omp.rpc.getState.mock.invocationCallOrder[0];
		expect(setActiveOrder).toBeDefined();
		expect(getStateOrder).toBeDefined();
		expect(setActiveOrder!).toBeLessThan(getStateOrder!);
	});

	it("closes outgoing session overlays while keeping the open destination page", async () => {
		seedTabs();
		useUiStore.getState().openActiveTools();
		useUiStore.getState().openModes();
		useUiStore.getState().openInsights("usage");
		useForkHandoffStore.getState().openHandoffDialog();

		await useTabsStore.getState().switchTab("t1");

		expect(useUiStore.getState().activeToolsOpen).toBe(false);
		expect(useUiStore.getState().modesOpen).toBe(false);
		expect(useForkHandoffStore.getState().handoffDialogOpen).toBe(false);
		expect(useUiStore.getState().destination).toBe("insights");
		expect(useUiStore.getState().insightsTab).toBe("usage");
	});

	it("serializes rapid switches and hydrates only the latest visible tab", async () => {
		seedTabs();
		const firstRoute = Promise.withResolvers<boolean>();
		const secondRoute = Promise.withResolvers<boolean>();
		omp.tabs.setActive.mockReturnValueOnce(firstRoute.promise).mockReturnValueOnce(secondRoute.promise);

		const firstSwitch = useTabsStore.getState().switchTab("t1");
		const secondSwitch = useTabsStore.getState().switchTab("t2");
		await Promise.resolve();

		// UI selection remains immediate even while main-process routing catches up.
		expect(useTabsStore.getState().activeTabId).toBe("t2");
		expect(acceptsActiveTabEvents()).toBe(false);
		expect(omp.tabs.setActive).toHaveBeenCalledTimes(1);

		firstRoute.resolve(true);
		await firstSwitch;
		expect(omp.tabs.setActive).toHaveBeenCalledTimes(2);
		// The superseded t1 route must not hydrate into t2's visible stores.
		expect(acceptsActiveTabEvents()).toBe(false);
		expect(omp.rpc.getState).not.toHaveBeenCalled();

		secondRoute.resolve(true);
		await Promise.all([firstSwitch, secondSwitch]);

		expect(omp.tabs.setActive.mock.calls.map(call => call[0])).toEqual(["t1", "t2"]);
		expect(omp.rpc.getState).toHaveBeenCalledTimes(1);
		expect(useTabsStore.getState().activeTabId).toBe("t2");
		expect(acceptsActiveTabEvents()).toBe(true);
	});

	it("snapshots the current tab's slices and restores the target's — draft included", async () => {
		seedTabs();
		fillLiveStores("t0");

		// Gate the transcript so the restored (pre-hydrate) state is observable.
		const gate = Promise.withResolvers<RpcResponse>();
		omp.rpc.getTranscriptPage.mockReturnValueOnce(gate.promise);
		const firstSwitch = useTabsStore.getState().switchTab("t1");

		// t1 has no bundle: stores reset to empty instantly, before any RPC settles.
		expect(useComposerStore.getState().draft).toBe("");
		expect(useComposerStore.getState().images).toEqual([]);
		expect(useMessagesStore.getState().messages).toEqual([]);
		expect(useSessionStore.getState().sessionId).toBe("");
		expect(useExtensionUiStore.getState().pendingRequests).toEqual([]);
		expect(useExtensionUiStore.getState().statusWidgets).toEqual({});

		gate.resolve(ok({ messages: [msg("server-t1")] }));
		await firstSwitch;

		// Hydrate applied the target sidecar's state; the (empty) draft is untouched.
		expect(useSessionStore.getState().sessionId).toBe("srv");
		expect(useMessagesStore.getState().messages.map(m => messageText(m))).toEqual(["server-t1"]);

		// t0's bundle is parked; t1 now gets its own recognizable live state.
		fillLiveStores("t1");
		pushTabExtensionUiRequest("t0", {
			type: "extension_ui_request",
			id: "ui-t0-late",
			method: "confirm",
			title: "Late t0 request",
			message: "Still belongs to t0",
		});
		expect(useExtensionUiStore.getState().pendingRequests.map(request => request.id)).toEqual(["ui-t1"]);
		const gate2 = Promise.withResolvers<RpcResponse>();
		omp.rpc.getTranscriptPage.mockReturnValueOnce(gate2.promise);
		const secondSwitch = useTabsStore.getState().switchTab("t0");

		// Instant restore of t0's parked bundle — every slice, before hydrate.
		expect(useComposerStore.getState().draft).toBe("draft-t0");
		expect(useComposerStore.getState().images[0]?.content.data).toBe("image-t0");
		expect(useMessagesStore.getState().messages.map(m => messageText(m))).toEqual(["hello-t0"]);
		expect(useSessionStore.getState().sessionId).toBe("s-t0");
		expect(useSessionStore.getState().sessionName).toBe("Session t0");
		expect(useSessionStore.getState().goal?.objective).toBe("goal-t0");
		expect(useTodoStore.getState().phases.map(phase => phase.name)).toEqual(["phase-t0"]);
		expect(useQueueStore.getState().steering.map(entry => entry.id)).toEqual(["q-t0"]);
		expect(useSubagentsStore.getState().subagents.has("a-t0")).toBe(true);
		expect(useModelStore.getState().model?.id).toBe("m-t0");
		expect(useModelStore.getState().fastModeEnabled).toBe(true);
		expect(useExtensionUiStore.getState().pendingRequests.map(request => request.id)).toEqual([
			"ui-t0",
			"ui-t0-late",
		]);
		expect(useExtensionUiStore.getState().statusWidgets).toEqual({ "status-t0": "Status t0" });
		expect(useExtensionUiStore.getState().widgetPanels).toEqual({ "widget-t0": ["Widget t0"] });

		gate2.resolve(ok({ messages: [msg("hello-t0")] }));
		await secondSwitch;

		// Hydrate never touches the composer draft: t0's draft survives the switch.
		expect(useComposerStore.getState().draft).toBe("draft-t0");

		// …and t1's bundle parked its own draft, restored on the way back.
		await useTabsStore.getState().switchTab("t1");
		expect(useComposerStore.getState().draft).toBe("draft-t1");
		expect(useComposerStore.getState().images[0]?.content.data).toBe("image-t1");
		expect(useExtensionUiStore.getState().pendingRequests.map(request => request.id)).toEqual(["ui-t1"]);
	});

	it("restores a failed submit to its background tab without touching the visible composer", async () => {
		seedTabs();
		fillLiveStores("t0");
		await useTabsStore.getState().switchTab("t1");
		useComposerStore.getState().setDraft("visible-t1");

		restoreTabComposer("t0", "replaced-session", "stale-submit", []);
		restoreTabComposer("t0", "s-t0", "failed-t0", [
			{ content: { type: "image", data: "failed-image", mimeType: "image/png" }, preview: "failed-preview" },
		]);

		expect(useComposerStore.getState().draft).toBe("visible-t1");
		expect(useComposerStore.getState().images).toEqual([]);

		await useTabsStore.getState().switchTab("t0");
		// Joined like the abort and dequeue restores (`omp:fill-composer` prepend): a blank line between.
		expect(useComposerStore.getState().draft).toBe("failed-t0\n\ndraft-t0");
		expect(useComposerStore.getState().images.map(image => image.content.data)).toEqual(["failed-image", "image-t0"]);
	});

	it("shows the cached running tab before either IPC answers, then refreshes once after routing", async () => {
		seedTabs();
		useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "running"));
		const cached = msg("cached");
		sessionRuntimeStore<MessagesStore>("t1", "messages")!.setState({ messages: [cached] });
		const route = Promise.withResolvers<boolean>();
		const started = Promise.withResolvers<void>();
		const page = Promise.withResolvers<RpcResponse>();
		omp.tabs.setActive.mockReturnValueOnce(route.promise);
		omp.rpc.getTranscriptPage.mockImplementationOnce(() => {
			started.resolve();
			return page.promise;
		});

		const switching = useTabsStore.getState().switchTab("t1");
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(useMessagesStore.getState().messages[0]).toBe(cached);
		expect(useSessionStore.getState()).toMatchObject({ isStreaming: true, status: "ready" });
		expect(acceptsActiveTabEvents()).toBe(false);
		await useTabsStore.getState().switchTab("t1");
		expect(omp.rpc.getTranscriptPage).not.toHaveBeenCalled();

		route.resolve(true);
		await started.promise;
		expect(acceptsActiveTabEvents()).toBe(true);
		expect(useMessagesStore.getState().messages[0]).toBe(cached);
		page.resolve(ok({ messages: [msg("advanced")], totalMessages: 1 }));
		await switching;
		expect(useMessagesStore.getState().messages).toEqual([msg("advanced")]);
		expect(useSessionStore.getState().isStreaming).toBe(false);
		expect(omp.tabs.setActive).toHaveBeenCalledTimes(1);
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalledTimes(1);
	});

	it("steps past a running tab while its refresh is pending without losing focus to the late reply", async () => {
		seedTabs();
		useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "running"));
		const started = Promise.withResolvers<void>();
		const page = Promise.withResolvers<RpcResponse>();
		omp.rpc.getTranscriptPage.mockImplementationOnce(() => {
			started.resolve();
			return page.promise;
		});
		const switching = useTabsStore.getState().switchTab("t1");
		await started.promise;
		const state = useTabsStore.getState();
		const ids = stripTabsOf(state).map(tab => tab.id);
		await state.switchTab(ids[ids.indexOf(state.activeTabId!) + 1]!);
		page.resolve(ok({ messages: [msg("late")] }));
		await switching;
		expect(useTabsStore.getState().activeTabId).toBe("t2");
		expect(useMessagesStore.getState().messages).toEqual([]);
		expect(omp.tabs.setActive).toHaveBeenLastCalledWith("t2");
	});

	it("updates recent tabs only for navigation or membership changes", async () => {
		seedTabs();
		const stop = installTabHistory();
		try {
			const initial = useTabHistoryStore.getState();
			useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "running"));
			expect(useTabHistoryStore.getState()).toBe(initial);
			await useTabsStore.getState().switchTab("t1");
			expect(useTabHistoryStore.getState().mru).toEqual(["t1", "t0", "t2"]);
			useTabsStore.setState(state => ({ tabs: [state.tabs[1]!, state.tabs[2]!, { ...state.tabs[0]!, id: "new" }] }));
			expect(useTabHistoryStore.getState().mru).toEqual(["t1", "t2", "new"]);
		} finally {
			stop();
		}
	});

	it("returns to the previous tab when the destination closes while its transcript is loading", async ({
		onTestFinished,
	}) => {
		seedTabs();
		onTestFinished(installTabHistory());
		useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "running"));
		const started = Promise.withResolvers<void>();
		const page = Promise.withResolvers<RpcResponse>();
		omp.rpc.getTranscriptPage.mockImplementationOnce(() => {
			started.resolve();
			return page.promise;
		});
		const switching = useTabsStore.getState().switchTab("t1");
		await started.promise;
		await useTabsStore.getState().closeTab("t1");
		page.resolve(ok({ messages: [] }));
		await switching;
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(omp.tabs.setActive).toHaveBeenLastCalledWith("t0");
		expect(acceptsActiveTabEvents()).toBe(true);
		expect(sessionRuntime("t1")).toBeNull();
	});

	it("stamps the outgoing tab's chip when it was streaming in the foreground", async () => {
		seedTabs();
		useSessionStore.setState({ isStreaming: true });

		await useTabsStore.getState().switchTab("t1");

		const t0 = useTabsStore.getState().tabs.find(tab => tab.id === "t0");
		expect(t0?.status).toBe("running");
	});

	it("surfaces a SET_ACTIVE_TAB failure, re-converges from GET_TABS, and hydrates after the retry", async () => {
		seedTabs();
		useToastStore.setState({ toasts: [] });
		omp.tabs.setActive.mockRejectedValueOnce(new Error("routing wedged"));
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")]);

		await useTabsStore.getState().switchTab("t1");

		// Surfaced, not swallowed…
		expect(useToastStore.getState().toasts.some(toast => toast.title === "Couldn't switch tab")).toBe(true);
		// …re-converged from GET_TABS — reconcile retries SET_ACTIVE_TAB for the
		// renderer's pick, so a transient failure re-points routing here…
		expect(omp.tabs.list).toHaveBeenCalled();
		expect(omp.tabs.setActive).toHaveBeenCalledTimes(2);
		// …then hydrate paints the target instead of leaving the restored empty
		// bundle on screen after the successful retry.
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalledTimes(1);
	});

	it("treats a false SET_ACTIVE_TAB reply as a routing failure and recovers on retry", async () => {
		seedTabs();
		useToastStore.setState({ toasts: [] });
		omp.tabs.setActive.mockResolvedValueOnce(false);
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")]);

		await useTabsStore.getState().switchTab("t1");

		expect(useToastStore.getState().toasts.some(toast => toast.title === "Couldn't switch tab")).toBe(true);
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalledTimes(1);
	});

	it("does not hydrate when both the tab route and reconciliation route fail", async () => {
		seedTabs();
		omp.tabs.setActive.mockResolvedValueOnce(false).mockResolvedValueOnce(false);
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")]);

		await useTabsStore.getState().switchTab("t1");

		expect(omp.rpc.getTranscriptPage).not.toHaveBeenCalled();
		// A second click on the already painted tab retries a route that never landed.
		await useTabsStore.getState().switchTab("t1");
		expect(acceptsActiveTabEvents()).toBe(true);
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalledOnce();
	});
});

describe("tabs store close", () => {
	it("keeps the last tab open", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);
		await useTabsStore.getState().reconcileTabs();

		await useTabsStore.getState().closeTab("t0");

		expect(useTabsStore.getState().tabs).toHaveLength(1);
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("closing the active tab activates its right neighbor first, then releases", async () => {
		seedTabs("t1");

		await useTabsStore.getState().closeTab("t1");

		const state = useTabsStore.getState();
		expect(state.tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(state.activeTabId).toBe("t2");
		// Neighbor was activated BEFORE the release hit main.
		expect(omp.tabs.setActive).toHaveBeenCalledWith("t2");
		expect(omp.tabs.close).toHaveBeenCalledWith("t1");
		const setActiveOrder = omp.tabs.setActive.mock.invocationCallOrder[0];
		const closeOrder = omp.tabs.close.mock.invocationCallOrder[0];
		expect(setActiveOrder!).toBeLessThan(closeOrder!);
		// The closed tab's parked bundle is gone.
		expect(state.bundles.has("t1")).toBe(false);
	});

	it("closing the last tab in the strip activates its left neighbor", async () => {
		seedTabs("t2");

		await useTabsStore.getState().closeTab("t2");

		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1"]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
	});

	it("closing the active tab goes back to the tab focused before it, not to a neighbour", async () => {
		seedTabs("t0");
		useTabHistoryStore.setState({ mru: ["t0", "gone", "t2", "t1"] });
		try {
			await useTabsStore.getState().closeTab("t0");
			expect(useTabsStore.getState().activeTabId).toBe("t2");
			expect(omp.tabs.setActive).toHaveBeenCalledWith("t2");
		} finally {
			useTabHistoryStore.setState({ mru: [] });
		}
	});

	it("closing a background tab leaves the active tab attached", async () => {
		seedTabs("t0");

		await useTabsStore.getState().closeTab("t1");

		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(omp.tabs.setActive).not.toHaveBeenCalledWith("t5");
		expect(omp.tabs.close).toHaveBeenCalledWith("t1");
	});

	it("asks before closing the tab that owns unsaved Files edits, and closes it once they are discarded", async () => {
		seedTabs("t0");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1", pendingFileSwitch: null });
		try {
			await useTabsStore.getState().closeTab("t1");
			expect(omp.tabs.close).not.toHaveBeenCalled();
			expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
			expect(useUiStore.getState().pendingFileSwitch).toEqual({ discardedForTabClose: "t1" });

			// Another tab closes as usual: the edits are not its own.
			await useTabsStore.getState().closeTab("t2");
			expect(omp.tabs.close).toHaveBeenCalledWith("t2");

			// Cancel drops the request and keeps the edits and the tab.
			useUiStore.getState().resolveFileSwitch(false);
			expect(useUiStore.getState()).toMatchObject({
				pendingFileSwitch: null,
				discardedForTabClose: null,
				fileEditDirty: true,
			});

			await useTabsStore.getState().closeTab("t1");
			useUiStore.getState().resolveFileSwitch(true);
			expect(useUiStore.getState()).toMatchObject({ discardedForTabClose: "t1", fileEditDirty: false });
		} finally {
			useUiStore.setState({
				fileEditDirty: false,
				fileEditTabId: null,
				pendingFileSwitch: null,
				discardedForTabClose: null,
			});
		}
	});

	it("remembers saved sessions it closes and reopens the most recent one where it ran", async () => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t1"
					? { ...tab, sessionPath: "/s/beta.jsonl", title: "Beta plan", device: "host-b" }
					: tab.id === "t2"
						? { ...tab, sessionPath: "/s/gamma.jsonl", kind: "chat" }
						: tab,
			),
		}));
		await useTabsStore.getState().closeTab("t1");
		await useTabsStore.getState().closeTab("t2");
		expect(useTabsStore.getState().closedTabs.map(tab => tab.sessionPath)).toEqual([
			"/s/beta.jsonl",
			"/s/gamma.jsonl",
		]);

		omp.tabs.spawn.mockResolvedValue({ tabId: "t9", cwd: "/gamma" });
		expect(await useTabsStore.getState().reopenClosedTab()).toBe("t9");
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith({
			sessionPath: "/s/gamma.jsonl",
			kind: "chat",
			tabId: expect.any(String),
		});
		expect(useTabsStore.getState().closedTabs.map(tab => tab.sessionPath)).toEqual(["/s/beta.jsonl"]);

		omp.tabs.spawn.mockResolvedValue({ tabId: "t8", cwd: "/beta" });
		await useTabsStore.getState().reopenClosedTab();
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith({
			cwd: "/beta",
			sessionPath: "/s/beta.jsonl",
			kind: "agent",
			device: "host-b",
			tabId: expect.any(String),
		});
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t9", "t8"]);
		expect(omp.tabs.reorder).not.toHaveBeenCalled();
	});

	it("reopens a closed tab on the backend and resume handle it ran on, an Antigravity journal id included", async () => {
		const agy = { kind: "provider_cli", provider: "antigravity" } as const;
		const claude = { kind: "provider_cli", provider: "claude_code" } as const;
		const codex = { kind: "provider_cli", provider: "codex" } as const;
		const cases = [
			// A first message agy refused (or Stop before init): the turn end gave the tab only its Momo journal id.
			{
				sessionPath: "momo-pending-0a1b",
				backend: agy,
				resumeHandle: { backend: agy, nativeId: "momo-pending-0a1b", cwd: "/beta" },
			},
			{
				sessionPath: "conv-agy-7",
				backend: agy,
				resumeHandle: { backend: agy, nativeId: "conv-agy-7", cwd: "/beta" },
			},
			{
				sessionPath: "claude-sess-3",
				backend: claude,
				resumeHandle: { backend: claude, nativeId: "claude-sess-3", cwd: "/beta" },
			},
			{
				sessionPath: "thread-99",
				backend: codex,
				resumeHandle: { backend: codex, nativeId: "thread-99", cwd: "/beta", checkpointCursor: "4" },
			},
			// Stock OMP: its session file is all it needs.
			{ sessionPath: "/s/omp.jsonl" },
		];
		for (const [at, { sessionPath, backend, resumeHandle }] of cases.entries()) {
			seedTabs("t0");
			useTabsStore.setState({ closedTabs: [] });
			// A closed id stays closed for this window: each case is its own tab.
			const closing = `c${at}`;
			useTabsStore.getState().applyTabStatus({
				kind: "agent",
				tabId: closing,
				cwd: "/beta",
				status: "ready",
				sessionPath,
				...(backend ? { backend } : {}),
				...(resumeHandle ? { resumeHandle } : {}),
			});
			await useTabsStore.getState().closeTab(closing);
			const tabId = `r${at}`;
			omp.tabs.spawn.mockResolvedValue({ tabId, cwd: "/beta" });
			expect(await useTabsStore.getState().reopenClosedTab()).toBe(tabId);
			expect(omp.tabs.spawn).toHaveBeenLastCalledWith({
				cwd: "/beta",
				sessionPath,
				kind: "agent",
				...(backend ? { backend } : {}),
				...(resumeHandle ? { resumeHandle } : {}),
				tabId: expect.any(String),
			});
		}

		// A backend switch drops the core's handle; the next snapshot has none, so the old one is not reopened.
		seedTabs("t0");
		useTabsStore.setState({ closedTabs: [] });
		const tab = {
			kind: "agent",
			tabId: "c-switch",
			cwd: "/beta",
			status: "ready",
			sessionPath: "thread-99",
		} as const;
		useTabsStore.getState().applyTabStatus({ ...tab, backend: codex, resumeHandle: cases[3]?.resumeHandle });
		useTabsStore.getState().applyTabStatus({ ...tab, backend: claude });
		await useTabsStore.getState().closeTab("c-switch");
		expect(useTabsStore.getState().closedTabs).toEqual([
			expect.not.objectContaining({ resumeHandle: expect.anything() }),
		]);
	});

	it("remembers and reopens the same session path independently on each computer", async () => {
		seedTabs();
		const sessionPath = "/s/same.jsonl";
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t0"
					? tab
					: {
							...tab,
							sessionPath,
							device: tab.id === "t2" ? "host" : undefined,
						},
			),
		}));
		await useTabsStore.getState().closeTab("t1");
		await useTabsStore.getState().closeTab("t2");
		expect(useTabsStore.getState().closedTabs.map(tab => tab.device)).toEqual([undefined, "host"]);
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "remote" }).mockResolvedValueOnce({ tabId: "local" });
		expect(await useTabsStore.getState().reopenClosedTab()).toBe("remote");
		expect(useTabsStore.getState().closedTabs.map(tab => tab.device)).toEqual([undefined]);
		expect(await useTabsStore.getState().reopenClosedTab()).toBe("local");
	});

	it("forgets an unsaved session on close and says so when nothing is left to reopen", async () => {
		seedTabs("t0");
		useToastStore.setState({ toasts: [] });
		await useTabsStore.getState().closeTab("t1");
		expect(useTabsStore.getState().closedTabs).toEqual([]);
		expect(await useTabsStore.getState().reopenClosedTab()).toBeNull();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual(["No closed tab to reopen"]);
	});

	it("keeps a reopen entry when the reopen fails so the user can retry", async () => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
		}));
		await useTabsStore.getState().closeTab("t1");
		omp.tabs.spawn.mockResolvedValue(null);
		expect(await useTabsStore.getState().reopenClosedTab()).toBeNull();
		expect(useTabsStore.getState().closedTabs.map(tab => tab.sessionPath)).toEqual(["/s/beta.jsonl"]);
	});

	it("a deleted session's tab closes like a closed tab, and the closed-tab history forgets the session", async () => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
			closedTabs: [
				{ sessionPath: "/s/beta.jsonl", cwd: "/beta", kind: "agent" },
				{ sessionPath: "/s/kept.jsonl", cwd: "/kept", kind: "agent" },
			],
		}));

		expect(await useTabsStore.getState().closeDeletedSession("/s/beta.jsonl", "t1")).toBe(true);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(omp.tabs.close).toHaveBeenCalledWith("t1", undefined, { rejectIfBusy: true });
		// No session takes its place, and ⇧⌘T cannot bring the deleted one back.
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useTabsStore.getState().closedTabs.map(tab => tab.sessionPath)).toEqual(["/s/kept.jsonl"]);

		// A stored session no tab holds: only the history forgets it.
		expect(await useTabsStore.getState().closeDeletedSession("/s/kept.jsonl", undefined)).toBe(true);
		expect(useTabsStore.getState().closedTabs).toEqual([]);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
	});

	it("the window's last tab gives way to the empty start tab, not to a new session", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);
		await useTabsStore.getState().reconcileTabs();
		useTabsStore.setState(state => ({ tabs: state.tabs.map(tab => ({ ...tab, sessionPath: "/s/alpha.jsonl" })) }));
		omp.tabs.spawn.mockResolvedValue({ tabId: "start", cwd: "/work" });

		expect(await useTabsStore.getState().closeDeletedSession("/s/alpha.jsonl", "t0")).toBe(true);
		expect(omp.tabs.spawn).toHaveBeenCalledWith({ kind: "agent", defaultWorkspace: true, placeholder: true });
		const state = useTabsStore.getState();
		expect(state.tabs).toEqual([expect.objectContaining({ id: "start", placeholder: true })]);
		expect(state.activeTabId).toBe("start");
		expect(omp.tabs.close).toHaveBeenCalledWith("t0", undefined, { rejectIfBusy: true });
	});

	it("refuses deletion when main rejects tabs.close(rejectIfBusy) because a turn started in flight", async () => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
		}));
		omp.tabs.close.mockResolvedValueOnce(false);
		omp.tabs.list.mockResolvedValue([
			tabInfo("t0", "/alpha"),
			{ ...tabInfo("t1", "/beta"), sessionPath: "/s/beta.jsonl", status: "running" },
			tabInfo("t2", "/gamma"),
		]);

		expect(await useTabsStore.getState().closeDeletedSession("/s/beta.jsonl", "t1", { rejectIfBusy: true })).toBe(
			false,
		);
		expect(omp.tabs.close).toHaveBeenCalledWith("t1", undefined, { rejectIfBusy: true });
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.status).toBe("running");
		expect(isTabClosed("t1")).toBe(false);
	});

	it("leaves split layout, active focus, and last-tab state 100% untouched when rejectIfBusy refuses close", async () => {
		// Case 1: Active tab in a split layout is rejected as busy -> split & focus stay intact.
		seedTabs("t1");
		const split: SplitLayout = {
			axis: "columns",
			ratio: 0.5,
			first: { tabId: "t0" },
			second: { tabId: "t1" },
		};
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
			split,
			activeTabId: "t1",
		}));
		omp.tabs.close.mockResolvedValueOnce(false);
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/alpha"), visible: true, split },
			{
				...tabInfo("t1", "/beta"),
				sessionPath: "/s/beta.jsonl",
				status: "running",
				active: true,
				visible: true,
				split,
			},
			tabInfo("t2", "/gamma"),
		]);

		expect(await useTabsStore.getState().closeDeletedSession("/s/beta.jsonl", "t1", { rejectIfBusy: true })).toBe(
			false,
		);
		expect(useTabsStore.getState().split).toEqual(split);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(omp.tabs.setActive).not.toHaveBeenCalled();
		// Never called removePane (any reconcileTabs setView keeps the exact original split intact).
		for (const call of omp.tabs.setView.mock.calls) {
			expect(call[0]).toBe("t1");
			expect(call[1]).toEqual(["t0", "t1"]);
			expect(call[2]).toEqual(split);
		}

		// Case 2: Window's single last tab is rejected as busy -> NO placeholder tab is spawned!
		omp.tabs.spawn.mockClear();
		omp.tabs.close.mockReset();
		omp.tabs.close.mockResolvedValueOnce(false);
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/alpha"), sessionPath: "/s/alpha.jsonl" }]);
		await useTabsStore.getState().reconcileTabs();
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/alpha",
					status: "ready",
					kind: "agent",
					sessionPath: "/s/alpha.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "t0",
			split: null,
		});
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/alpha"), sessionPath: "/s/alpha.jsonl", status: "running" },
		]);

		expect(await useTabsStore.getState().closeDeletedSession("/s/alpha.jsonl", "t0", { rejectIfBusy: true })).toBe(
			false,
		);
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0"]);
		expect(useTabsStore.getState().activeTabId).toBe("t0");

		// Case 3: Last-tab close succeeds, then placeholder openTab fails transiently -> retry recovers a valid tab.
		omp.tabs.close.mockReset();
		omp.tabs.close.mockResolvedValueOnce(true);
		omp.tabs.spawn.mockReset();
		omp.tabs.spawn.mockRejectedValueOnce(new Error("spawn failed")).mockResolvedValueOnce({
			tabId: "recovered",
			cwd: "/work",
		});
		omp.tabs.list.mockResolvedValue([]);
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/alpha",
					status: "ready",
					kind: "agent",
					sessionPath: "/s/alpha.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "t0",
			split: null,
		});
		expect(await useTabsStore.getState().closeDeletedSession("/s/alpha.jsonl", "t0", { rejectIfBusy: true })).toBe(
			true,
		);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["recovered"]);
		expect(isTabClosed("t0")).toBe(true);

		// Case 4: Persistent placeholder spawn failure -> surfaces error toast and does NOT silently claim success.
		useToastStore.setState({ toasts: [] });
		omp.tabs.close.mockReset();
		omp.tabs.close.mockResolvedValueOnce(true);
		omp.tabs.spawn.mockReset();
		omp.tabs.spawn.mockRejectedValue(new Error("permanent spawn failure"));
		omp.tabs.list.mockResolvedValue([]);
		useTabsStore.setState({
			tabs: [
				{
					id: "t9",
					cwd: "/alpha",
					status: "ready",
					kind: "agent",
					sessionPath: "/s/alpha.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "t9",
			split: null,
		});
		expect(await useTabsStore.getState().closeDeletedSession("/s/alpha.jsonl", "t9", { rejectIfBusy: true })).toBe(
			false,
		);
		expect(useToastStore.getState().toasts.map(toast => toast.title)).toContain(translate("tabs.newFailed"));
	});

	it.each([false, true])("completes a guarded delete when the close answer is lost (last tab %s)", async last => {
		const path = "/beta.jsonl";
		const others = last ? [] : [tabInfo("t0", "/alpha")];
		omp.tabs.list.mockResolvedValueOnce([...others, { ...tabInfo("t1", "/beta"), sessionPath: path, active: true }]);
		await useTabsStore.getState().reconcileTabs();
		omp.tabs.close.mockRejectedValueOnce(new Error("connection dropped"));
		omp.tabs.list.mockResolvedValue(others);
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "replacement" });
		expect(await useTabsStore.getState().closeDeletedSession(path, "t1")).toBe(true);
		expect(useTabsStore.getState().activeTabId).toBe(last ? "replacement" : "t0");
		expect(useTabsStore.getState().closedTabs).toEqual([]);
		expect(sessionRuntime("t1")).toBeNull();
		expect(omp.tabs.spawn).toHaveBeenCalledTimes(last ? 1 : 0);
	});

	it("keeps a deleted session's tab whose unsaved Files edits ask first, so nothing may be deleted", async () => {
		seedTabs("t0");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1", pendingFileSwitch: null });
		try {
			expect(await useTabsStore.getState().closeDeletedSession("/s/beta.jsonl", "t1")).toBe(false);
			expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
			expect(isTabClosed("t1")).toBe(false);
			expect(omp.tabs.close).not.toHaveBeenCalled();
		} finally {
			useUiStore.setState({
				fileEditDirty: false,
				fileEditTabId: null,
				pendingFileSwitch: null,
				discardedForTabClose: null,
			});
		}
	});

	it("drops a tab main closed because its session was deleted elsewhere, as its own close", async () => {
		seedTabs("t1");
		useToastStore.setState({ toasts: [] });
		const left = [tabInfo("t0", "/alpha"), tabInfo("t2", "/gamma")];
		// Main already released it: its close answers false and its list no longer names it.
		omp.tabs.close.mockResolvedValue(false);
		omp.tabs.list.mockResolvedValue(left);

		await useTabsStore.getState().applyTabList(left, ["t1"]);
		const state = useTabsStore.getState();
		expect(state.tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(state.activeTabId).toBe("t2");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	// The owner's report (7 Nov 2026): a session another device's tab held on a paired host opened as a dead tab whose
	// banner said omp failed to start. Main closes such a tab; the window shows the tab that holds it, or says where.
	it("drops a tab a paired host refused because this window's other tab shows its session, and shows that one", async () => {
		seedTabs("t2");
		const left = [tabInfo("t0", "/alpha"), tabInfo("t1", "/beta")];
		omp.tabs.close.mockResolvedValue(false);
		omp.tabs.list.mockResolvedValue(left);

		await useTabsStore.getState().applyTabList(left, ["t2"], { tabId: "t0" });
		const state = useTabsStore.getState();
		expect(state.tabs.map(tab => tab.id)).toEqual(["t0", "t1"]);
		expect(state.activeTabId).toBe("t0");
	});

	it("names only a confirmed holder and never offers to open a blank tab for a refusal without a path", async () => {
		seedTabs("t1");
		useToastStore.setState({ toasts: [] });
		const left = [tabInfo("t0", "/alpha"), tabInfo("t1", "/beta")];
		omp.tabs.close.mockResolvedValue(false);
		omp.tabs.list.mockResolvedValue(left);

		await useTabsStore.getState().applyTabList(left, ["t2"], { host: "host-b", holder: "Laptop" });
		await useTabsStore.getState().applyTabList(left, ["t9"], { host: "host-b" });
		expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual([
			translate("tabs.openElsewhere", { device: "Laptop" }),
			translate("sidebar.openFailed"),
		]);
		expect(useToastStore.getState().toasts[1]?.action).toBeUndefined();
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		// `t9` was never listed here: the `openTab` still adding it finds it closed.
		expect(isTabClosed("t9")).toBe(true);
	});

	it("retries the refused session on the right host even when the window never listed its tab", async () => {
		seedTabs();
		useToastStore.setState({ toasts: [] });
		const list = [tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")];
		const sessionPath = "/host/chat.jsonl";
		for (const host of ["host-b", "host-c"]) {
			const shown = { host, sessionPath, kind: "chat" } as const;
			await useTabsStore.getState().applyTabList(list, [`refused-${host}`], shown);
		}
		const notices = useToastStore.getState().toasts;
		expect(notices).toHaveLength(2);
		expect(notices[1].action?.label).toBe(translate("common.retry"));
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		omp.tabs.spawn.mockResolvedValue({ tabId: "retry" });
		notices[1].action?.run();
		expect(omp.tabs.spawn).toHaveBeenCalledWith(
			expect.objectContaining({ device: "host-c", sessionPath, kind: "chat" }),
		);
		await vi.waitFor(() => expect(useTabsStore.getState().activeTabId).toBe("retry"));
	});

	// The owner's report (7 Nov 2026): after a paired host refused a session clicked several times, the window toasted
	// "Tab … is no longer available": main had closed the tab and answered the open's route with false before the
	// window applied the tab list that says so.
	it("leaves a tab main closed while the window still routed to it quietly, and still says where it is open", async () => {
		seedTabs("t0");
		useToastStore.setState({ toasts: [] });
		const left = [tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")];
		omp.tabs.list.mockResolvedValue(left);
		omp.tabs.close.mockResolvedValue(false);
		omp.tabs.spawn.mockResolvedValue({ tabId: "refused", cwd: "/host" });
		const route = Promise.withResolvers<boolean>();
		omp.tabs.setActive.mockImplementation(async id => (id === "refused" ? route.promise : true));

		const opening = useTabsStore.getState().openTab({ device: "host-b", sessionPath: "/host/s.jsonl" });
		await vi.waitFor(() => expect(omp.tabs.setActive).toHaveBeenCalledWith("refused"));
		// Main closed it first: its route answers false, and the list naming it closed comes after.
		route.resolve(false);
		expect(await opening).toBeNull();
		await useTabsStore.getState().applyTabList(left, ["refused"], { host: "host-b", holder: "Laptop" });

		expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual([
			translate("tabs.openElsewhere", { device: "Laptop" }),
		]);
		const state = useTabsStore.getState();
		expect(state.tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
		expect(state.activeTabId).not.toBe("refused");
	});

	it("puts a tab's failure reason on its banner from main's status, shown or not, without re-raising a closed one", () => {
		seedTabs("t0");
		const banner = () => sessionRuntimeStore<SessionStore>("t1", "session")?.getState();
		const failed = { ...tabInfo("t1", "/beta", "error"), message: "[session_open_in_tab] held" };

		useTabsStore.getState().applyTabStatus(failed);
		expect(banner()?.sidecarError).toBe("[session_open_in_tab] held");
		// Only that tab's banner: the focused one says nothing.
		expect(sessionRuntimeStore<SessionStore>("t0", "session")?.getState().sidecarError).toBeNull();
		banner()?.dismissSidecarBanner();
		// A push about anything else (a title) keeps the person's dismissal.
		useTabsStore.getState().applyTabStatus({ ...failed, title: "Renamed" });
		expect(banner()?.sidecarDismissed).toBe(true);
		useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "ready"));
		expect(banner()?.sidecarError).toBeNull();
	});

	it.each([true, false])("clears the old failure where only the list carries ready (resync %s)", async resync => {
		seedTabs();
		const banner = () => sessionRuntimeStore<SessionStore>("t1", "session")?.getState();
		useTabsStore.getState().applyTabStatus({ ...tabInfo("t1", "/beta", "error"), message: "dropped" });
		expect(banner()?.sidecarError).toBe("dropped");
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), tabInfo("t1", "/beta")]);
		await useTabsStore.getState().reconcileTabs({ resync });
		expect(banner()?.status).toBe("ready");
		expect(banner()?.sidecarError).toBeNull();
	});

	it("clears the account guidance when the selected account starts the waiting tab", () => {
		seedTabs("t0");
		const banner = () => sessionRuntimeStore<SessionStore>("t1", "session")?.getState();
		useTabsStore.getState().applyTabStatus({ ...tabInfo("t1", "/beta", "waiting"), needsAccount: true });
		expect(banner()).toMatchObject({ sidecarError: null, sidecarNeedsAccount: true });
		useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "ready"));
		expect(banner()?.sidecarNeedsAccount).toBe(false);
	});

	it("shows a slow start's stderr tail on its banner as a wait, follows the tail, and drops it once the omp answers", () => {
		seedTabs("t0");
		const banner = () => sessionRuntimeStore<SessionStore>("t1", "session")?.getState();
		const slow = { ...tabInfo("t1", "/beta", "starting"), slow: true as const };

		useTabsStore.getState().applyTabStatus(slow);
		expect(banner()).toMatchObject({ sidecarError: "", sidecarSlow: true, sidecarHeld: false });
		useTabsStore.getState().applyTabStatus({ ...slow, message: "loading models…" });
		expect(banner()).toMatchObject({ sidecarError: "loading models…", sidecarSlow: true });
		useTabsStore.getState().applyTabStatus(tabInfo("t1", "/beta", "ready"));
		expect(banner()).toMatchObject({ sidecarError: null, sidecarSlow: false });
	});
});

describe("tabs store close races and failures", () => {
	const mainTabs = () => [tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")];

	it("does not revive a closing tab when a reconcile lands before main released it, and drops its runtime once released", async () => {
		seedTabs("t0");
		const release = Promise.withResolvers<boolean>();
		omp.tabs.close.mockReturnValue(release.promise);
		// Main still lists t1 until its release completes.
		omp.tabs.list.mockResolvedValue(mainTabs().map(info => ({ ...info, active: info.tabId === "t0" })));

		const closing = useTabsStore.getState().closeTab("t1");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("t1"));
		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		// Kept, hidden, until main answers: a refused close brings the tab back as it was.
		expect(sessionRuntime("t1")).not.toBeNull();

		release.resolve(true);
		await closing;
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(sessionRuntime("t1")).toBeNull();
	});

	it("does not let a reconcile bring a closing tab back through the split main still reports", async () => {
		seedTabs("t0");
		const release = Promise.withResolvers<boolean>();
		omp.tabs.close.mockReturnValue(release.promise);
		const split: SplitLayout = { axis: "columns", ratio: 0.5, first: { tabId: "t0" }, second: { tabId: "t1" } };
		omp.tabs.list.mockResolvedValue(
			mainTabs().map(info => ({
				...info,
				active: info.tabId === "t0",
				visible: info.tabId !== "t2",
				split,
			})),
		);

		const closing = useTabsStore.getState().closeTab("t1");
		await vi.waitFor(() => expect(omp.tabs.close).toHaveBeenCalledWith("t1"));
		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().split).toBeNull();
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		release.resolve(true);
		await closing;
	});

	it.each([
		["rejects", () => omp.tabs.close.mockRejectedValue(new Error("EBUSY"))],
		["answers false", () => omp.tabs.close.mockResolvedValue(false)],
	])("says so and shows the tab again when main's close %s", async (_label, fail) => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			listed: true,
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
		}));
		useToastStore.setState({ toasts: [] });
		fail();
		omp.tabs.list.mockResolvedValue(mainTabs().map(info => ({ ...info, active: info.tabId === "t0" })));
		// Main still holds the tab's ask, and its draft lives in its runtime.
		pushTabExtensionUiRequest("t1", { type: "extension_ui_request", id: "ask-t1", method: "ask", questions: [] });
		sessionRuntimeStore<ComposerStore>("t1", "composer")?.setState({ draft: "half a thought" });

		await useTabsStore.getState().closeTab("t1");

		expect(useToastStore.getState().toasts.map(toast => toast.title)).toContain(translate("tabs.closeFailed"));
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
		expect(isTabClosed("t1")).toBe(false);
		expect(sessionRuntime("t1")).not.toBeNull();
		// The tab comes back as it was: its ask still answerable, its draft still there.
		expect(
			sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")
				?.getState()
				.pendingRequests.map(request => request.id),
		).toEqual(["ask-t1"]);
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.awaitingInput).toBe("input");
		expect(sessionRuntimeStore<ComposerStore>("t1", "composer")?.getState().draft).toBe("half a thought");
		// Nothing was closed, so there is nothing to reopen.
		expect(useTabsStore.getState().closedTabs).toEqual([]);
	});

	it("closing a tab main no longer has stays closed without an error", async () => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
		}));
		useToastStore.setState({ toasts: [] });
		omp.tabs.close.mockResolvedValue(false);
		omp.tabs.list.mockResolvedValue(
			[tabInfo("t0", "/alpha"), tabInfo("t2", "/gamma")].map(info => ({ ...info, active: info.tabId === "t0" })),
		);

		await useTabsStore.getState().closeTab("t1");

		expect(useToastStore.getState().toasts).toEqual([]);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(isTabClosed("t1")).toBe(true);
		expect(useTabsStore.getState().closedTabs.map(entry => entry.sessionPath)).toEqual(["/s/beta.jsonl"]);
	});

	it("a close whose answer the dropped link lost stays closed without an error once main no longer lists the tab", async () => {
		seedTabs("t0");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t1" ? { ...tab, sessionPath: "/s/beta.jsonl" } : tab)),
		}));
		useToastStore.setState({ toasts: [] });
		// A paired page's socket dropped while the call was out: main closed the tab, the answer never came back.
		omp.tabs.close.mockRejectedValue(new Error("The connection to the computer dropped"));
		omp.tabs.list.mockResolvedValue(
			[tabInfo("t0", "/alpha"), tabInfo("t2", "/gamma")].map(info => ({ ...info, active: info.tabId === "t0" })),
		);

		await useTabsStore.getState().closeTab("t1");

		expect(useToastStore.getState().toasts).toEqual([]);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(isTabClosed("t1")).toBe(true);
		expect(sessionRuntime("t1")).toBeNull();
		expect(useTabsStore.getState().closedTabs.map(entry => entry.sessionPath)).toEqual(["/s/beta.jsonl"]);
	});

	it("a close that failed with the tab list unreadable keeps the tab and says so", async () => {
		seedTabs("t0");
		useToastStore.setState({ toasts: [] });
		omp.tabs.close.mockRejectedValue(new Error("The connection to the computer dropped"));
		omp.tabs.list.mockRejectedValue(new Error("unreachable"));

		await useTabsStore.getState().closeTab("t1");

		expect(useToastStore.getState().toasts.map(toast => toast.title)).toContain(translate("tabs.closeFailed"));
		expect(isTabClosed("t1")).toBe(false);
		expect(sessionRuntime("t1")).not.toBeNull();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
	});

	it("settles when routing the split without the closing pane fails: no tab is left in no pane", async () => {
		seedTabs("t0");
		const split: SplitLayout = { axis: "columns", ratio: 0.5, first: { tabId: "t0" }, second: { tabId: "t1" } };
		useTabsStore.setState({ split });
		useToastStore.setState({ toasts: [] });
		omp.tabs.setActive.mockRejectedValue(new Error("ipc down"));
		omp.tabs.list
			.mockResolvedValueOnce(
				mainTabs().map(info => ({ ...info, active: info.tabId === "t0", visible: info.tabId !== "t2", split })),
			)
			.mockResolvedValue(
				[tabInfo("t0", "/alpha"), tabInfo("t2", "/gamma")].map(info => ({ ...info, active: info.tabId === "t0" })),
			);

		await expect(useTabsStore.getState().closeTab("t1")).resolves.toBeUndefined();

		const state = useTabsStore.getState();
		expect(omp.tabs.close).toHaveBeenCalledWith("t1");
		expect(state.tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(state.split).toBeNull();
		expect(state.activeTabId).toBe("t0");
		expect(useToastStore.getState().toasts.map(toast => toast.title)).toContain(translate("tabs.switchFailed"));
	});

	it("settles when routing the split without a pane resolves false", async () => {
		seedTabs("t0");
		useTabsStore.setState({
			split: { axis: "columns", ratio: 0.5, first: { tabId: "t0" }, second: { tabId: "t1" } },
		});
		useToastStore.setState({ toasts: [] });
		omp.tabs.setActive.mockResolvedValue(false);
		omp.tabs.list.mockResolvedValue(mainTabs().map(info => ({ ...info, active: info.tabId === "t0" })));

		await expect(useTabsStore.getState().removePane("t1")).resolves.toBeUndefined();

		expect(useTabsStore.getState().split).toBeNull();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
		expect(useToastStore.getState().toasts.map(toast => toast.title)).toContain(translate("tabs.switchFailed"));
	});
});

describe("desktop tab order", () => {
	const tabOf = (id: string) => useTabsStore.getState().tabs.find(tab => tab.id === id);
	const row = (id: string): IpcTabInfo => ({ ...tabInfo(id, "/work"), sessionPath: `/s/${id}.jsonl` });
	const ids = () => stripTabsOf(useTabsStore.getState()).map(tab => tab.id);
	const four = ["A", "B", "C", "D"];
	const boot = async (rows = four.map(row)) => {
		omp.tabs.list.mockResolvedValueOnce(rows);
		await useTabsStore.getState().reconcileTabs();
	};

	it.each([
		["local Home wake", { botChatId: "helper", background: true }],
		["paired Home join", { device: "studio", background: true }],
		["account sign-in", { kind: "chat", background: true }],
		["resumed turn", { agentOpened: true }],
		["paired reconnect", { device: "studio", agentOpened: true }],
	] as const)("keeps a %s out of the first list even if the core elected it", async (_, source) => {
		const home = { ...row("home"), ...source, active: true, visible: true, status: "running" as const };
		const split: SplitLayout = { axis: "columns", ratio: 0.5, first: { tabId: "home" }, second: { tabId: "A" } };
		await boot([{ ...home, split }, row("A"), row("B")]);
		expect(ids()).toEqual(["A", "B"]);
		expect(useTabsStore.getState()).toMatchObject({ activeTabId: "A", split: null });
		expect(tabOf("home")?.status).toBe("running");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		await useTabsStore.getState().switchTab("home");
		expect(ids()).toEqual(["A", "B", "home"]);
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
	});

	it.each(["before", "during"])(
		"keeps an unvisited Home hidden when its status arrives %s the first list",
		async timing => {
			const home = { ...row("home"), botChatId: "helper", background: true };
			const { applyTabStatus, reconcileTabs } = useTabsStore.getState();
			const answer = Promise.withResolvers<IpcTabInfo[]>();
			omp.tabs.list.mockReturnValueOnce(answer.promise);
			if (timing === "before") applyTabStatus(home);
			const reading = reconcileTabs();
			if (timing === "during") applyTabStatus({ ...home, status: "running" });
			answer.resolve([row("A"), home]);
			await reading;
			expect(ids()).toEqual(["A"]);
			expect(tabOf("home")?.status).toBe(timing === "during" ? "running" : "ready");
			applyTabStatus({ ...row("home"), accountId: "another", status: "restarting" });
			expect(ids()).toEqual(["A"]);
		},
	);

	it("keeps the position of a Home the person showed after it woke", async () => {
		const home = { ...row("home"), botChatId: "helper", background: true };
		await boot([row("A"), home, row("B")]);
		expect(ids()).toEqual(["A", "B"]);
		const { switchTab, moveTab, reset } = useTabsStore.getState();
		await switchTab("home");
		await moveTab("home", 1);
		await switchTab("A");
		const tabs = useTabsStore.getState().tabs.map(tab => ({ ...tab, ghost: true as const }));
		reset();
		useTabsStore.setState({ tabs, activeTabId: "A" });
		await boot([row("A"), row("B"), { ...home, tabId: "new" }]);
		expect(ids()).toEqual(["A", "new", "B"]);
	});

	it("opens the hidden running Home on its own transcript with Stop available", async () => {
		const bot = { id: "games", folder: "/bots/games", home: "thread_home" };
		const home = {
			...tabInfo("held", bot.folder, "running"),
			botChatId: bot.id,
			sessionPath: bot.home,
			sessionId: bot.home,
			background: true,
		};
		await boot([row("A"), home]);
		expect(ids()).toEqual(["A"]);
		const runtime = sessionRuntime("held")!;
		const history = [msg("earlier question"), msg("current work")];
		omp.rpc.getState.mockResolvedValue(
			ok(
				serverState({
					sessionId: bot.home,
					sessionFile: bot.home,
					cwd: bot.folder,
					isStreaming: true,
					messageCount: history.length,
				}),
			),
		);
		omp.rpc.getTranscriptPage.mockResolvedValue(ok({ messages: history, totalMessages: history.length }));
		expect(await openBotHome(bot)).toBe("held");
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(omp.tabs.setActive).toHaveBeenLastCalledWith("held");
		expect(sessionRuntime("held")).toBe(runtime);
		expect(ids()).toEqual(["A", "held"]);
		expect(tabOf("held")).toMatchObject({ status: "running", sessionPath: bot.home });
		expect(useMessagesStore.getState().messages).toEqual(history);
		expect(useSessionStore.getState()).toMatchObject({ sessionId: bot.home, isStreaming: true });
		Object.assign(omp.events, {
			onTabCommandsUpdate: () => () => {},
			onConfigUpdate: () => () => {},
			onBatch: () => () => {},
		});
		const { InputArea } = await import("../components/layout/composer/InputArea");
		const element = document.createElement("div");
		const root = createRoot(element as unknown as Element);
		try {
			await act(async () =>
				root.render(
					<I18nProvider>
						<SessionRuntimeProvider runtime={runtime}>
							<InputArea />
						</SessionRuntimeProvider>
					</I18nProvider>,
				),
			);
			const stop = element.querySelector('button[data-send-state="stop"]');
			expect(stop?.getAttribute("aria-label")).toBe(translate("input.abort"));
			expect(stop?.hasAttribute("disabled")).toBe(false);
		} finally {
			await act(async () => root.unmount());
		}
	});

	it("does not turn a hidden paired session's redirect into a request to show its holder", async () => {
		await boot([row("A")]);
		const { applyTabStatus, applyTabList } = useTabsStore.getState();
		const owner = { ...row("owner"), device: "studio" };
		applyTabStatus(owner);
		applyTabStatus({ ...owner, tabId: "join" });
		await applyTabList([row("A"), owner], ["join"], { tabId: "owner" });
		expect(ids()).toEqual(["A"]);
		expect(tabOf("join")).toBeUndefined();
		expect(tabOf("owner")).toBeDefined();
		expect(useTabsStore.getState().activeTabId).toBe("A");
	});

	it("does not select a dismissed Home when switching the device in Settings", async () => {
		await boot([
			row("A"),
			{ ...row("home"), device: "studio", botChatId: "helper" },
			{ ...row("B"), device: "studio" },
		]);
		await useTabsStore.getState().hideTabFromStrip("home");
		await showSettingsOf("studio");
		expect(useTabsStore.getState().activeTabId).toBe("B");
		expect(ids()).toEqual(["A", "B"]);
	});

	it("keeps background mail, scheduled runs and remote activity live without adding chips", async () => {
		await boot();
		const { applyTabStatus, applyTabList, applyAgentView, openTab } = useTabsStore.getState();
		const mail = { ...row("mail"), kind: "chat" as const, botChatId: "home" };
		const remote = { ...row("remote"), shared: true as const, device: "other" };
		applyTabStatus({ ...mail, status: "running", runningSince: 101 });
		expect(ids()).toEqual(four);
		const list = [remote, row("scheduled"), { ...mail, status: "running" as const }, ...four.map(row)];
		omp.tabs.list.mockResolvedValueOnce(list);
		await applyTabList(list);
		applyTabStatus({ ...mail, title: "New mail" });
		applyTabStatus({ ...remote, status: "running", runningSince: 102 });
		expect(ids()).toEqual(four);
		expect(tabOf("mail")).toMatchObject({ title: "New mail", unreadDone: true });
		expect(tabOf("remote")?.status).toBe("running");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		await openTab({ sessionPath: mail.sessionPath! });
		expect(ids()).toEqual([...four, "mail"]);
		await applyAgentView({ tabId: remote.tabId, how: "focus" });
		expect(ids()).toEqual([...four, "mail", "remote"]);
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
	});

	it("keeps a dismissed bot off the strip across late activity, a stale split and a new runtime for its session", async () => {
		const bot = { ...row("B"), botChatId: "helper", kind: "chat" as const };
		await boot([row("A"), bot, row("C"), row("D")]);
		const { applyTabStatus, applyTabList } = useTabsStore.getState();
		applyTabStatus({ ...bot, status: "running" });
		expect(await dismissStripTab("B")).toBe("hidden");
		applyTabStatus({ ...bot, title: "Reply" });
		const split: SplitLayout = { axis: "columns", ratio: 0.5, first: { tabId: "A" }, second: { tabId: "B" } };
		await boot([{ ...row("A"), split }, bot, row("C"), row("D")]);
		expect(ids()).toEqual(["A", "C", "D"]);
		await applyTabList(["A", "C", "D"].map(row), ["B"]);
		applyTabStatus(bot);
		applyTabStatus({ ...bot, tabId: "new-B", status: "running" });
		expect(ids()).toEqual(["A", "C", "D"]);
		expect(tabOf("new-B")?.status).toBe("running");
	});

	it("does not promote a dismissed tab or a worker when the final visible session closes", async () => {
		await boot([row("A"), row("B"), { ...row("C"), agentOpened: true }]);
		expect(await useTabsStore.getState().hideTabFromStrip("B")).toBe(true);
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "start" });
		await useTabsStore.getState().closeTab("A");
		expect(ids()).toEqual(["start"]);
		expect(omp.tabs.close).toHaveBeenCalledExactlyOnceWith("A");
	});

	it("retains the final visible session if the start tab could not open", async () => {
		await boot([row("A"), { ...row("B"), agentOpened: true }]);
		omp.tabs.spawn.mockResolvedValueOnce(null);
		await useTabsStore.getState().closeTab("A");
		expect(ids()).toEqual(["A"]);
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("remembers a background runtime and a dismissed bot when the restored session ids arrive before paths", async () => {
		const bot = { ...row("B"), sessionId: "bot-session", botChatId: "helper", kind: "chat" as const };
		await boot([row("A"), bot]);
		await useTabsStore.getState().hideTabFromStrip("B");
		useTabsStore.getState().applyTabStatus(row("mail"));
		const tabs = useTabsStore
			.getState()
			.tabs.map(tab => ({ ...tabSnapshotEntry(tab), status: tab.status, unreadDone: false, ghost: true as const }));
		useTabsStore.getState().reset();
		useTabsStore.setState({ tabs, activeTabId: "A" });
		useTabsStore.getState().applyTabStatus(row("early"));
		await boot([
			{ ...row("A"), active: true },
			{ ...bot, tabId: "new-B", sessionPath: undefined },
			{ ...row("mail"), tabId: "new-mail" },
			{ ...row("early"), agentOpened: true },
			{ ...row("scheduled"), agentOpened: true },
		]);
		expect(ids()).toEqual(["A"]);
	});

	it("appends new chats, bot chats and sessions, including a shared tab listed before this window's tabs", async () => {
		await boot(four.slice(0, 3).map(row));
		const { openTab } = useTabsStore.getState();
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "D" });
		await openTab({ kind: "chat" });
		expect(ids()).toEqual(four);
		omp.tabs.openBotChat.mockResolvedValueOnce({ tabId: "E" });
		await openTab({ localBot: "bot" });
		expect(ids()).toEqual([...four, "E"]);
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "F", attached: true });
		omp.tabs.list.mockResolvedValueOnce([{ ...row("F"), shared: true }, ...[...four, "E"].map(row)]);
		await openTab({ sessionPath: "/s/F.jsonl" });
		expect(ids()).toEqual([...four, "E", "F"]);
	});

	it("keeps C in place through a draft, prompt, reply, activity and a refreshed tab list", async () => {
		await boot();
		const { switchTab, applyTabStatus, reconcileTabs } = useTabsStore.getState();
		await switchTab("C");
		useComposerStore.getState().setDraft("hello");
		expect(ids()).toEqual(four);
		const send = vi.spyOn(window.omp.rpc, "commandForTab").mockResolvedValueOnce(ok({}));
		await ensureTabRuntime("C").command({ type: "prompt", message: useComposerStore.getState().draft });
		expect(send).toHaveBeenCalledWith("C", { type: "prompt", message: "hello" }, undefined);
		useComposerStore.getState().setDraft("");
		applyTabStatus({ ...row("C"), status: "running", runningSince: 100 });
		expect(ids()).toEqual(four);
		useMessagesStore
			.getState()
			.applyEvents([
				{ type: "agent_end", messages: [msg("hello"), { ...msg("reply"), role: "assistant", timestamp: 200 }] },
			]);
		applyTabStatus({ ...row("C"), title: "New title" });
		expect(ids()).toEqual(four);
		omp.tabs.list.mockResolvedValueOnce(["C", "A", "B", "D"].map(row));
		await reconcileTabs();
		expect(ids()).toEqual(four);
		expect(omp.tabs.reorder).not.toHaveBeenCalled();
	});

	it("keeps the dragged order over a late list and restores that layout with new tab ids after restart", async () => {
		await boot();
		const { reconcileTabs, moveTab, reset } = useTabsStore.getState();
		const late = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(late.promise);
		const reading = reconcileTabs();
		await moveTab("D", 1);
		const dragged = ["A", "D", "B", "C"];
		expect(omp.tabs.reorder).toHaveBeenCalledExactlyOnceWith(dragged);
		late.resolve(four.map(row));
		await reading;
		expect(ids()).toEqual(dragged);
		const layout = omp.tabs.reorder.mock.calls[0]![0].map(row);
		reset();
		useTabsStore.getState().applyTabStatus({ ...row("C"), tabId: "new-C" });
		await boot(layout.map(info => ({ ...info, tabId: `new-${info.tabId}`, active: info.tabId === "B" })));
		expect(ids()).toEqual(dragged.map(id => `new-${id}`));
		expect(useTabsStore.getState().activeTabId).toBe("new-B");
	});

	it("only focuses an open B even when Reopen Closed Tab still remembers its original position", async () => {
		await boot(["B", "A", "C", "D"].map(row));
		const { closeTab, openTab, switchTab, moveTab, reopenClosedTab } = useTabsStore.getState();
		await closeTab("B");
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "new-B" });
		await openTab({ sessionPath: "/s/B.jsonl" });
		await moveTab("new-B", 1);
		const order = ["A", "new-B", "C", "D"];
		await switchTab("C");
		expect(await openTab({ sessionPath: "/s/B.jsonl" })).toBe("new-B");
		expect(ids()).toEqual(order);
		await switchTab("A");
		expect(await reopenClosedTab()).toBe("new-B");
		expect(useTabsStore.getState().activeTabId).toBe("new-B");
		expect(ids()).toEqual(order);
		expect(omp.tabs.spawn).toHaveBeenCalledOnce();
		expect(omp.tabs.reorder).toHaveBeenCalledOnce();
	});

	it("opens the visible copy before an earlier hidden runtime for the same session", async () => {
		await boot([{ ...row("B"), tabId: "worker", agentOpened: true }, ...four.map(row)]);
		expect(ids()).toEqual(four);
		expect(await useTabsStore.getState().openTab({ sessionPath: "/s/B.jsonl" })).toBe("B");
		expect(useTabsStore.getState().activeTabId).toBe("B");
		expect(ids()).toEqual(four);
		expect(omp.tabs.reorder).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
	});

	it("returns a running session hidden with × to its original slot on an explicit sidebar pick", async () => {
		await boot();
		useTabsStore.getState().applyTabStatus({ ...row("B"), status: "running" });
		expect(await dismissStripTab("B")).toBe("hidden");
		expect(ids()).toEqual(["A", "C", "D"]);
		expect(await useTabsStore.getState().openTab({ sessionPath: "/s/B.jsonl" })).toBe("B");
		expect(ids()).toEqual(four);
		expect(omp.tabs.reorder).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
	});

	it("appends a worker on its first showing and keeps it there on later visits", async () => {
		await boot([row("A"), { ...row("D"), agentOpened: true }, row("B"), row("C")]);
		expect(ids()).toEqual(["A", "B", "C"]);
		const { applyAgentView, switchTab } = useTabsStore.getState();
		await applyAgentView({ tabId: "D", how: "split-right" });
		expect(ids()).toEqual(four);
		expect(omp.tabs.reorder).toHaveBeenCalledExactlyOnceWith(four);
		await switchTab("B");
		await switchTab("D");
		expect(ids()).toEqual(four);
		expect(omp.tabs.reorder).toHaveBeenCalledOnce();
	});

	it("retries a drag that raced a new tab with the new tab last", async () => {
		await boot();
		omp.tabs.reorder.mockResolvedValueOnce(false);
		omp.tabs.list.mockResolvedValueOnce([...four, "E"].map(row));
		await useTabsStore.getState().moveTab("D", 1);
		expect(omp.tabs.reorder.mock.calls).toEqual([[["A", "D", "B", "C"]], [["A", "D", "B", "C", "E"]]]);
	});

	it("saves a second drag after the first one finishes", async () => {
		await boot();
		const hold = Promise.withResolvers<boolean>();
		omp.tabs.reorder.mockReturnValueOnce(hold.promise);
		const { moveTab } = useTabsStore.getState();
		const first = moveTab("B", 0);
		const last = moveTab("D", 1);
		await Promise.resolve();
		expect(ids()).toEqual(["B", "D", "A", "C"]);
		expect(omp.tabs.reorder).toHaveBeenCalledExactlyOnceWith(["B", "A", "C", "D"]);
		hold.resolve(true);
		await Promise.all([first, last]);
		expect(omp.tabs.reorder).toHaveBeenLastCalledWith(ids());
	});

	it("restores this window's placement of a shared tab even when its owner opened it first", async () => {
		useTabsStore.setState({
			tabs: four.map(id => ({
				id,
				cwd: "/work",
				sessionPath: row(id).sessionPath!,
				status: "starting",
				kind: "agent",
				unreadDone: false,
				ghost: true,
			})),
			activeTabId: "C",
		});
		await boot([{ ...row("C"), shared: true }, row("A"), row("B"), row("D")]);
		expect(ids()).toEqual(four);
	});
});

describe("tabs store position jumps", () => {
	it("focuses the tab at a strip position and the last tab, ignoring positions past the end", async () => {
		seedTabs("t0");
		await focusStripAt(2);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		await focusStripAt("last");
		expect(useTabsStore.getState().activeTabId).toBe("t2");
		await focusStripAt(7);
		expect(useTabsStore.getState().activeTabId).toBe("t2");
	});
});

describe("tabs store applyTabStatus", () => {
	it("sets unreadDone when a background run settles, cleared on visit", async () => {
		seedTabs();

		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "running" });
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.unreadDone).toBe(false);

		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.unreadDone).toBe(true);

		await useTabsStore.getState().switchTab("t1");
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.unreadDone).toBe(false);
	});

	it("publishes nothing for a push that leaves the tab as it was, and forgets a closed tab's push", async () => {
		seedTabs();
		const push: IpcTabStatusPayload = {
			kind: "agent",
			tabId: "t1",
			cwd: "/beta",
			status: "ready",
			title: "Beta",
			lastRun: { id: 3, stopReason: "stop", reply: "Done." },
		};
		useTabsStore.getState().applyTabStatus(push);
		const tabs = useTabsStore.getState().tabs;
		let published = 0;
		const stop = useTabsStore.subscribe(() => {
			published += 1;
		});
		// Every frame is a new copy of the same push (fresh nested objects, as IPC delivers them).
		for (let i = 0; i < 20; i++) useTabsStore.getState().applyTabStatus(structuredClone(push));
		stop();
		expect(published).toBe(0);
		expect(useTabsStore.getState().tabs).toBe(tabs);
		// A push that does change the tab still lands, and only that tab is a new object.
		useTabsStore.getState().applyTabStatus({ ...push, title: "Beta renamed" });
		const changed = useTabsStore.getState().tabs;
		expect(changed).not.toBe(tabs);
		expect(changed.find(tab => tab.id === "t1")?.title).toBe("Beta renamed");
		expect(changed.find(tab => tab.id === "t0")).toBe(tabs.find(tab => tab.id === "t0"));

		expect(statusPushTabsForTest()).toEqual(["t1"]);
		await useTabsStore.getState().closeTab("t1");
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
		expect(statusPushTabsForTest()).toEqual([]);
		// A late push for the closed tab adds nothing back.
		useTabsStore.getState().applyTabStatus(push);
		expect(statusPushTabsForTest()).toEqual([]);
	});

	it("marks a tab unread by hand until the next visit", async () => {
		seedTabs();
		useTabsStore.getState().markUnread("t1");
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.unreadDone).toBe(true);

		await useTabsStore.getState().switchTab("t1");
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.unreadDone).toBe(false);
	});

	it("lets a held command go after the two-minute cap when the tab never comes up", async () => {
		vi.useFakeTimers();
		try {
			seedTabs();
			useTabsStore
				.getState()
				.applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "error", sessionHeld: true });
			let released = false;
			void tabReady("t1")?.then(() => {
				released = true;
			});
			await vi.advanceTimersByTimeAsync(READY_WAIT_CAP_MS - 1);
			expect(released).toBe(false);
			await vi.advanceTimersByTimeAsync(1);
			// Out it goes, to fail the way any command to a tab that is not up does.
			expect(released).toBe(true);
		} finally {
			vi.useRealTimers();
		}
	});

	it("holds a held tab's commands until its session opens, as a starting tab's", async () => {
		seedTabs();
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "error", sessionHeld: true });
		const waiting = tabReady("t1");
		expect(waiting).not.toBeNull();
		let released = false;
		void waiting?.then(() => {
			released = true;
		});
		// The other omp let go: the tab starts, still held back, then is ready.
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "starting" });
		await Promise.resolve();
		expect(released).toBe(false);
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		await waiting;
		expect(released).toBe(true);
		// A failed tab is no wait: its command goes out (and fails) now.
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "error" });
		expect(tabReady("t1")).toBeNull();
	});

	it("keeps a session another omp holds as a wait until any other status replaces it", () => {
		seedTabs();
		const t1 = () => useTabsStore.getState().tabs.find(tab => tab.id === "t1");
		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "error", sessionHeld: true });
		expect(t1()?.sessionHeld).toBe(true);
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "error" });
		expect(t1()).not.toHaveProperty("sessionHeld");
	});

	it("does not badge the active tab's own run settling", () => {
		seedTabs();
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "running" });
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready" });
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t0")?.unreadDone).toBe(false);
	});

	it("mirrors only the active tab's keyed connection status into the composer", () => {
		seedTabs();
		useSessionStore.setState({ status: "starting", cwd: "" });

		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready" });
		expect(useSessionStore.getState().status).toBe("ready");
		expect(useSessionStore.getState().cwd).toBe("/alpha");

		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "exited" });
		expect(useSessionStore.getState().status).toBe("ready");
		expect(useSessionStore.getState().cwd).toBe("/alpha");
	});

	it("upserts unknown tabs and preserves title/sessionId across pushes", () => {
		seedTabs();
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t9", cwd: "/new", status: "starting" });
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toContain("t9");

		useTabsStore
			.getState()
			.applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready", title: "Beta", sessionId: "s9" });
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		const t1 = useTabsStore.getState().tabs.find(tab => tab.id === "t1");
		expect(t1?.title).toBe("Beta");
		expect(t1?.sessionId).toBe("s9");
	});

	it("clears a stale transcript path when main reports a fresh unsaved session", () => {
		seedTabs();
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "ready",
			sessionPath: "/sessions/old.jsonl",
		});
		expect(useTabsStore.getState().tabs[0]?.sessionPath).toBe("/sessions/old.jsonl");

		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "ready",
			sessionPath: null,
		});
		expect(useTabsStore.getState().tabs[0]?.sessionPath).toBeUndefined();
	});

	it("drops a parked bundle when the sidecar replaces its session", async () => {
		seedTabs();
		fillLiveStores("old");
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/old",
			status: "ready",
			title: "Old title",
			sessionId: "s-old",
		});
		await useTabsStore.getState().switchTab("t1");
		const oldRuntime = sessionRuntime("t0");
		expect(oldRuntime).not.toBeNull();

		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/old",
			status: "ready",
			title: null,
			sessionId: "s-new",
		});

		const tab = useTabsStore.getState().tabs.find(entry => entry.id === "t0");
		expect(tab?.title).toBeUndefined();
		expect(tab?.sessionId).toBe("s-new");
		expect(sessionRuntime("t0")).not.toBe(oldRuntime);
		omp.rpc.getState.mockResolvedValue(ok(serverState({ sessionId: "s-new", cwd: "/old" })));

		await useTabsStore.getState().switchTab("t0");
		expect(useComposerStore.getState().draft).toBe("");
		expect(useMessagesStore.getState().messages).toEqual([]);
	});
});

describe("tabs store background tab signals", () => {
	const tabOf = (id: string) => useTabsStore.getState().tabs.find(tab => tab.id === id);

	it("follows main's retry saga, and clears the retry and compaction rows once main reports the run is over", () => {
		seedTabs();
		const session = sessionRuntimeStore<SessionStore>("t1", "session")!;
		const shown = { attempt: 1, maxAttempts: 3, delayMs: 1000, errorMessage: "529", startedAt: 1 };
		session.setState({
			retryInfo: shown,
			compactionInfo: { reason: "threshold", action: "compacting", startedAt: 1 },
		});
		const saga = { ...shown, startedAt: 5 };
		const status = (retrySaga?: typeof saga) =>
			useTabsStore
				.getState()
				.applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "running", retrySaga });
		status(saga);
		// The attempt the tab's own auto_retry_start set keeps its row (its countdown runs on this renderer's clock).
		expect(session.getState().retryInfo).toBe(shown);
		expect(session.getState().compactionInfo).toBeNull();

		// 25 Oct 2026: a tab shown after the saga started heard no auto_retry_start, so the failed attempt read as the
		// turn's end and its failure card stayed up for the whole retried request. Main's status carries the saga.
		session.setState({ retryInfo: null });
		status(saga);
		expect(session.getState().retryInfo).toEqual(saga);
		expect(tabOf("t1")?.retrySaga).toEqual(saga);
		status({ ...saga, attempt: 2 });
		expect(session.getState().retryInfo?.attempt).toBe(2);

		// The saga closed (stock's retry answered, the turn goes on): no retry row.
		status();
		expect(session.getState().retryInfo).toBeNull();
		expect(tabOf("t1")?.retrySaga).toBeUndefined();

		status(saga);
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		expect(session.getState().retryInfo).toBeNull();
	});

	it("flags a background tab blocked on the user until omp withdraws the request", () => {
		seedTabs();
		pushTabExtensionUiRequest("t1", {
			type: "extension_ui_request",
			id: "confirm-bg",
			method: "confirm",
			title: "Proceed?",
			message: "ok?",
		});
		expect(tabOf("t1")?.awaitingInput).toBe("input");
		expect(tabOf("t0")?.awaitingInput).toBeUndefined();
		// Status pushes rebuild the entry; the flag survives them.
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "running" });
		expect(tabOf("t1")?.awaitingInput).toBe("input");

		pushTabExtensionUiRequest("t1", {
			type: "extension_ui_request",
			id: "cancel-bg",
			method: "cancel",
			targetId: "confirm-bg",
		});
		expect(tabOf("t1")?.awaitingInput).toBeUndefined();
	});

	it("shows again the asks a reloaded page missed, once each, and flags their tabs", () => {
		seedTabs();
		const ask: ExtensionUIRequest = { type: "extension_ui_request", id: "ask-t1", method: "ask", questions: [] };
		const live: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "live-t1",
			method: "confirm",
			title: "Go?",
			message: "?",
		};
		pushTabExtensionUiRequest("t1", live);
		restoreTabExtensionUiRequests([
			{ tabId: "t1", request: ask },
			{ tabId: "t1", request: live },
		]);
		restoreTabExtensionUiRequests([{ tabId: "t1", request: ask }]);
		const pending = sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")?.getState().pendingRequests;
		expect(pending?.map(request => request.id)).toEqual(["live-t1", "ask-t1"]);
		expect(tabOf("t1")?.awaitingInput).toBe("input");
	});

	it("does not double an ask a paired host's re-attach sends again, and shows it again once its card closed", () => {
		seedTabs();
		const ask: ExtensionUIRequest = { type: "extension_ui_request", id: "ask-t1", method: "ask", questions: [] };
		const pending = () =>
			sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")
				?.getState()
				.pendingRequests.map(request => request.id);
		pushTabExtensionUiRequest("t1", ask);
		pushTabExtensionUiRequest("t1", ask);
		expect(pending()).toEqual(["ask-t1"]);
		pushTabExtensionUiRequest("t1", { type: "extension_ui_request", id: "c", method: "cancel", targetId: "ask-t1" });
		expect(pending()).toEqual([]);
		pushTabExtensionUiRequest("t1", ask);
		expect(pending()).toEqual(["ask-t1"]);
		expect(tabOf("t1")?.awaitingInput).toBe("input");
	});

	// A web page catching up in place after its link dropped (web/resync-page.ts): the `cancel` of an ask answered
	// on another device meanwhile was among the missed events.
	it("settles the asks after a reconnect: missed ones appear, answered ones go, a status stays", () => {
		seedTabs();
		const pending = (tabId: string) =>
			sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")
				?.getState()
				.pendingRequests.map(request => request.id);
		const answered: ExtensionUIRequest = { type: "extension_ui_request", id: "old", method: "ask", questions: [] };
		const missed: ExtensionUIRequest = { type: "extension_ui_request", id: "new", method: "ask", questions: [] };
		pushTabExtensionUiRequest("t1", answered);
		expect(tabOf("t1")?.awaitingInput).toBe("input");
		settleTabExtensionUiRequests([{ tabId: "t2", request: missed }]);
		expect(pending("t1")).toEqual([]);
		expect(tabOf("t1")?.awaitingInput).toBeUndefined();
		expect(pending("t2")).toEqual(["new"]);
	});

	it("keeps a tab and its queued message created while a resync list is in flight", async () => {
		seedTabs();
		const listed = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(listed.promise);
		const resync = useTabsStore.getState().reconcileTabs({ resync: true });
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "late", cwd: "/late", status: "ready" });
		ensureTabRuntime("late");
		const runtime = sessionRuntime("late");
		const queue = sessionRuntimeStore<QueueStore>("late", "queue");
		queue?.setState({ steering: [{ id: "queued", text: "keep me", editable: true, timestamp: 1 }] });
		listed.resolve([tabInfo("t0", "/alpha"), tabInfo("t1", "/beta"), tabInfo("t2", "/gamma")]);
		await resync;
		expect(sessionRuntime("late")).toBe(runtime);
		expect(useTabsStore.getState().tabs.some(tab => tab.id === "late")).toBe(true);
		expect(sessionRuntimeStore<QueueStore>("late", "queue")?.getState().steering[0]?.text).toBe("keep me");
	});

	it("does not discard a queued message when an authoritative list omits its tab", async () => {
		seedTabs();
		const queue = sessionRuntimeStore<QueueStore>("t1", "queue");
		queue?.setState({ followUp: [{ id: "queued", text: "keep me", editable: true, timestamp: 1 }] });
		const runtime = sessionRuntime("t1");
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), tabInfo("t2", "/gamma")]);
		expect(await useTabsStore.getState().reconcileTabs({ resync: true })).toBe(false);
		expect(sessionRuntime("t1")).toBe(runtime);
		expect(queue?.getState().followUp[0]?.text).toBe("keep me");
	});

	it("keeps the split and does not route an older view when queue updates race its tab list", async () => {
		seedTabs("t1");
		const split: SplitLayout = {
			axis: "columns",
			ratio: 0.5,
			first: { tabId: "t1" },
			second: { tabId: "t2" },
		};
		useTabsStore.setState({ split });
		const listed = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(listed.promise);
		const resync = useTabsStore.getState().reconcileTabs({ resync: true });
		for (const tabId of ["t1", "t2"]) {
			sessionRuntimeStore<QueueStore>(tabId, "queue")!
				.getState()
				.setFromFrame({
					steering: [{ id: `queued-${tabId}`, text: "keep me", editable: true, timestamp: 1 }],
					followUp: [],
				});
		}
		listed.resolve([
			tabInfo("t0", "/alpha"),
			{ ...tabInfo("t1", "/beta"), active: true, visible: true, split },
			{ ...tabInfo("t2", "/gamma"), visible: true, split },
		]);
		expect(await resync).toBe(false);
		expect(useTabsStore.getState().split).toEqual(split);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(omp.tabs.setView).not.toHaveBeenCalled();
		expect(omp.tabs.setActive).not.toHaveBeenCalled();
		for (const tabId of ["t1", "t2"])
			expect(sessionRuntimeStore<QueueStore>(tabId, "queue")?.getState().steering[0]?.text).toBe("keep me");
	});

	it("recovers a local ask despite an offline host and preserves an ask received during the next snapshot", async () => {
		seedTabs("t0");
		const list = ["t0", "t1", "t2"].map((tabId, index) => ({
			...tabInfo(tabId, ["/alpha", "/beta", "/gamma"][index], "error"),
			active: tabId === "t0",
			visible: tabId === "t0",
		}));
		omp.tabs.list.mockResolvedValue(list);
		const missed: ExtensionUIRequest = { type: "extension_ui_request", id: "missed", method: "ask", questions: [] };
		const late: ExtensionUIRequest = { type: "extension_ui_request", id: "late", method: "ask", questions: [] };
		const open = [{ tabId: "t1", request: missed }];
		const openRequests = vi.fn(async () => open);
		Object.assign(window.omp, {
			ui: { openRequests, shownState: async () => [] },
			remote: { getState: async () => ({ hosts: [{ deviceId: "offline", state: "offline" }] }) },
			sessions: {
				held: async () => [],
				remoteOpened: async () => [],
				summaries: async () => ({ version: "e.1", sessions: [] }),
			},
		});
		const { resyncPage } = await import("../web/resync-page");
		expect(await resyncPage({ strict: true })).toBe(false);
		const pending = () =>
			sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")
				?.getState()
				.pendingRequests.map(request => request.id);
		expect(pending()).toEqual(["missed"]);
		const held = Promise.withResolvers<typeof open>();
		openRequests.mockReturnValueOnce(held.promise);
		const recovery = resyncPage({ strict: true });
		await vi.waitFor(() => expect(openRequests).toHaveBeenCalledTimes(2));
		pushTabExtensionUiRequest("t1", late);
		held.resolve(open);
		expect(await recovery).toBe(false);
		expect(pending()).toEqual(["missed", "late"]);
	});

	it("does not settle a new ask that arrived after the open-requests snapshot began", async () => {
		seedTabs();
		pushTabExtensionUiRequest("t1", { type: "extension_ui_request", id: "old", method: "ask", questions: [] });
		const capture = Reflect.get(tabsModule, "captureTabExtensionUiRequests");
		const captured = typeof capture === "function" ? capture() : undefined;
		pushTabExtensionUiRequest("t1", { type: "extension_ui_request", id: "new", method: "ask", questions: [] });
		Reflect.apply(settleTabExtensionUiRequests, undefined, [[], captured]);
		expect(
			sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")
				?.getState()
				.pendingRequests.map(request => request.id),
		).toEqual(["old", "new"]);
	});

	it("takes the host's list as the whole truth after a reconnect: a restarted host's old tab ids go", async () => {
		seedTabs("t1");
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("n0", "/alpha"), active: true }, tabInfo("n1", "/beta")]);
		await useTabsStore.getState().reconcileTabs({ resync: true });
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["n0", "n1"]);
		expect(useTabsStore.getState().activeTabId).toBe("n0");
		expect(sessionRuntime("t1")).toBeNull();
	});

	it("recovers existing tabs' foreground turns from the host list without ending background work", async () => {
		seedTabs();
		for (const id of ["t0", "t1", "t2"]) {
			useTabsStore.getState().applyTabStatus(tabInfo(id, "/work", "running"));
			sessionRuntimeStore<SessionStore>(id, "session")!.setState({ awaitingModelSince: 123 });
		}
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/work", "running"), settling: true, active: true },
			tabInfo("t1", "/work", "running"),
			tabInfo("t2", "/work", "exited"),
		]);

		expect(await useTabsStore.getState().reconcileTabs({ resync: true })).toBe(true);
		const session = (id: string) => sessionRuntimeStore<SessionStore>(id, "session")!.getState();
		expect(tabOf("t0")).toMatchObject({ status: "running", settling: true });
		expect(session("t0")).toMatchObject({ isStreaming: false, awaitingModelSince: null });
		expect(session("t1")).toMatchObject({ isStreaming: true, awaitingModelSince: 123 });
		expect(session("t2")).toMatchObject({ status: "exited", isStreaming: false, awaitingModelSince: null });
	});

	describe.each([
		{ name: "state refresh", read: refreshSessionState },
		{ name: "transcript hydration", read: hydrateTabSession },
	])("$name racing a host status", ({ read }) => {
		it.each([false, true])("keeps the newer foreground state (previously live: %s)", async wasLive => {
			seedTabs();
			const info = tabInfo("t0", "/alpha", "running");
			useTabsStore.getState().applyTabStatus(wasLive ? info : { ...info, settling: true });
			const older = Promise.withResolvers<RpcResponse>();
			omp.rpc.getState.mockReturnValueOnce(older.promise);
			const reading = read("t0");
			useTabsStore.getState().applyTabStatus(wasLive ? { ...info, settling: true } : info);
			older.resolve(ok(serverState({ isStreaming: wasLive, sessionName: "From the snapshot" })));
			await reading;

			expect(tabOf("t0")?.status).toBe("running");
			expect(useSessionStore.getState()).toMatchObject({ isStreaming: !wasLive, sessionName: "From the snapshot" });
		});
	});

	it("gives a tab it learns only from the list the list's status (its TAB_STATUS went by before the page knew it)", async () => {
		seedTabs("t1");
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("n0", "/alpha"), active: true },
			tabInfo("n1", "/beta", "running"),
		]);
		await useTabsStore.getState().reconcileTabs({ resync: true });
		const session = (id: string) => sessionRuntimeStore<SessionStore>(id, "session")?.getState();
		expect(session("n0")).toMatchObject({ status: "ready", cwd: "/alpha", isStreaming: false });
		expect(session("n1")).toMatchObject({ status: "ready", cwd: "/beta", isStreaming: true });
	});

	it.each(["ready", "running"] as const)(
		"rejoins a host split with %s tabs when another page moved it outside this page's selection",
		async status => {
			webMode.on = true;
			try {
				seedTabs("t0");
				const split: SplitLayout = {
					axis: "columns",
					ratio: 0.5,
					first: { tabId: "t1" },
					second: { tabId: "t2" },
				};
				omp.tabs.list.mockResolvedValue([
					{ ...tabInfo("t0", "/alpha", status), shared: true },
					{ ...tabInfo("t1", "/beta", status), shared: true, active: true, visible: true, split },
					{ ...tabInfo("t2", "/gamma", status), shared: true, visible: true, split },
				]);
				// The host's set_tab_view rejects a focused tab outside its visible panes.
				omp.tabs.setView.mockImplementation(async (focused, visible) => visible.includes(focused));

				expect(await useTabsStore.getState().reconcileTabs({ resync: true })).toBe(true);
				expect(useTabsStore.getState()).toMatchObject({ activeTabId: "t1", split });
				expect(omp.tabs.setView).toHaveBeenCalledWith("t1", ["t1", "t2"], split, []);
			} finally {
				webMode.on = false;
			}
		},
	);

	it.each([
		{ name: "keeps this page's selection inside the split", selected: "t2", host: "t1", split: true, want: "t2" },
		{ name: "takes a fresh page's host selection", selected: null, host: "t2", split: true, want: "t2" },
		{ name: "falls back to a pane without a host selection", selected: "t0", host: null, split: true, want: "t1" },
		{ name: "rejects a host selection outside its split", selected: "t0", host: "t0", split: true, want: "t1" },
		{ name: "keeps a single-pane page's selection", selected: "t0", host: "t1", split: false, want: "t0" },
		{ name: "takes a fresh single-pane page's host selection", selected: null, host: "t1", split: false, want: "t1" },
	] as const)("reconciles a host view: $name", async ({ selected, host, split: hasSplit, want }) => {
		webMode.on = true;
		try {
			if (selected) seedTabs(selected);
			const split: SplitLayout | undefined = hasSplit
				? { axis: "columns", ratio: 0.5, first: { tabId: "t1" }, second: { tabId: "t2" } }
				: undefined;
			omp.tabs.list.mockResolvedValue(
				["t0", "t1", "t2"].map(id => ({
					...tabInfo(id, `/${id}`),
					active: id === host,
					visible: hasSplit ? id !== "t0" : id === host,
					...(hasSplit && id !== "t0" ? { split } : {}),
				})),
			);
			omp.tabs.setView.mockImplementation(async (focused, visible) => visible.includes(focused));

			expect(await useTabsStore.getState().reconcileTabs({ resync: true })).toBe(true);
			expect(useTabsStore.getState()).toMatchObject({ activeTabId: want, split: split ?? null });
			if (split) expect(omp.tabs.setView).toHaveBeenCalledWith(want, ["t1", "t2"], split, []);
			else expect(omp.tabs.setActive).toHaveBeenCalledWith(want);
		} finally {
			webMode.on = false;
		}
	});

	describe("a provider sign-in's requests, restored", () => {
		const paste: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "paste-t1",
			method: "input",
			title: "Paste the authorization code",
		};
		const link: Extract<ExtensionUIRequest, { method: "open_url" }> = {
			type: "extension_ui_request",
			id: "url-t1",
			method: "open_url",
			url: "https://claude.ai/oauth",
			launchUrl: "http://localhost:1455/launch",
		};
		const extensionUi = () => sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")?.getState();
		let respondExtensionUi: Mock<() => Promise<void>>;
		beforeEach(() => {
			respondExtensionUi = vi.fn(async () => {});
			(window.omp as unknown as Record<string, unknown>).ui = { respondExtensionUi };
		});

		it.each([
			[
				"a reloaded page's restore",
				(signIn: IpcSignIn) => restoreTabExtensionUiRequests([{ tabId: "t1", request: paste, signIn }]),
			],
			["a re-attach's re-sent frame", (signIn: IpcSignIn) => pushTabExtensionUiRequest("t1", paste, signIn)],
		])("go to the login store while `login` runs, through %s: no chat card, no 'needs input'", (_path, deliver) => {
			seedTabs();
			deliver({ active: true, providerId: "anthropic", link });
			expect(extensionUi()?.pendingRequests.map(request => request.id)).toEqual(["paste-t1"]);
			expect(extensionUi()?.loginRequestIds).toEqual({ "paste-t1": true });
			// The panel can show the sign-in again: provider and the page it opened, with the sign-in counted in flight.
			expect(extensionUi()?.adoptedLogin).toEqual({ providerId: "anthropic", link, hidden: false, ended: null });
			expect(extensionUi()?.inlineLogins).toBe(1);
			expect(tabOf("t1")?.awaitingInput).toBeUndefined();
			expect(respondExtensionUi).not.toHaveBeenCalled();
		});

		it.each([
			[
				"a reloaded page's restore",
				(signIn: IpcSignIn) => restoreTabExtensionUiRequests([{ tabId: "t1", request: paste, signIn }]),
			],
			["a re-attach's re-sent frame", (signIn: IpcSignIn) => pushTabExtensionUiRequest("t1", paste, signIn)],
		])("are answered `cancelled` once `login` has answered, through %s: never shown", (_path, deliver) => {
			seedTabs();
			deliver({ active: false, providerId: null });
			expect(respondExtensionUi).toHaveBeenCalledWith(
				{ type: "extension_ui_response", id: "paste-t1", cancelled: true },
				"t1",
			);
			expect(extensionUi()?.pendingRequests).toEqual([]);
			expect(extensionUi()?.loginRequestIds).toEqual({});
			expect(extensionUi()?.adoptedLogin).toBeNull();
			expect(tabOf("t1")?.awaitingInput).toBeUndefined();
		});

		it("is over when main says `login` answered: the paste is cancelled and the outcome kept for the panel", () => {
			seedTabs();
			restoreTabExtensionUiRequests([
				{ tabId: "t1", request: paste, signIn: { active: true, providerId: "anthropic" } },
			]);
			endTabSignIn("t1", null);
			expect(respondExtensionUi).toHaveBeenCalledWith(
				{ type: "extension_ui_response", id: "paste-t1", cancelled: true },
				"t1",
			);
			expect(extensionUi()?.pendingRequests).toEqual([]);
			expect(extensionUi()?.inlineLogins).toBe(0);
			expect(extensionUi()?.adoptedLogin).toMatchObject({ providerId: "anthropic", ended: { error: null } });
			// A sign-in this page started itself has no adopted state: nothing to settle.
			respondExtensionUi.mockClear();
			extensionUi()?.dismissAdoptedLogin();
			endTabSignIn("t1", "denied");
			expect(extensionUi()?.adoptedLogin).toBeNull();
			expect(respondExtensionUi).not.toHaveBeenCalled();
		});

		it("leave a sign-in a panel of this page started to that panel", () => {
			seedTabs();
			extensionUi()?.beginInlineLogin();
			pushTabExtensionUiRequest("t1", paste, { active: true, providerId: "anthropic" });
			expect(extensionUi()?.adoptedLogin).toBeNull();
			expect(extensionUi()?.inlineLogins).toBe(1);
			expect(extensionUi()?.loginRequestIds).toEqual({ "paste-t1": true });
		});
	});

	it("tells a background tool approval from a question", () => {
		seedTabs();
		pushTabExtensionUiRequest("t1", {
			type: "extension_ui_request",
			id: "approval-bg",
			method: "select",
			title: "Allow tool: bash\nrm -rf build",
			options: ["Approve", "Deny"],
		});
		expect(tabOf("t1")?.awaitingInput).toBe("approval");
	});
});

describe("useSessionTabs hook", () => {
	let container: { remove(): void };
	let root: Root;

	async function mount(): Promise<void> {
		const element = document.createElement("div") as unknown as { remove(): void };
		container = element;
		document.body.appendChild(element as never);
		root = createRoot(container as unknown as Element);
		await act(async () => {
			root.render(<Probe />);
		});
	}

	function Probe(): null {
		useSessionTabs();
		return null;
	}

	afterEach(async () => {
		if (root) {
			await act(async () => {
				root.unmount();
			});
		}
		container?.remove();
	});

	it("reconciles on mount and subscribes to TAB_STATUS", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha")]);

		await mount();

		expect(omp.tabs.list).toHaveBeenCalled();
		expect(omp.events.onTabStatus).toHaveBeenCalled();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0"]);
		expect(useTabsStore.getState().activeTabId).toBe("t0");
	});

	function useSnapshotStorage() {
		const storage = new Map<string, string>();
		vi.stubGlobal("localStorage", {
			getItem: (key: string) => storage.get(key) ?? null,
			setItem: (key: string, value: string) => storage.set(key, value),
			removeItem: (key: string) => storage.delete(key),
		});
		resetSnapshotsForTest();
		onTestFinished(() => {
			vi.unstubAllGlobals();
			resetSnapshotsForTest();
		});
	}

	it("flushes the strip on an immediate reload after a drag", async () => {
		useSnapshotStorage();
		omp.tabs.list.mockResolvedValue(["A", "B", "C", "D"].map(id => tabInfo(id, "/w", "starting")));
		await mount();
		await useTabsStore.getState().moveTab("D", 1);
		window.dispatchEvent(new Event("pagehide"));
		expect(readTabSnapshot()?.tabs.map(tab => tab.id)).toEqual(["A", "D", "B", "C"]);
	});

	it("restores local and paired chats after an update interrupts the first tab list", async () => {
		useSnapshotStorage();
		const local = { ...tabInfo("a", "/work"), sessionPath: "/sessions/a.jsonl" };
		const paired = { ...tabInfo("b", "/peer"), device: "studio", sessionPath: "thread_b", active: true };
		const answer = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(answer.promise);
		await mount();
		emitTabStatus(paired);
		emitTabStatus(local);
		window.dispatchEvent(new Event("pagehide"));
		const saved = readTabSnapshot();
		answer.resolve([local, paired]);
		await act(async () => {
			await answer.promise;
		});

		useTabsStore.getState().reset();
		if (saved)
			useTabsStore.setState({
				tabs: saved.tabs.map(tab => ({ ...tab, ghost: true, status: "starting", unreadDone: false })),
				activeTabId: saved.activeTabId,
			});
		omp.tabs.list.mockResolvedValueOnce([
			{ ...local, tabId: "new-a" },
			{ ...paired, tabId: "new-b" },
		]);
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "start" });
		await useTabsStore.getState().reconcileTabs();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		const state = useTabsStore.getState();
		expect(stripTabsOf(state).map(tab => [tab.device, tab.sessionPath])).toEqual([
			[undefined, local.sessionPath],
			[paired.device, paired.sessionPath],
		]);
		expect(state.activeTabId).toBe("new-b");
	});

	it("hydrates the restored active tab when it was ready before renderer subscriptions", async () => {
		omp.tabs.list.mockResolvedValue([tabInfo("t0", "/alpha"), { ...tabInfo("t1", "/beta"), active: true }]);
		omp.rpc.getState.mockResolvedValue(ok(serverState({ sessionId: "restored", cwd: "/beta" })));

		await mount();
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});

		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(useSessionStore.getState()).toMatchObject({ sessionId: "restored", cwd: "/beta", status: "ready" });
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalled();
	});

	it("restores transcript and controls when metadata arrives before the boot status snapshot", async () => {
		ensureTabRuntime("t0");
		setFocusedSessionRuntime("t0");
		useSessionStore.setState({ sessionId: "restored", cwd: "/alpha", status: "starting" });
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/alpha"), active: true }]);
		omp.rpc.getState.mockResolvedValue(ok(serverState({ sessionId: "restored", cwd: "/alpha", messageCount: 1 })));
		omp.rpc.getTranscriptPage.mockResolvedValue(ok({ messages: [msg("restored history")] }));
		await mount();
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});
		expect(useSessionStore.getState()).toMatchObject({ sessionId: "restored", status: "ready" });
		expect(useMessagesStore.getState().messages).toEqual([msg("restored history")]);
	});

	it("restores history when metadata precedes ready on the light channel", async () => {
		useTabsStore.setState({
			tabs: [{ kind: "chat", id: "t1", cwd: "/beta", status: "starting", unreadDone: false }],
			activeTabId: "t1",
			bundles: new Map(),
		});
		await mount();
		ensureTabRuntime("t1");
		setFocusedSessionRuntime("t1");
		useSessionStore.setState({ sessionId: "restored", status: "starting" });
		omp.rpc.getState.mockResolvedValue(ok(serverState({ sessionId: "restored", messageCount: 1 })));
		omp.rpc.getTranscriptPage.mockResolvedValue(ok({ messages: [msg("restored history")] }));

		await act(async () => {
			emitTabStatus({ kind: "chat", tabId: "t1", cwd: "/beta", status: "ready" });
		});
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});

		expect(useSessionStore.getState().status).toBe("ready");
		expect(useMessagesStore.getState().messages).toEqual([msg("restored history")]);
	});

	it("applies a tab's pending session path on its first ready push while active", async () => {
		useTabsStore.setState({
			tabs: [
				{
					kind: "agent",
					id: "t1",
					cwd: "/beta",
					status: "starting",
					unreadDone: false,
					pendingSessionPath: "/s.json",
				},
			],
			activeTabId: "t1",
			bundles: new Map(),
		});
		await mount();

		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		});
		// The switch + hydrate run in a trailing microtask chain.
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});

		expect(omp.rpc.switchSession).toHaveBeenCalledWith("/s.json");
		expect(omp.rpc.getState).toHaveBeenCalled();
		expect(useTabsStore.getState().tabs[0]?.pendingSessionPath).toBeUndefined();

		// A duplicate ready push must not re-enter the flow.
		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		});
		expect(omp.rpc.switchSession).toHaveBeenCalledTimes(1);
	});

	it("skips the ready-time switchSession when the sidecar is already on the pending session", async () => {
		useTabsStore.setState({
			tabs: [
				{
					kind: "agent",
					id: "t1",
					cwd: "/beta",
					status: "starting",
					unreadDone: false,
					pendingSessionPath: "/s.json",
				},
			],
			activeTabId: "t1",
			bundles: new Map(),
		});
		// Spawned WITH --session /s.json: get_state already reports that file,
		// so a second switch would only abort the in-flight resume.
		omp.rpc.getState.mockResolvedValue(ok(serverState({ sessionFile: "/s.json" })));
		await mount();

		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		});
		// The gate + hydrate run in a trailing microtask chain.
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});

		// No redundant switch — but the transcript still hydrates and the
		// pending path is consumed.
		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalled();
		expect(useTabsStore.getState().tabs[0]?.pendingSessionPath).toBeUndefined();
	});

	it.each(["rejected", "lost"] as const)("never switches blindly after a %s ready check", async failure => {
		seedTabs("t1");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t1" ? { ...tab, status: "starting", pendingSessionPath: "/s.jsonl" } : tab,
			),
		}));
		await mount();
		if (failure === "rejected")
			omp.rpc.getState.mockResolvedValueOnce({
				type: "response",
				command: "get_state",
				success: false,
				error: "retry",
			});
		else omp.rpc.getState.mockRejectedValueOnce(new Error("disconnected"));
		omp.rpc.getState.mockResolvedValue(ok(serverState({ sessionFile: "/s.jsonl" })));
		await act(async () => emitTabStatus(tabInfo("t1", "/beta")));
		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalled();
	});

	it("keeps the requested path after two failed probes and retries only on another pick", async () => {
		seedTabs("t1");
		useToastStore.setState({ toasts: [] });
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t1" ? { ...tab, status: "starting", pendingSessionPath: "/requested.jsonl" } : tab,
			),
		}));
		await mount();
		omp.rpc.getState.mockRejectedValueOnce(new Error("offline")).mockRejectedValueOnce(new Error("still offline"));
		await act(async () => emitTabStatus(tabInfo("t1", "/beta")));
		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts.at(-1)?.title).toBe(translate("sidebar.openFailed"));
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.pendingSessionPath).toBe("/requested.jsonl");
		await useTabsStore.getState().switchTab("t1");
		expect(omp.rpc.switchSession).toHaveBeenCalledWith("/requested.jsonl");
	});

	it("surfaces a failed session switch and lets a deliberate second pick retry it", async () => {
		seedTabs("t1");
		useToastStore.setState({ toasts: [] });
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab =>
				tab.id === "t1" ? { ...tab, status: "starting", pendingSessionPath: "/retry.jsonl" } : tab,
			),
		}));
		await mount();
		omp.rpc.switchSession.mockRejectedValueOnce(new Error("offline"));
		await act(async () => emitTabStatus(tabInfo("t1", "/beta")));
		expect(useToastStore.getState().toasts.at(-1)?.title).toBe(translate("sidebar.openFailed"));
		await act(async () => emitTabStatus(tabInfo("t1", "/beta")));
		expect(omp.rpc.switchSession).toHaveBeenCalledOnce();
		await useTabsStore.getState().switchTab("t1");
		expect(omp.rpc.switchSession).toHaveBeenCalledTimes(2);
		expect(omp.rpc.switchSession).toHaveBeenLastCalledWith("/retry.jsonl");
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.pendingSessionPath).toBeUndefined();
	});

	it("never sends switch_session to a Claude Code tab opened on a saved conversation (#196)", async () => {
		useToastStore.setState({ toasts: [] });
		useTabsStore.setState({
			tabs: [
				{
					kind: "agent",
					id: "t1",
					cwd: "/beta",
					status: "starting",
					unreadDone: false,
					pendingSessionPath: "momo-journal:claude_code:abc-123",
				},
			],
			activeTabId: "t1",
			bundles: new Map(),
		});
		// Main spawned it on the conversation's resume handle: get_state names the native id, not the catalog ref.
		omp.rpc.getState.mockResolvedValue(
			ok(serverState({ sessionFile: "abc-123", backend: { kind: "provider_cli", provider: "claude_code" } })),
		);
		omp.rpc.switchSession.mockResolvedValue({
			type: "response",
			command: "switch_session",
			success: false,
			error: "Command `switch_session` is only available on the OMP backend (active backend: claude_code)",
		});
		await mount();

		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		});
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});

		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
		expect(omp.rpc.getTranscriptPage).toHaveBeenCalled();
		expect(useTabsStore.getState().tabs[0]?.pendingSessionPath).toBeUndefined();
		expect(useToastStore.getState().toasts.some(toast => toast.variant === "error")).toBe(false);
	});

	it("does not switch the session for a background tab's pending path", async () => {
		useTabsStore.setState({
			tabs: [
				{ kind: "agent", id: "t0", cwd: "/alpha", status: "ready", unreadDone: false },
				{
					kind: "agent",
					id: "t1",
					cwd: "/beta",
					status: "starting",
					unreadDone: false,
					pendingSessionPath: "/s.json",
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		await mount();

		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		});

		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
		// Pending path survives for when the user actually switches to t1.
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.pendingSessionPath).toBe("/s.json");
		await useTabsStore.getState().switchTab("t1");
		expect(omp.rpc.switchSession).toHaveBeenCalledWith("/s.json");
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t1")?.pendingSessionPath).toBeUndefined();
	});

	it("subscribes subagent frames on a tab's ready only while it is active (F-HYDRATE)", async () => {
		seedTabs();
		useSessionStore.setState({ sessionId: "active" });
		await mount();
		await act(async () => {
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		});
		omp.rpc.setSubagentSubscription.mockClear();

		// Background ready: renderer RPC routes through the ACTIVE tab, so a
		// background tab's ready must NOT fire the command (it would land on
		// the wrong sidecar). hydrateSession re-asserts on switch-in instead.
		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t1", cwd: "/beta", status: "ready" });
		});
		expect(omp.rpc.setSubagentSubscription).not.toHaveBeenCalled();

		await act(async () => {
			emitTabStatus({ kind: "agent", tabId: "t0", cwd: "/alpha", status: "ready" });
		});
		expect(omp.rpc.setSubagentSubscription).toHaveBeenCalledWith("progress");
	});
});

describe("tabChipLabel (F-HYDRATE)", () => {
	function chip(id: string, cwd: string, title?: string): SessionTab {
		const tab: SessionTab = { id, cwd, status: "ready", kind: "agent", unreadDone: false };
		if (title !== undefined) tab.title = title;
		return tab;
	}

	it("prefers the session title, then the cwd basename, then the new-session label", () => {
		expect(tabChipLabel(chip("t0", "/work/alpha", "Alpha plan"), [])).toBe("Alpha plan");
		expect(tabChipLabel(chip("t1", "/work/beta"), [])).toBe("beta");
		expect(tabChipLabel(chip("t2", ""), [])).toBe("New session");
		// Empty-string titles (never-generated auto-title slot) fall through too.
		expect(tabChipLabel(chip("t3", "/work/gamma", ""), [])).toBe("gamma");
	});

	it("keeps an untitled global chat unnamed instead of exposing its internal cwd as a workspace", () => {
		const chat = { ...chip("chat-0", "/Users/tester"), kind: "chat" as const };
		expect(tabChipLabel(chat, [chat])).toBe("New session");
	});

	it("suffixes identical untitled labels in tab order, first occurrence bare", () => {
		const tabs = [chip("t0", "/work/gui"), chip("t1", "/other/gui"), chip("t2", "/tmp/gui")];
		expect(tabs.map(tab => tabChipLabel(tab, tabs))).toEqual(["gui", "gui #2", "gui #3"]);
		// Distinct basenames never collide, even beside a suffixed group.
		const mixed = [chip("t0", "/work/gui"), chip("t1", "/work/beta"), chip("t2", "/other/gui")];
		expect(mixed.map(tab => tabChipLabel(tab, mixed))).toEqual(["gui", "beta", "gui #2"]);
	});

	it("never suffixes titled tabs — a title is itself the disambiguator", () => {
		const tabs = [chip("t0", "/work/gui"), chip("t1", "/other/gui", "Release plan")];
		// The titled tab left the collision set, so the untitled one stays bare.
		expect(tabs.map(tab => tabChipLabel(tab, tabs))).toEqual(["gui", "Release plan"]);
	});

	it("names a tab another session's agent opened by its task until it has a title", () => {
		const child = { ...chip("t0", "/wt/gui-2026-10-17-c2-docs-aaaaaaa"), task: "Fix the flaky upload test" };
		const sibling = { ...chip("t1", "/wt/gui-2026-10-17-c2-tests-bbbbbbb"), task: "Cover the upload retry" };
		expect([child, sibling].map(tab => tabChipLabel(tab, [child, sibling]))).toEqual([
			"Fix the flaky upload test",
			"Cover the upload retry",
		]);
		expect(tabChipLabel({ ...child, title: "Named by stock" }, [child])).toBe("Named by stock");
	});

	it("never shows the Title: label of a task in a tab's name", () => {
		expect(tabChipLabel(chip("t0", "/wt/x", "Title: 안내 문구 점검"), [])).toBe("안내 문구 점검");
		expect(tabChipLabel({ ...chip("t1", "/wt/y"), task: "Title: Fix it" }, [])).toBe("Fix it");
	});

	it("names an inactive untitled tab by its listed first message, as the focused tab and the sidebar do", () => {
		// Two tabs in one project, neither with an automatic title yet: only the one whose row holds no prompt is unnamed.
		const tabs = [
			{ ...chip("t0", "/work/momo"), sessionId: "s0" },
			{ ...chip("t1", "/work/momo"), sessionId: "s1" },
			{ ...chip("t2", "/work/momo"), sessionId: "s2" },
		];
		const rows = new Map([
			["s0", { title: null, firstMessage: "Fix the Windows updater cache" }],
			["s1", { title: null, firstMessage: "  " }],
			["s2", { title: "", firstMessage: "Title: 안내 문구 점검" }],
		]);
		const rowOf = (tab: SessionTab) => (tab.sessionId ? rows.get(tab.sessionId) : undefined);
		expect(tabs.map(tab => tabChipLabel(tab, tabs, rowOf))).toEqual([
			"Fix the Windows updater cache",
			// The only truly empty one: no "#2", since the others are named.
			"momo",
			"안내 문구 점검",
		]);
		expect(tabChipParts(tabs[0] as SessionTab, tabs, rowOf)).toEqual({ title: "Fix the Windows updater cache" });
		const homeRow = () => ({ title: null, firstMessage: "shell output", homeName: "Maple" });
		const home = { ...(tabs[0] as SessionTab), task: "mail text" };
		// A bot's home chat is `<bot> Home chat` in the strip, so two bots' home chats stay told apart.
		expect(tabChipParts(home, tabs, homeRow)).toEqual({ title: "Maple Home chat" });
		expect(tabChipParts({ ...home, title: "Named by owner", autoTitle: "First greeting" }, tabs, homeRow)).toEqual({
			title: "Maple Home chat",
		});
		// A stored title in the row names it too; the tab's own title and task still come first.
		expect(tabChipLabel(tabs[1] as SessionTab, tabs, () => ({ title: "Release prep", firstMessage: "" }))).toBe(
			"Release prep",
		);
		expect(tabChipLabel({ ...(tabs[0] as SessionTab), title: "Own" }, tabs, rowOf)).toBe("Own");
		expect(tabChipLabel({ ...(tabs[0] as SessionTab), task: "Its task" }, tabs, rowOf)).toBe("Its task");
		// Without rows, the project with its index stays the fallback.
		expect(tabs.map(tab => tabChipLabel(tab, tabs))).toEqual(["momo", "momo #2", "momo #3"]);
	});

	it("uses indexed session content instead of a cwd fallback on every tab surface", () => {
		const tab = chip("t0", "/work/Infron");
		expect(tabDisplayTitle(tab, [tab], { title: null, firstMessage: "Review the MySQL migration" }, "Untitled")).toBe(
			"Review the MySQL migration",
		);
	});
});

describe("a tab's name beside its automatic title", () => {
	const named: SessionTab = {
		id: "t0",
		cwd: "/work/alpha",
		status: "ready",
		kind: "agent",
		unreadDone: false,
		title: "Release prep",
		autoTitle: "Fix login bug",
	};

	it("pairs a titled tab's name with its automatic title, and leaves an untitled tab alone", () => {
		expect(tabChipParts(named, [named])).toEqual({ title: "Release prep", auto: "Fix login bug" });
		expect(tabChipParts({ ...named, autoTitle: undefined }, [named])).toEqual({ title: "Release prep" });
		const untitled = { ...named, title: undefined };
		expect(tabChipParts(untitled, [untitled])).toEqual({ title: "alpha" });
	});

	it("a remote tab has no indexed row: its own name and automatic title show", () => {
		expect(tabDisplayParts(named, [named], undefined, "Untitled")).toEqual({
			title: "Release prep",
			auto: "Fix login bug",
		});
	});

	it("an indexed row names the tab; the tab's own report of the automatic title outranks the row's, null meaning none", () => {
		const row = { title: "Release prep", firstMessage: "hi" };
		expect(tabDisplayParts(named, [named], row, "Untitled")).toEqual({
			title: "Release prep",
			auto: "Fix login bug",
		});
		expect(tabDisplayParts(named, [named], { ...row, autoTitle: "Row's own" }, "Untitled")).toEqual({
			title: "Release prep",
			auto: "Fix login bug",
		});
		const silent = { ...named, autoTitle: undefined };
		expect(tabDisplayParts(silent, [silent], { ...row, autoTitle: "Row's own" }, "Untitled")).toEqual({
			title: "Release prep",
			auto: "Row's own",
		});
		const none = { ...named, autoTitle: null };
		expect(tabDisplayParts(none, [none], { ...row, autoTitle: "Row's own" }, "Untitled")).toEqual({
			title: "Release prep",
		});
		expect(tabDisplayParts(named, [named], { title: null, firstMessage: "hi" }, "Untitled")).toEqual({ title: "hi" });
	});

	it("a paired host's tab that has not reported takes the host row's automatic title, only for the same title", () => {
		const silent = { ...named, autoTitle: undefined };
		const hostRow = { title: "Release prep", autoTitle: "Host's own" };
		expect(tabDisplayParts(silent, [silent], undefined, "Untitled", () => hostRow)).toEqual({
			title: "Release prep",
			auto: "Host's own",
		});
		expect(tabDisplayParts(silent, [silent], undefined, "Untitled", () => ({ ...hostRow, title: "Other" }))).toEqual({
			title: "Release prep",
		});
		const none = { ...named, autoTitle: null };
		expect(tabChipParts(none, [none], () => hostRow)).toEqual({ title: "Release prep" });
	});
});

describe("tab runtime lifecycle guards", () => {
	it("keeps static store access on a focused tab whose runtime was rebuilt by a session change", () => {
		seedTabs("t0");
		const before = sessionRuntime("t0");
		expect(before).not.toBeNull();
		// Stamp the tab's session identity first (sessionChanged only fires when
		// BOTH the cached and the incoming frame carry a sessionId/sessionPath).
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "ready",
			sessionId: "s-old",
			sessionPath: "/old.jsonl",
		});

		// In-place session switch: TAB_STATUS carries a NEW sessionId for the
		// focused tab (e.g. /new) — the runtime is rebuilt around it.
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "t0",
			cwd: "/alpha",
			status: "ready",
			sessionId: "s-new",
			sessionPath: "/new.jsonl",
		});

		const rebuilt = sessionRuntime("t0");
		expect(rebuilt).not.toBeNull();
		expect(rebuilt).not.toBe(before);
		// Focus must survive the rebuild: static (focus-following) access still
		// resolves to t0's fresh runtime store, never the module-level default.
		const rebuiltSession = rebuilt?.stores.get("session") as { getState: () => unknown } | undefined;
		expect(useSessionStore.getState()).toBe(rebuiltSession?.getState());
	});

	it("tombstones a closed tab: late extension requests never resurrect a ghost runtime", async () => {
		seedTabs("t0");
		await useTabsStore.getState().closeTab("t1");

		expect(isTabClosed("t1")).toBe(true);
		pushTabExtensionUiRequest("t1", {
			type: "extension_ui_request",
			id: "ui-late",
			method: "confirm",
			title: "Late",
			message: "Late request",
		});
		expect(sessionRuntime("t1")).toBeNull();

		// reset() clears tombstones (test isolation; live ids are never reused).
		useTabsStore.getState().reset();
		expect(isTabClosed("t1")).toBe(false);
	});

	it("refuses to re-split a tab that already occupies a pane", async () => {
		seedTabs("t0");
		useTabsStore.setState({
			split: { axis: "columns", first: { tabId: "t0" }, second: { tabId: "t1" }, ratio: 0.7 },
		});

		await useTabsStore.getState().splitTab("t1", "top");

		// No ratio reset, no axis flip, no focus move.
		expect(useTabsStore.getState().split).toEqual({
			axis: "columns",
			first: { tabId: "t0" },
			second: { tabId: "t1" },
			ratio: 0.7,
		});
		expect(useTabsStore.getState().activeTabId).toBe("t0");
	});
});

describe("split layouts past four panes", () => {
	const placements: SplitPlacement[] = ["left", "right", "top", "bottom"];
	function seed() {
		seedTabs();
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				...["t3", "t4"].map(id => ({
					id,
					kind: "agent" as const,
					cwd: "/project",
					status: "ready" as const,
					unreadDone: false,
				})),
			],
		}));
	}

	it.each(placements)("adds third and fourth panes at %s of the target", async placement => {
		installMockOmp();
		seed();
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", placement, "t0");
		const three = useTabsStore.getState().split!;
		expect(splitTabIds(three)).toHaveLength(3);
		expect("tabId" in three.first).toBe(false);
		if (!("tabId" in three.first)) {
			expect(three.first.axis).toBe(placement === "left" || placement === "right" ? "columns" : "rows");
			expect(splitTabIds(three.first)).toEqual(
				placement === "left" || placement === "top" ? ["t2", "t0"] : ["t0", "t2"],
			);
		}
		await useTabsStore.getState().splitTab("t3", placement, "t1");
		const four = useTabsStore.getState().split!;
		expect(splitTabIds(four)).toHaveLength(4);
		expect(splitTabIds(four.second)).toEqual(
			placement === "left" || placement === "top" ? ["t3", "t1"] : ["t1", "t3"],
		);
	});

	it("adds a fifth pane beside the pointed one: a desktop window has no four-pane cap", async () => {
		const { omp } = installMockOmp();
		seed();
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", "bottom", "t0");
		await useTabsStore.getState().splitTab("t3", "bottom", "t1");
		await useTabsStore.getState().splitTab("t4", "left", "t2");
		const split = useTabsStore.getState().split!;
		expect(splitTabIds(split)).toEqual(["t0", "t4", "t2", "t1", "t3"]);
		expect(split.axis).toBe("columns");
		// Main is told about every pane: the pool wires each visible tab.
		expect(omp.tabs.setView).toHaveBeenLastCalledWith("t4", ["t0", "t4", "t2", "t1", "t3"], split, []);
	});

	it("closing a middle tab collapses only its parent", async () => {
		installMockOmp();
		seed();
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", "right", "t1");
		await useTabsStore.getState().closeTab("t1");
		expect(useTabsStore.getState().split).toEqual({
			axis: "columns",
			ratio: 0.5,
			first: { tabId: "t0" },
			second: { tabId: "t2" },
		});
	});

	it("unsplit keeps the focused pane", async () => {
		installMockOmp();
		seed();
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", "bottom", "t0");
		await useTabsStore.getState().unsplit();
		expect(useTabsStore.getState().activeTabId).toBe("t2");
		expect(useTabsStore.getState().split).toBeNull();
	});

	it("migrates the legacy split at the read boundary", () => {
		expect(readSplitNode({ axis: "rows", firstTabId: "t0", secondTabId: "t1", ratio: 0.7 })).toEqual({
			axis: "rows",
			first: { tabId: "t0" },
			second: { tabId: "t1" },
			ratio: 0.7,
		});
	});
});

describe("desktop workspace panes: a tab's views beside the chats", () => {
	function seedMany(count: number) {
		const ids = Array.from({ length: count }, (_, index) => `t${index}`);
		useTabsStore.setState({
			tabs: ids.map(id => ({
				kind: "agent" as const,
				id,
				cwd: `/${id}`,
				status: "ready" as const,
				unreadDone: false,
			})),
			activeTabId: "t0",
			bundles: new Map(),
		});
		for (const id of ids) ensureTabRuntime(id);
		setFocusedSessionRuntime("t0");
	}
	const keys = () => splitLeaves(useTabsStore.getState().split!).map(leafKey);
	/** "Discard" on the editor's confirm, then what SplitWorkspace's `useDiscardFollowUps` does with the held request. */
	async function discard() {
		useUiStore.getState().resolveFileSwitch(true);
		const { discardedRetry, discardedForTabClose } = useUiStore.getState();
		useUiStore.setState({ discardedRetry: null, discardedForTabClose: null });
		if (discardedRetry) await discardedRetry();
		if (discardedForTabClose) await useTabsStore.getState().closeTab(discardedForTabClose);
	}
	/** `[t1 | t0#files]`: t0's Files pane beside t1, t0's own chat closed, the editor holding unsaved edits. */
	async function partnerOfFiles() {
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("files", "right", "t0", "t1");
		await useTabsStore.getState().removePane("t0");
		expect(keys()).toEqual(["t1", "t0#files"]);
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t0", filePreviewPath: "/t0/a.ts" });
	}

	afterEach(() => {
		useUiStore.setState({
			fileEditDirty: false,
			fileEditTabId: null,
			pendingFileSwitch: null,
			discardedRetry: null,
			discardedForTabClose: null,
			filesPaneTabId: null,
			filesPaneOffScreen: false,
		});
	});

	it("lays out seven sessions and the focused tab's Files, terminal and Preview in one split", async () => {
		const { omp } = installMockOmp();
		seedMany(7);
		for (const id of ["t1", "t2", "t3", "t4", "t5", "t6"])
			await useTabsStore.getState().splitTab(id, id === "t4" ? "bottom" : "right", "t0");
		await useTabsStore.getState().switchTab("t0");
		await useTabsStore.getState().openPaneView("files", "right");
		await useTabsStore.getState().openPaneView("terminal", "bottom", "t0", "t0#files");
		await useTabsStore.getState().openPaneView("preview", "right", "t3", "t3");
		const split = useTabsStore.getState().split!;
		expect(splitLeaves(split)).toHaveLength(10);
		expect(splitTabIds(split)).toHaveLength(7);
		expect(keys()).toEqual(expect.arrayContaining(["t0#files", "t0#terminal", "t3#preview"]));
		// The record main keeps validates and round-trips whole.
		expect(readSplitNode(JSON.parse(JSON.stringify(split)))).toEqual(split);
		expect(omp.tabs.setView).toHaveBeenLastCalledWith("t3", splitTabIds(split), split, []);
		expect(useTabsStore.getState().paneFocus).toBe("t3#preview");
	});

	it("opens a view beside the single session, and the window's one Preview moves rather than doubles", async () => {
		installMockOmp();
		seedMany(3);
		await useTabsStore.getState().openPaneView("preview", "right");
		expect(keys()).toEqual(["t0", "t0#preview"]);
		await useTabsStore.getState().splitTab("t1", "bottom", "t0");
		await useTabsStore.getState().openPaneView("preview", "left", "t1", "t1");
		expect(keys()).toEqual(["t0", "t1#preview", "t1"]);
	});

	it("moves a pane without changing which panes there are", async () => {
		installMockOmp();
		seedMany(4);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", "right", "t1");
		await useTabsStore.getState().openPaneView("terminal", "bottom", "t2", "t2");
		const before = new Set(keys());
		await useTabsStore.getState().movePane("t2#terminal", "t0", "left");
		expect(new Set(keys())).toEqual(before);
		expect(keys()[0]).toBe("t2#terminal");
		expect(useTabsStore.getState().activeTabId).toBe("t2");
		// A move onto itself or onto a pane not on screen changes nothing.
		const split = useTabsStore.getState().split;
		await useTabsStore.getState().movePane("t2#terminal", "t2#terminal", "right");
		await useTabsStore.getState().movePane("t2#terminal", "t9", "right");
		expect(useTabsStore.getState().split).toBe(split);
	});

	it("closes the panes around one in reading order: others, to the left, to the right", async () => {
		installMockOmp();
		seedMany(5);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", "right", "t1");
		await useTabsStore.getState().splitTab("t3", "right", "t2");
		await useTabsStore.getState().splitTab("t4", "right", "t3");
		expect(keys()).toEqual(["t0", "t1", "t2", "t3", "t4"]);
		await useTabsStore.getState().closePanes("t2", "left");
		expect(keys()).toEqual(["t2", "t3", "t4"]);
		await useTabsStore.getState().closePanes("t3", "right");
		expect(keys()).toEqual(["t2", "t3"]);
		await useTabsStore.getState().closePanes("t3", "others");
		expect(useTabsStore.getState().split).toBeNull();
		expect(useTabsStore.getState().activeTabId).toBe("t3");
		// The closed panes' sessions keep running in their tabs.
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2", "t3", "t4"]);
	});

	it("keeps a Files pane with unsaved edits until the person discards them", async () => {
		installMockOmp();
		seedMany(3);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("files", "right", "t1", "t1");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1" });
		const split = useTabsStore.getState().split;
		for (const close of [
			() => useTabsStore.getState().removePane("t1#files"),
			() => useTabsStore.getState().closePanes("t0", "others"),
			() => useTabsStore.getState().unsplit("t0"),
			() => useTabsStore.getState().openPaneView("files", "right", "t0", "t0"),
		]) {
			await close();
			expect(useTabsStore.getState().split).toBe(split);
			expect(useUiStore.getState().pendingFileSwitch).toHaveProperty("discardedRetry");
			useUiStore.getState().resolveFileSwitch(false);
			useUiStore.setState({ fileEditDirty: true });
		}
		// Closing the tab that owns the pane asks too (its close waits for "Discard").
		await useTabsStore.getState().closeTab("t1");
		expect(useTabsStore.getState().tabs.some(tab => tab.id === "t1")).toBe(true);
		expect(useUiStore.getState().pendingFileSwitch).toEqual({ discardedForTabClose: "t1" });
		useUiStore.getState().resolveFileSwitch(false);
		// "Discard": the held close goes ahead (SplitWorkspace's `useDiscardFollowUps` runs the held request again).
		await useTabsStore.getState().removePane("t1#files");
		await discard();
		expect(keys()).toEqual(["t0", "t1"]);
	});

	it("closing a tab takes its chat and every view of it out of the split", async () => {
		installMockOmp();
		seedMany(3);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("terminal", "bottom", "t1", "t1");
		await useTabsStore.getState().splitTab("t2", "bottom", "t0");
		await useTabsStore.getState().closeTab("t1");
		expect(keys()).toEqual(["t0", "t2"]);
	});

	it("focuses panes by key: a view pane focuses its tab, and the focused pane reads against the split", async () => {
		installMockOmp();
		seedMany(2);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("files", "bottom", "t0", "t0");
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t0#files");
		await useTabsStore.getState().focusPane("t1");
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t1");
		await useTabsStore.getState().focusPane("t0#files");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t0#files");
		await useTabsStore.getState().unsplit("t0");
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t0");
	});

	it("a session dropped into the split keeps a remembered split's unsaved Files pane until they are discarded", async () => {
		installMockOmp();
		seedMany(4);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("files", "bottom", "t1", "t1");
		// t2 alone: the split with t1's Files pane is remembered, its editor still holding a draft.
		await useTabsStore.getState().switchTab("t2");
		await useTabsStore.getState().splitTab("t3", "right");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1" });
		const before = useTabsStore.getState().split;
		await useTabsStore.getState().splitTab("t1", "bottom", "t2");
		expect(useTabsStore.getState().split).toBe(before);
		expect(useUiStore.getState().pendingFileSwitch).toHaveProperty("discardedRetry");
		// "Discard" finishes the drop itself: the edits are not dropped for nothing.
		await discard();
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t2", "t1", "t3"]);
		expect(tabsModule.paneViewLeaf(useTabsStore.getState(), "files")).toBeUndefined();
	});

	it("a tab laid out by a view alone focuses that view", async () => {
		installMockOmp();
		seedMany(2);
		await useTabsStore.getState().openPaneView("terminal", "right", "t0", "t0");
		await useTabsStore.getState().removePane("t0");
		// One pane left: the split dissolves and t0 shows alone.
		expect(useTabsStore.getState().split).toBeNull();
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("terminal", "bottom", "t0", "t0");
		await useTabsStore.getState().removePane("t0");
		expect(keys()).toEqual(["t0#terminal", "t1"]);
		useTabsStore.setState({ paneFocus: null });
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t0#terminal");
	});

	it("closing the other tab of a split holding a Files pane with unsaved edits asks first, on screen or remembered", async () => {
		const { omp } = installMockOmp();
		seedMany(3);
		await partnerOfFiles();
		const split = useTabsStore.getState().split;
		expect(tabsModule.tabOwnsUnsavedEdits("t1")).toBe(true);
		// On screen: tab ×, ⌘W.
		await useTabsStore.getState().closeTab("t1");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toContain("t1");
		expect(useTabsStore.getState().split).toBe(split);
		expect(useUiStore.getState().pendingFileSwitch).toEqual({ discardedForTabClose: "t1" });
		// Cancel: the tab, the layout and the edits stay.
		useUiStore.getState().resolveFileSwitch(false);
		expect(useUiStore.getState().fileEditDirty).toBe(true);
		expect(keys()).toEqual(["t1", "t0#files"]);
		// Remembered: t2 alone, then t1's close.
		await useTabsStore.getState().switchTab("t2");
		expect(useTabsStore.getState().split).toBeNull();
		await useTabsStore.getState().closeTab("t1");
		expect(omp.tabs.close).not.toHaveBeenCalled();
		expect(tabsModule.paneViewLeaf(useTabsStore.getState(), "files")).toEqual({ tabId: "t0", view: "files" });
		expect(useUiStore.getState().pendingFileSwitch).toEqual({ discardedForTabClose: "t1" });
		useUiStore.getState().resolveFileSwitch(false);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1", "t2"]);
		// "Discard": the held close goes ahead.
		await useTabsStore.getState().closeTab("t1");
		await discard();
		expect(omp.tabs.close).toHaveBeenCalledExactlyOnceWith("t1");
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t2"]);
	});

	it("Close other tabs keeps a tab whose close would dissolve the split holding the unsaved Files pane", async () => {
		const { omp } = installMockOmp();
		seedMany(3);
		await partnerOfFiles();
		const kept = await closeTabsInScope("t0", "others");
		// t2 goes; t1 stays, its split with t0's Files pane and the edits intact.
		expect(omp.tabs.close).toHaveBeenCalledExactlyOnceWith("t2");
		expect(kept).toBe(1);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "t1"]);
		expect(tabsModule.paneViewLeaf(useTabsStore.getState(), "files")).toEqual({ tabId: "t0", view: "files" });
		expect(useUiStore.getState().fileEditDirty).toBe(true);
		expect(useUiStore.getState().pendingFileSwitch).toBeNull();
	});

	it("Go to pane and Show in side panel reach a pane of a remembered split", async () => {
		installMockOmp();
		seedMany(4);
		await useTabsStore.getState().openPaneView("files", "right");
		await useTabsStore.getState().openPaneView("terminal", "bottom", "t0", "t0");
		// t1 | t2 on screen, [t0 | t0#terminal / t0#files] remembered.
		await useTabsStore.getState().switchTab("t1");
		await useTabsStore.getState().splitTab("t2", "right");
		expect(useTabsStore.getState().rememberedSplits).toHaveLength(1);
		await useTabsStore.getState().focusPane("t0#files");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t0#files");
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t0"]);
		expect(splitTabIds(useTabsStore.getState().rememberedSplits[0]!)).toEqual(["t1", "t2"]);
		// Back to t1's split; the terminal pane of the remembered one goes, the other panes stay remembered.
		await useTabsStore.getState().switchTab("t1");
		await useTabsStore.getState().removePane("t0#terminal");
		const remembered = useTabsStore.getState().rememberedSplits.map(split => splitLeaves(split).map(leafKey));
		expect(remembered).toEqual([["t0", "t0#files"]]);
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t1", "t2"]);
		// The Files pane goes too: the remembered split dissolves, and t1 stays in focus.
		await useTabsStore.getState().removePane("t0#files");
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
	});

	it("the focused tab's own remembered split comes back for Go to pane", async () => {
		installMockOmp();
		seedMany(2);
		await useTabsStore.getState().openPaneView("preview", "right");
		useTabsStore.setState({ split: null, rememberedSplits: [useTabsStore.getState().split!] });
		await useTabsStore.getState().focusPane("t0#preview");
		expect(keys()).toEqual(["t0", "t0#preview"]);
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
		expect(tabsModule.focusedPaneKey(useTabsStore.getState())).toBe("t0#preview");
	});

	it("a file opened from another session while the Files pane is remembered comes back to the side panel", async () => {
		installMockOmp();
		seedMany(2);
		await useTabsStore.getState().openPaneView("files", "right");
		await useTabsStore.getState().switchTab("t1");
		useUiStore.setState({ filesPaneTabId: "t0", filesPaneOffScreen: true, panelVisible: false, filesPaneWanted: 0 });
		useUiStore.getState().openFilePreview("/t1/b.ts");
		const ui = useUiStore.getState();
		expect(ui).toMatchObject({ panelVisible: true, panelTab: "files", filePreviewPath: "/t1/b.ts" });
		expect(ui.filesPaneWanted).toBe(1);
		await useTabsStore.getState().releaseFilesPane();
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(useUiStore.getState().filePreviewPath).toBe("/t1/b.ts");
		// With unsaved edits the hand-back waits for "Discard" with the file, even the file it already shows.
		useUiStore.setState({ fileEditDirty: true, filePreviewPath: "/t0/a.ts", filesPaneWanted: 0 });
		useUiStore.getState().openFilePreview("/t0/a.ts");
		expect(useUiStore.getState().filesPaneWanted).toBe(0);
		useUiStore.getState().resolveFileSwitch(true);
		expect(useUiStore.getState().filesPaneWanted).toBe(1);
	});

	it("Discard finishes the layout change that waited on the Files editor's unsaved edits", async () => {
		installMockOmp();
		seedMany(3);
		// Files handed to another tab: t0's pane remembered, Files opened beside t1.
		await useTabsStore.getState().openPaneView("files", "right");
		await useTabsStore.getState().switchTab("t1");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t0" });
		await useTabsStore.getState().openPaneView("files", "right");
		expect(useTabsStore.getState().split).toBeNull();
		await discard();
		expect(keys()).toEqual(["t1", "t1#files"]);
		expect(tabsModule.paneViewLeaf(useTabsStore.getState(), "files", "t0")).toBeUndefined();
		// Exit split view.
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1" });
		await useTabsStore.getState().unsplit("t1");
		expect(keys()).toEqual(["t1", "t1#files"]);
		await discard();
		expect(useTabsStore.getState().split).toBeNull();
		// A pane of a remembered split, its edits discarded.
		await useTabsStore.getState().openPaneView("files", "right");
		await useTabsStore.getState().switchTab("t2");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1" });
		await useTabsStore.getState().removePane("t1#files");
		expect(useTabsStore.getState().rememberedSplits).toHaveLength(1);
		await discard();
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
	});

	it("keeps the Files pane's open file across a session switch while the window holds that pane", async () => {
		installMockOmp();
		seedMany(3);
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().openPaneView("files", "bottom", "t0", "t0");
		useUiStore.setState({ filesPaneTabId: "t0", filePreviewPath: "/t0/README.md" });
		await useTabsStore.getState().switchTab("t2");
		expect(useUiStore.getState().filePreviewPath).toBe("/t0/README.md");
		useUiStore.setState({ filesPaneTabId: null });
		await useTabsStore.getState().switchTab("t1");
		expect(useUiStore.getState().filePreviewPath).toBeNull();
	});
});

describe("remembered splits", () => {
	function seedFive() {
		seedTabs();
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				...["t3", "t4"].map(id => ({
					id,
					kind: "agent" as const,
					cwd: "/project",
					status: "ready" as const,
					unreadDone: false,
				})),
			],
		}));
		for (const id of ["t3", "t4"]) ensureTabRuntime(id);
	}
	/** t0 | (t1 over t2) with the left pane resized, t2 focused. */
	async function threePanes() {
		seedFive();
		await useTabsStore.getState().splitTab("t1", "right");
		await useTabsStore.getState().splitTab("t2", "bottom", "t1");
		useTabsStore.getState().setSplitRatio(0.3);
		const split = useTabsStore.getState().split;
		if (!split) throw new Error("expected a split");
		return split;
	}

	it("shows a session outside the split alone and remembers the split", async () => {
		const split = await threePanes();
		await useTabsStore.getState().switchTab("t3");
		const state = useTabsStore.getState();
		expect(state.activeTabId).toBe("t3");
		expect(state.split).toBeNull();
		expect(state.rememberedSplits).toEqual([split]);
		// No pane took the session: the remembered split still names its three sessions.
		expect(splitTabIds(state.rememberedSplits[0]!)).toEqual(["t0", "t1", "t2"]);
	});

	it("tells main the remembered splits with every view change", async () => {
		const split = await threePanes();
		await useTabsStore.getState().switchTab("t3");
		expect(omp.tabs.setView).toHaveBeenLastCalledWith("t3", ["t3"], undefined, [split]);
	});

	it("restores a remembered split as it was with the clicked session focused", async () => {
		const split = await threePanes();
		await useTabsStore.getState().switchTab("t3");
		await useTabsStore.getState().switchTab("t1");
		const state = useTabsStore.getState();
		expect(state.split).toEqual(split);
		expect(state.activeTabId).toBe("t1");
		expect(state.rememberedSplits).toEqual([]);
		expect(omp.tabs.setView).toHaveBeenLastCalledWith("t1", ["t0", "t1", "t2"], split, []);
	});

	it("moves only the focus when the picked session is a pane of the split on screen", async () => {
		const split = await threePanes();
		await useTabsStore.getState().switchTab("t0");
		expect(useTabsStore.getState().split).toEqual(split);
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
	});

	it("keeps the old split remembered when a late ratio step lands during a running tab refresh", async () => {
		await threePanes();
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t3", cwd: "/project", status: "running" });
		vi.useFakeTimers();
		try {
			const gate = Promise.withResolvers<RpcResponse>();
			omp.rpc.getTranscriptPage.mockReturnValueOnce(gate.promise);
			const switching = useTabsStore.getState().switchTab("t3");
			await vi.advanceTimersByTimeAsync(0);
			// A late divider drag from the old view cannot rewrite the remembered split.
			useTabsStore.getState().setSplitRatio(0.4);
			gate.resolve(ok({ messages: [] }));
			await vi.advanceTimersByTimeAsync(300);
			await switching;
			const state = useTabsStore.getState();
			expect(state.activeTabId).toBe("t3");
			expect(state.split).toBeNull();
			expect(state.rememberedSplits.map(split => splitTabIds(split))).toEqual([["t0", "t1", "t2"]]);
		} finally {
			vi.useRealTimers();
		}
	});

	it("swaps remembered splits when a member of another one is picked", async () => {
		const first = await threePanes();
		await useTabsStore.getState().switchTab("t3");
		await useTabsStore.getState().splitTab("t4", "right");
		const second = useTabsStore.getState().split!;
		expect(splitTabIds(second)).toEqual(["t3", "t4"]);
		await useTabsStore.getState().switchTab("t0");
		expect(useTabsStore.getState().split).toEqual(first);
		expect(useTabsStore.getState().rememberedSplits).toEqual([second]);
		await useTabsStore.getState().switchTab("t4");
		expect(useTabsStore.getState().split).toEqual(second);
		expect(useTabsStore.getState().rememberedSplits).toEqual([first]);
	});

	it("drops a closed tab from its remembered split and dissolves a split left with one session", async () => {
		await threePanes();
		await useTabsStore.getState().switchTab("t3");
		await useTabsStore.getState().closeTab("t1");
		const left = useTabsStore.getState().rememberedSplits;
		expect(left).toHaveLength(1);
		expect(splitTabIds(left[0]!)).toEqual(["t0", "t2"]);
		await useTabsStore.getState().closeTab("t0");
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
		// With nothing remembered, picking the remaining member is a plain solo pick.
		await useTabsStore.getState().switchTab("t2");
		expect(useTabsStore.getState().split).toBeNull();
	});

	it("takes a session dropped into a new split out of the one it was remembered in", async () => {
		const first = await threePanes();
		await useTabsStore.getState().switchTab("t3");
		await useTabsStore.getState().splitTab("t0", "right");
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t3", "t0"]);
		const remembered = useTabsStore.getState().rememberedSplits;
		expect(remembered).toHaveLength(1);
		expect(splitTabIds(remembered[0]!)).toEqual(["t1", "t2"]);
		expect(remembered[0]).toEqual(first.second);
	});

	it("reads the remembered splits main restored at boot", async () => {
		const remembered: SplitLayout = { axis: "columns", ratio: 0.4, first: { tabId: "t1" }, second: { tabId: "t2" } };
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/a"), active: true, visible: true },
			{ ...tabInfo("t1", "/b"), rememberedSplit: remembered },
			tabInfo("t2", "/c"),
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(useTabsStore.getState().rememberedSplits).toEqual([remembered]);
		await useTabsStore.getState().switchTab("t2");
		expect(useTabsStore.getState().split).toEqual(remembered);
		expect(useTabsStore.getState().activeTabId).toBe("t2");
	});

	it("never keeps a split holding a session that is on screen", async () => {
		const stale: SplitLayout = { axis: "columns", ratio: 0.5, first: { tabId: "t0" }, second: { tabId: "t1" } };
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/a"), active: true, visible: true },
			{ ...tabInfo("t1", "/b"), rememberedSplit: stale },
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(useTabsStore.getState().rememberedSplits).toEqual([]);
	});
});

function messageText(message: AgentMessage): string {
	const content = message.content;
	if (!Array.isArray(content)) return "";
	return content.map(part => (part && typeof part === "object" && "text" in part ? String(part.text) : "")).join("");
}

describe("tabs other windows show too (multi-viewer)", () => {
	const tabOf = (id: string) => useTabsStore.getState().tabs.find(tab => tab.id === id);
	const viewed = (tabId: string, viewerCount: number, shared = false): IpcTabInfo => ({
		...tabInfo(tabId, `/${tabId}`),
		viewerCount,
		...(shared ? { shared: true } : {}),
	});
	const messagesOf = (tabId: string) => sessionRuntimeStore<MessagesStore>(tabId, "messages")?.getState();

	it("takes who else shows a tab from the tab list, and keeps it across a status push", async () => {
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/t0"), active: true, visible: true },
			viewed("t1", 2, true),
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(tabOf("t1")).toMatchObject({ shared: true, viewerCount: 2 });
		expect(tabOf("t0")?.viewerCount).toBeUndefined();

		// A status push carries no viewer fields: it never says "nobody shows it".
		useTabsStore.getState().applyTabStatus({ kind: "agent", tabId: "t1", cwd: "/t1", status: "running" });
		expect(tabOf("t1")).toMatchObject({ shared: true, viewerCount: 2, status: "running" });
	});

	it("applyTabList updates the viewer count of known tabs without asking main for the list again", async () => {
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/t0"), active: true, visible: true }, tabInfo("t1", "/t1")]);
		await useTabsStore.getState().reconcileTabs();
		omp.tabs.list.mockClear();

		await useTabsStore.getState().applyTabList([tabInfo("t0", "/t0"), viewed("t1", 1)]);
		expect(tabOf("t1")?.viewerCount).toBe(1);
		await useTabsStore.getState().applyTabList([tabInfo("t0", "/t0"), tabInfo("t1", "/t1")]);
		expect(tabOf("t1")?.viewerCount).toBeUndefined();
		expect(omp.tabs.list).not.toHaveBeenCalled();
	});

	it("applyTabList reconciles when it names a tab this window does not know (a viewer was attached)", async () => {
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/t0"), active: true, visible: true }]);
		await useTabsStore.getState().reconcileTabs();
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/t0"), active: true, visible: true },
			viewed("t9", 1, true),
		]);

		await useTabsStore.getState().applyTabList([tabInfo("t0", "/t0"), viewed("t9", 1, true)]);

		expect(tabOf("t9")).toMatchObject({ shared: true, viewerCount: 1 });
	});

	it("can reattach after leaving a shared session without switching the owner's session", async () => {
		const home = tabInfo("t0", "/t0");
		const shared = { ...viewed("t1", 1, true), sessionPath: "/owner.jsonl" };
		omp.tabs.list.mockResolvedValue([home, shared]);
		await useTabsStore.getState().reconcileTabs();
		await useTabsStore.getState().closeTab("t1");
		expect(isTabClosed("t1")).toBe(true);
		useTabsStore.getState().applyTabStatus(shared);
		expect(tabOf("t1")).toBeUndefined();
		omp.tabs.spawn.mockResolvedValue({ tabId: "t1", attached: true });
		expect(await useTabsStore.getState().openTab({ sessionPath: "momo-live:owner" })).toBe("t1");
		expect(tabOf("t1")).toMatchObject({ shared: true, sessionPath: "/owner.jsonl", status: "ready" });
		expect(tabOf("t1")?.pendingSessionPath).toBeUndefined();
		expect(isTabClosed("t1")).toBe(false);
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
	});

	it("rejoins a remote tab this page left only when a fresh list confirms the redirect", async () => {
		const home = tabInfo("t0", "/t0");
		const owner = { ...viewed("desktop", 1, true), device: "host", sessionPath: "/owner.jsonl" };
		const list = [home, owner];
		omp.tabs.list.mockResolvedValue(list);
		await useTabsStore.getState().reconcileTabs();
		await useTabsStore.getState().closeTab(owner.tabId);

		omp.tabs.list.mockResolvedValue([home]);
		await useTabsStore.getState().applyTabList(list, ["gone"], { tabId: owner.tabId });
		expect(isTabClosed(owner.tabId)).toBe(true);
		expect(tabOf(owner.tabId)).toBeUndefined();

		omp.tabs.list.mockResolvedValue(list);
		await useTabsStore.getState().applyTabList(list, ["duplicate"], { tabId: owner.tabId });
		expect(useTabsStore.getState().activeTabId).toBe(owner.tabId);
		expect(tabOf(owner.tabId)).toMatchObject({ shared: true, sessionPath: owner.sessionPath });
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
	});

	it("does not create a starting tab if its owner left before the attachment was listed", async () => {
		seedTabs();
		omp.tabs.spawn.mockResolvedValue({ tabId: "gone", attached: true });
		expect(await useTabsStore.getState().openTab({ sessionPath: "/gone.jsonl" })).toBeNull();
		expect(tabOf("gone")).toBeUndefined();
		expect(sessionRuntime("gone")).toBeNull();
	});

	it("applyTabList lets go of a shared tab its owner closed", async () => {
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("t0", "/t0"), active: true, visible: true },
			viewed("t1", 1, true),
		]);
		await useTabsStore.getState().reconcileTabs();
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/t0"), active: true, visible: true }]);

		await useTabsStore.getState().applyTabList([tabInfo("t0", "/t0")]);

		expect(tabOf("t1")).toBeUndefined();
		expect(tabOf("t0")).toBeDefined();
	});

	it("replaces the last shared tab when its owner closes it", async () => {
		omp.tabs.list.mockResolvedValueOnce([viewed("t1", 1, true)]);
		await useTabsStore.getState().reconcileTabs();
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "replacement" });
		await useTabsStore.getState().applyTabList([], ["t1"]);
		expect(tabOf("t1")).toBeUndefined();
		expect(useTabsStore.getState().activeTabId).toBe("replacement");
		expect(omp.tabs.close).not.toHaveBeenCalled();
	});

	it("tells the tab's messages store it is shared, and that it no longer is", async () => {
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("t0", "/t0"), active: true, visible: true }, tabInfo("t1", "/t1")]);
		await useTabsStore.getState().reconcileTabs();
		expect(messagesOf("t1")?.sharedTab).toBe(false);

		await useTabsStore.getState().applyTabList([tabInfo("t0", "/t0"), viewed("t1", 1)]);
		expect(messagesOf("t1")?.sharedTab).toBe(true);
		expect(messagesOf("t0")?.sharedTab).toBe(false);

		await useTabsStore.getState().applyTabList([tabInfo("t0", "/t0"), tabInfo("t1", "/t1")]);
		expect(messagesOf("t1")?.sharedTab).toBe(false);
	});

	describe("a card another window answered first", () => {
		const ask: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "ask-1",
			method: "confirm",
			title: "Run?",
			message: "m",
		};
		const cancel: ExtensionUIRequest = {
			type: "extension_ui_request",
			id: "c-1",
			method: "cancel",
			targetId: "ask-1",
		};
		const pending = () =>
			sessionRuntimeStore<ExtensionUiStore>("t1", "extensionUi")
				?.getState()
				.pendingRequests.map(request => request.id);

		it("closes the card and says the other device answered", () => {
			seedTabs();
			pushTabExtensionUiRequest("t1", ask);
			useToastStore.setState({ toasts: [] });

			pushTabExtensionUiRequest("t1", cancel, undefined, true);

			expect(pending()).toEqual([]);
			expect(useToastStore.getState().toasts.map(toast => toast.message)).toEqual([
				translate("extDialog.answeredElsewhere"),
			]);
		});

		it("stays quiet when this window's own answer already closed it, or when it is a plain cancel", () => {
			seedTabs();
			useToastStore.setState({ toasts: [] });
			pushTabExtensionUiRequest("t1", cancel, undefined, true);
			expect(useToastStore.getState().toasts).toEqual([]);

			pushTabExtensionUiRequest("t1", ask);
			pushTabExtensionUiRequest("t1", cancel);
			expect(pending()).toEqual([]);
			expect(useToastStore.getState().toasts).toEqual([]);
		});
	});
});

describe("a web page's own done marks", () => {
	const tabOf = (id: string) => useTabsStore.getState().tabs.find(tab => tab.id === id);
	const storage = new Map<string, string>();
	beforeEach(() => {
		storage.clear();
		(globalThis as Record<string, unknown>).localStorage = {
			getItem: (key: string) => storage.get(key) ?? null,
			setItem: (key: string, value: string) => void storage.set(key, value),
		};
		webMode.on = true;
	});
	afterEach(() => {
		webMode.on = false;
		delete (globalThis as Record<string, unknown>).localStorage;
	});

	const list = (status: IpcTabInfo["status"] = "ready"): IpcTabInfo[] => [
		{ ...tabInfo("t0", "/t0"), active: true, visible: true },
		tabInfo("t1", "/t1", status),
		tabInfo("t2", "/t2"),
	];

	it("writes the tabs with a done mark, a manual one too, and the running ones whenever the tab list changes", async () => {
		omp.tabs.list.mockResolvedValue(list("running"));
		await useTabsStore.getState().reconcileTabs();
		expect(readUnreadMarks()).toEqual({ unread: [], running: ["t1"] });

		useTabsStore.getState().markUnread("t2");
		expect(readUnreadMarks().unread).toContain("t2");
	});

	it("an owned refusal it cannot place never opens the session again through 'open in a new window'", async () => {
		// On a web page that call is this same openTab: main refuses again, and the page would loop for good.
		omp.tabs.list.mockResolvedValue(list());
		await useTabsStore.getState().reconcileTabs();
		const openInNewWindow = vi.fn(async () => true);
		Object.assign(omp, { sessions: { openInNewWindow } });
		omp.tabs.spawn.mockResolvedValue({ tabId: null, refusal: "owned", ownerTabId: "elsewhere", ownerWinId: 1 });

		expect(await useTabsStore.getState().openTab({ sessionPath: "/sessions/held.jsonl" })).toBe("elsewhere");
		expect(openInNewWindow).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).toHaveBeenCalledTimes(1);
	});

	it("restores a marked tab, and a tab that was running and finished while the page was away", async () => {
		storage.set(UNREAD_MARKS_KEY, JSON.stringify({ unread: ["t2"], running: ["t1"] }));
		omp.tabs.list.mockResolvedValue(list());
		await useTabsStore.getState().reconcileTabs();
		expect(tabOf("t1")?.unreadDone).toBe(true);
		expect(tabOf("t2")?.unreadDone).toBe(true);
		expect(tabOf("t0")?.unreadDone).toBe(false);
	});

	it("does not mark a tab that is still running, nor one the page already knew", async () => {
		storage.set(UNREAD_MARKS_KEY, JSON.stringify({ unread: [], running: ["t1"] }));
		omp.tabs.list.mockResolvedValue(list("running"));
		await useTabsStore.getState().reconcileTabs();
		expect(tabOf("t1")?.unreadDone).toBe(false);

		omp.tabs.list.mockResolvedValue(list());
		await useTabsStore.getState().reconcileTabs();
		expect(tabOf("t1")?.unreadDone).toBe(false);
	});

	it("leaves the desktop's marks in memory only", async () => {
		webMode.on = false;
		storage.set(UNREAD_MARKS_KEY, JSON.stringify({ unread: ["t2"], running: [] }));
		omp.tabs.list.mockResolvedValue(list());
		await useTabsStore.getState().reconcileTabs();
		expect(tabOf("t2")?.unreadDone).toBe(false);
		expect(storage.get(UNREAD_MARKS_KEY)).toBe(JSON.stringify({ unread: ["t2"], running: [] }));
	});
});

describe("agent control view requests", () => {
	const tabOf = (id: string) => useTabsStore.getState().tabs.find(tab => tab.id === id);
	const live = (...ids: string[]): IpcTabInfo[] =>
		ids.map((id, index) => ({ ...tabInfo(id, `/${id}`), active: index === 0, visible: index === 0 }));
	let viewHandler: ((event: AgentControlViewEvent) => void) | null = null;

	beforeEach(() => {
		viewHandler = null;
		(omp.events as Record<string, unknown>).onAgentControlView = vi.fn(
			(callback: (event: AgentControlViewEvent) => void) => {
				viewHandler = callback;
				return () => {
					viewHandler = null;
				};
			},
		);
	});

	async function bootWith(...ids: string[]): Promise<void> {
		omp.tabs.list.mockResolvedValue(live(...ids));
		await useTabsStore.getState().reconcileTabs();
	}

	it("focus switches to the tab like a sidebar pick", async () => {
		await bootWith("t0", "t1");
		await useTabsStore.getState().applyAgentView({ tabId: "t1", how: "focus" });
		expect(useTabsStore.getState().activeTabId).toBe("t1");
		expect(useTabsStore.getState().split).toBeNull();
	});

	it("split-right and split-down put both panes on screen beside the focused one", async () => {
		await bootWith("t0", "t1", "t2");
		await useTabsStore.getState().applyAgentView({ tabId: "t1", how: "split-right" });
		expect(useTabsStore.getState().split).toMatchObject({ axis: "columns" });
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t0", "t1"]);
		await useTabsStore.getState().unsplit();
		await useTabsStore.getState().applyAgentView({ tabId: "t2", how: "split-down" });
		expect(useTabsStore.getState().split).toMatchObject({ axis: "rows" });
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t1", "t2"]);
	});

	it("a split request for a tab already on screen just focuses it", async () => {
		await bootWith("t0", "t1");
		await useTabsStore.getState().applyAgentView({ tabId: "t1", how: "split-right" });
		await useTabsStore.getState().applyAgentView({ tabId: "t0", how: "split-down" });
		expect(splitTabIds(useTabsStore.getState().split!)).toEqual(["t0", "t1"]);
		expect(useTabsStore.getState().activeTabId).toBe("t0");
	});

	it("reconciles first when the tab was only just spawned, then applies the request", async () => {
		await bootWith("t0");
		omp.tabs.list.mockResolvedValue(live("t0", "t9"));
		expect(tabOf("t9")).toBeUndefined();
		await useTabsStore.getState().applyAgentView({ tabId: "t9", how: "focus" });
		expect(tabOf("t9")).toBeDefined();
		expect(useTabsStore.getState().activeTabId).toBe("t9");
	});

	it("ignores a tab that never shows up", async () => {
		await bootWith("t0");
		await useTabsStore.getState().applyAgentView({ tabId: "ghost", how: "split-right" });
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useTabsStore.getState().split).toBeNull();
	});

	it("close closes the tab the way the user's close does, and answers the close with what it did", async () => {
		await bootWith("t0", "t1");
		await useTabsStore.getState().applyAgentView({ tabId: "t1", how: "close", closeId: 7 });
		expect(tabOf("t1")).toBeUndefined();
		expect(omp.tabs.close).toHaveBeenCalledWith("t1");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(omp.tabs.answerAgentClose).toHaveBeenCalledWith({ tabId: "t1", closeId: 7, outcome: "closing" });
	});

	it("keeps the child visible and answers in-use when the pool refuses an outdated close", async () => {
		await bootWith("t0", "t1");
		const release = Promise.withResolvers<boolean>();
		omp.tabs.close.mockReturnValueOnce(release.promise);
		const expectedTurn = { pool: 1, entry: 2, turn: 3 };
		const closing = useTabsStore
			.getState()
			.applyAgentView({ tabId: "t1", how: "close", auto: true, closeId: 7, expectedTurn });
		await vi.dynamicImportSettled(); // The close is answered by lib/agent-close, loaded on demand.
		expect(omp.tabs.close).toHaveBeenCalledWith("t1", expectedTurn);
		expect(tabOf("t1")).toBeDefined();
		release.resolve(false);
		await closing;
		expect(tabOf("t1")).toBeDefined();
		expect(omp.tabs.answerAgentClose).toHaveBeenCalledWith({ tabId: "t1", closeId: 7, outcome: "in-use" });
	});

	// 19 Nov 2026: an agent's close a window kept came back as "its last tab, or unsaved Files edits", whichever it was,
	// and the same words when the window never heard it. The window says which of its rules kept the tab.
	it("answers a close it refuses with its own reason and keeps the tab", async () => {
		await bootWith("t0");
		await useTabsStore.getState().applyAgentView({ tabId: "t0", how: "close", closeId: 8 });
		expect(tabOf("t0")).toBeDefined();
		expect(omp.tabs.answerAgentClose).toHaveBeenCalledWith({ tabId: "t0", closeId: 8, outcome: "last-tab" });

		await bootWith("t0", "t1");
		useUiStore.setState({ fileEditDirty: true, fileEditTabId: "t1", pendingFileSwitch: null });
		try {
			await useTabsStore.getState().applyAgentView({
				tabId: "t1",
				how: "close",
				auto: true,
				closeId: 11,
				expectedTurn: { pool: 1, entry: 2, turn: 3 },
			});
			expect(omp.tabs.answerAgentClose).toHaveBeenCalledWith({ tabId: "t1", closeId: 11, outcome: "unsaved-edits" });
			expect(useUiStore.getState().pendingFileSwitch).toBeNull();
			await useTabsStore.getState().applyAgentView({ tabId: "t1", how: "close", closeId: 9 });
			expect(tabOf("t1")).toBeDefined();
			expect(omp.tabs.close).not.toHaveBeenCalledWith("t1");
			expect(omp.tabs.answerAgentClose).toHaveBeenCalledWith({ tabId: "t1", closeId: 9, outcome: "unsaved-edits" });
		} finally {
			useUiStore.setState({
				fileEditDirty: false,
				fileEditTabId: null,
				pendingFileSwitch: null,
				discardedForTabClose: null,
			});
		}

		await useTabsStore.getState().applyAgentView({ tabId: "gone", how: "close", closeId: 10 });
		expect(omp.tabs.answerAgentClose).toHaveBeenCalledWith({ tabId: "gone", closeId: 10, outcome: "not-here" });
	});

	it("a tab main spawns in the background appears without switching the current view", async () => {
		await bootWith("t0");
		omp.tabs.list.mockResolvedValue(live("t0", "t5"));
		await useTabsStore.getState().applyTabList(live("t0", "t5"));
		expect(tabOf("t5")).toBeDefined();
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useTabsStore.getState().split).toBeNull();
		expect(omp.tabs.setActive).not.toHaveBeenCalledWith("t5");
	});

	it("useSessionTabs routes the pushed event to the store", async () => {
		await bootWith("t0", "t1");
		const element = document.createElement("div");
		document.body.appendChild(element as never);
		const root = createRoot(element as unknown as Element);
		function Probe(): null {
			useSessionTabs();
			return null;
		}
		await act(async () => {
			root.render(<Probe />);
		});
		await act(async () => {
			viewHandler?.({ tabId: "t1", how: "focus" });
		});
		await vi.waitFor(() => expect(useTabsStore.getState().activeTabId).toBe("t1"));
		await act(async () => {
			root.unmount();
		});
		expect(viewHandler).toBeNull();
	});
});

describe("a web window with no tab", () => {
	beforeEach(() => {
		webMode.on = true;
	});
	afterEach(() => {
		webMode.on = false;
	});

	it("opens the empty start tab in the host's default workspace instead of waiting on a tab that never comes", async () => {
		omp.tabs.list.mockResolvedValue([]);
		omp.tabs.spawn.mockResolvedValue({ tabId: "start", cwd: "/host/work" });

		await useTabsStore.getState().reconcileTabs();

		expect(omp.tabs.spawn).toHaveBeenCalledTimes(1);
		expect(omp.tabs.spawn).toHaveBeenCalledWith(
			expect.objectContaining({ defaultWorkspace: true, placeholder: true }),
		);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["start"]);
		expect(useTabsStore.getState().tabs[0]?.placeholder).toBe(true);
		expect(useTabsStore.getState().activeTabId).toBe("start");
	});

	it("lets a start tab go that gave way to a real tab before its open answered, with no error", async () => {
		// Main pushes the tab list ahead of a call's answer (ws-router), so the page meets its own start tab in the list
		// together with a real tab that arrived meanwhile; housekeeping closes the start tab before `spawn` answers.
		const released = new Set<string>();
		const listed = [tabInfo("real", "/project"), { ...tabInfo("start", "/host/work"), placeholder: true }];
		omp.tabs.list.mockResolvedValueOnce([]);
		omp.tabs.list.mockImplementation(async () => listed.filter(info => !released.has(info.tabId)));
		omp.tabs.close.mockImplementation(async id => {
			released.add(id);
			return true;
		});
		omp.tabs.setActive.mockImplementation(async id => !released.has(id));
		const spawned = Promise.withResolvers<IpcSpawnTabResult | null>();
		omp.tabs.spawn.mockReturnValue(spawned.promise);

		const boot = useTabsStore.getState().reconcileTabs();
		await vi.waitFor(() => expect(omp.tabs.spawn).toHaveBeenCalledTimes(1));
		await useTabsStore.getState().applyTabList(listed);
		await useTabsStore.getState().closeTab("start");
		spawned.resolve({ tabId: "start", cwd: "/host/work" });
		await boot;

		expect(useToastStore.getState().toasts.filter(toast => toast.variant === "error")).toEqual([]);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["real"]);
		expect(useTabsStore.getState().activeTabId).toBe("real");
		expect(omp.tabs.setActive).not.toHaveBeenCalledWith("start");
	});

	it("opens it once while reconciles overlap, and never on the desktop", async () => {
		omp.tabs.list.mockResolvedValue([]);
		const spawned = Promise.withResolvers<IpcSpawnTabResult | null>();
		omp.tabs.spawn.mockReturnValue(spawned.promise);

		const first = useTabsStore.getState().reconcileTabs();
		await useTabsStore.getState().reconcileTabs();
		spawned.resolve({ tabId: "start", cwd: "/host/work" });
		await first;
		expect(omp.tabs.spawn).toHaveBeenCalledTimes(1);

		useTabsStore.getState().reset?.();
		webMode.on = false;
		omp.tabs.spawn.mockClear();
		await useTabsStore.getState().reconcileTabs();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
	});
});

describe("tabs of the last run (the tab snapshot)", () => {
	const ghost = (id: string, extra: Partial<SessionTab> = {}): SessionTab => ({
		id,
		cwd: "/p",
		kind: "agent",
		status: "starting",
		unreadDone: false,
		ghost: true,
		...extra,
	});
	const strip = () => stripTabsOf(useTabsStore.getState()).map(tab => tab.id);
	const listed = (name: string, extra: Partial<IpcTabInfo> = {}): IpcTabInfo => ({
		...tabInfo(name, "/p"),
		sessionPath: `/s/${name}.jsonl`,
		...extra,
	});
	it.each([
		["thread_home", undefined],
		["momo-pending-home", "momo-pending-home"],
	])("keeps a dismissed paired native tab hidden when %s returns as a path", async (sessionId, previousPendingId) => {
		useTabsStore.setState({
			tabs: [ghost("old", { device: "studio", sessionId, sessionPath: previousPendingId, stripHidden: true })],
			activeTabId: null,
		});
		omp.tabs.list.mockResolvedValueOnce([
			listed("mine", { active: true }),
			listed("paired", { device: "studio", sessionPath: "thread_home", previousPendingId, status: "running" }),
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(strip()).toEqual(["mine"]);
	});
	const image: ComposerStore["images"][number] = {
		content: { type: "image", data: "aW1hZ2U=", mimeType: "image/png" },
		preview: "data:image/png;base64,aW1hZ2U=",
	};

	it("keeps the core's restored tabs when the window slot holds an unrelated snapshot", async () => {
		useTabsStore.setState({ tabs: [ghost("gone", { sessionPath: "/other/window.jsonl" })], activeTabId: "gone" });
		omp.tabs.list.mockResolvedValueOnce([
			listed("a", { active: true }),
			listed("b"),
			listed("c", { agentOpened: true }),
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(strip()).toEqual(["a", "b"]);
	});

	it("keeps matched slots and appends uncached restored tabs in core order after a crash", async () => {
		useTabsStore.setState({
			tabs: [ghost("old-c", { sessionPath: "/s/c.jsonl" }), ghost("old-a", { sessionPath: "/s/a.jsonl" })],
			activeTabId: "old-a",
		});
		omp.tabs.list.mockResolvedValueOnce([listed("b"), listed("a", { active: true }), listed("d"), listed("c")]);
		useTabsStore.getState().applyTabStatus(listed("d"));
		await useTabsStore.getState().reconcileTabs();
		expect(strip()).toEqual(["c", "a", "b", "d"]);
		expect(useTabsStore.getState().activeTabId).toBe("a");
	});

	it.each([true, false])(
		"keeps every hidden survivor behind a fresh start tab (core names active: %s)",
		async active => {
			useTabsStore.setState({
				tabs: [
					ghost("gone", { sessionPath: "/s/gone.jsonl" }),
					ghost("old-b", { sessionPath: "/s/b.jsonl", stripHidden: true }),
					ghost("old-c", { sessionPath: "/s/c.jsonl", stripVisible: false }),
				],
				activeTabId: "gone",
			});
			omp.tabs.list.mockResolvedValueOnce([listed("c"), listed("b", { active })]);
			omp.tabs.spawn.mockResolvedValueOnce({ tabId: "start" });
			await useTabsStore.getState().reconcileTabs();
			expect(strip()).toEqual(["start"]);
			const state = useTabsStore.getState();
			expect(state.activeTabId).toBe("start");
			expect(state.tabs.find(tab => tab.id === "b")?.stripHidden).toBe(true);
			expect(state.tabs.find(tab => tab.id === "c")?.stripVisible).toBe(false);
			expect(omp.tabs.setActive).toHaveBeenCalledWith("start");
			expect(omp.tabs.spawn).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ placeholder: true }));
			expect(omp.tabs.close).not.toHaveBeenCalled();
		},
	);

	it.each(["before", "during"])(
		"carries a selected ghost's draft and image when an id-only status arrives %s the list read",
		async timing => {
			useTabsStore.setState({
				tabs: [ghost("old-a", { sessionPath: "/s/a.jsonl" }), ghost("old-b", { sessionPath: "/s/b.jsonl" })],
				activeTabId: "old-b",
			});
			const typed = ensureTabRuntimeComposer("old-b");
			typed.getState().setDraft("before boot");
			typed.getState().setImages([image]);
			const answer = Promise.withResolvers<IpcTabInfo[]>();
			omp.tabs.list.mockReturnValueOnce(answer.promise);
			const status = () => useTabsStore.getState().applyTabStatus({ ...tabInfo("b", "/p"), sessionId: "session-b" });
			if (timing === "before") status();
			const boot = useTabsStore.getState().reconcileTabs();
			if (timing === "during") status();
			answer.resolve([listed("a"), listed("b", { status: timing === "during" ? "starting" : "ready" })]);
			await boot;
			expect(useTabsStore.getState().activeTabId).toBe("b");
			expect(useTabsStore.getState().tabs.find(tab => tab.id === "b")?.status).toBe("ready");
			const composer = sessionRuntimeStore<ComposerStore>("b", "composer")?.getState();
			expect(composer?.draft).toBe("before boot");
			expect(composer?.images).toEqual([image]);
			expect(sessionRuntime("old-b")).toBeNull();
		},
	);

	it("reserves a matching tab id before another blank can claim its ghost", async () => {
		useTabsStore.setState({
			tabs: [ghost("same", { title: "Reloaded" }), ghost("other", { title: "Other" })],
			activeTabId: "same",
		});
		ensureTabRuntimeComposer("same").getState().setDraft("mine");
		omp.tabs.list.mockResolvedValueOnce([tabInfo("new", "/p"), tabInfo("same", "/p")]);
		await useTabsStore.getState().reconcileTabs();
		expect(sessionRuntimeStore<ComposerStore>("new", "composer")?.getState().draft).toBe("");
		expect(strip()).toEqual(["same", "new"]);
		expect(useTabsStore.getState().tabs.map(tab => tab.title)).toEqual(["Reloaded", "Other"]);
	});

	it("keeps the original slot and visibility when a status replaces a same-id ghost during the list read", async () => {
		useTabsStore.setState({
			tabs: [ghost("same", { stripVisible: false }), ghost("other", { stripVisible: true })],
			activeTabId: "other",
		});
		ensureTabRuntimeComposer("other").getState().setDraft("for the other tab");
		const answer = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(answer.promise);
		const boot = useTabsStore.getState().reconcileTabs();
		useTabsStore.getState().applyTabStatus(tabInfo("same", "/p"));
		answer.resolve([tabInfo("same", "/p"), tabInfo("new", "/p")]);
		await boot;
		expect(strip()).toEqual(["new"]);
		expect(sessionRuntimeStore<ComposerStore>("new", "composer")?.getState().draft).toBe("for the other tab");
	});

	it.each([
		{ sessionId: "incoming", agentOpened: true },
		{ sessionId: undefined, agentOpened: true },
		{ sessionId: "ordinary", agentOpened: false },
	])(
		"keeps a blank draft out of another fileless session (id $sessionId, worker $agentOpened)",
		async ({ sessionId, agentOpened }) => {
			useTabsStore.setState({ tabs: [ghost("old", { stripVisible: true })], activeTabId: "old" });
			ensureTabRuntimeComposer("old").getState().setDraft("private draft");
			omp.tabs.list.mockResolvedValueOnce([
				{ ...tabInfo("mail", "/p"), sessionId, agentOpened },
				{ ...tabInfo("blank", "/p"), active: true },
			]);
			await useTabsStore.getState().reconcileTabs();
			expect(sessionRuntimeStore<ComposerStore>("mail", "composer")?.getState().draft).toBe("");
			expect(sessionRuntimeStore<ComposerStore>("blank", "composer")?.getState().draft).toBe("private draft");
			expect(strip()).toEqual(agentOpened ? ["blank"] : ["blank", "mail"]);
		},
	);

	it("adopts each ghost into the real tab of its session: same place, same selection, no ghost left", async () => {
		useTabsStore.setState({
			tabs: [
				ghost("old-a", { sessionPath: "/s/a.jsonl", title: "Alpha" }),
				ghost("old-b", { sessionPath: "/s/b.jsonl", title: "Beta" }),
				ghost("old-gone", { sessionPath: "/s/gone.jsonl" }),
			],
			activeTabId: "old-b",
		});
		ensureTabRuntime("old-b");
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("new-a", "/p"), sessionPath: "/s/a.jsonl" },
			{ ...tabInfo("new-b", "/p"), sessionPath: "/s/b.jsonl" },
		]);

		await useTabsStore.getState().reconcileTabs();

		const state = useTabsStore.getState();
		expect(state.tabs.map(tab => tab.id)).toEqual(["new-a", "new-b"]);
		expect(state.tabs.some(tab => tab.ghost)).toBe(false);
		expect(state.tabs.map(tab => tab.title)).toEqual(["Alpha", "Beta"]);
		expect(state.activeTabId).toBe("new-b");
		expect(sessionRuntime("old-b")).toBeNull();
	});

	it("lets main's restored active tab win over a stale snapshot's selection", async () => {
		// The snapshot is written after a quiet moment: a quit right after a pick leaves the one before it.
		useTabsStore.setState({
			tabs: [
				ghost("old-b", { sessionPath: "/s/b.jsonl", title: "Beta" }),
				ghost("old-g", { sessionPath: "/s/g.jsonl", title: "Gamma" }),
			],
			activeTabId: "old-b",
		});
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("new-b", "/p"), sessionPath: "/s/b.jsonl" },
			{ ...tabInfo("new-g", "/p"), sessionPath: "/s/g.jsonl", active: true },
		]);

		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().activeTabId).toBe("new-g");
	});

	it("keeps a previously shown worker in its slot when its new runtime reports before the boot list", async () => {
		const sessionPath = "/s/worker.jsonl";
		useTabsStore.setState({
			tabs: [
				ghost("old-a", { sessionPath: "/s/a.jsonl" }),
				ghost("old-worker", { sessionPath, agentOpened: true, stripVisible: true }),
			],
			activeTabId: "old-a",
		});
		const answer = Promise.withResolvers<IpcTabInfo[]>();
		omp.tabs.list.mockReturnValueOnce(answer.promise);
		const boot = useTabsStore.getState().reconcileTabs();
		const worker = { ...tabInfo("worker", "/p", "starting"), sessionPath, agentOpened: true };
		useTabsStore.getState().applyTabStatus({ ...worker, status: "ready" });
		answer.resolve([{ ...tabInfo("a", "/p"), sessionPath: "/s/a.jsonl", active: true }, worker]);
		await boot;
		expect(stripTabsOf(useTabsStore.getState()).map(tab => [tab.id, tab.status])).toEqual([
			["a", "ready"],
			["worker", "ready"],
		]);
	});

	it("takes the next blank ghost for a tab with no session yet, and falls back to main's active tab", async () => {
		useTabsStore.setState({ tabs: [ghost("old-blank")], activeTabId: "old-blank" });
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("new-1", "/p"), active: true }]);

		await useTabsStore.getState().reconcileTabs();

		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["new-1"]);
		expect(useTabsStore.getState().activeTabId).toBe("new-1");
	});

	it("carries the draft typed into a ghost to the real tab of its session", async () => {
		useTabsStore.setState({
			tabs: [ghost("old-a", { sessionPath: "/s/a.jsonl" }), ghost("old-b", { sessionPath: "/s/b.jsonl" })],
			activeTabId: "old-a",
		});
		const typed = ensureTabRuntimeComposer("old-a");
		typed.getState().setDraft("typed into the ghost");
		typed.getState().setImages([image]);
		ensureTabRuntime("old-b");
		omp.tabs.list.mockResolvedValue([
			{ ...tabInfo("new-a", "/p"), sessionPath: "/s/a.jsonl" },
			{ ...tabInfo("new-b", "/p"), sessionPath: "/s/b.jsonl" },
		]);

		await useTabsStore.getState().reconcileTabs();

		const real = sessionRuntimeStore<ComposerStore>("new-a", "composer");
		expect(real?.getState().draft).toBe("typed into the ghost");
		expect(real?.getState().images).toEqual([image]);
		expect(sessionRuntimeStore<ComposerStore>("new-b", "composer")?.getState().draft).toBe("");
		expect(sessionRuntime("old-a")).toBeNull();
	});

	it("carries a blank ghost's draft to a blank with neither a session file nor a session id", async () => {
		useTabsStore.setState({ tabs: [ghost("old-blank")], activeTabId: "old-blank" });
		ensureTabRuntimeComposer("old-blank").getState().setDraft("fixture stream");
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("new-1", "/p"), active: true }]);

		await useTabsStore.getState().reconcileTabs();

		expect(sessionRuntimeStore<ComposerStore>("new-1", "composer")?.getState().draft).toBe("fixture stream");
	});

	it("keeps what the real tab already holds over the ghost's draft", async () => {
		useTabsStore.setState({ tabs: [ghost("old-a", { sessionPath: "/s/a.jsonl" })], activeTabId: "old-a" });
		ensureTabRuntimeComposer("old-a").getState().setDraft("from the ghost");
		ensureTabRuntimeComposer("new-a").getState().setDraft("already typed");
		omp.tabs.list.mockResolvedValue([{ ...tabInfo("new-a", "/p"), sessionPath: "/s/a.jsonl" }]);

		await useTabsStore.getState().reconcileTabs();

		expect(sessionRuntimeStore<ComposerStore>("new-a", "composer")?.getState().draft).toBe("already typed");
	});

	function ensureTabRuntimeComposer(id: string) {
		ensureTabRuntime(id);
		const composer = sessionRuntimeStore<ComposerStore>(id, "composer");
		if (!composer) throw new Error(`no composer for ${id}`);
		return composer;
	}

	it("drops the ghosts when main lists none of them, and never switches to or closes a ghost", async () => {
		useTabsStore.setState({ tabs: [ghost("g1"), ghost("g2")], activeTabId: "g1" });
		await useTabsStore.getState().switchTab("g2");
		await useTabsStore.getState().closeTab("g2");
		expect(useTabsStore.getState().activeTabId).toBe("g1");
		expect(omp.tabs.setActive).not.toHaveBeenCalled();
		expect(omp.tabs.close).not.toHaveBeenCalled();

		omp.tabs.list.mockResolvedValue([tabInfo("live", "/q")]);
		await useTabsStore.getState().reconcileTabs();
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["live"]);
	});
});

describe("a command for a starting tab", () => {
	it("waits invisibly for ready and then goes out; a tab that failed releases it", async () => {
		useTabsStore.setState({
			tabs: [{ id: "t-start", cwd: "/p", kind: "agent", status: "starting", unreadDone: false }],
			activeTabId: "t-start",
		});
		const runtime = ensureTabRuntime("t-start");
		const commandForTab = vi.fn(async () => ok({}));
		(window as unknown as { omp: { rpc: { commandForTab: typeof commandForTab } } }).omp.rpc.commandForTab =
			commandForTab;

		const sent = runtime.command({ type: "get_state" });
		await Promise.resolve();
		expect(commandForTab).not.toHaveBeenCalled();

		useTabsStore.setState({
			tabs: [{ id: "t-start", cwd: "/p", kind: "agent", status: "ready", unreadDone: false }],
		});
		await sent;
		expect(commandForTab).toHaveBeenCalledTimes(1);
	});
});

describe("bot deletion tab pruning and close deadlock guards (P1-2 / P1-3)", () => {
	it("prunes every open, ghost and remembered tab core confirmed the deleted bot removed", async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "t-main", cwd: "/work/app", kind: "agent", status: "ready", unreadDone: false },
				{
					id: "t-bot",
					cwd: "/home/u/.omp/bots/qa-temp-bot",
					kind: "chat",
					botChatId: "qa-temp-bot",
					status: "ready",
					unreadDone: false,
					sessionPath: "native-bot-id",
				},
				{
					id: "t-bot-ghost",
					cwd: "/home/u/.omp/bots/qa-temp-bot",
					kind: "chat",
					status: "starting",
					unreadDone: false,
					ghost: true,
				},
			],
			activeTabId: "t-bot",
			closedTabs: [
				{
					sessionPath: "/home/u/.omp/bots/qa-temp-bot/old.jsonl",
					cwd: "/home/u/.omp/bots/qa-temp-bot",
					kind: "chat",
				},
				{ sessionPath: "/work/app/keep.jsonl", cwd: "/work/app", kind: "agent" },
			],
		});
		omp.tabs.close.mockResolvedValue(false);
		omp.tabs.list.mockResolvedValue([tabInfo("t-main", "/work/app")]);

		await useTabsStore.getState().pruneDeletedBotTabs({
			id: "qa-temp-bot",
			deleted: [
				{ path: "native-bot-id" },
				{ path: "t-bot-ghost" },
				{ path: "/home/u/.omp/bots/qa-temp-bot/old.jsonl" },
			],
		});

		const state = useTabsStore.getState();
		expect(state.tabs.map(t => t.id)).toEqual(["t-main"]);
		expect(state.activeTabId).toBe("t-main");
		expect(state.closedTabs.map(c => c.sessionPath)).toEqual(["/work/app/keep.jsonl"]);
	});

	it("closes only core-confirmed tabs: moved chats, other-bot tabs, sibling folders and busy tabs stay (B3)", async () => {
		const botFolder = "/home/u/.omp/bots/qa-temp-bot";
		useTabsStore.setState({
			tabs: [
				{ id: "t-main", cwd: "/work/app", kind: "agent", status: "ready", unreadDone: false },
				// Moved chat: started from qa-temp-bot (lingering botChatId), now lives in user project outside botFolder!
				{
					id: "t-moved",
					cwd: "/work/user-project",
					kind: "agent",
					botChatId: "qa-temp-bot",
					status: "ready",
					unreadDone: false,
					sessionPath: "/sessions/user-project/moved.jsonl",
				},
				// Other bot's tab sharing the same folder — explicitly owned by a different bot ID!
				{
					id: "t-other-bot",
					cwd: botFolder,
					kind: "chat",
					botChatId: "other-bot",
					status: "ready",
					unreadDone: false,
					sessionPath: "/sessions/other-bot/chat.jsonl",
				},
				// Sibling folder whose path shares a string prefix (`/qa-temp-bot-2` != `/qa-temp-bot/...`):
				{
					id: "t-sibling",
					cwd: `${botFolder}-2`,
					kind: "chat",
					botChatId: "qa-temp-bot",
					status: "ready",
					unreadDone: false,
				},
				// Running/busy tab in botFolder — MUST NOT be force-closed with rejectIfBusy: false!
				{
					id: "t-busy",
					cwd: botFolder,
					kind: "chat",
					botChatId: "qa-temp-bot",
					status: "running",
					unreadDone: false,
				},
				// Confirmed idle tab in deleted bot's subfolder — SHOULD be pruned:
				{
					id: "t-owned-sub",
					cwd: `${botFolder}/sub`,
					kind: "chat",
					botChatId: "qa-temp-bot",
					status: "ready",
					unreadDone: false,
				},
			],
			activeTabId: "t-main",
			closedTabs: [
				{ sessionPath: "/sessions/other-bot/closed.jsonl", cwd: botFolder, kind: "chat" },
				{ sessionPath: "/sessions/qa-temp-bot/home.jsonl", cwd: botFolder, kind: "chat" },
				{ sessionPath: "/sessions/user-project/moved-closed.jsonl", cwd: "/work/user-project", kind: "agent" },
			],
		});
		omp.tabs.list.mockResolvedValue([
			tabInfo("t-main", "/work/app"),
			tabInfo("t-moved", "/work/user-project"),
			tabInfo("t-other-bot", botFolder),
			tabInfo("t-sibling", `${botFolder}-2`),
			tabInfo("t-busy", botFolder),
			tabInfo("t-owned-sub", `${botFolder}/sub`),
		]);
		omp.tabs.close.mockResolvedValue(true);

		await useTabsStore.getState().pruneDeletedBotTabs({
			id: "qa-temp-bot",
			// Core's confirmed list: the owned subfolder tab, the busy tab (refused while it runs) and the closed home.
			deleted: [{ path: "t-owned-sub" }, { path: "t-busy" }, { path: "/sessions/qa-temp-bot/home.jsonl" }],
		});

		const state = useTabsStore.getState();
		expect(state.tabs.map(t => t.id)).toEqual(["t-main", "t-moved", "t-other-bot", "t-sibling", "t-busy"]);
		// Only the confirmed owned idle tab is closed on the host, with rejectIfBusy: true (the busy one refuses first):
		expect(omp.tabs.close).toHaveBeenCalledTimes(1);
		expect(omp.tabs.close).toHaveBeenCalledWith("t-owned-sub", undefined, { rejectIfBusy: true });
		// Other bot's closed tab + moved user project's closed tab stay; deleted bot's closed tab is pruned:
		expect(state.closedTabs.map(c => c.sessionPath)).toEqual([
			"/sessions/other-bot/closed.jsonl",
			"/sessions/user-project/moved-closed.jsonl",
		]);
	});

	it("a tab that switched to another session while the tab list was read stays open (B3)", async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "t-main", cwd: "/work/app", kind: "agent", status: "ready", unreadDone: false },
				{
					id: "t-switch",
					cwd: "/work/app",
					kind: "chat",
					status: "ready",
					unreadDone: false,
					sessionPath: "/sessions/deleted-a.jsonl",
				},
			],
			activeTabId: "t-main",
			closedTabs: [
				{ sessionPath: "/sessions/deleted-a.jsonl", cwd: "/work/app", kind: "chat" },
				{ sessionPath: "/sessions/deleted-a.jsonl", cwd: "/work/app", kind: "chat", device: "studio" },
			],
		});
		omp.tabs.list.mockImplementation(async () => {
			// The tab moves on to live session B during the round-trip.
			useTabsStore.setState(current => ({
				tabs: current.tabs.map(tab =>
					tab.id === "t-switch" ? { ...tab, sessionPath: "/sessions/live-b.jsonl" } : tab,
				),
			}));
			return [tabInfo("t-main", "/work/app"), tabInfo("t-switch", "/work/app")];
		});
		omp.tabs.close.mockResolvedValue(true);

		await useTabsStore
			.getState()
			.pruneDeletedBotTabs({ id: "bot", deleted: [{ path: "/sessions/deleted-a.jsonl" }] });

		const state = useTabsStore.getState();
		expect(state.tabs.map(t => t.id)).toEqual(["t-main", "t-switch"]);
		expect(omp.tabs.close).not.toHaveBeenCalled();
		// The same path on another computer is another session: only this computer's entry goes.
		expect(state.closedTabs.map(c => c.device)).toEqual(["studio"]);
	});

	it("closing a deleted session's tab forgets only that computer's reopen entry of its path", async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "t-main", cwd: "/work/app", kind: "agent", status: "ready", unreadDone: false },
				{
					id: "t-remote",
					cwd: "/work/app",
					kind: "agent",
					status: "ready",
					unreadDone: false,
					device: "studio",
					sessionPath: "native-id",
				},
			],
			activeTabId: "t-main",
			closedTabs: [
				{ sessionPath: "native-id", cwd: "/work/app", kind: "agent" },
				{ sessionPath: "native-id", cwd: "/work/app", kind: "agent", device: "studio" },
			],
		});
		expect(
			await useTabsStore
				.getState()
				.closeDeletedSession("native-id", "t-remote", { rejectIfBusy: false, alreadyClosedOnHost: true }),
		).toBe(true);

		expect(useTabsStore.getState().closedTabs.map(c => c.device)).toEqual([undefined]);
	});

	it("an empty confirmed list closes nothing: a chat moved into a subfolder and a tab opened since stay (B3)", async () => {
		const botFolder = "/home/u/.omp/bots/qa-temp-bot";
		useTabsStore.setState({
			tabs: [
				{
					id: "t-moved-sub",
					cwd: `${botFolder}/sub`,
					kind: "chat",
					botChatId: "qa-temp-bot",
					status: "ready",
					unreadDone: false,
					sessionPath: "/sessions/qa-temp-bot/moved.jsonl",
				},
				// Opened in the bot's folder after the delete was confirmed: idle, no session yet.
				{ id: "t-after", cwd: botFolder, kind: "chat", status: "ready", unreadDone: false },
			],
			activeTabId: "t-after",
			closedTabs: [{ sessionPath: "/sessions/qa-temp-bot/older.jsonl", cwd: botFolder, kind: "chat" }],
		});
		omp.tabs.list.mockResolvedValue([tabInfo("t-moved-sub", `${botFolder}/sub`), tabInfo("t-after", botFolder)]);
		omp.tabs.close.mockResolvedValue(true);

		await useTabsStore.getState().pruneDeletedBotTabs({ id: "qa-temp-bot", deleted: [] });

		const state = useTabsStore.getState();
		expect(state.tabs.map(t => t.id)).toEqual(["t-moved-sub", "t-after"]);
		expect(omp.tabs.close).toHaveBeenCalledTimes(0);
		expect(state.closedTabs.map(c => c.sessionPath)).toEqual(["/sessions/qa-temp-bot/older.jsonl"]);
	});

	it("deleting a bot via useBotsStore prunes its open tab and cleans workspaceLastUsed", async () => {
		const botFolder = "/home/u/.momo/bots/qa-temp-bot";
		useBotsStore.setState({
			live: true,
			state: {
				bots: [
					{
						id: "qa-temp-bot",
						name: "__qa_temp_bot__",
						folder: botFolder,
						status: "idle",
					} as never,
				],
				items: [],
			},
		});
		useSidebarPrefs.setState({
			workspaceLastUsed: {
				[botFolder]: 1_700_000_000_000,
				"/work/app": 1_700_000_000_500,
			},
		});
		useTabsStore.setState({
			tabs: [
				{ id: "t-main", cwd: "/work/app", kind: "agent", status: "ready", unreadDone: false },
				{
					id: "t-bot",
					cwd: botFolder,
					kind: "chat",
					botChatId: "qa-temp-bot",
					status: "ready",
					unreadDone: false,
				},
			],
			activeTabId: "t-bot",
		});
		const botsCommand = vi.fn(async () => ({ bots: [], rooms: [], deleted: [{ path: "t-bot" }] }));
		(window as unknown as { omp: Record<string, unknown> }).omp.bots = {
			command: botsCommand,
		};
		omp.tabs.close.mockResolvedValue(true);
		omp.tabs.list.mockResolvedValue([tabInfo("t-main", "/work/app")]);

		const expected = { chats: 1, workers: 0, kept: 0, digest: "d", deleteFolder: botFolder };
		await useBotsStore.getState().command({ action: "delete", id: "qa-temp-bot", expected });

		expect(botsCommand).toHaveBeenCalledWith({ action: "delete", id: "qa-temp-bot", expected });
		expect(useTabsStore.getState().tabs.map(t => t.id)).toEqual(["t-main"]);
		expect(useSidebarPrefs.getState().workspaceLastUsed).toEqual({ "/work/app": 1_700_000_000_500 });
	});

	it("uses the paired computer's UNC rules when retiring its bot chats", async () => {
		const device = "desktop";
		const remote = vi.spyOn(useRemoteStore, "getState").mockReturnValue({
			...useRemoteStore.getState(),
			state: {
				...useRemoteStore.getState().state!,
				hosts: [{ deviceId: device, name: "Desk", state: "online", platform: "win32" }],
			},
		});
		onTestFinished(() => remote.mockRestore());
		const local = { sessionPath: "//host/share/Bot/home.jsonl", cwd: "/bots/Bot", kind: "chat" as const };
		useTabsStore.setState({ closedTabs: [local, { ...local, device }] });
		const bot = { id: "same", folder: local.cwd };
		useBotsStore.setState({ live: true, state: { bots: [bot, { ...bot, device }] as never, items: [] } });
		useSidebarPrefs.setState({ workspaceLastUsed: { [local.cwd]: 42 } });
		(window as unknown as { omp: Record<string, unknown> }).omp.bots = {
			command: vi.fn(async () => ({ deleted: [{ path: String.raw`\\host\share\bot\home.jsonl` }] })),
		};
		await useBotsStore.getState().command({
			action: "delete",
			id: bot.id,
			device,
			expected: { chats: 1, workers: 0, kept: 0, digest: "d", deleteFolder: bot.folder },
		});
		expect(useSidebarPrefs.getState().workspaceLastUsed).toEqual({ [local.cwd]: 42 });
		expect(useTabsStore.getState().closedTabs).toEqual([local]);
	});

	it("leaves a custom project's sidebar entry in place when deleting its bot", async () => {
		const folder = "/work/project";
		useBotsStore.setState({ live: true, state: { bots: [{ id: "project", folder } as never], items: [] } });
		useSidebarPrefs.setState({ workspaceLastUsed: { [folder]: 42 } });
		(window as unknown as { omp: Record<string, unknown> }).omp.bots = {
			command: vi.fn(async () => ({ bots: [], rooms: [], deleted: [] })),
		};
		await useBotsStore.getState().command({
			action: "delete",
			id: "project",
			expected: { chats: 0, workers: 0, kept: 0, digest: "d" },
		});
		expect(useSidebarPrefs.getState().workspaceLastUsed[folder]).toBe(42);
	});

	it("opens the Files panel when unsaved edits hold a tab close so the discard dialog never deadlocks invisibly", async () => {
		seedTabs("t0");
		useUiStore.setState({
			panelVisible: false,
			panelTab: "terminal",
			filesPaneTabId: null,
			fileEditDirty: true,
			fileEditTabId: "t1",
			pendingFileSwitch: null,
		});
		try {
			await useTabsStore.getState().closeTab("t1");
			expect(useUiStore.getState()).toMatchObject({
				panelVisible: true,
				panelTab: "files",
				pendingFileSwitch: { discardedForTabClose: "t1" },
			});
		} finally {
			useUiStore.setState({
				panelVisible: false,
				fileEditDirty: false,
				fileEditTabId: null,
				pendingFileSwitch: null,
			});
		}
	});
});

/**
 * A tab on another backend (Provider CLI, Direct API) has no omp to name it: the core generates the title and pushes
 * it as the tab's status (`session_info_update` → the pool's TAB_STATUS). The strip chip and the sidebar row of a
 * local tab, and of a paired host's tab, follow it live; ⌘N's null title brings the untitled label back.
 */
describe("a generated title on another backend's tab", () => {
	const claude = { kind: "provider_cli", provider: "claude_code" } as const;
	const shown = (tabId: string) => {
		const { tabs } = useTabsStore.getState();
		const tab = tabs.find(entry => entry.id === tabId);
		if (!tab) throw new Error(`no tab ${tabId}`);
		return {
			chip: tabChipLabel(tab, tabs),
			row: tabDisplayParts(tab, tabs, undefined, "Untitled").title,
		};
	};

	it("names the strip chip and sidebar row of a local and a paired host's tab, and ⌘N clears it", () => {
		seedTabs();
		const status = (tabId: string, extra: Record<string, unknown>) =>
			useTabsStore.getState().applyTabStatus({
				kind: "agent",
				tabId,
				cwd: "/alpha",
				status: "ready",
				backend: claude,
				sessionPath: "3f1c2a9e-claude-session",
				...extra,
			});
		status("t0", {});
		status("t1", { device: "host-1" });
		expect(shown("t0").chip).toBe("alpha");
		expect(shown("t1").chip).toBe("alpha #2");

		status("t0", { title: "로그인 오류 수정" });
		status("t1", { device: "host-1", title: "Empty CSV export" });
		expect(shown("t0")).toEqual({ chip: "로그인 오류 수정", row: "로그인 오류 수정" });
		expect(shown("t1")).toEqual({ chip: "Empty CSV export", row: "Empty CSV export" });

		// A later push without a title (a status flip) keeps it.
		status("t0", { status: "running" });
		expect(shown("t0").chip).toBe("로그인 오류 수정");

		// ⌘N: the new conversation is untitled again.
		status("t0", { title: null });
		expect(shown("t0").chip).toBe("alpha");
		expect(shown("t1").chip).toBe("Empty CSV export");
	});
});

describe("background agent worker strip visibility", () => {
	it("hides background agent workers from stripTabsOf until activated, focused, or split, while keeping normal and bot home tabs visible", async () => {
		const home: IpcTabInfo = {
			tabId: "bot-home",
			cwd: "/bots/yuyu",
			status: "ready",
			kind: "chat",
			botChatId: "yuyu",
			active: true,
			visible: true,
		};
		const userTab: IpcTabInfo = {
			tabId: "user-1",
			cwd: "/work/momo",
			status: "ready",
			kind: "agent",
			active: false,
			visible: false,
		};
		const bgWorker1: IpcTabInfo = {
			tabId: "worker-1",
			cwd: "/work/momo",
			status: "running",
			kind: "agent",
			openedBy: "bot-home",
			openedBySession: "/bots/yuyu/home.jsonl",
			active: false,
			visible: false,
		};
		const bgWorker2: IpcTabInfo = {
			tabId: "worker-2",
			cwd: "/work/momo",
			status: "ready",
			kind: "agent",
			openedBySession: "/bots/yuyu/home.jsonl",
			active: false,
			visible: false,
		};
		omp.tabs.list.mockResolvedValueOnce([home, userTab, bgWorker1, bgWorker2]);
		await useTabsStore.getState().reconcileTabs();

		const stripIds = () => stripTabsOf(useTabsStore.getState()).map(tab => tab.id);
		expect(stripIds()).toEqual(["bot-home", "user-1"]);

		// Subsequent TAB_STATUS updates keep an unopened background worker hidden.
		useTabsStore.getState().applyTabStatus({
			tabId: "worker-1",
			cwd: "/work/momo",
			status: "ready",
			kind: "agent",
			openedBy: "bot-home",
			openedBySession: "/bots/yuyu/home.jsonl",
			title: "Phase 2",
		});
		expect(stripIds()).toEqual(["bot-home", "user-1"]);

		// ⌘2 / ⌘9 (focusStripAt) navigate only visible strip tabs, skipping hidden workers.
		await focusStripAt("last");
		expect(useTabsStore.getState().activeTabId).toBe("user-1");
		expect(stripIds()).toEqual(["bot-home", "user-1"]);

		// Explicitly activating worker-1 reveals it in the strip and keeps it visible after switching away.
		await useTabsStore.getState().switchTab("worker-1");
		expect(stripIds()).toEqual(["bot-home", "user-1", "worker-1"]);
		await useTabsStore.getState().switchTab("bot-home");
		expect(stripIds()).toEqual(["bot-home", "user-1", "worker-1"]);

		// Opening worker-2 via show: "split-right" (applyAgentView) reveals it too.
		await useTabsStore.getState().applyAgentView({ tabId: "worker-2", how: "split-right" });
		expect(stripIds()).toEqual(["bot-home", "user-1", "worker-1", "worker-2"]);
		await useTabsStore.getState().unsplit("bot-home");
		expect(stripIds()).toEqual(["bot-home", "user-1", "worker-1", "worker-2"]);
	});

	it("keeps hidden background workers untouched on closeTabsInScope and switches to a visible strip tab on closeTab", async () => {
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/a", status: "ready", kind: "agent", unreadDone: false },
				{ id: "w0", cwd: "/a", status: "ready", kind: "agent", openedBy: "t0", unreadDone: false },
				{ id: "t1", cwd: "/b", status: "ready", kind: "agent", unreadDone: false },
			],
			activeTabId: "t1",
			split: null,
		});

		// Closing active visible tab t1 switches to visible t0, not hidden background worker w0.
		await useTabsStore.getState().closeTab("t1");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "w0"]);

		// Close others on t0 does not close hidden background worker w0.
		const kept = await closeTabsInScope("t0", "others");
		expect(kept).toBe(0);
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t0", "w0"]);
	});
});

describe("agent-opened tabs with no opener (#162)", () => {
	it("keeps a paired device's joined views of a host's bot workers off the strip until the person shows one", async () => {
		// A Windows window viewing the Mac mini's bot: its home chat runs on the host, and an agent there reached the
		// bot's workers (held in the host's own window) through `join` views here. A view nests under nobody, so it
		// carries no opener; only main's `agentOpened` says an agent, not the person, opened it.
		const home: IpcTabInfo = {
			tabId: "bot-home",
			cwd: "/Users/m/bots/momo",
			status: "ready",
			kind: "chat",
			device: "mac-mini",
			botChatId: "momo",
			active: true,
			visible: true,
		};
		const views: IpcTabInfo[] = ["agent-d4ac7752", "agent-1d0e9493", "agent-fc84b667"].map(name => ({
			tabId: `view-${name}`,
			cwd: `/Users/m/momo/workspaces/momo/${name}`,
			status: "running",
			kind: "agent",
			device: "mac-mini",
			sessionPath: `/Users/m/.omp/sessions/${name}.jsonl`,
			agentOpened: true,
			active: false,
			visible: false,
		}));
		omp.tabs.list.mockResolvedValueOnce([home, ...views]);
		await useTabsStore.getState().reconcileTabs();

		const stripIds = () => stripTabsOf(useTabsStore.getState()).map(tab => tab.id);
		expect(stripIds()).toEqual(["bot-home"]);

		// A status push that does not repeat the flag never puts one back on the strip.
		const { agentOpened: _flag, ...push } = views[0] as IpcTabInfo;
		useTabsStore.getState().applyTabStatus({ ...push, status: "ready", title: "Fix the tab strip" });
		expect(stripIds()).toEqual(["bot-home"]);
		// A view first heard of by a status push (a spawn reply racing the list) stays off it too.
		useTabsStore.getState().applyTabStatus({
			tabId: "view-agent-f71d169a",
			cwd: "/Users/m/momo/workspaces/momo/agent-f71d169a",
			status: "starting",
			kind: "agent",
			device: "mac-mini",
			agentOpened: true,
		});
		expect(stripIds()).toEqual(["bot-home"]);

		// The person's explicit open reveals that one only.
		await useTabsStore.getState().switchTab("view-agent-fc84b667");
		await useTabsStore.getState().switchTab("bot-home");
		expect(stripIds()).toEqual(["bot-home", "view-agent-fc84b667"]);
	});

	it("keeps the person's own tab without an opener on the strip", async () => {
		omp.tabs.list.mockResolvedValueOnce([
			{ tabId: "mine", cwd: "/w", status: "ready", kind: "agent", device: "mac-mini", active: true, visible: true },
			{
				tabId: "other",
				cwd: "/w",
				status: "ready",
				kind: "agent",
				device: "mac-mini",
				active: false,
				visible: false,
			},
		]);
		await useTabsStore.getState().reconcileTabs();
		expect(stripTabsOf(useTabsStore.getState()).map(tab => tab.id)).toEqual(["mine", "other"]);
	});
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times selection while a running tab's page is pending",
	async () => {
		seedTabs();
		const stop = installTabHistory();
		const samples: number[] = [];
		try {
			for (let i = 0; i < 100; i++) {
				const id = i % 2 ? "t0" : "t1";
				useTabsStore.getState().applyTabStatus(tabInfo(id, "/project", "running"));
				const page = Promise.withResolvers<RpcResponse>();
				omp.rpc.getTranscriptPage.mockReturnValueOnce(page.promise);
				const visible = Promise.withResolvers<number>();
				const unsubscribe = useTabsStore.subscribe(state => {
					if (state.activeTabId === id) visible.resolve(performance.now());
				});
				const start = performance.now();
				const switching = useTabsStore.getState().switchTab(id);
				samples.push((await visible.promise) - start);
				unsubscribe();
				page.resolve(ok({ messages: [] }));
				await switching;
			}
			reportLatency("Running tab selection", samples);
		} finally {
			stop();
		}
	},
	30_000,
);

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")("times status updates with 2000 tabs in recent history", () => {
	const tabs = Array.from(
		{ length: 2000 },
		(_, i): SessionTab => ({
			kind: "agent",
			id: String(i),
			cwd: "/project",
			status: "ready",
			unreadDone: false,
		}),
	);
	useTabsStore.setState({ tabs, activeTabId: "0" });
	const stop = installTabHistory();
	try {
		const samples: number[] = [];
		for (let i = 0; i < 200; i++) {
			const start = performance.now();
			useTabsStore.getState().applyTabStatus(tabInfo("1", "/project", i % 2 ? "ready" : "running"));
			samples.push(performance.now() - start);
		}
		reportLatency("Tab status with recent history", samples);
	} finally {
		stop();
	}
});
