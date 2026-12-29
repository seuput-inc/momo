/**
 * Contract tests for the pending-model indicator: the chat must show a live
 * "waiting for model response" row between turn_start and the first streamed
 * message, because a stalled provider request (slow first event, transport
 * retry) is otherwise indistinguishable from a dead UI. Covers the
 * useRpcEvents event wiring (which events arm/clear `awaitingModelSince`) and
 * the PendingModelRow elapsed-time rendering. Rendered with react-dom/client
 * into a linkedom document (same harness as ForkHandoffDialogs.test.tsx).
 */

import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, type Mock, onTestFinished, vi } from "vitest";
import { IPC_EVENTS, type IpcSidecarStatusPayload } from "../../shared/ipc-types";
import { createOmpApi } from "../../shared/omp-api";
import type {
	AgentMessage,
	AgentSessionEvent,
	CommandOutputFrame,
	ConfigUpdateFrame,
	ExtensionErrorFrame,
	ModelCatalogUpdateFrame,
	PromptResultFrame,
	RpcCommand,
	RpcResponse,
	SessionInfoUpdateFrame,
	SubagentFrame,
	TodoPhase,
} from "../../shared/rpc-types";
import { TurnStatusRow } from "../components/chat/ChatStream";
import { MessageBubble } from "../components/chat/MessageBubble";
import { ThinkingLevelField } from "../components/layout/composer/ThinkingControl";
import { formatClock } from "../lib/format";
import { I18nProvider, translate } from "../lib/i18n";
import { runManualMaintenance } from "../lib/messages";
import { installTabDehydration } from "../lib/tab-dehydration";
import { backgroundThrottle } from "../lib/tab-dehydration-state";
import { useAccountsStore } from "../stores/accounts";
import { useDesktopSlotStore } from "../stores/desktop-slot";
import { type MessagesStore, transcriptRows, useMessagesStore } from "../stores/messages";
import { type ModelStore, useModelStore } from "../stores/model";
import { type SessionStore, useSessionStore } from "../stores/session";
import { sessionRuntime, sessionRuntimeStore, setFocusedSessionRuntime } from "../stores/session-runtime-context";
import { type SettingsStore, useSettingsStore } from "../stores/settings";
import { type SubagentsStore, useSubagentsStore } from "../stores/subagents";
import { ensureTabRuntime, replaceTabRuntime } from "../stores/tab-runtime";
import { useTabsStore } from "../stores/tabs";
import { useToastStore } from "../stores/toast";
import { selectTodoCardVisible, type TodoStore, useTodoStore } from "../stores/todo";
import { type ToolsStore, useToolsStore } from "../stores/tools";
import { resyncPage } from "../web/resync-page";
import { applyModelInfo, loadOlderTranscript, recoverTabSession, refreshModelState } from "./session-hydration";
import { attachTabSession, hydrateSession, hydrateTabSession, useRpcEvents } from "./use-rpc-events";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};

interface TestElement {
	textContent: string | null;
	remove: () => void;
	appendChild: (child: TestElement) => void;
}

function success(data: unknown): RpcResponse {
	return { type: "response", command: "test", success: true, data };
}

type BatchHandler = (events: AgentSessionEvent[]) => void;
type CommandOutputHandler = (frame: CommandOutputFrame) => void;
type PromptResultHandler = (frame: PromptResultFrame) => void;
type ModelCatalogUpdateHandler = (frame: ModelCatalogUpdateFrame) => void;
type Stamped<T extends (...args: never[]) => void> = (...args: [...Parameters<T>, tabId: string]) => void;

interface MockOmp {
	tabs: {
		setActive: Mock<(tabId: string) => Promise<boolean>>;
	};
	rpc: {
		command: Mock<(command: RpcCommand) => Promise<RpcResponse>>;
		commandForTab: Mock<(tabId: string, command: RpcCommand) => Promise<RpcResponse>>;
		getState: Mock<() => Promise<RpcResponse>>;
		getTranscriptPage: Mock<() => Promise<RpcResponse>>;
		getSubagents: Mock<() => Promise<RpcResponse>>;
		getGoal: Mock<() => Promise<RpcResponse>>;
		getQueue: Mock<() => Promise<RpcResponse>>;
		getSettings: Mock<(keys?: string[]) => Promise<RpcResponse>>;
		setSubagentSubscription: Mock<(level: string) => Promise<RpcResponse>>;
	};
	events: {
		onTabBatch: Mock<(callback: Stamped<BatchHandler>) => () => void>;
		onTabSidecarStatus: Mock<() => () => void>;
		onTabSubagentFrame: Mock<() => () => void>;
		onTabModelCatalogUpdate: Mock<(callback: Stamped<ModelCatalogUpdateHandler>) => () => void>;
		onTabConfigUpdate: Mock<() => () => void>;
		onExtensionUi: Mock<() => () => void>;
		onSignInEnded: Mock<() => () => void>;
		onSignInRelay: Mock<() => () => void>;
		onTabPromptResult: Mock<(callback: Stamped<PromptResultHandler>) => () => void>;
		onTabCommandOutput: Mock<(callback: Stamped<CommandOutputHandler>) => () => void>;
		onTabSessionInfoUpdate: Mock<(callback: (frame: SessionInfoUpdateFrame, tabId: string) => void) => () => void>;
		onTabExtensionError: Mock<(callback: (frame: ExtensionErrorFrame, tabId: string) => void) => () => void>;
	};
	sidecar: { getStatus: Mock<() => Promise<unknown>> };
	sessions: { consumePendingOpen: Mock<() => Promise<unknown>> };
	prefs: {
		get: Mock<(key: string) => Promise<unknown>>;
		set: Mock<(key: string, value: unknown) => Promise<void>>;
	};
}

/** Frames this harness emits belong to the focused tab, as main stamps them. */
const focusedTab = (): string => useTabsStore.getState().activeTabId ?? "";
function installMockOmp(): {
	omp: MockOmp;
	emitBatch: BatchHandler;
	emitCommandOutput: (frame: CommandOutputFrame, tabId?: string) => void;
	emitSessionInfo: (frame: SessionInfoUpdateFrame, tabId?: string) => void;
	emitPromptResult: PromptResultHandler;
	emitModelCatalogUpdate: ModelCatalogUpdateHandler;
} {
	let batchHandler: Stamped<BatchHandler> = () => {};
	let commandOutputHandler: Stamped<CommandOutputHandler> = () => {};
	let sessionInfoHandler: (frame: SessionInfoUpdateFrame, tabId: string) => void = () => {};
	let promptResultHandler: Stamped<PromptResultHandler> = () => {};
	let modelCatalogUpdateHandler: Stamped<ModelCatalogUpdateHandler> = () => {};
	// Mirror the real server: get_state reports isStreaming=true mid-run, and
	// agent_start triggers refreshSessionState — a static mock would overwrite
	// the event-set flag with stale state and test a race production never has.
	let mockStreaming = false;
	const omp: MockOmp = {
		tabs: { setActive: vi.fn(async () => true) },
		rpc: {
			// Commands reach the per-method doubles below, so assertions read them directly.
			command: vi.fn((command: RpcCommand) => {
				switch (command.type) {
					case "get_state":
						return omp.rpc.getState();
					case "get_transcript_page":
						return omp.rpc.getTranscriptPage();
					case "get_subagents":
						return omp.rpc.getSubagents();
					case "get_goal":
						return omp.rpc.getGoal();
					case "get_queue":
						return omp.rpc.getQueue();
					case "get_settings":
						return omp.rpc.getSettings(command.paths);
					case "set_subagent_subscription":
						return omp.rpc.setSubagentSubscription(command.level);
					default:
						return Promise.resolve({
							type: "response",
							command: command.type,
							success: false,
							error: `Unsupported command: ${command.type}`,
						});
				}
			}),
			commandForTab: vi.fn((_tabId: string, command: RpcCommand) => omp.rpc.command(command)),
			getState: vi.fn(async () =>
				success({
					sessionId: "s1",
					sessionName: null,
					sessionFile: null,
					cwd: "/tmp",
					isStreaming: mockStreaming,
					isCompacting: false,
					contextUsage: null,
					messageCount: 0,
					queuedMessageCount: 0,
					todoPhases: [],
				}),
			),
			getTranscriptPage: vi.fn(async () => success({ messages: [], totalMessages: 0 })),
			getSubagents: vi.fn(async () => success({ subagents: [] })),
			getGoal: vi.fn(async () => success({ enabled: false })),
			getQueue: vi.fn(async () => success({ steering: [], followUp: [] })),
			getSettings: vi.fn(async () => success({ values: {} })),
			setSubagentSubscription: vi.fn(async () => success({})),
		},
		events: {
			onTabBatch: vi.fn((callback: Stamped<BatchHandler>) => {
				batchHandler = callback;
				return () => {};
			}),
			onTabSidecarStatus: vi.fn(() => () => {}),
			onTabSubagentFrame: vi.fn(() => () => {}),
			onTabModelCatalogUpdate: vi.fn((callback: Stamped<ModelCatalogUpdateHandler>) => {
				modelCatalogUpdateHandler = callback;
				return () => {};
			}),
			onTabConfigUpdate: vi.fn(() => () => {}),
			onExtensionUi: vi.fn(() => () => {}),
			onSignInEnded: vi.fn(() => () => {}),
			onSignInRelay: vi.fn(() => () => {}),
			onTabPromptResult: vi.fn((callback: Stamped<PromptResultHandler>) => {
				promptResultHandler = callback;
				return () => {};
			}),
			onTabCommandOutput: vi.fn((callback: Stamped<CommandOutputHandler>) => {
				commandOutputHandler = callback;
				return () => {};
			}),
			onTabSessionInfoUpdate: vi.fn((callback: (frame: SessionInfoUpdateFrame, tabId: string) => void) => {
				sessionInfoHandler = callback;
				return () => {};
			}),
			onTabExtensionError: vi.fn(() => () => {}),
		},
		sidecar: { getStatus: vi.fn(async () => ({ status: "ready", cwd: "/tmp" })) },
		// Boot pulls the pending "open in new window" session before hydrating;
		// null = none pending (the plain-attach path this suite drives).
		sessions: { consumePendingOpen: vi.fn(async () => null) },
		prefs: {
			get: vi.fn(async () => null),
			set: vi.fn(async () => {}),
		},
	};
	const ompWindow = window as unknown as { omp: MockOmp };
	ompWindow.omp = omp;
	const emitBatch: BatchHandler = events => {
		for (const event of events) {
			if (event.type === "agent_start") mockStreaming = true;
			if (event.type === "agent_end") mockStreaming = false;
		}
		batchHandler(events, focusedTab());
	};
	return {
		omp,
		emitBatch,
		emitCommandOutput: (frame, tabId = focusedTab()) => commandOutputHandler(frame, tabId),
		emitSessionInfo: (frame, tabId = focusedTab()) => sessionInfoHandler(frame, tabId),
		emitPromptResult: frame => promptResultHandler(frame, focusedTab()),
		emitModelCatalogUpdate: frame => modelCatalogUpdateHandler(frame, focusedTab()),
	};
}

type TabBatchHandler = (events: AgentSessionEvent[], tabId: string) => void;
type TabSidecarStatusHandler = (payload: IpcSidecarStatusPayload, tabId: string) => void;

/**
 * Tab-routed variant of the legacy harness above: the modern preload exposes
 * onTabBatch/onTabSidecarStatus envelopes and rpc.commandForTab, so events
 * arrive stamped with their originating tab.
 */
function installTabRoutedMockOmp(): {
	emitTabBatch: TabBatchHandler;
	emitConfig: (frame: ConfigUpdateFrame, tabId: string) => void;
	emitTabStatus: TabSidecarStatusHandler;
	emitSessionInfo: (frame: SessionInfoUpdateFrame, tabId: string) => void;
	commandForTab: Mock<(tabId: string, command: RpcCommand) => Promise<RpcResponse>>;
} {
	let configHandler: (frame: ConfigUpdateFrame, tabId: string) => void = () => {};
	let tabBatchHandler: TabBatchHandler = () => {};
	let tabStatusHandler: TabSidecarStatusHandler = () => {};
	let sessionInfoHandler: (frame: SessionInfoUpdateFrame, tabId: string) => void = () => {};
	const commandForTab = vi.fn(async (_tabId: string, command: RpcCommand): Promise<RpcResponse> => {
		switch (command.type) {
			case "get_state":
				return success({
					sessionId: "s1",
					sessionName: null,
					sessionFile: null,
					cwd: "/tmp",
					isStreaming: false,
					isCompacting: false,
					contextUsage: null,
					messageCount: 0,
					queuedMessageCount: 0,
					todoPhases: [],
				});
			case "get_transcript_page":
				return success({ messages: [], totalMessages: 0 });
			case "get_subagents":
				return success({ subagents: [] });
			case "get_goal":
				return success({ enabled: false });
			case "get_queue":
				return success({ steering: [], followUp: [] });
			case "get_settings":
				return success({ values: {} });
			default:
				return success({});
		}
	});
	const noopSub = vi.fn(() => () => {});
	const omp = {
		tabs: {
			list: vi.fn(async () => []),
			close: vi.fn(async () => true),
			setActive: vi.fn(async () => true),
			setView: vi.fn(async () => true),
			syncWindowVisibility: vi.fn(async () => "visible"),
		},
		rpc: {
			commandForTab,
			getState: vi.fn(async () => success({})),
		},
		events: {
			onTabBatch: vi.fn((callback: TabBatchHandler) => {
				tabBatchHandler = callback;
				return () => {};
			}),
			onTabSidecarStatus: vi.fn((callback: TabSidecarStatusHandler) => {
				tabStatusHandler = callback;
				return () => {};
			}),
			onTabSubagentFrame: noopSub,
			onTabModelCatalogUpdate: noopSub,
			onTabConfigUpdate: (callback: typeof configHandler) => {
				configHandler = callback;
				return () => {};
			},
			onExtensionUi: noopSub,
			onSignInEnded: noopSub,
			onSignInRelay: noopSub,
			onTabPromptResult: noopSub,
			onTabCommandOutput: noopSub,
			onTabSessionInfoUpdate: vi.fn((callback: (frame: SessionInfoUpdateFrame, tabId: string) => void) => {
				sessionInfoHandler = callback;
				return () => {};
			}),
			onTabExtensionError: noopSub,
		},
		sidecar: { getStatus: vi.fn(async () => ({ status: "ready", cwd: "/tmp" })) },
		sessions: { consumePendingOpen: vi.fn(async () => null) },
		prefs: { get: vi.fn(async () => null), set: vi.fn(async () => {}) },
	};
	(window as unknown as { omp: typeof omp }).omp = omp;
	return {
		emitConfig: (frame, tabId) => configHandler(frame, tabId),
		emitTabBatch: (events, tabId) => tabBatchHandler(events, tabId),
		emitTabStatus: (payload, tabId) => tabStatusHandler(payload, tabId),
		emitSessionInfo: (frame, tabId) => sessionInfoHandler(frame, tabId),
		commandForTab,
	};
}

let container: TestElement;
let root: Root;

/** One task turn on the clock in use: a fake clock's zero-delay timers run, a real one yields a macrotask. */
async function flush(): Promise<void> {
	await act(async () => {
		if (vi.isFakeTimers()) {
			await vi.advanceTimersByTimeAsync(0);
			return;
		}
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

/** Moves the fake clock `ms` forward, running every timer due on the way (the heartbeat's probes included). */
async function elapse(ms: number): Promise<void> {
	await act(async () => {
		await vi.advanceTimersByTimeAsync(ms);
	});
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
	await flush();
}

/** Renders the hook under test with no visible chrome of its own. */
function RpcEventsProbe({ heartbeatMs }: { heartbeatMs?: number } = {}) {
	useRpcEvents(heartbeatMs);
	return null;
}

it("does not let a delayed startup snapshot clear the task selected after the request", async () => {
	installTabRoutedMockOmp();
	const status = Promise.withResolvers<IpcSidecarStatusPayload>();
	vi.spyOn(window.omp.sidecar, "getStatus").mockReturnValue(status.promise);
	useTabsStore.setState({
		tabs: [
			{ id: "t0", kind: "agent", cwd: "/alpha", status: "ready", unreadDone: false },
			{ id: "t1", kind: "agent", cwd: "/beta", status: "ready", unreadDone: false },
		],
		activeTabId: "t0",
	});
	ensureTabRuntime("t0");
	ensureTabRuntime("t1");
	setFocusedSessionRuntime("t0");
	await mount(<RpcEventsProbe />);
	const other = sessionRuntimeStore<MessagesStore>("t1", "messages")!;
	other.getState().appendMessage({ role: "user", content: "Task B history", timestamp: 1 });
	useTabsStore.setState({ activeTabId: "t1" });
	setFocusedSessionRuntime("t1");
	status.resolve({ status: "starting", cwd: "/alpha" });
	await flush();
	expect(other.getState().messages).toMatchObject([{ content: "Task B history" }]);
});

it("does not roll a ready task back to starting when its older startup snapshot resolves", async () => {
	const { emitTabStatus } = installTabRoutedMockOmp();
	const status = Promise.withResolvers<IpcSidecarStatusPayload>();
	vi.spyOn(window.omp.sidecar, "getStatus").mockReturnValue(status.promise);
	useTabsStore.setState({
		tabs: [{ id: "t0", kind: "agent", cwd: "/alpha", status: "starting", unreadDone: false }],
		activeTabId: "t0",
	});
	ensureTabRuntime("t0");
	setFocusedSessionRuntime("t0");
	await mount(<RpcEventsProbe />);
	emitTabStatus({ status: "ready", cwd: "/alpha" }, "t0");
	await flush();
	const messages = sessionRuntimeStore<MessagesStore>("t0", "messages")!;
	messages.getState().appendMessage({ role: "user", content: "History loaded after ready", timestamp: 1 });
	status.resolve({ status: "starting", cwd: "/alpha" });
	await flush();
	expect(sessionRuntimeStore<SessionStore>("t0", "session")?.getState().status).toBe("ready");
	expect(messages.getState().messages).toMatchObject([{ content: "History loaded after ready" }]);
});

it("keeps the transcript a restored ghost tab paints when the window's startup snapshot says its omp is starting", async () => {
	installTabRoutedMockOmp();
	// Main answers for the window's real tab, which the ghost stands in for until the tab list adopts it.
	vi.spyOn(window.omp.sidecar, "getStatus").mockResolvedValue({ status: "starting", cwd: "/alpha" });
	useTabsStore.setState({
		tabs: [
			{
				id: "ghost",
				kind: "agent",
				cwd: "/alpha",
				status: "starting",
				unreadDone: false,
				sessionPath: "/alpha/session.jsonl",
				ghost: true,
			},
		],
		activeTabId: "ghost",
	});
	ensureTabRuntime("ghost");
	setFocusedSessionRuntime("ghost");
	const messages = sessionRuntimeStore<MessagesStore>("ghost", "messages")!;
	messages.getState().appendMessage({ role: "user", content: "Last run's rows", timestamp: 1 });
	await mount(<RpcEventsProbe />);
	expect(messages.getState().messages).toMatchObject([{ content: "Last run's rows" }]);
});

it("still tells a reloaded window's restored tab that its omp is ready, so its transcript loads", async () => {
	installTabRoutedMockOmp();
	// A reload while the omp runs: the snapshot's tab carries main's own id, and no later `ready` push comes.
	vi.spyOn(window.omp.sidecar, "getStatus").mockResolvedValue({ status: "ready", cwd: "/alpha" });
	useTabsStore.setState({
		tabs: [{ id: "t0", kind: "agent", cwd: "/alpha", status: "starting", unreadDone: false, ghost: true }],
		activeTabId: "t0",
	});
	ensureTabRuntime("t0");
	setFocusedSessionRuntime("t0");
	await mount(<RpcEventsProbe />);
	expect(sessionRuntimeStore<SessionStore>("t0", "session")?.getState().status).toBe("ready");
});

it("lands an accountless tab's status with its account reason, so its pane never paints a failed start", async () => {
	const { emitTabStatus } = installTabRoutedMockOmp();
	vi.spyOn(window.omp.sidecar, "getStatus").mockResolvedValue({ status: "starting", cwd: "/alpha" });
	useTabsStore.setState({
		tabs: [{ id: "t0", kind: "agent", cwd: "/alpha", status: "starting", unreadDone: false }],
		activeTabId: "t0",
	});
	ensureTabRuntime("t0");
	setFocusedSessionRuntime("t0");
	await mount(<RpcEventsProbe />);
	// The core's lane refuses an unbound start as `error` with `needsAccount` (lane.rs `Detail::needs_account`).
	emitTabStatus({ status: "error", cwd: "/alpha", needsAccount: true } as IpcSidecarStatusPayload, "t0");
	await flush();
	const session = sessionRuntimeStore<SessionStore>("t0", "session")!.getState();
	expect(session.status).toBe("error");
	expect(session.sidecarNeedsAccount).toBe(true);
	expect(session.sidecarError).toBeNull();
});

const assistantMessage: AgentMessage = { role: "assistant", content: [], timestamp: Date.now() };

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	useTabsStore.getState().reset();
	useSessionStore.getState().reset();
	useMessagesStore.getState().reset();
	useModelStore.getState().reset();
	useToolsStore.getState().reset();
	useTodoStore.getState().reset();
	useSettingsStore.getState().reset();
	useSubagentsStore.getState().reset();
	useToastStore.setState({ toasts: [] });
	vi.restoreAllMocks();
	vi.useRealTimers();
});

describe("useRpcEvents thinking selection sync", () => {
	it.each([true, false])("tracks resolved effort while displaying Auto (native %s)", async nativeBackend => {
		const { emitBatch } = installMockOmp();
		await mount(
			<>
				<RpcEventsProbe />
				<ThinkingLevelField />
			</>,
		);
		await act(async () =>
			useModelStore.setState({ nativeBackend, availableThinkingLevels: ["low", "high", "xhigh"] }),
		);
		for (const level of ["low", "high", "xhigh", "low"] as const) {
			await act(async () => {
				emitBatch([{ type: "thinking_level_changed", thinkingLevel: level, configured: "auto", resolved: level }]);
			});
			expect(document.querySelector("[data-thinking-option=auto]")?.hasAttribute("data-held")).toBe(true);
			expect(useModelStore.getState()).toMatchObject({ thinkingLevel: level, thinkingAutoResolved: level });
			expect(document.querySelector("[data-step-value]")?.textContent).toBe(translate("input.thinking.name.auto"));
		}
	});

	it("replaces a stale auto selector when an explicit level event omits configured", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		useModelStore.setState({ thinkingLevel: "low", thinkingConfigured: "auto" });

		await act(async () => {
			emitBatch([{ type: "thinking_level_changed", thinkingLevel: "high" }]);
		});

		expect(useModelStore.getState().thinkingLevel).toBe("high");
		expect(useModelStore.getState().thinkingConfigured).toBe("high");
	});

	it("keeps auto selected while updating its effective resolved level", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		useModelStore.setState({ thinkingLevel: "medium", thinkingConfigured: "medium" });

		await act(async () => {
			emitBatch([{ type: "thinking_level_changed", thinkingLevel: "xhigh", configured: "auto" }]);
		});

		expect(useModelStore.getState().thinkingLevel).toBe("xhigh");
		expect(useModelStore.getState().thinkingConfigured).toBe("auto");
	});

	it("remembers the effort auto picked for the turn until the selection changes", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		useModelStore.setState({ thinkingLevel: "medium", thinkingConfigured: "auto" });

		await act(async () => {
			emitBatch([{ type: "thinking_level_changed", thinkingLevel: "high", configured: "auto", resolved: "high" }]);
		});
		expect(useModelStore.getState().thinkingAutoResolved).toBe("high");

		// A same-session re-read at that effort keeps it; any other effort or selector drops it.
		const state = { thinkingLevel: "high", thinkingConfigured: "auto", tokensPerSecond: null } as const;
		useModelStore.getState().setFromState(state as never);
		expect(useModelStore.getState().thinkingAutoResolved).toBe("high");
		useModelStore.getState().setFromState({ ...state, thinkingLevel: "low" } as never);
		expect(useModelStore.getState().thinkingAutoResolved).toBeUndefined();

		await act(async () => {
			emitBatch([{ type: "thinking_level_changed", thinkingLevel: "low", configured: "auto" }]);
		});
		expect(useModelStore.getState().thinkingAutoResolved).toBeUndefined();
	});
});

describe("useRpcEvents model switch sync", () => {
	it("keeps the Antigravity Home choice while its backend wakes without a catalog", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		const tab = "home";
		seedReadyTab(tab);
		const original = commandForTab.getMockImplementation()!;
		const model = sessionRuntimeStore<ModelStore>(tab, "model")!;
		const neon = { id: "gemini-4-neon", provider: "google" };
		const selector = { id: "@default", provider: "google" };
		model.setState({ model: neon, accountId: "owner", availableModels: [] });
		commandForTab.mockImplementation(async (id, command) =>
			command.type === "get_state"
				? settledState({
						sessionFile: "momo-journal:antigravity:home",
						backend: { kind: "antigravity" },
						accountId: "owner",
						model: selector,
					})
				: original(id, command),
		);
		try {
			await hydrateTabSession(tab);
			applyModelInfo(selector, tab);
			expect(model.getState().model).toEqual(neon);
			expect(useAccountsStore.getState().selectionByTab[tab]).toMatchObject({
				accountId: "owner",
				modelId: neon.id,
			});
		} finally {
			useAccountsStore.getState().reset();
		}
	});

	it("records the chosen model when a tab hydrates during a temporary fallback", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		const tab = "t-fallback";
		seedReadyTab(tab);
		const original = commandForTab.getMockImplementation()!;
		const chosenModel = { id: "claude-sonnet-4-6", provider: "anthropic", subProvider: "anthropic" };
		commandForTab.mockImplementation(async (id, command) =>
			command.type === "get_state"
				? settledState({
						accountId: "owner",
						chosenModel,
						model: { id: "stand-in", provider: "google" },
					})
				: original(id, command),
		);
		try {
			await hydrateTabSession(tab);
			expect(useAccountsStore.getState().selectionByTab[tab]).toEqual({
				accountId: "owner",
				modelId: chosenModel.id,
				subProvider: chosenModel.subProvider,
			});
		} finally {
			useAccountsStore.getState().reset();
		}
	});

	it("lands a model switch whose get_state races a trailing event from the same batch", async () => {
		const { emitTabBatch, commandForTab } = installTabRoutedMockOmp();
		useTabsStore.setState({
			tabs: [{ kind: "agent", id: "t-model", cwd: "/alpha", status: "ready", unreadDone: false }],
			activeTabId: "t-model",
		});
		ensureTabRuntime("t-model");
		setFocusedSessionRuntime("t-model");
		await mount(<RpcEventsProbe />);
		await flush();

		const session = sessionRuntimeStore<SessionStore>("t-model", "session")!;
		const model = sessionRuntimeStore<ModelStore>("t-model", "model")!;
		session.getState().reset();
		model.getState().reset();
		session.setState({ sessionId: "s1", isStreaming: true });
		model.setState({ model: { provider: "old", id: "m-old" } });

		// Hold get_state open until the batch has been fully reduced, matching the
		// real 32ms batch where model_changed is followed by the switch's own
		// thinking_level_changed / tool-reconciliation notice frames.
		const state = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) =>
			command.type === "get_state" ? state.promise : original(tabId, command),
		);
		await act(async () => {
			emitTabBatch(
				[
					{ type: "model_changed" },
					{ type: "thinking_level_changed", thinkingLevel: "high" },
					{ type: "notice", level: "info", message: "vision mounted", source: "vision" },
				],
				"t-model",
			);
		});
		state.resolve(
			success({
				sessionId: "s1",
				sessionName: null,
				sessionFile: null,
				cwd: "/tmp",
				model: { provider: "new", id: "m-new" },
				thinkingLevel: "high",
				availableThinkingLevels: ["high"],
				isStreaming: false,
				isCompacting: false,
				contextUsage: { tokens: 100, contextWindow: 2000, percent: 5 },
				messageCount: 0,
				queuedMessageCount: 0,
				todoPhases: [],
			}),
		);
		await flush();

		// The switch itself must survive the event churn that used to invalidate
		// the whole snapshot, and the new context window comes with it.
		expect(model.getState().model).toMatchObject({ provider: "new", id: "m-new" });
		expect(model.getState().thinkingLevel).toBe("high");
		expect(session.getState().contextUsage).toMatchObject({ contextWindow: 2000 });
		// A model-scoped refresh owns the model slice only: the mid-run streaming
		// flag belongs to agent_start/agent_end, not to this snapshot.
		expect(session.getState().isStreaming).toBe(true);
	});
});

function settledState(overrides: Record<string, unknown>): RpcResponse {
	return success({
		sessionId: "s1",
		sessionName: null,
		sessionFile: null,
		cwd: "/tmp",
		isStreaming: false,
		isCompacting: false,
		messageCount: 4,
		queuedMessageCount: 0,
		todoPhases: [],
		...overrides,
	});
}

function seedReadyTab(tabId: string) {
	useTabsStore.setState({
		tabs: [{ kind: "agent", id: tabId, cwd: "/alpha", status: "ready", unreadDone: false }],
		activeTabId: tabId,
	});
	ensureTabRuntime(tabId);
	setFocusedSessionRuntime(tabId);
	const session = sessionRuntimeStore<SessionStore>(tabId, "session")!;
	session.getState().reset();
	session.setState({ sessionId: "s1", status: "ready" });
	return session;
}

describe("desktop window streams", () => {
	function visibility(state: DocumentVisibilityState) {
		Object.defineProperty(document, "visibilityState", { configurable: true, value: state });
		document.dispatchEvent(new Event("visibilitychange"));
	}
	afterEach(() => {
		Reflect.deleteProperty(document, "visibilityState");
		useDesktopSlotStore.getState().reset();
	});

	it("updates the desktop stop target on a handoff and clears it on release while hidden", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		const first = { holder: { tabId: "a", title: "Alpha", since: 1 }, queue: [] };
		const second = { holder: { tabId: "b", title: "Beta", since: 2 }, queue: [] };
		emitBatch([{ type: "desktop_slot_update", state: first }]);
		const before = useDesktopSlotStore.getState();
		expect(before.state).toEqual(first);
		visibility("hidden");
		emitBatch([{ type: "desktop_slot_update", state: second }]);
		expect(useDesktopSlotStore.getState().state).toEqual(second);
		expect(before.hydrateIfCurrent(before.version, first)).toBe(false);
		emitBatch([{ type: "desktop_slot_update", state: { holder: null, queue: [] } }]);
		expect(useDesktopSlotStore.getState().state.holder).toBeNull();
	});

	it("retries the current visibility on the replacement core behind a lost check", async () => {
		installTabRoutedMockOmp();
		seedReadyTab("a");
		await mount(<RpcEventsProbe />);
		const list = vi.mocked(window.omp.tabs.list).mockRejectedValue(new Error("Lost list"));
		const previous = Promise.withResolvers<"hidden">();
		const sync = vi.mocked(window.omp.tabs.syncWindowVisibility);
		sync.mockClear().mockReturnValueOnce(previous.promise).mockResolvedValueOnce("hidden");
		visibility("hidden");
		const pass = resyncPage({ strict: true });
		expect(sync.mock.calls).toEqual([[false]]);
		expect(list).not.toHaveBeenCalled();
		previous.reject(new Error("Core restarted"));
		expect(await pass).toBe(false);
		expect(sync.mock.calls).toEqual([[false], [false]]);
		expect(list).toHaveBeenCalledOnce();
	});

	it("resends an already acknowledged pause after a reset and serializes a racing restore", async () => {
		installTabRoutedMockOmp();
		seedReadyTab("a");
		await mount(<RpcEventsProbe />);
		const sync = vi.mocked(window.omp.tabs.syncWindowVisibility);
		sync.mockResolvedValueOnce("hidden");
		visibility("hidden");
		await flush();
		const list = vi.mocked(window.omp.tabs.list).mockRejectedValue(new Error("Lost list"));
		const replay = Promise.withResolvers<"hidden">();
		const restore = Promise.withResolvers<"restored">();
		sync.mockClear().mockReturnValueOnce(replay.promise).mockReturnValueOnce(restore.promise);
		const pass = resyncPage({ strict: true });
		visibility("visible");
		window.dispatchEvent(new Event("focus"));
		expect(sync.mock.calls).toEqual([[false]]);
		replay.resolve("hidden");
		await flush();
		expect(sync.mock.calls).toEqual([[false], [true]]);
		expect(list).not.toHaveBeenCalled();
		restore.resolve("restored");
		expect(await pass).toBe(false);
		expect(list).toHaveBeenCalledOnce();
	});

	it("resumes once after a rapid hide and restore and reads only the current panes after wiring", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("left");
		const sync = vi.mocked(window.omp.tabs.syncWindowVisibility);
		await mount(<RpcEventsProbe />);
		commandForTab.mockClear();
		sync.mockClear();
		const hidden = Promise.withResolvers<"hidden">();
		const restored = Promise.withResolvers<"restored">();
		sync.mockReturnValueOnce(hidden.promise).mockReturnValueOnce(restored.promise);
		visibility("hidden");
		visibility("visible");
		expect(sync.mock.calls).toEqual([[false]]);
		hidden.resolve("hidden");
		await flush();
		expect(sync.mock.calls).toEqual([[false], [true]]);
		expect(commandForTab).not.toHaveBeenCalled();
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				...["right", "other"].map(id => ({
					kind: "agent" as const,
					id,
					cwd: "/work",
					status: "ready" as const,
					unreadDone: false,
				})),
			],
			split: { axis: "columns", ratio: 0.5, first: { tabId: "left" }, second: { tabId: "right" } },
		}));
		restored.resolve("restored");
		await flush();
		const reads = (type: string) => commandForTab.mock.calls.filter(([, cmd]) => cmd.type === type).map(([id]) => id);
		expect(reads("get_transcript_page")).toEqual(["left", "right"]);
		expect(reads("get_state")).toEqual(["left", "right"]);
		expect(reads("set_subagent_subscription")).toEqual([]);
		expect(useTabsStore.getState().activeTabId).toBe("left");
		window.dispatchEvent(new Event("focus"));
		await flush();
		expect(reads("get_transcript_page")).toEqual(["left", "right"]);
	});

	it("does no work on a hidden heartbeat and retries a failed resnapshot on a visible one", async () => {
		vi.useFakeTimers();
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("retry");
		const sync = vi.mocked(window.omp.tabs.syncWindowVisibility);
		await mount(<RpcEventsProbe heartbeatMs={100} />);
		sync.mockClear().mockResolvedValueOnce("hidden").mockResolvedValueOnce("restored");
		visibility("hidden");
		await elapse(200);
		expect(sync.mock.calls).toEqual([[false]]);
		let reads = 0;
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tab, cmd) => {
			if (cmd.type === "get_transcript_page" && ++reads === 1) return Promise.reject(new Error("lost"));
			return original(tab, cmd);
		});
		visibility("visible");
		await flush();
		expect(reads).toBe(1);
		await elapse(300);
		expect(reads).toBe(2);
	});

	it("keeps the failure notification when the hidden window receives only the final commit", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		await act(async () => {
			emitBatch([
				{
					type: "agent_end",
					messages: [
						{
							role: "assistant",
							entryId: "failed",
							timestamp: 5,
							stopReason: "error",
							errorMessage: "Connection error.",
						},
					],
				},
			]);
		});
		expect(useToastStore.getState().toasts.at(-1)?.variant).toBe("error");
		expect(useMessagesStore.getState().messages.at(-1)?.stopReason).toBe("error");
	});

	it("retries a failed hide without probing the hidden tab", async () => {
		vi.useFakeTimers();
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("a");
		const sync = vi.mocked(window.omp.tabs.syncWindowVisibility);
		await mount(<RpcEventsProbe heartbeatMs={100} />);
		commandForTab.mockClear();
		sync.mockClear().mockRejectedValueOnce(new Error("lost")).mockResolvedValueOnce("hidden");
		visibility("hidden");
		await elapse(300);
		expect(sync.mock.calls).toEqual([[false], [false]]);
		expect(commandForTab).not.toHaveBeenCalled();
	});

	it("checks native minimize and tray transitions even when the document stays visible", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("a");
		const sync = vi.mocked(window.omp.tabs.syncWindowVisibility);
		await mount(<RpcEventsProbe />);
		commandForTab.mockClear();
		sync.mockClear().mockResolvedValueOnce("hidden").mockResolvedValueOnce("restored");
		window.dispatchEvent(new Event("blur"));
		await flush();
		expect(commandForTab).not.toHaveBeenCalled();
		window.dispatchEvent(new Event("focus"));
		await flush();
		expect(sync.mock.calls).toEqual([[true], [true]]);
		expect(commandForTab.mock.calls.some(([, cmd]) => cmd.type === "get_transcript_page")).toBe(true);
	});
});

describe("useRpcEvents context usage sync", () => {
	// The heartbeat's cadence and the probe's "no frame since it was sent" both read the clock: on a loaded machine
	// real 20 ms gaps between frames outlasted two 25 ms probes, so these cases run on a fake one.
	beforeEach(() => {
		vi.useFakeTimers({
			toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "performance", "Date"],
		});
	});

	it("refreshes a native call and its compaction mid-turn without replacing live rows", async () => {
		const tabId = "t-neon";
		const { emitTabBatch, emitConfig, commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab(tabId);
		await mount(<RpcEventsProbe />);
		await elapse(60);
		session.setState({
			isStreaming: true,
			contextUsage: { tokens: 1_400_000, contextWindow: 1_000_000, percent: 100 },
		});
		const first = Promise.withResolvers<RpcResponse>();
		const current = { tokens: 338_000, contextWindow: 1_000_000, percent: 33.8, anchored: true };
		commandForTab
			.mockClear()
			.mockResolvedValue(settledState({ contextUsage: current }))
			.mockReturnValueOnce(first.promise);
		await act(async () => {
			emitConfig({ type: "config_update", contextUsageChanged: true }, tabId);
			emitTabBatch(
				[
					{
						type: "auto_compaction_end",
						action: "compact",
						result: {},
						aborted: false,
						willRetry: false,
						transcriptRewritten: false,
					},
				],
				tabId,
			);
		});
		expect(commandForTab).toHaveBeenCalledTimes(1);
		first.resolve(settledState({ contextUsage: { tokens: 1_400_000, contextWindow: 1_000_000, percent: 100 } }));
		await flush();
		expect(commandForTab.mock.calls.map(([, command]) => command)).toEqual(
			Array(2).fill({ type: "get_state", brief: true }),
		);
		expect(session.getState()).toMatchObject({ contextUsage: current, isStreaming: true });
	});

	it("keeps a newer native measurement when an older heartbeat and transcript hydration finally land", async () => {
		const tabId = "t-delayed-native";
		const { emitTabStatus, emitConfig, commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab(tabId);
		await mount(<RpcEventsProbe heartbeatMs={25} />);
		emitTabStatus({ status: "ready", cwd: "/alpha" }, tabId);
		await flush();

		const original = commandForTab.getMockImplementation()!;
		const transcript = Promise.withResolvers<RpcResponse>();
		const heartbeat = Promise.withResolvers<RpcResponse>();
		const oldState = settledState({
			contextUsage: { tokens: 1_400_000, contextWindow: 1_000_000, percent: 100, anchored: false },
			prewalkArmed: true,
		});
		const current = { tokens: 338_000, contextWindow: 1_000_000, percent: 33.8, anchored: true };
		const reads = vi
			.fn<() => Promise<RpcResponse>>()
			.mockResolvedValueOnce(oldState)
			.mockReturnValueOnce(heartbeat.promise)
			.mockResolvedValue(settledState({ contextUsage: current }));
		commandForTab.mockImplementation((id, cmd) => {
			if (cmd.type === "get_state") return reads();
			if (cmd.type === "get_transcript_page") return transcript.promise;
			return original(id, cmd);
		});

		const hydration = hydrateTabSession(tabId);
		await elapse(25);
		expect(reads).toHaveBeenCalledTimes(2);
		emitConfig({ type: "config_update", contextUsageChanged: true }, tabId);
		await flush();
		expect(session.getState().contextUsage).toEqual(current);

		heartbeat.resolve(oldState);
		await flush();
		expect(session.getState().contextUsage).toEqual(current);
		transcript.resolve(success({ messages: [], totalMessages: 0 }));
		await hydration;
		expect(session.getState()).toMatchObject({ contextUsage: current, prewalkArmed: true });
	});

	it("lands the turn's usage reading from a get_state that raced a trailing event", async () => {
		const { emitTabBatch, commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab("t-usage");
		session.setState({ contextUsage: { tokens: 40, contextWindow: 2000, percent: 2 } });
		await mount(<RpcEventsProbe />);
		// Drain the boot hydration's command chain first: a get_state still in
		// flight would be caught by the interceptor below and apply the same
		// snapshot through the unguarded hydrate path, hiding the race.
		await elapse(60);
		session.setState({ contextUsage: { tokens: 40, contextWindow: 2000, percent: 2 } });

		// Hold get_state open until the batch has been fully reduced: agent_end
		// queues the refresh, then the notice behind it moves eventVersion.
		const state = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((id, command) =>
			command.type === "get_state" ? state.promise : original(id, command),
		);
		await act(async () => {
			emitTabBatch(
				[{ type: "agent_end" }, { type: "notice", level: "info", message: "task finished", source: "task" }],
				"t-usage",
			);
		});
		state.resolve(settledState({ contextUsage: { tokens: 1200, contextWindow: 2000, percent: 60 } }));
		await flush();

		// The trailing event invalidates the snapshot for everything an event
		// carries — usage has no event carrier, so the turn's reading must land.
		expect(session.getState().contextUsage).toMatchObject({ tokens: 1200, percent: 60 });
	});

	it("keeps a rename that arrives while a get_state taken before it is still on its way", async () => {
		// e2e/session-rename-title.e2e.ts on a paired host (18 Nov 2026): the turn's end asked get_state, the rename's
		// `session_info_update` reached the page first, and the older answer put "New session" back for good.
		const { emitTabBatch, emitSessionInfo, commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab("t-rename");
		await mount(<RpcEventsProbe />);
		await elapse(60);

		const state = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((id, command) =>
			command.type === "get_state" ? state.promise : original(id, command),
		);
		await act(async () => {
			emitTabBatch([{ type: "agent_end" }], "t-rename");
		});
		await act(async () => {
			emitSessionInfo({ type: "session_info_update", title: "Named on the device" }, "t-rename");
		});
		expect(session.getState().sessionName).toBe("Named on the device");
		state.resolve(settledState({ sessionName: null, contextUsage: { tokens: 10, contextWindow: 100, percent: 10 } }));
		await flush();

		expect(session.getState().sessionName).toBe("Named on the device");
		// What no event carries still lands.
		expect(session.getState().contextUsage).toMatchObject({ tokens: 10 });
	});

	it("refreshes the usage ring from the liveness probe while the session idles", async () => {
		const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab("t-idle");
		await mount(<RpcEventsProbe heartbeatMs={25} />);
		emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-idle");
		await flush();
		session.setState({ contextUsage: null });

		const original = commandForTab.getMockImplementation()!;
		const getState = vi
			.spyOn(window.omp.rpc, "commandForTab")
			.mockImplementation((tabId, command) =>
				command.type === "get_state"
					? Promise.resolve(settledState({ contextUsage: { tokens: 900, contextWindow: 1000, percent: 90 } }))
					: original(tabId, command),
			);
		await elapse(80);

		// The probe is already paid for (it tokenises the context to answer at
		// all); a session that only idles between turns had no other way to land
		// a snapshot, so its ring stayed on the number from the last turn.
		expect(getState).toHaveBeenCalledWith("t-idle", { type: "get_state", brief: true }, undefined);
		expect(session.getState().contextUsage).toMatchObject({ tokens: 900 });
		expect(session.getState().statsPulse).toBeGreaterThan(0);
	});
	it("refreshes visible unfocused panes independently", async () => {
		const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
		const first = seedReadyTab("t-first");
		ensureTabRuntime("t-second");
		const second = sessionRuntimeStore<SessionStore>("t-second", "session")!;
		useTabsStore.setState(state => ({
			tabs: [...state.tabs, { kind: "agent", id: "t-second", cwd: "/beta", status: "ready", unreadDone: false }],
			split: { axis: "columns", ratio: 0.5, first: { tabId: "t-first" }, second: { tabId: "t-second" } },
		}));
		await mount(<RpcEventsProbe heartbeatMs={25} />);
		emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-first");
		emitTabStatus({ status: "ready", cwd: "/beta" }, "t-second");
		await flush();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) =>
			command.type === "get_state"
				? Promise.resolve(
						settledState({ contextUsage: { tokens: tabId === "t-first" ? 100 : 800, contextWindow: 1000 } }),
					)
				: original(tabId, command),
		);
		await elapse(80);
		expect(first.getState().contextUsage?.tokens).toBe(100);
		expect(second.getState().contextUsage?.tokens).toBe(800);
		expect(useTabsStore.getState().activeTabId).toBe("t-first");
	});

	describe("liveness probe", () => {
		function failGetState(
			commandForTab: ReturnType<typeof installTabRoutedMockOmp>["commandForTab"],
			fail: () => boolean,
		) {
			const original = commandForTab.getMockImplementation()!;
			commandForTab.mockImplementation((tabId, command) =>
				command.type === "get_state" && fail()
					? Promise.reject(new Error("RPC timeout (8000ms): get_state"))
					: original(tabId, command),
			);
		}

		it("does not call a live phone session unavailable after its boot check loses the link", async () => {
			const { emitTabStatus, emitTabBatch, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-phone");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			let failures = 1;
			failGetState(commandForTab, () => failures-- > 0);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-phone");
			await flush();
			expect(session.getState().sidecarError).toBeNull();
			await act(async () => emitTabBatch([{ type: "turn_start" } as never], "t-phone"));
			expect(session.getState().sidecarError).toBeNull();
			await elapse(50);
			expect(session.getState().sidecarError).toBeNull();
		});

		/** The session's page holds the row the guess showed. */
		function answerPage(commandForTab: ReturnType<typeof installTabRoutedMockOmp>["commandForTab"]) {
			const original = commandForTab.getMockImplementation()!;
			const rows = [{ role: "user", content: "Last known row", timestamp: 1, entryId: "e1" }];
			commandForTab.mockImplementation((tabId, command) =>
				command.type === "get_transcript_page"
					? Promise.resolve(success({ messages: rows, totalMessages: 1 }))
					: original(tabId, command),
			);
		}
		/** A tab whose rows are a snapshot's guess ("Updating…"), as a relaunch or a re-opened session paints them. */
		function seedSnapshotRows(tabId: string) {
			const messages = sessionRuntimeStore<MessagesStore>(tabId, "messages")!;
			messages.setState({
				messages: [{ role: "user", content: "Last known row", timestamp: 1, entryId: "e1" } as AgentMessage],
				restoredAt: 1,
			});
			return messages;
		}

		it("still reads a paired host's transcript when its boot check is lost, so “Updating…” never stays", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			seedReadyTab("t-lost-check");
			await mount(<RpcEventsProbe heartbeatMs={60_000} />);
			await flush();
			await flush();
			// The host's omp came back (a restart, a re-attach): its rows are the guess until its `ready` reads them.
			const messages = seedSnapshotRows("t-lost-check");
			answerPage(commandForTab);
			let failures = 1;
			failGetState(commandForTab, () => failures-- > 0);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-lost-check");
			await flush();
			await flush();
			expect(commandForTab.mock.calls.some(([, command]) => command.type === "get_transcript_page")).toBe(true);
			expect(messages.getState().restoredAt).toBeNull();
		});

		it("joins a clipped Codex turn to the last journal page once, keeping both parallel waits", async () => {
			const id = "paired-codex";
			const { commandForTab, emitTabBatch } = installTabRoutedMockOmp();
			const session = seedReadyTab(id);
			useTabsStore.setState(({ tabs }) => ({ tabs: tabs.map(tab => ({ ...tab, device: "host" })) }));
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			session.setState({ isStreaming: true });
			const store = sessionRuntimeStore<MessagesStore>(id, "messages")!;
			const tools = sessionRuntimeStore<ToolsStore>(id, "tools")!;
			const rows: AgentMessage[] = [];
			const events: AgentSessionEvent[] = [];
			function push(row: AgentMessage, missed = false) {
				const message = { ...row, entryId: `codex:th-1:e-${251 + rows.length}`, timestamp: 1000 + rows.length };
				rows.push(message);
				if (!missed) events.push({ type: "message_end", message });
			}
			push({ role: "user", content: "Start" }, true);
			store.setState({ messages: rows.slice(), historyRead: true, historyStart: 250, prevCursor: "earlier" });
			const wait = "momo_session_result";
			for (const [index, name] of ["momo_session_open", "shell", wait, wait, wait].entries()) {
				const call = `call-${index}`;
				push({
					role: "assistant",
					stopReason: "toolUse",
					content: [{ type: "toolCall", name, id: call, arguments: {} }],
				});
				events.push({ type: "tool_execution_start", toolCallId: call, toolName: name, args: {} });
				if (index >= 3) continue;
				push(
					{ role: "toolResult", toolCallId: call, toolName: name, content: [{ type: "text", text: "Done" }] },
					true,
				);
				push({ role: "assistant", content: `Waiting ${index}` });
				push({ role: "user", content: `Also ${index}` }, index === 1);
			}
			await act(async () => emitTabBatch(events, id));
			const original = commandForTab.getMockImplementation()!;
			const reads: (string | undefined)[] = [];
			commandForTab.mockImplementation(async (tab, command) => {
				if (command.type === "get_state")
					return settledState({
						backend: { kind: "provider_cli", provider: "codex" },
						isStreaming: true,
						runningToolCallIds: reads.length ? ["call-3", "call-4", "late"] : ["call-3", "call-4"],
						messageCount: 250 + rows.length + Number(reads.length > 0),
					});
				if (command.type !== "get_transcript_page") return original(tab, command);
				reads.push(command.cursor);
				// The native byte budget clips at a user steer, even within the same turn.
				const start = command.cursor === "older" ? 4 : command.cursor === "first" ? 1 : 8;
				const end = command.cursor === "older" ? 8 : command.cursor === "first" ? 4 : rows.length;
				if (command.cursor === "first") {
					// A new parallel call starts after the host took both snapshots.
					const message: AgentMessage = {
						role: "assistant",
						entryId: "codex:th-1:e-266",
						timestamp: 1015,
						content: [{ type: "toolCall", name: wait, id: "late", arguments: {} }],
						stopReason: "toolUse",
					};
					emitTabBatch(
						[
							{ type: "message_end", message },
							{ type: "tool_execution_start", toolCallId: "late", toolName: wait, args: {} },
						],
						id,
					);
				}
				return success({
					messages: rows.slice(start, end),
					totalMessages: 250 + rows.length,
					startIndex: 250 + start,
					previousEntryId: rows[start - 1].entryId,
					prevCursor: start === 8 ? "older" : start === 4 ? "first" : "earlier",
				});
			});
			await elapse(30);
			await vi.dynamicImportSettled();
			await flush();
			expect([...tools.getState().finishedTools.values()].map(t => t.status)).toEqual(["done", "done", "done"]);
			expect([...tools.getState().liveTools.keys()]).toEqual(["call-3", "call-4", "late"]);
			expect(store.getState().messages).toEqual(rows);
			expect(store.getState().liveMessages.map(row => row.entryId)).toEqual(["codex:th-1:e-266"]);
			await elapse(80);
			expect(reads).toEqual([undefined, "older", "first"]);
		});

		it("repairs a missing prompt in a paged native chat once, even after its reply arrived", async () => {
			const id = "paired-gap";
			const { commandForTab } = installTabRoutedMockOmp();
			seedReadyTab(id);
			useTabsStore.setState(({ tabs }) => ({ tabs: tabs.map(tab => ({ ...tab, device: "host" })) }));
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			const store = sessionRuntimeStore<MessagesStore>(id, "messages")!;
			const prompt: AgentMessage = { role: "user", content: "Check again", timestamp: 1, entryId: "prompt" };
			const answer: AgentMessage = { role: "assistant", content: "Checked", timestamp: 2, entryId: "answer" };
			store.setState({ messages: [answer], historyRead: true, historyStart: 250, prevCursor: "older" });
			const original = commandForTab.getMockImplementation()!;
			let reads = 0;
			commandForTab.mockImplementation(async (tab, command) => {
				if (command.type === "get_state")
					return settledState({ backend: { kind: "provider_cli", provider: "codex" }, messageCount: 252 });
				if (command.type !== "get_transcript_page") return original(tab, command);
				reads++;
				return success({ messages: [prompt, answer], totalMessages: 252, startIndex: 250, prevCursor: "older" });
			});
			await elapse(30);
			await flush();
			expect(store.getState().messages).toEqual([prompt, answer]);
			await elapse(60);
			expect(reads).toBe(1);
		});

		it("retries a lost re-attach page even after newer worker mail reaches a previously read chat", async () => {
			const id = "paired-home";
			const { emitTabStatus, emitTabBatch, commandForTab } = installTabRoutedMockOmp();
			seedReadyTab(id);
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			const store = sessionRuntimeStore<MessagesStore>(id, "messages")!;
			const prompt: AgentMessage = { role: "user", content: "Compare", timestamp: 1, entryId: "prompt" };
			const answer: AgentMessage = {
				role: "assistant",
				entryId: "answer",
				timestamp: 4,
				stopReason: "stop",
				content: [
					{ type: "text", text: "Comparison ready" },
					{ type: "image", mimeType: "image/png", data: "iVBORw0KGgo=" },
				],
			};
			const mail: AgentMessage = {
				role: "custom",
				customType: "momo.mail",
				display: true,
				entryId: "mail",
				timestamp: 3,
				details: { from: "worker", kind: "progress", text: "Checking" },
				content: "Checking",
			};
			store.setState({ messages: [prompt], historyRead: true });
			const original = commandForTab.getMockImplementation()!;
			let reads = 0;
			commandForTab.mockImplementation(async (tab, command) => {
				if (command.type !== "get_transcript_page") return original(tab, command);
				if (++reads === 1) throw new Error("link lost");
				return success({ messages: [prompt, answer, mail], totalMessages: 3 });
			});
			emitTabStatus({ status: "starting", reconnecting: true, cwd: "/alpha" }, id);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, id);
			await flush();
			await act(async () => emitTabBatch([{ type: "message_end", message: mail }], id));
			expect(store.getState().messages).toEqual([prompt]);
			expect(store.getState().liveMessages).toEqual([mail]);
			await elapse(30);
			await flush();
			expect(store.getState().messages.map(row => row.entryId)).toEqual(["prompt", "answer", "mail"]);
			expect(store.getState().messages[1]?.content).toEqual(answer.content);
			expect(store.getState().liveMessages).toEqual([]);
			await elapse(30);
			expect(reads).toBe(2);
		});

		it("stops probing for missing rows when the paired host confirms the held version", async () => {
			const id = "paired-unchanged";
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			seedReadyTab(id);
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			const store = seedSnapshotRows(id);
			store.setState({ historyRead: true, restoredAt: null, tailVersion: "v1" });
			const held = store.getState().messages;
			const original = commandForTab.getMockImplementation()!;
			const versions: (string | undefined)[] = [];
			commandForTab.mockImplementation(async (tab, command) => {
				if (command.type !== "get_transcript_page") return original(tab, command);
				versions.push(command.ifVersion);
				return success({ unchanged: true });
			});
			emitTabStatus({ status: "starting", reconnecting: true, cwd: "/alpha" }, id);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, id);
			await flush();
			await elapse(60);
			expect(versions).toEqual(["v1"]);
			expect(store.getState().messages).toBe(held);
		});

		it("asks again for rows still waiting on a read that never landed once the tab answers its probe", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			seedReadyTab("t-stuck-rows");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-stuck-rows");
			await flush();
			await flush();
			// The hydration landed, then the rows went back to a guess with no read left to replace them (a read the
			// lost link took, superseded by a restart that was never asked again).
			const messages = seedSnapshotRows("t-stuck-rows");
			answerPage(commandForTab);
			const pagesBefore = commandForTab.mock.calls.filter(([, c]) => c.type === "get_transcript_page").length;
			await elapse(30);
			await flush();
			expect(commandForTab.mock.calls.filter(([, c]) => c.type === "get_transcript_page").length).toBeGreaterThan(
				pagesBefore,
			);
			expect(messages.getState().restoredAt).toBeNull();
		});

		it("asks again for the page under a seed whose first read failed, until it lands", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			seedReadyTab("t-refused");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-refused");
			await flush();
			await flush();
			const messages = seedSnapshotRows("t-refused");
			messages.setState({ historyRead: false });
			const original = commandForTab.getMockImplementation()!;
			let refusals = 2;
			commandForTab.mockImplementation((tabId, command) =>
				command.type === "get_transcript_page" && refusals-- > 0
					? Promise.reject(new Error("refused"))
					: original(tabId, command),
			);
			await elapse(30);
			await flush();
			expect(messages.getState()).toMatchObject({ pageError: "refused", restoredAt: null, historyRead: false });
			expect(messages.getState().messages).toHaveLength(1);
			for (let i = 0; i < 4 && !messages.getState().historyRead; i++) {
				await elapse(30);
				await flush();
			}
			expect(messages.getState()).toMatchObject({ pageError: null, historyRead: true });
			// Read, it is asked no more.
			const pages = () => commandForTab.mock.calls.filter(([, c]) => c.type === "get_transcript_page").length;
			const asked = pages();
			await elapse(80);
			expect(pages()).toBe(asked);
		});

		it("re-reads rows left on a guess in a window that never heard a full-channel ready (#252)", async () => {
			const { commandForTab } = installTabRoutedMockOmp();
			// The boot status read answers before the tab is ready: no `ready` push ever starts the probe here.
			vi.spyOn(window.omp.sidecar, "getStatus").mockResolvedValue({ status: "starting", cwd: "/alpha" });
			const session = seedReadyTab("t-no-ready-push");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			// Ready before this window subscribed (the boot list, a tab switch, a paired host's light-channel re-attach):
			// no `ready` reaches the full status channel, so nothing but the probe can ask for the lost read again.
			session.getState().setStatus("ready", "/alpha");
			const messages = seedSnapshotRows("t-no-ready-push");
			answerPage(commandForTab);
			await elapse(30);
			await flush();
			await flush();
			expect(commandForTab.mock.calls.some(([, c]) => c.type === "get_transcript_page")).toBe(true);
			expect(messages.getState().restoredAt).toBeNull();
		});

		it("does not let a late failed boot check override a newer live frame", async () => {
			const { emitTabStatus, emitTabBatch, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-boot-frame");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			await flush();
			const failed = Promise.withResolvers<RpcResponse>();
			const original = commandForTab.getMockImplementation()!;
			commandForTab.mockImplementation((tabId, command) =>
				command.type === "get_state" ? failed.promise : original(tabId, command),
			);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-boot-frame");
			await flush();
			await elapse(1);
			await act(async () => emitTabBatch([{ type: "turn_start" } as never], "t-boot-frame"));
			failed.reject(new Error("Connection to your computer was lost"));
			await flush();
			expect(session.getState().sidecarError).toBeNull();
		});

		it("does not call omp unresponsive for one slow answer that the next probe gets", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-slow");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-slow");
			await flush();
			let failures = 1;
			const seen: (string | null)[] = [];
			const off = session.subscribe(state => seen.push(state.sidecarError));
			failGetState(commandForTab, () => failures-- > 0);
			await elapse(120);
			off();
			expect(seen.filter(Boolean)).toEqual([]);
			expect(session.getState().sidecarError).toBeNull();
		});

		it("does not call omp unresponsive while its events keep arriving", async () => {
			const { emitTabStatus, emitTabBatch, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-busy");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-busy");
			await flush();
			failGetState(commandForTab, () => true);
			const seen: (string | null)[] = [];
			const off = session.subscribe(state => seen.push(state.sidecarError));
			for (let i = 0; i < 6; i++) {
				await act(async () => emitTabBatch([{ type: "turn_start" } as never], "t-busy"));
				await elapse(20);
			}
			off();
			expect(seen.filter(Boolean)).toEqual([]);
			expect(session.getState().sidecarError).toBeNull();
		});

		it("still calls a wedged omp unresponsive: probes keep failing and nothing arrives", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-wedged");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-wedged");
			await flush();
			failGetState(commandForTab, () => true);
			await elapse(150);
			expect(session.getState().sidecarError).toBe(translate("events.sidecarNoResponse"));
		});

		it("does not count an earlier run's missed probes against the one a restart started (#877)", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-restarted");
			// Only the boot checks ask here: the heartbeat's own interval never comes round.
			await mount(<RpcEventsProbe heartbeatMs={60_000} />);
			await flush();
			const states = () => commandForTab.mock.calls.filter(([, command]) => command.type === "get_state").length;
			const ready = async () => {
				const asked = states();
				emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-restarted");
				await flush();
				await flush();
				expect(states()).toBeGreaterThan(asked);
			};
			failGetState(commandForTab, () => true);
			await ready();
			expect(session.getState().sidecarError).toBeNull();

			emitTabStatus({ status: "starting", cwd: "/alpha" }, "t-restarted");
			await flush();
			await ready();
			expect(session.getState().sidecarError).toBeNull();

			// The new run counts from zero, so a second miss of its own still shows the banner.
			await ready();
			expect(session.getState().sidecarError).toBe(translate("events.sidecarNoResponse"));
		});

		it("keeps a saved session's rows on screen while its agent starts anew, until the new one's page is here (#1009)", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			seedReadyTab("t-crashed");
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => (tab.id === "t-crashed" ? { ...tab, sessionPath: "/s/a.jsonl" } : tab)),
			}));
			await mount(<RpcEventsProbe heartbeatMs={60_000} />);
			await flush();
			const messages = sessionRuntimeStore<MessagesStore>("t-crashed", "messages")!;
			answerPage(commandForTab);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-crashed");
			await flush();
			await flush();
			expect(messages.getState()).toMatchObject({ historyRead: true, restoredAt: null });
			let blank = false;
			const off = messages.subscribe(state => {
				blank ||= state.messages.length === 0;
			});
			emitTabStatus({ status: "starting", cwd: "/alpha" }, "t-crashed");
			await flush();
			expect(messages.getState().restoredAt).not.toBeNull();
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-crashed");
			await flush();
			await flush();
			off();
			expect(blank).toBe(false);
			expect(messages.getState().restoredAt).toBeNull();
			expect(messages.getState().messages.map(message => message.entryId)).toEqual(["e1"]);
		});

		it("does not count a boot check the earlier run never answered against the new one (#877)", async () => {
			const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-late-boot");
			await mount(<RpcEventsProbe heartbeatMs={60_000} />);
			await flush();
			const original = commandForTab.getMockImplementation()!;
			const checks: PromiseWithResolvers<RpcResponse>[] = [];
			commandForTab.mockImplementation((tabId, command) => {
				if (command.type !== "get_state") return original(tabId, command);
				const check = Promise.withResolvers<RpcResponse>();
				checks.push(check);
				return check.promise;
			});
			// Main tells the tab list and the page's own channel of every status.
			const status = async (next: "starting" | "ready") => {
				await act(async () => {
					useTabsStore
						.getState()
						.applyTabStatus({ kind: "agent", tabId: "t-late-boot", status: next, cwd: "/alpha" });
					emitTabStatus({ status: next, cwd: "/alpha" }, "t-late-boot");
				});
				await flush();
			};
			const timeout = () => new Error("RPC timeout (8000ms): get_state");
			await status("ready");
			expect(checks).toHaveLength(1);
			await status("starting");
			await status("ready");
			expect(checks).toHaveLength(2);

			checks[0]!.reject(timeout());
			await flush();
			checks[1]!.reject(timeout());
			await flush();
			expect(session.getState().status).toBe("ready");
			expect(session.getState().sidecarError).toBeNull();
		});

		it("takes the unresponsive banner down once the omp's frames arrive again, and leaves any other error", async () => {
			const { emitTabStatus, emitTabBatch, commandForTab } = installTabRoutedMockOmp();
			const session = seedReadyTab("t-back");
			await mount(<RpcEventsProbe heartbeatMs={25} />);
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-back");
			await flush();
			failGetState(commandForTab, () => true);
			await elapse(150);
			expect(session.getState().sidecarError).toBe(translate("events.sidecarNoResponse"));
			await act(async () => emitTabBatch([{ type: "turn_start" } as never], "t-back"));
			expect(session.getState().sidecarError).toBeNull();

			session.getState().setSidecarError("omp exited with code 1");
			await act(async () => emitTabBatch([{ type: "turn_start" } as never], "t-back"));
			expect(session.getState().sidecarError).toBe("omp exited with code 1");
		});
	});
});

describe("useRpcEvents on a dropped link", () => {
	it("leaves no rejection unhandled when the subagent subscription's call is lost (a phone page during a relaunch)", async () => {
		const harness = installTabRoutedMockOmp();
		seedReadyTab("t-drop");
		await mount(<RpcEventsProbe />);
		await act(async () => {
			await attachTabSession("t-drop");
		});
		const original = harness.commandForTab.getMockImplementation()!;
		harness.commandForTab.mockImplementation((id, command) =>
			command.type === "set_subagent_subscription"
				? Promise.reject(new Error("The link to the computer dropped"))
				: original(id, command),
		);
		const unhandled: unknown[] = [];
		const listen = (reason: unknown) => unhandled.push(reason);
		process.on("unhandledRejection", listen);
		try {
			await act(async () => {
				await hydrateTabSession("t-drop");
			});
			await new Promise(resolve => setTimeout(resolve, 0));
		} finally {
			process.off("unhandledRejection", listen);
		}
		expect(harness.commandForTab.mock.calls.some(([, command]) => command.type === "set_subagent_subscription")).toBe(
			true,
		);
		expect(unhandled).toEqual([]);
	});
});

describe("stream-loss hydration", () => {
	function completeRecoveryReads(commandForTab: Mock<(tabId: string, command: RpcCommand) => Promise<RpcResponse>>) {
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) => {
			switch (command.type) {
				case "get_checkout_peers":
					return Promise.resolve(success({ peers: null }));
				case "get_next_prompt":
					return Promise.resolve(
						success({
							suggestions: false,
							inline: false,
							legacyExtension: false,
							requests: { suggest: 0, inline: 0 },
						}),
					);
				case "get_settings":
					return Promise.resolve(
						success({
							values: {
								"tools.approvalMode": "yolo",
								hideThinkingBlock: false,
								proseOnlyThinking: true,
								omitThinking: false,
								"display.showTokenUsage": false,
								"display.collapseCompacted": true,
								"goal.statusInFooter": true,
								"speech.enabled": false,
								"stt.enabled": false,
								emojiAutocomplete: true,
								"paste.largeMenuThreshold": 100,
							},
							provenance: { "tools.approvalMode": { layers: [] } },
						}),
					);
				default:
					return original(tabId, command);
			}
		});
	}

	it.each(["get_state", "get_transcript_page"] as const)(
		"keeps the phone's last transcript when %s fails and restores the running tab without writing anything",
		async missing => {
			const { commandForTab } = installTabRoutedMockOmp();
			const id = `t-phone-${missing}`;
			const session = seedReadyTab(id);
			const messages = sessionRuntimeStore<MessagesStore>(id, "messages")!;
			const old: AgentMessage = { role: "user", content: "before the drop", timestamp: 1 };
			const latest: AgentMessage = { role: "user", content: "while away", timestamp: 2 };
			messages.getState().appendMessage(old);
			const original = commandForTab.getMockImplementation()!;
			let unavailable = true;
			commandForTab.mockImplementation(async (tabId, command) => {
				if (unavailable && command.type === missing)
					return { type: "response", command: missing, success: false, code: "remote_offline", error: "Offline" };
				if (command.type === "get_state") return success({ sessionId: "s1", isStreaming: true, todoPhases: [] });
				if (command.type === "get_transcript_page") return success({ messages: [old, latest], totalMessages: 2 });
				if (command.type === "get_next_prompt")
					return { type: "response", command: command.type, success: false, error: "Unsupported command" };
				return original(tabId, command);
			});
			expect(await recoverTabSession(id, "core")).toBe(false);
			expect(messages.getState().messages).toEqual([old]);
			unavailable = false;
			expect(await recoverTabSession(id, "core")).toBe(true);
			expect(messages.getState().messages).toEqual([old, latest]);
			expect(session.getState().isStreaming).toBe(true);
			expect(commandForTab.mock.calls.filter(([, command]) => !command.type.startsWith("get_"))).toEqual([]);
			expect(window.omp.prefs.set).not.toHaveBeenCalled();
		},
	);

	it.each(["get_state", "get_transcript_page"] as const)(
		"says a conversation could not be read when a recovery overtakes its first read and %s fails (#996)",
		async missing => {
			const { commandForTab } = installTabRoutedMockOmp();
			const id = `t-overtaken-${missing}`;
			seedReadyTab(id);
			const messages = sessionRuntimeStore<MessagesStore>(id, "messages")!;
			const row: AgentMessage = { role: "user", content: "on the host", timestamp: 1 };
			const original = commandForTab.getMockImplementation()!;
			const firstRead = Promise.withResolvers<void>();
			let held = true;
			let unavailable = true;
			commandForTab.mockImplementation(async (tabId, command) => {
				if (command.type === "get_transcript_page" && held) {
					held = false;
					await firstRead.promise;
					throw new Error("Timed out");
				}
				if (unavailable && command.type === missing)
					return { type: "response", command: missing, success: false, error: "Offline" };
				if (command.type === "get_state") return success({ sessionId: "s1", isStreaming: false, todoPhases: [] });
				if (command.type === "get_transcript_page") return success({ messages: [row], totalMessages: 1 });
				return original(tabId, command);
			});
			// The window came back (or the phone reconnected) while the conversation was still being read.
			const first = hydrateTabSession(id);
			expect(await recoverTabSession(id, "core")).toBe(false);
			firstRead.resolve();
			await first;
			// Either the rows or the failure with its Retry: never a pane that only looks as if it were loading.
			expect(messages.getState()).toMatchObject(
				missing === "get_transcript_page"
					? { messages: [], pageError: "Offline", historyRead: false }
					: { messages: [row], pageError: null, historyRead: true },
			);
			unavailable = false;
			expect(await recoverTabSession(id, "core")).toBe(true);
			expect(messages.getState()).toMatchObject({ messages: [row], pageError: null, historyRead: true });
		},
	);

	it("reports a failed queue read instead of acknowledging a fresh session", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-loss");
		completeRecoveryReads(commandForTab);
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) =>
			command.type === "get_queue" ? Promise.reject(new Error("queue unavailable")) : original(tabId, command),
		);
		const result = await recoverTabSession("t-loss");
		expect(result).toBe(false);
	});

	it("does not migrate approval settings during a stream-loss recovery", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-loss");
		vi.mocked(window.omp.prefs.get).mockResolvedValue("write");
		completeRecoveryReads(commandForTab);
		const result = await recoverTabSession("t-loss");
		expect(commandForTab.mock.calls.filter(([, command]) => command.type === "set_setting")).toEqual([]);
		expect(commandForTab.mock.calls.filter(([, command]) => command.type === "set_subagent_subscription")).toEqual(
			[],
		);
		expect(window.omp.prefs.set).not.toHaveBeenCalled();
		expect(result).toBe(true);
	});
});

describe("useRpcEvents snapshot churn", () => {
	/** Mount on a settled tab, then park every later get_state until the test answers it. */
	async function holdNextState(tabId: string) {
		const harness = installTabRoutedMockOmp();
		const session = seedReadyTab(tabId);
		await mount(<RpcEventsProbe />);
		// Join the boot hydration so none of its reads reach the hold below.
		await act(async () => {
			await attachTabSession(tabId);
		});
		const state = Promise.withResolvers<RpcResponse>();
		const original = harness.commandForTab.getMockImplementation()!;
		harness.commandForTab.mockImplementation((id, command) =>
			command.type === "get_state" ? state.promise : original(id, command),
		);
		const model = sessionRuntimeStore<ModelStore>(tabId, "model")!;
		return { ...harness, session, model, state };
	}

	it.each(["modes", "config", "event", "reconnect", "resync"])(
		"keeps the other viewer's choice over an older read (%s)",
		async path => {
			const { commandForTab, emitTabStatus, emitConfig, emitTabBatch } = installTabRoutedMockOmp();
			const views = ["desktop", "paired"];
			seedReadyTab("unrelated");
			useTabsStore.setState(s => ({
				tabs: [
					...s.tabs,
					...views.map(id => ({
						id,
						kind: "chat" as const,
						cwd: "/same",
						status: "ready" as const,
						unreadDone: false,
						sessionId: "shared",
						device: id === "paired" ? "host" : undefined,
					})),
				],
			}));
			for (const id of views) {
				ensureTabRuntime(id);
				sessionRuntimeStore<SessionStore>(id, "session")!.setState({ sessionId: "shared", status: "ready" });
			}
			await mount(<RpcEventsProbe />);
			await act(async () => {
				await attachTabSession("unrelated");
			});
			const other = useModelStore.getState();
			const base = commandForTab.getMockImplementation()!;
			const live = {
				model: { provider: "p", id: "old" },
				thinkingConfigured: "medium",
				thinkingLevel: "medium",
				fastModeEnabled: false,
				fastModeActive: false,
				ultrafastEnabled: false,
			};
			commandForTab.mockImplementation(async (id, cmd) => {
				if (!views.includes(id)) return base(id, cmd);
				if (cmd.type === "get_state") return settledState({ ...live, sessionId: "shared" });
				if (cmd.type === "set_model") live.model = { provider: cmd.provider, id: cmd.modelId };
				else if (cmd.type === "set_thinking_level") {
					live.thinkingConfigured = cmd.level;
					live.thinkingLevel = "high";
				} else if (cmd.type === "set_ultrafast_mode" || cmd.type === "set_fast_mode") {
					live.fastModeEnabled = live.fastModeActive = cmd.enabled;
					live.ultrafastEnabled = cmd.type === "set_ultrafast_mode" && cmd.enabled;
					return success({ enabled: cmd.enabled, active: cmd.enabled, ultrafast: live.ultrafastEnabled });
				} else return base(id, cmd);
				return success({ ...live });
			});
			for (const [sender, viewer, level] of [
				["desktop", "paired", "high"],
				["paired", "desktop", "auto"],
			] as const) {
				const parked = Promise.withResolvers<RpcResponse>();
				const old = settledState({ ...live, sessionId: "shared" });
				commandForTab.mockImplementationOnce(() => parked.promise);
				const stale = refreshModelState(viewer);
				const { command } = ensureTabRuntime(sender);
				await command({ type: "set_model", provider: "p", modelId: `${level}-model` });
				await command({ type: "set_thinking_level", level });
				await sessionRuntimeStore<ModelStore>(sender, "model")!
					.getState()
					.setSpeedMode(level === "high" ? "ultrafast" : "standard");
				await refreshModelState(sender);
				expect(sessionRuntimeStore<ModelStore>(sender, "model")!.getState()).toMatchObject(live);
				await act(async () => {
					if (path === "modes") emitConfig({ type: "config_update", modes: true }, viewer);
					else if (path === "config")
						emitConfig({ type: "config_update", model: live.model, thinkingLevel: live.thinkingLevel }, viewer);
					else if (path === "event")
						emitTabBatch(
							[
								{ type: "model_changed" },
								{ type: "thinking_level_changed", configured: level, thinkingLevel: "high" },
							],
							viewer,
						);
					else if (path === "resync") await recoverTabSession(viewer);
					else {
						emitTabStatus({ status: "starting", reconnecting: true, cwd: "/same" }, viewer);
						emitTabStatus({ status: "ready", cwd: "/same" }, viewer);
						await attachTabSession(viewer);
					}
				});
				const store = sessionRuntimeStore<ModelStore>(viewer, "model")!;
				expect(store.getState()).toMatchObject(live);
				parked.resolve(old);
				await stale;
				expect(store.getState()).toMatchObject(live);
				expect(useModelStore.getState()).toBe(other);
			}
		},
	);

	it("lands the boot snapshot when the bridge's first token_rate frame arrives mid-fetch", async () => {
		const { emitTabBatch, session, model, state } = await holdNextState("t-boot");
		let hydration = Promise.resolve();
		await act(async () => {
			hydration = hydrateTabSession("t-boot");
		});
		await act(async () => {
			emitTabBatch([{ type: "token_rate", rate: null }], "t-boot");
		});
		state.resolve(settledState({ model: { provider: "p", id: "m" }, prewalkArmed: true }));
		await act(async () => {
			await hydration;
		});

		// A rate reading changes nothing the snapshot reports. Counted as churn it
		// discarded the whole boot snapshot, so the composer's modes went missing.
		expect(model.getState().model).toMatchObject({ provider: "p", id: "m" });
		expect(session.getState().prewalkArmed).toBe(true);
	});

	it("lands the boot snapshot when the bridge's read metadata arrives mid-fetch", async () => {
		const { emitTabBatch, session, model, state } = await holdNextState("t-read-meta");
		let hydration = Promise.resolve();
		await act(async () => {
			hydration = hydrateTabSession("t-read-meta");
		});
		await act(async () => {
			emitTabBatch([{ type: "read_group_metadata", toolCallId: "r1", target: { path: "a.ts" } }], "t-read-meta");
		});
		state.resolve(settledState({ model: { provider: "p", id: "m" }, prewalkArmed: true }));
		await act(async () => {
			await hydration;
		});

		// The metadata joins its call in the tools store whichever lands first; it is no reason
		// to drop the snapshot's model and modes.
		expect(model.getState().model).toMatchObject({ provider: "p", id: "m" });
		expect(session.getState().prewalkArmed).toBe(true);
	});

	it("keeps the composer modes and model selection of a hydration that a lifecycle frame outdated", async () => {
		const { emitTabBatch, session, model, state } = await holdNextState("t-churn");
		let hydration = Promise.resolve();
		await act(async () => {
			hydration = hydrateTabSession("t-churn");
		});
		await act(async () => {
			emitTabBatch([{ type: "queue_update", steering: [], followUp: [] }], "t-churn");
		});
		state.resolve(
			settledState({
				model: { provider: "p", id: "m" },
				thinkingLevel: "high",
				thinkingConfigured: "auto",
				prewalkArmed: true,
				agentsPaused: true,
				agentsPausedAt: 42,
			}),
		);
		await act(async () => {
			await hydration;
		});

		// No event carries the modes, so the frame cannot have outdated them.
		expect(session.getState()).toMatchObject({
			prewalkArmed: true,
			agentsPaused: true,
			agentsPausedAt: 42,
		});
		// Nor the model: dropped, a relaunch into a busy session showed
		// "Choose model" and thinking off until the next model switch.
		expect(model.getState()).toMatchObject({
			model: { provider: "p", id: "m" },
			thinkingLevel: "high",
			thinkingConfigured: "auto",
		});
	});

	it("keeps a thinking change that landed while an outdated snapshot was in flight", async () => {
		const { emitTabBatch, model, state } = await holdNextState("t-thinking");
		let hydration = Promise.resolve();
		await act(async () => {
			hydration = hydrateTabSession("t-thinking");
		});
		await act(async () => {
			emitTabBatch([{ type: "thinking_level_changed", thinkingLevel: "low" }], "t-thinking");
		});
		state.resolve(
			settledState({ model: { provider: "p", id: "m" }, thinkingLevel: "high", thinkingConfigured: "high" }),
		);
		await act(async () => {
			await hydration;
		});

		// The event is newer than the snapshot, so its level stands.
		expect(model.getState()).toMatchObject({ thinkingLevel: "low", thinkingConfigured: "low" });
	});

	it("keeps the composer's modes from a turn-end refresh that a trailing frame outdated", async () => {
		const { emitTabBatch, session, state } = await holdNextState("t-refresh");
		await act(async () => {
			emitTabBatch([{ type: "agent_end" }, { type: "queue_update", steering: [], followUp: [] }], "t-refresh");
		});
		state.resolve(settledState({ prewalkArmed: true }));
		await flush();

		expect(session.getState().prewalkArmed).toBe(true);
	});
});

describe("useRpcEvents awaiting-model marker", () => {
	it("arms on agent/turn start and clears when the assistant message finalizes", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);

		expect(useSessionStore.getState().awaitingModelSince).toBeNull();

		await act(async () => {
			emitBatch([{ type: "agent_start", sessionId: "s1" }]);
		});
		expect(useSessionStore.getState().isStreaming).toBe(true);
		const armedAt = useSessionStore.getState().awaitingModelSince;
		expect(typeof armedAt).toBe("number");

		// The empty-shell phase keeps the marker: message_start fires before
		// the first token, and the status row must survive it.
		await act(async () => {
			emitBatch([{ type: "message_start", message: assistantMessage }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		await act(async () => {
			emitBatch([{ type: "message_end", message: assistantMessage }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();
	});

	it("re-arms per turn and clears on turn_end and agent_end", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);

		await act(async () => {
			emitBatch([{ type: "agent_start", sessionId: "s1" }, { type: "turn_start" }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		// Tool execution window: running tool cards carry the activity signal.
		await act(async () => {
			emitBatch([{ type: "turn_end" }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();
		expect(useSessionStore.getState().isStreaming).toBe(true);

		await act(async () => {
			emitBatch([{ type: "turn_start" }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		await act(async () => {
			emitBatch([{ type: "agent_end", messages: [], isTerminal: false }]);
		});
		expect(useSessionStore.getState().isStreaming).toBe(false);
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();
	});

	it("drives the retry row state and re-arms the model wait on success", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);

		await act(async () => {
			emitBatch([{ type: "agent_start", sessionId: "s1" }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		// Retry delay window: not a model wait — the inline retry row owns the chat.
		await act(async () => {
			emitBatch([
				{ type: "auto_retry_start", attempt: 2, maxAttempts: 5, delayMs: 9000, errorMessage: "stream stalled" },
			]);
		});
		const retryInfo = useSessionStore.getState().retryInfo;
		expect(retryInfo?.attempt).toBe(2);
		expect(retryInfo?.maxAttempts).toBe(5);
		expect(retryInfo?.delayMs).toBe(9000);
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();

		// Mirror of the TUI's #ensureWorkingLoaderWhileStreaming: a succeeded
		// retry re-arms the wait for the re-dispatched turn's first content.
		await act(async () => {
			emitBatch([{ type: "auto_retry_end", success: true, attempt: 2 }]);
		});
		expect(useSessionStore.getState().retryInfo).toBeNull();
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		await act(async () => {
			emitBatch([{ type: "agent_end", messages: [], isTerminal: false }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();
	});

	it("announces no failure for a turn main holds until the connection is back", async () => {
		const { emitBatch } = installMockOmp();
		useTabsStore.setState({
			tabs: [{ id: "t1", kind: "agent", cwd: "/w", status: "running", unreadDone: false, awaitingConnection: true }],
			activeTabId: "t1",
		});
		await mount(<RpcEventsProbe />);
		const failed: AgentMessage = {
			role: "assistant",
			content: [],
			stopReason: "error",
			errorMessage: "Connection error.",
		};
		await act(async () => {
			emitBatch([{ type: "agent_start", sessionId: "s1" }]);
			emitBatch([
				{ type: "auto_retry_start", attempt: 1, maxAttempts: 10, delayMs: 500, errorMessage: "Connection error." },
			]);
			emitBatch([
				{ type: "agent_end", messages: [failed] },
				{ type: "auto_retry_end", success: false, attempt: 1, finalError: "Retry cancelled" },
			]);
		});
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("keeps a long quota wait visible after its notification expires", async () => {
		const now = Date.now();
		const clock = vi.spyOn(Date, "now").mockReturnValue(now);
		try {
			const { emitBatch } = installMockOmp();
			await mount(
				<>
					<RpcEventsProbe />
					<TurnStatusRow />
				</>,
			);
			const delayMs = 2 * 24 * 60 * 60 * 1000;
			await act(async () => {
				emitBatch([
					{
						type: "auto_retry_start",
						attempt: 1,
						maxAttempts: 3,
						delayMs,
						errorMessage: "Weekly quota exhausted",
					},
				]);
			});
			expect(document.body.textContent).toContain(formatClock(now + delayMs));
			expect(document.body.textContent).not.toContain("172800s");
			// The toast names the reason in plain words; the raw provider text stays on the status row.
			const toasts = useToastStore.getState().toasts;
			const notification = toasts.find(item => item.message.includes("Usage limit reached"));
			expect(notification?.expiresAt).toBeLessThan(now + 60_000);
			await act(async () => {
				clock.mockReturnValue(now + 60_000);
				useToastStore.getState().pruneExpired();
				clock.mockReturnValue(now + 61_000);
				useToastStore.getState().pruneExpired();
			});
			expect(useToastStore.getState().toasts.some(item => item.id === notification?.id)).toBe(false);
			expect(useSessionStore.getState().retryInfo?.delayMs).toBe(delayMs);
			expect(document.body.textContent).toContain("Weekly quota exhausted");
		} finally {
			clock.mockRestore();
		}
	});

	it("drives the compaction row state across the maintenance window", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);

		await act(async () => {
			emitBatch([{ type: "auto_compaction_start", reason: "overflow", action: "compact" }]);
		});
		expect(useSessionStore.getState().isCompacting).toBe(true);
		expect(useSessionStore.getState().compactionInfo).toMatchObject({ reason: "overflow", action: "compact" });

		await act(async () => {
			emitBatch([
				{ type: "auto_compaction_end", action: "compact", result: null, aborted: false, willRetry: false },
			]);
		});
		expect(useSessionStore.getState().isCompacting).toBe(false);
		expect(useSessionStore.getState().compactionInfo).toBeNull();
		// A pass that left no result is no measurement of how long a compaction takes.
		expect(useSessionStore.getState().compactionRuns).toEqual([]);
	});

	it("shows a Provider CLI's own compaction without reloading the transcript it left unchanged", async () => {
		const { omp, emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		await act(async () => {
			emitBatch([{ type: "auto_compaction_start", reason: "threshold", action: "compact" }]);
		});
		expect(useSessionStore.getState().isCompacting).toBe(true);
		const reads = omp.rpc.getTranscriptPage.mock.calls.length;
		await act(async () => {
			emitBatch([
				{
					type: "auto_compaction_end",
					action: "compact",
					result: { source: "backend" },
					aborted: false,
					willRetry: false,
					skipped: false,
					transcriptRewritten: false,
				},
			]);
		});
		expect(useSessionStore.getState().isCompacting).toBe(false);
		expect(useSessionStore.getState().compactionInfo).toBeNull();
		expect(omp.rpc.getTranscriptPage.mock.calls.length).toBe(reads);

		// One asked for on another device leaves it unchanged too.
		await act(async () => emitBatch([{ type: "manual_compaction_start", mode: "compact" }]));
		expect(useSessionStore.getState().compactionInfo).toMatchObject({ reason: "manual", action: "compact" });
		await act(async () =>
			emitBatch([
				{
					type: "manual_compaction_end",
					result: { source: "backend" },
					aborted: false,
					skipped: false,
					transcriptRewritten: false,
				},
			]),
		);
		expect(useSessionStore.getState().compactionInfo).toBeNull();
		expect(omp.rpc.getTranscriptPage.mock.calls.length).toBe(reads);
	});

	it("keeps how long a finished compaction took, measured from its start to its end", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		const clock = vi.spyOn(Date, "now").mockReturnValue(1_000_000);
		try {
			await act(async () => {
				emitBatch([{ type: "auto_compaction_start", reason: "threshold", action: "compact" }]);
			});
			clock.mockReturnValue(1_042_000);
			await act(async () => {
				emitBatch([
					{
						type: "auto_compaction_end",
						action: "compact",
						result: { summary: "Kept the active work." },
						aborted: false,
						willRetry: false,
					},
				]);
			});
		} finally {
			clock.mockRestore();
		}
		expect(useSessionStore.getState().compactionRuns).toEqual([
			{ action: "compact", startedAt: 1_000_000, endedAt: 1_042_000 },
		]);
	});

	it("shows a manual compaction another window or device asked for, and keeps its measured length", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		const clock = vi.spyOn(Date, "now").mockReturnValue(2_000_000);
		try {
			await act(async () => emitBatch([{ type: "manual_compaction_start" }]));
			expect(useSessionStore.getState().isCompacting).toBe(true);
			expect(useSessionStore.getState().compactionInfo).toMatchObject({ reason: "manual", action: "compact" });
			clock.mockReturnValue(2_030_000);
			await act(async () =>
				emitBatch([{ type: "manual_compaction_end", aborted: false, result: { summary: "Kept the work." } }]),
			);
		} finally {
			clock.mockRestore();
		}
		expect(useSessionStore.getState().isCompacting).toBe(false);
		expect(useSessionStore.getState().compactionInfo).toBeNull();
		expect(useSessionStore.getState().compactionRuns).toEqual([
			{ action: "compact", startedAt: 2_000_000, endedAt: 2_030_000 },
		]);
	});

	it("leaves a manual compaction this window started to its own request", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		const own = { reason: "manual" as const, action: "compact", startedAt: 5, local: true };
		await act(async () => useSessionStore.setState({ isCompacting: true, compactionInfo: own }));
		await act(async () => emitBatch([{ type: "manual_compaction_start" }]));
		await act(async () => emitBatch([{ type: "manual_compaction_end", aborted: false, skipped: true }]));
		expect(useSessionStore.getState().compactionInfo).toEqual({ ...own, ended: true });
		expect(useSessionStore.getState().isCompacting).toBe(true);
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("closes and measures a compaction that ends after its own request stopped waiting", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		const clock = vi.spyOn(Date, "now").mockReturnValue(1_000);
		try {
			await act(async () => {
				await runManualMaintenance("compact", async () => ({
					type: "response",
					command: "compact",
					success: false,
					code: "rpc_delivery_unknown",
					error: "RPC timeout (1020000ms): compact",
				}));
			});
			expect(useSessionStore.getState().isCompacting).toBe(true);
			clock.mockReturnValue(1_100_000);
			await act(async () =>
				emitBatch([
					{
						type: "manual_compaction_end",
						result: { source: "backend" },
						aborted: false,
						skipped: false,
						transcriptRewritten: false,
					},
				]),
			);
		} finally {
			clock.mockRestore();
		}
		expect(useSessionStore.getState()).toMatchObject({
			isCompacting: false,
			compactionInfo: null,
			compactionRuns: [{ action: "compact", startedAt: 1_000, endedAt: 1_100_000 }],
		});
	});

	it("keeps the marker through the user-prompt echo, clearing only on assistant message_end", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);

		// Wire order per agent-loop: turn_start → user echo (message_start/end)
		// → model wait → assistant stream → assistant message_end. Neither the
		// echo nor the assistant's empty-shell message_start may clear the row.
		await act(async () => {
			emitBatch([
				{ type: "agent_start", sessionId: "s1" },
				{ type: "turn_start" },
				{ type: "message_start", message: { role: "user", content: [], timestamp: Date.now() } },
				{ type: "message_end", message: { role: "user", content: [], timestamp: Date.now() } },
			]);
		});
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		await act(async () => {
			emitBatch([{ type: "message_start", message: assistantMessage }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();

		await act(async () => {
			emitBatch([{ type: "message_end", message: assistantMessage }]);
		});
		expect(useSessionStore.getState().awaitingModelSince).toBeNull();
	});

	it("arms the marker when attaching to an already-streaming session", async () => {
		const { omp } = installMockOmp();
		// Server reports a run already in flight at attach time — agent_start
		// was missed, so hydration must re-arm the status row (TUI guest-attach
		// parity).
		omp.rpc.getState.mockImplementation(async () =>
			success({
				sessionId: "s1",
				sessionName: null,
				sessionFile: null,
				cwd: "/tmp",
				isStreaming: true,
				isCompacting: false,
				contextUsage: null,
				messageCount: 3,
				queuedMessageCount: 0,
				todoPhases: [],
			}),
		);
		await mount(<RpcEventsProbe />);
		await flush();
		expect(useSessionStore.getState().isStreaming).toBe(true);
		expect(useSessionStore.getState().awaitingModelSince).not.toBeNull();
	});
});

describe("useRpcEvents ready sync on a CLI tab", () => {
	/** What a Claude Code / Codex / Antigravity lane answers; an older paired host left `todoPhases` out. */
	const cliState = (todoPhases: { todoPhases?: TodoPhase[] }) => ({
		sessionId: "claude:tab-1",
		sessionFile: null,
		cwd: "/tmp",
		backend: { kind: "provider_cli", provider: "claude_code" },
		isStreaming: false,
		isCompacting: false,
		fastModeEnabled: false,
		fastModeActive: false,
		messageCount: 2,
		queuedMessageCount: 0,
		...todoPhases,
	});

	it.each([
		["with an empty list", { todoPhases: [] }],
		["without the field", {}],
	])("clears a stale stream and reads approval and the queue %s", async (_case, phases) => {
		const { omp } = installMockOmp();
		omp.rpc.getState.mockImplementation(async () => success(cliState(phases)));
		useMessagesStore.setState({ streamingMessage: assistantMessage, streamingText: "left over" });
		const approvalReads = () =>
			omp.rpc.getSettings.mock.calls.filter(([paths]) => paths?.includes("tools.approvalMode")).length;
		await mount(<RpcEventsProbe />);
		await flush();
		expect(useMessagesStore.getState().streamingMessage).toBeNull();
		expect(useMessagesStore.getState().streamingText).toBe("");
		expect(omp.rpc.getQueue).toHaveBeenCalled();
		// One read from the snapshot's settings, one from the ready sync itself.
		expect(approvalReads()).toBeGreaterThanOrEqual(2);
		expect(omp.rpc.setSubagentSubscription).toHaveBeenCalledWith("progress");
		expect(useTodoStore.getState().phases).toEqual([]);
		expect(useSessionStore.getState().sessionId).toBe("claude:tab-1");
	});
});

describe("useRpcEvents todo lifecycle", () => {
	it("archives a todo tool result immediately without waiting for agent_end", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		await flush();
		const pending: TodoPhase[] = [{ name: "Build", tasks: [{ content: "scaffold", status: "pending" }] }];

		await act(async () => {
			emitBatch([
				{
					type: "tool_execution_end",
					toolCallId: "todo-1",
					toolName: "todo",
					result: {
						content: [{ type: "text", text: "Todo list updated" }],
						details: { op: "init", phases: pending, storage: "session" },
					},
					isError: false,
				},
			]);
		});

		const state = useTodoStore.getState();
		expect(state.phases[0]?.tasks[0]?.status).toBe("pending");
		expect(state.history).toHaveLength(1);
		expect(state.history[0]?.phases).toEqual(pending);
	});

	it("archives the wire turn timestamp instead of its later presentation-frame receipt", async () => {
		const { emitBatch } = installMockOmp();
		vi.spyOn(Date, "now").mockReturnValue(1791827442700);
		await mount(<RpcEventsProbe />);
		const message: AgentMessage = {
			role: "assistant",
			timestamp: 1791827438373,
			content: [{ type: "toolCall", id: "todo-source-clock", name: "todo", arguments: {} }],
		};
		const phases: TodoPhase[] = [{ name: "Work", tasks: [{ content: "Read", status: "in_progress" }] }];
		await act(async () =>
			emitBatch([
				{ type: "agent_start" },
				{ type: "message_start", message },
				{ type: "message_end", message },
				{
					type: "tool_execution_end",
					toolCallId: "todo-source-clock",
					toolName: "todo",
					result: { content: [{ type: "text", text: "Todos updated" }], details: { phases } },
					isError: false,
				},
			]),
		);
		expect(useTodoStore.getState().turnSourceKnown).toBe(true);
		expect(useTodoStore.getState().history[0]?.turnStartedAt).toBe(1791827438373);
		expect(useTodoStore.getState().history[0]?.duringTurn).toBe(true);
	});

	it("recovers a missed turn boundary from the authoritative transcript on mid-run hydration", async () => {
		const { omp } = installMockOmp();
		vi.spyOn(Date, "now").mockReturnValue(1791827442700);
		omp.rpc.getState.mockResolvedValue(
			success({
				sessionId: "s1",
				sessionName: null,
				sessionFile: null,
				cwd: "/tmp",
				isStreaming: true,
				isCompacting: false,
				contextUsage: null,
				messageCount: 3,
				queuedMessageCount: 0,
				todoPhases: [],
			}),
		);
		omp.rpc.getTranscriptPage.mockResolvedValue(
			success({
				messages: [
					{ role: "user", entryId: "earlier-user", timestamp: 1791827421351, content: "Edit notes.txt" },
					{ role: "user", entryId: "todo-user", timestamp: 1791827436493, content: "Use your todo tool" },
					{
						role: "assistant",
						entryId: "todo-call",
						timestamp: 1791827438373,
						content: [{ type: "toolCall", id: "todo-call", name: "todo", arguments: {} }],
					},
				],
				totalMessages: 3,
			}),
		);
		await mount(<RpcEventsProbe />);
		await act(async () => hydrateSession());
		expect(useTodoStore.getState().turnStartedAt).toBe(1791827438373);
		expect(useTodoStore.getState().turnSourceKnown).toBe(true);
		useTodoStore.getState().setPhases([{ name: "Work", tasks: [{ content: "Read", status: "in_progress" }] }]);
		expect(useTodoStore.getState().history[0]?.turnStartedAt).toBe(1791827438373);
		// A subsequent refresh must not backdate a source-known run into older input.
		omp.rpc.getTranscriptPage.mockResolvedValue(
			success({
				messages: [{ role: "user", entryId: "earlier-user", timestamp: 1791827421351, content: "Edit notes.txt" }],
				totalMessages: 1,
			}),
		);
		await act(async () => hydrateSession());
		expect(useTodoStore.getState().turnStartedAt).toBe(1791827438373);
	});

	it("keeps one completed snapshot when automatic cleanup clears the live todos", async () => {
		const { emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		useTodoStore.getState().reset();
		const pending: TodoPhase[] = [{ name: "Build", tasks: [{ content: "scaffold", status: "pending" }] }];
		const completed: TodoPhase[] = [{ name: "Build", tasks: [{ content: "scaffold", status: "completed" }] }];
		useTodoStore.getState().setPhases(pending);
		useTodoStore.getState().showReminder(completed[0]!.tasks);
		useTodoStore.getState().setPhases(completed);

		await act(async () => {
			emitBatch([{ type: "todo_auto_clear" }]);
		});

		const state = useTodoStore.getState();
		expect(state.phases).toEqual([]);
		expect(state.reminderVisible).toBe(false);
		expect(state.reminderTodos).toEqual([]);
		expect(state.history).toHaveLength(1);
		expect(state.history[0]?.phases[0]?.tasks[0]?.status).toBe("completed");
	});

	function todoResult(toolCallId: string, phases: TodoPhase[]): AgentSessionEvent {
		return {
			type: "tool_execution_end",
			toolCallId,
			toolName: "todo",
			result: { content: [{ type: "text", text: "Todo list updated" }], details: { op: "update", phases } },
			isError: false,
		};
	}

	it("keeps a finished list through its turn and hides it once the turn ends", async () => {
		const { omp, emitBatch } = installMockOmp();
		const open: TodoPhase[] = [{ name: "Build", tasks: [{ content: "scaffold", status: "in_progress" }] }];
		const done: TodoPhase[] = [
			{
				name: "Build",
				tasks: [
					{ content: "scaffold", status: "completed" },
					{ content: "dropped", status: "abandoned" },
				],
			},
		];
		// The server keeps reporting the finished list: every agent_end re-pulls it.
		let server = { isStreaming: false, todoPhases: [] as TodoPhase[] };
		omp.rpc.getState.mockImplementation(async () => settledState(server));
		await mount(<RpcEventsProbe />);
		await flush();
		const visible = () => selectTodoCardVisible(useTodoStore.getState());

		server = { isStreaming: true, todoPhases: open };
		await act(async () => emitBatch([{ type: "agent_start" }, todoResult("todo-1", open)]));
		await flush();
		expect(visible()).toBe(true);

		server = { isStreaming: true, todoPhases: done };
		await act(async () => emitBatch([todoResult("todo-2", done)]));
		await flush();
		// The turn that finished the list is still running — the card stays.
		expect(visible()).toBe(true);

		server = { isStreaming: false, todoPhases: done };
		await act(async () => emitBatch([{ type: "agent_end" }]));
		await flush();
		expect(visible()).toBe(false);
		// Only the live card goes away; the transcript snapshot keeps the finished list.
		expect(useTodoStore.getState().history.at(-1)?.phases).toEqual(done);

		// A later turn that starts with the finished list does not bring it back…
		server = { isStreaming: true, todoPhases: done };
		await act(async () => emitBatch([{ type: "agent_start" }]));
		await flush();
		expect(visible()).toBe(false);

		// …but a todo update with open work does.
		const next: TodoPhase[] = [{ name: "Ship", tasks: [{ content: "release", status: "pending" }] }];
		server = { isStreaming: true, todoPhases: next };
		await act(async () => emitBatch([todoResult("todo-3", next)]));
		expect(visible()).toBe(true);
	});

	it("follows the session's reading of a list behind the work, and a todo call clears it", async () => {
		const { omp, emitBatch } = installMockOmp();
		const open: TodoPhase[] = [{ name: "Build", tasks: [{ content: "scaffold", status: "in_progress" }] }];
		const changedAt = Date.now() - 12 * 60_000;
		const following = { changedAt, stale: null, received: [], receivedCount: 0 };
		omp.rpc.getState.mockImplementation(async () =>
			settledState({ isStreaming: true, todoPhases: open, todoDrift: following }),
		);
		await mount(<RpcEventsProbe />);
		await flush();
		// What get_state reported: the list last changed twelve minutes ago and still follows the work.
		expect(useTodoStore.getState().drift).toEqual(following);

		// A steer got no row and the agent worked on: the bridge says so after that tool call, with the steer's line.
		const behind = {
			changedAt,
			stale: "instruction" as const,
			received: [{ at: changedAt + 60_000, text: "Also wire the footer" }],
			receivedCount: 1,
		};
		await act(async () => emitBatch([{ type: "todo_drift", state: behind }]));
		expect(useTodoStore.getState().drift).toEqual(behind);

		// The agent adds the row: the list is current again at once, before the bridge's next frame.
		const before = Date.now();
		const next: TodoPhase[] = [
			{
				name: "Build",
				tasks: [
					{ content: "scaffold", status: "in_progress" },
					{ content: "the steer's row", status: "pending" },
				],
			},
		];
		await act(async () => emitBatch([todoResult("todo-steer", next)]));
		expect(useTodoStore.getState().drift).toEqual({
			changedAt: expect.any(Number),
			stale: null,
			received: [],
			receivedCount: 0,
		});
		expect(useTodoStore.getState().drift?.changedAt).toBeGreaterThanOrEqual(before);
	});

	it("does not resurface a finished list restored from session history", async () => {
		const { omp } = installMockOmp();
		const done: TodoPhase[] = [{ name: "Build", tasks: [{ content: "scaffold", status: "completed" }] }];
		omp.rpc.getState.mockImplementation(async () => settledState({ todoPhases: done }));
		await mount(<RpcEventsProbe />);
		await flush();

		expect(useTodoStore.getState().phases[0]?.tasks[0]?.status).toBe("completed");
		expect(selectTodoCardVisible(useTodoStore.getState())).toBe(false);
	});

	it("restores a list with open work as a visible card", async () => {
		const { omp } = installMockOmp();
		const open: TodoPhase[] = [
			{
				name: "Build",
				tasks: [
					{ content: "scaffold", status: "completed" },
					{ content: "wire", status: "blocked" },
				],
			},
		];
		omp.rpc.getState.mockImplementation(async () => settledState({ todoPhases: open }));
		await mount(<RpcEventsProbe />);
		await flush();

		expect(selectTodoCardVisible(useTodoStore.getState())).toBe(true);
	});
});

describe("useRpcEvents non-transcript frames", () => {
	it("surfaces text-mode slash-command output as a local custom message", async () => {
		const { emitCommandOutput } = installMockOmp();
		await mount(<RpcEventsProbe />);

		await act(async () => {
			emitCommandOutput({ type: "command_output", text: "Enabled models: gpt-5.6" });
		});

		expect(useMessagesStore.getState().messages).toContainEqual(
			expect.objectContaining({
				role: "custom",
				customType: "command",
				content: [{ type: "text", text: "Enabled models: gpt-5.6" }],
			}),
		);
	});

	it("follows the automatic title a session_info_update carries beside a title the person set", async () => {
		const { emitSessionInfo } = installMockOmp();
		await mount(<RpcEventsProbe />);

		await act(async () => {
			emitSessionInfo({ type: "session_info_update", title: "Release prep", autoTitle: "Fix login bug" });
		});
		expect(useSessionStore.getState()).toMatchObject({ sessionName: "Release prep", autoTitle: "Fix login bug" });

		await act(async () => {
			emitSessionInfo({ type: "session_info_update", title: "Release prep (2)" });
		});
		expect(useSessionStore.getState()).toMatchObject({ sessionName: "Release prep (2)", autoTitle: "Fix login bug" });

		await act(async () => {
			emitSessionInfo({ type: "session_info_update", autoTitle: null });
		});
		expect(useSessionStore.getState().autoTitle).toBeNull();
	});

	it("drops the old session's automatic title when a session_info_update names another session", async () => {
		const { emitSessionInfo } = installMockOmp();
		await mount(<RpcEventsProbe />);
		await act(async () => {
			emitSessionInfo({ type: "session_info_update", sessionId: "A", title: "A", autoTitle: "Fix login bug" });
		});
		await act(async () => {
			emitSessionInfo({ type: "session_info_update", sessionId: "B", title: "B" });
		});
		expect(useSessionStore.getState()).toMatchObject({ sessionId: "B", sessionName: "B", autoTitle: null });
	});

	it("surfaces a deferred authentication refusal before the agent ran", async () => {
		const { emitPromptResult } = installMockOmp();
		await mount(<RpcEventsProbe />);
		await act(async () =>
			emitPromptResult({
				type: "prompt_result",
				id: "prompt",
				agentInvoked: false,
				status: "error",
				error: { message: "No API key found for openai.", retryable: false },
			}),
		);
		expect(useToastStore.getState().toasts).toContainEqual(expect.objectContaining({ title: "Sign-in needed" }));
	});

	it("rehydrates when a deferred prompt result reports a local-only extension command", async () => {
		const { omp, emitPromptResult } = installMockOmp();
		await mount(<RpcEventsProbe />);
		const stateCallsBefore = omp.rpc.getState.mock.calls.length;
		const transcriptCallsBefore = omp.rpc.getTranscriptPage.mock.calls.length;

		await act(async () => {
			emitPromptResult({ type: "prompt_result", id: "extension-command", agentInvoked: false });
			await Promise.resolve();
		});
		await flush();

		expect(omp.rpc.getState.mock.calls.length).toBeGreaterThan(stateCallsBefore);
		expect(omp.rpc.getTranscriptPage.mock.calls.length).toBeGreaterThan(transcriptCallsBefore);
	});

	it("applies a model catalog completion frame without reopening the picker", async () => {
		const { emitModelCatalogUpdate } = installMockOmp();
		await mount(<RpcEventsProbe />);
		useModelStore.setState({ catalogRefreshPending: true, catalogGeneration: 1, availableModels: [] });

		await act(async () => {
			emitModelCatalogUpdate({
				type: "model_catalog_update",
				models: [{ provider: "custom", id: "new-model" }],
				providers: [],
				discoveryStates: [
					{ provider: "custom", status: "ok", optional: false, stale: false, models: ["new-model"] },
				],
				refreshPending: false,
				generation: 2,
			});
		});

		expect(useModelStore.getState()).toMatchObject({
			availableModels: [{ provider: "custom", id: "new-model" }],
			catalogRefreshPending: false,
			catalogGeneration: 2,
		});
	});

	it("keeps the outgoing tab's frames out of the selected tab while the route catches up", async () => {
		const { omp, emitCommandOutput } = installMockOmp();
		await mount(<RpcEventsProbe />);
		useTabsStore.setState({
			tabs: [
				{ kind: "agent", id: "t0", cwd: "/alpha", status: "ready", unreadDone: false },
				{ kind: "agent", id: "t1", cwd: "/beta", status: "ready", unreadDone: false },
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		ensureTabRuntime("t0");
		const route = Promise.withResolvers<boolean>();
		omp.tabs.setActive.mockReturnValueOnce(route.promise);

		const switching = useTabsStore.getState().switchTab("t1");
		await act(async () => {
			emitCommandOutput({ type: "command_output", text: "belongs to t0" }, "t0");
		});
		expect(useMessagesStore.getState().messages).toEqual([]);

		route.resolve(true);
		await act(async () => switching);
		await act(async () => {
			emitCommandOutput({ type: "command_output", text: "belongs to t1" }, "t1");
		});

		expect(useMessagesStore.getState().messages).toContainEqual(
			expect.objectContaining({ content: [{ type: "text", text: "belongs to t1" }] }),
		);
	});
});

describe("useRpcEvents mode-state sync", () => {
	it("keeps a live goal update when an older hydration reply arrives later", async () => {
		const { omp, emitBatch } = installMockOmp();
		await mount(<RpcEventsProbe />);
		await flush();
		const goal = Promise.withResolvers<RpcResponse>();
		omp.rpc.getGoal.mockReturnValueOnce(goal.promise);
		const hydration = hydrateSession();
		await act(async () =>
			emitBatch([{ type: "goal_updated", goal: { objective: "new objective", status: "active" } }]),
		);
		goal.resolve(success({ enabled: false }));
		await act(async () => hydration);
		expect(useSessionStore.getState().goal?.objective).toBe("new objective");
	});

	it("refreshes only the paired host tab on an approval change without writing back", async () => {
		const { emitConfig, commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("local");
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				{ kind: "agent", id: "paired", device: "host", cwd: "/remote", status: "ready", unreadDone: false },
			],
		}));
		ensureTabRuntime("paired");
		const paired = sessionRuntimeStore<SettingsStore>("paired", "settings")!;
		const local = sessionRuntimeStore<SettingsStore>("local", "settings")!;
		await mount(<RpcEventsProbe />);
		await flush();
		expect(local.getState().approvalMode).toBe("yolo");
		expect(paired.getState().approvalMode).toBe("yolo");
		const original = commandForTab.getMockImplementation()!;
		let mode = "write";
		commandForTab.mockClear().mockImplementation((tabId, command) =>
			command.type === "get_settings" && tabId === "paired"
				? Promise.resolve(
						success({
							values: { "tools.approvalMode": mode },
							provenance: { "tools.approvalMode": { layers: [] } },
						}),
					)
				: original(tabId, command),
		);
		await act(async () => emitConfig({ type: "config_update" }, "paired"));
		expect(paired.getState().approvalMode).toBe("write");
		expect(local.getState().approvalMode).toBe("yolo");
		mode = "yolo";
		await act(async () => emitConfig({ type: "config_update" }, "paired"));
		expect(paired.getState().approvalMode).toBe("yolo");
		expect(commandForTab.mock.calls.some(([, cmd]) => cmd.type === "set_setting")).toBe(false);
	});

	it("hydrates project-scoped display settings into the active tab", async () => {
		const { omp } = installMockOmp();
		omp.rpc.getSettings.mockImplementation(async () =>
			success({
				values: {
					"display.showTokenUsage": false,
					"tools.approvalMode": "always-ask",
				},
			}),
		);
		await mount(<RpcEventsProbe />);
		await flush();

		expect(useSettingsStore.getState().showTokenUsage).toBe(false);
		expect(useSettingsStore.getState().approvalMode).toBe("always-ask");
	});
});

describe("retryPending reset on tab switch", () => {
	it("clears the auto-retry gate so the restored tab's failed turns still toast", async () => {
		const { emitBatch } = installMockOmp();
		useTabsStore.setState({
			tabs: [
				{ kind: "agent", id: "t0", cwd: "/alpha", status: "ready", unreadDone: false },
				{ kind: "agent", id: "t1", cwd: "/beta", status: "ready", unreadDone: false },
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		useToastStore.setState({ toasts: [] });
		await mount(<RpcEventsProbe />);

		// Arm the retry gate on the outgoing tab: while it is set, agent_end
		// error toasts are suppressed as mid-saga noise.
		await act(async () => {
			emitBatch([
				{ type: "agent_start", sessionId: "s1" },
				{ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 5000, errorMessage: "boom" },
			]);
		});

		// The switch parks t0 and restores t1 — restoreBundle resets the gate,
		// which is module-level and would otherwise leak across tabs.
		await act(async () => {
			await useTabsStore.getState().switchTab("t1");
		});

		await act(async () => {
			emitBatch([
				{
					type: "agent_end",
					messages: [{ role: "assistant", content: [], timestamp: 1, stopReason: "error", errorMessage: "kaput" }],
				},
			]);
		});

		// The restored tab's failure surfaces; the leaked gate would have eaten it.
		expect(useToastStore.getState().toasts.some(toast => toast.title === "Response failed")).toBe(true);

		useTabsStore.getState().reset();
		useToastStore.setState({ toasts: [] });
	});
});

describe("TurnStatusRow", () => {
	// Each case states its times against one frozen instant: a mount that took a second under load read "in 8s".
	beforeEach(() => {
		vi.spyOn(Date, "now").mockReturnValue(Date.UTC(2026, 10, 2, 12));
	});

	it("a normal wait shows no label, interrupt hint or recovery buttons", async () => {
		useSessionStore.setState({ awaitingModelSince: Date.now() - 5000 });
		await mount(<TurnStatusRow />);
		expect(document.querySelector("kbd")).toBeNull();
		expect(document.body.textContent).not.toContain("5s");
		expect(document.body.textContent).not.toContain("Change model");
	});

	it("renders the retry countdown with the failure detail", async () => {
		useSessionStore.setState({
			retryInfo: {
				attempt: 2,
				maxAttempts: 5,
				delayMs: 9000,
				errorMessage: "stream stalled",
				startedAt: Date.now(),
			},
		});
		await mount(<TurnStatusRow />);
		expect(document.body.textContent).toContain("Retrying (2/5) in 9s…");
		expect(document.body.textContent).toContain("stream stalled");
	});

	it("renders the in-flight retry once the delay elapses", async () => {
		useSessionStore.setState({
			retryInfo: {
				attempt: 2,
				maxAttempts: 5,
				delayMs: 9000,
				errorMessage: "stream stalled",
				startedAt: Date.now() - 10_000,
			},
		});
		await mount(<TurnStatusRow />);
		expect(document.body.textContent).toContain("Retrying (2/5)…");
		expect(document.body.textContent).not.toContain("in 9s");
	});

	it("renders the compaction row in plain words with its elapsed time", async () => {
		useSessionStore.setState({
			compactionInfo: { reason: "overflow", action: "handoff", startedAt: Date.now() - 65_000 },
		});
		await mount(<TurnStatusRow />);
		const row = document.querySelector("[data-compaction-status]");
		expect(row?.textContent).toContain(translate("chat.compaction.running.handoff"));
		expect(row?.querySelector("[data-compaction-elapsed]")?.textContent).toMatch(/1m [5-7]s/);
	});
});

describe("hydrateSession streaming reconcile (F-HYDRATE)", () => {
	it("retains completed subtask history when switching back to the same session", async () => {
		installMockOmp();
		await hydrateSession();
		useSubagentsStore.getState().applyFrame({
			type: "subagent_lifecycle",
			payload: { id: "finished", index: 1, agent: "scout", agentSource: "bundled", status: "completed" },
		});
		await hydrateSession();
		expect(useSubagentsStore.getState().subagents.get("finished")?.status).toBe("completed");
	});

	it("discards an older hydration when a newer session finishes first", async () => {
		const { omp } = installMockOmp();
		const oldState = Promise.withResolvers<RpcResponse>();
		const oldTranscript = Promise.withResolvers<RpcResponse>();
		const oldGoal = Promise.withResolvers<RpcResponse>();
		const oldMessage: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "old transcript" }],
			timestamp: 1,
		};
		const newMessage: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "new transcript" }],
			timestamp: 2,
		};
		omp.rpc.getState.mockReturnValueOnce(oldState.promise).mockResolvedValue(
			success({
				sessionId: "new-session",
				sessionName: "New",
				sessionFile: "/new.jsonl",
				cwd: "/new",
				isStreaming: false,
				isCompacting: false,
				contextUsage: null,
				messageCount: 1,
				queuedMessageCount: 0,
				todoPhases: [],
			}),
		);
		omp.rpc.getTranscriptPage
			.mockReturnValueOnce(oldTranscript.promise)
			.mockResolvedValue(success({ messages: [newMessage] }));
		omp.rpc.getGoal.mockReturnValueOnce(oldGoal.promise).mockResolvedValue(success({ enabled: false }));

		const olderHydration = hydrateSession();
		await hydrateSession();
		oldState.resolve(
			success({
				sessionId: "old-session",
				sessionName: "Old",
				sessionFile: "/old.jsonl",
				cwd: "/old",
				isStreaming: false,
				isCompacting: false,
				contextUsage: null,
				messageCount: 1,
				queuedMessageCount: 0,
				todoPhases: [],
			}),
		);
		oldTranscript.resolve(success({ messages: [oldMessage] }));
		oldGoal.resolve(success({ enabled: true, objective: "old goal", status: "active" }));
		await olderHydration;

		expect(useSessionStore.getState().sessionId).toBe("new-session");
		expect(useSessionStore.getState().goal).toBeNull();
		expect(useMessagesStore.getState().messages).toEqual([newMessage]);
	});

	it("paints the core transcript before slower subagent and secondary hydration settles", async () => {
		const { omp } = installMockOmp();
		const subagents = Promise.withResolvers<RpcResponse>();
		const goal = Promise.withResolvers<RpcResponse>();
		const hydrated: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "new session transcript" }],
			timestamp: 2,
		};
		omp.rpc.getTranscriptPage.mockResolvedValue(success({ messages: [hydrated] }));
		omp.rpc.getSubagents.mockReturnValue(subagents.promise);
		omp.rpc.getGoal.mockReturnValue(goal.promise);
		const transcriptPainted = Promise.withResolvers<void>();
		const unsubscribe = useMessagesStore.subscribe(state => {
			if (state.messages.length === 1 && state.messages[0] === hydrated) transcriptPainted.resolve();
		});

		let settled = false;
		const hydration = hydrateSession().then(() => {
			settled = true;
		});
		await transcriptPainted.promise;
		unsubscribe();
		expect(useMessagesStore.getState().messages).toEqual([hydrated]);

		expect(settled).toBe(false);
		subagents.resolve(success({ subagents: [] }));
		goal.resolve(success({ enabled: false }));
		await hydration;
	});

	it.each([
		["with an empty todo list", { todoPhases: [] }],
		["without the todo field (an older host)", {}],
	])("commits a CLI tab's hydration end to end %s", async (_case, phases) => {
		const { commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab("t-cli");
		const messages = sessionRuntimeStore<MessagesStore>("t-cli", "messages")!;
		messages.setState({ streamingMessage: assistantMessage, streamingText: "left over" });
		const reply: AgentMessage = { role: "assistant", content: [{ type: "text", text: "from codex" }], timestamp: 2 };
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type === "get_state")
				return success({
					sessionId: "s1",
					cwd: "/alpha",
					backend: { kind: "provider_cli", provider: "codex" },
					isStreaming: false,
					isCompacting: false,
					fastModeEnabled: false,
					fastModeActive: false,
					messageCount: 1,
					queuedMessageCount: 0,
					...phases,
				});
			if (command.type === "get_transcript_page") return success({ messages: [reply], totalMessages: 1 });
			return original(tabId, command);
		});

		await hydrateTabSession("t-cli");

		expect(messages.getState().messages).toEqual([reply]);
		expect(messages.getState().streamingMessage).toBeNull();
		expect(messages.getState().streamingText).toBe("");
		expect(session.getState().messageCount).toBe(1);
		expect(sessionRuntimeStore<TodoStore>("t-cli", "todo")?.getState().phases).toEqual([]);
		expect(commandForTab.mock.calls.some(([, command]) => command.type === "set_subagent_subscription")).toBe(true);
		expect(commandForTab.mock.calls.some(([, command]) => command.type === "get_queue")).toBe(true);
	});

	it("hydrates a tab transcript through paginated RPC pages", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-page");
		const hydrated: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "large-session reply" }],
			timestamp: 2,
		};
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type === "get_transcript_page") return success({ messages: [hydrated], totalMessages: 1 });
			if (command.type === "get_transcript") throw new Error("unbounded transcript RPC");
			return original(tabId, command);
		});

		await hydrateTabSession("t-page");

		expect(sessionRuntimeStore<MessagesStore>("t-page", "messages")?.getState().messages).toEqual([hydrated]);
		expect(commandForTab.mock.calls.some(call => call[1]?.type === "get_transcript_page")).toBe(true);
	});

	it.each(["echo", "short tail", "delivery", "commit"])(
		"keeps one attached prompt above its reply when a paired tail races the %s",
		async stage => {
			const { commandForTab } = installTabRoutedMockOmp();
			const tab = `picture-${stage}`;
			const session = seedReadyTab(tab);
			const store = sessionRuntimeStore<MessagesStore>(tab, "messages")!;
			const text = { type: "text", text: "[Image #1] 사용량 확인" } as const;
			const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
			const image = { type: "image", data: png, mimeType: "image/png" } as const;
			const prompt: AgentMessage = { role: "user", content: [text, image], timestamp: 1, entryId: "agy:e-1" };
			const answer: AgentMessage = { role: "assistant", content: "done", timestamp: 2, entryId: "agy:e-2" };
			// A host that declined read_image_blob left the address of the bytes in the page.
			const ref = "blob:sha256:6b7fa434f92a8b80aab02d9bf1a12e49ffcae424e4013a1c4f68b67e3d2bbcd0";
			const page = [{ ...prompt, content: [text, { type: "image", mimeType: image.mimeType, data: ref }] }, answer];
			const original = commandForTab.getMockImplementation()!;
			commandForTab.mockImplementation(async (tabId, command) =>
				command.type === "get_transcript_page"
					? success(
							stage === "short tail"
								? { messages: page, totalMessages: 3, startIndex: 1, prevCursor: "before-picture" }
								: { messages: page, totalMessages: 2 },
						)
					: original(tabId, command),
			);
			// A screenshot over the page budget leaves the previous turn just outside the tail.
			if (stage === "short tail")
				store.getState().appendMessage({ role: "assistant", content: "earlier", entryId: "previous" });
			store.getState().appendLiveMessage({
				role: "user",
				content: prompt.content,
				timestamp: 30_001,
				optimistic: true,
				optimisticAfterEntryId: store.getState().messages.at(-1)?.entryId ?? null,
			});
			const hydration = hydrateTabSession(tab);
			if (stage === "delivery" || stage === "commit") {
				store
					.getState()
					.applyEvents([
						{ type: "agent_start" },
						{ type: "message_start", message: prompt },
						{ type: "message_end", message: prompt },
						{ type: "message_end", message: answer },
					]);
				if (stage === "commit") store.getState().applyEvents([{ type: "agent_end", messages: [prompt, answer] }]);
				session.setState(state => ({ eventVersion: state.eventVersion + 1 }));
			}
			await hydration;
			const { messages, liveMessages } = store.getState();
			expect(transcriptRows(messages, liveMessages).map(row => row.role)).toEqual(["user", "assistant"]);
			const html = renderToStaticMarkup(
				<I18nProvider>
					<MessageBubble message={messages[0]} />
				</I18nProvider>,
			);
			expect(html).toContain(`src="data:image/png;base64,${png}"`);
			expect(html).not.toContain("data-image-unavailable");
			expect(messages[1]).toEqual(answer);
		},
	);

	it.each(["echo", "delivery", "viewer", "commit during read"])(
		"keeps the previous turn above a one-prompt tail while the agent thinks (%s)",
		async stage => {
			const { commandForTab } = installTabRoutedMockOmp();
			const tab = `clipped-${stage}`;
			seedReadyTab(tab);
			const store = sessionRuntimeStore<MessagesStore>(tab, "messages")!;
			const previous: AgentMessage[] = [
				{ role: "user", content: "previous question", entryId: "s1:e-3" },
				{ role: "assistant", content: "previous answer", entryId: "s1:e-4" },
			];
			const prompt: AgentMessage = { role: "user", content: "when will it finish?", entryId: "s1:e-5" };
			const waiting = stage === "commit during read";
			store.setState({ messages: waiting ? [] : previous, historyRead: true, prevCursor: "before-question" });
			if (stage === "echo" || stage === "delivery")
				store.getState().appendLiveMessage({
					role: "user",
					content: prompt.content,
					optimistic: true,
					optimisticAfterEntryId: previous.at(-1)?.entryId,
				});
			store.getState().applyEvents([{ type: "agent_start" }, { type: "turn_start" }]);
			if (stage === "delivery" || stage === "viewer")
				store.getState().applyEvents([{ type: "message_end", message: prompt }]);
			const original = commandForTab.getMockImplementation()!;
			commandForTab.mockImplementation(async (tabId, command) => {
				if (command.type === "get_state") return success({ sessionId: "s1", isStreaming: true, messageCount: 5 });
				// A large previous turn exhausts the native page budget just above the prompt.
				if (command.type === "get_transcript_page")
					return success({
						messages: [prompt],
						totalMessages: 5,
						startIndex: 4,
						prevCursor: "before-prompt",
						previousEntryId: "s1:e-4",
					});
				return original(tabId, command);
			});

			const hydration = hydrateTabSession(tab);
			// A viewer can receive the previous turn's end before the new prompt's live echo.
			if (waiting) store.getState().applyEvents([{ type: "agent_end", messages: previous }]);
			await hydration;

			const { messages, liveMessages, prevCursor } = store.getState();
			expect(transcriptRows(messages, liveMessages)).toEqual([...previous, prompt]);
			expect(prevCursor).toBe("before-question");
			expect(commandForTab.mock.calls.filter(([, command]) => command.type === "get_transcript_page")).toHaveLength(
				1,
			);
		},
	);

	it.each(["gap", "seed"])("does not join a one-prompt page across a %s", async stage => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-gap");
		const store = sessionRuntimeStore<MessagesStore>("t-gap", "messages")!;
		store.setState({
			messages: [{ role: "assistant", entryId: "old", content: "earlier" }],
			historyRead: stage !== "seed",
		});
		const prompt: AgentMessage = { role: "user", content: "next", entryId: "new" };
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) =>
			command.type === "get_transcript_page"
				? success({
						messages: [prompt],
						totalMessages: 4,
						startIndex: 3,
						prevCursor: "before-new",
						previousEntryId: stage === "gap" ? "missing" : "old",
					})
				: original(tabId, command),
		);
		await hydrateTabSession("t-gap");
		expect(store.getState().messages).toEqual([prompt]);
		expect(store.getState().prevCursor).toBe("before-new");
	});

	it("retains loaded older history and its cursor when a tail-only rehydrate reconciles live ids", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-retained");
		const older: AgentMessage = { role: "user", content: "older", timestamp: 1, entryId: "older" };
		const tail: AgentMessage = { role: "user", content: "tail", timestamp: 2, entryId: "tail" };
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) =>
			command.type === "get_transcript_page"
				? success({ messages: [tail], totalMessages: 2, prevCursor: "tail-cursor" })
				: original(tabId, command),
		);
		await hydrateTabSession("t-retained");
		const messages = sessionRuntimeStore<MessagesStore>("t-retained", "messages")!;
		messages.getState().prependPage({ messages: [older], totalMessages: 2 });
		await hydrateTabSession("t-retained");
		expect(messages.getState().messages.map(message => message.entryId)).toEqual(["older", "tail"]);
		expect(messages.getState().prevCursor).toBeUndefined();
	});

	it("refreshes a stale live-commit cursor without losing already loaded messages", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-stale");
		const older: AgentMessage = { role: "user", content: "older", timestamp: 1, entryId: "older" };
		const tail: AgentMessage = { role: "user", content: "tail", timestamp: 2, entryId: "tail" };
		const live: AgentMessage = { role: "assistant", content: "live", timestamp: 3, entryId: "live" };
		const messages = sessionRuntimeStore<MessagesStore>("t-stale", "messages")!;
		messages.setState({ messages: [tail], prevCursor: "stale" });
		messages.getState().applyEvents([{ type: "agent_end", messages: [live] }]);
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			if (command.cursor === "stale")
				return { type: "response", command: command.type, success: false, error: "stale", code: "stale_cursor" };
			if (command.fromEnd) return success({ messages: [tail, live], totalMessages: 3, prevCursor: "fresh" });
			return success({ messages: [older], totalMessages: 3 });
		});
		expect(await loadOlderTranscript("t-stale")).toBe(true);
		expect(messages.getState().messages.map(message => message.entryId)).toEqual(["older", "tail", "live"]);
		expect(messages.getState().prevCursor).toBeUndefined();
		expect(messages.getState().pageError).toBeNull();
	});

	it("keeps the older rows that share a refreshed page with the old leading entry", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-shift");
		const row = (id: string, timestamp: number): AgentMessage => ({
			role: "user",
			content: id,
			timestamp,
			entryId: id,
		});
		const messages = sessionRuntimeStore<MessagesStore>("t-shift", "messages")!;
		messages.setState({ messages: [row("c", 3), row("d", 4)], prevCursor: "stale" });
		messages.getState().applyEvents([{ type: "agent_end", messages: [row("e", 5)] }]);
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			if (command.cursor === "stale")
				return { type: "response", command: command.type, success: false, error: "stale", code: "stale_cursor" };
			// The live commit shifted the boundaries: "c" now sits mid-page, after "b".
			if (command.fromEnd)
				return success({ messages: [row("d", 4), row("e", 5)], totalMessages: 5, prevCursor: "p1" });
			if (command.cursor === "p1")
				return success({ messages: [row("b", 2), row("c", 3)], totalMessages: 5, prevCursor: "p0" });
			return success({ messages: [row("a", 1)], totalMessages: 5 });
		});
		expect(await loadOlderTranscript("t-shift")).toBe(true);
		expect(messages.getState().messages.map(message => message.entryId)).toEqual(["b", "c", "d", "e"]);
		expect(messages.getState().prevCursor).toBe("p0");
		expect(await loadOlderTranscript("t-shift")).toBe(true);
		expect(messages.getState().messages.map(message => message.entryId)).toEqual(["a", "b", "c", "d", "e"]);
	});

	it("keeps a replaced turn above the prompt that replaced it when its commit lands while a tail read waits", async () => {
		// The owner's Antigravity bot chat (15 Dec 2026): a screenshot sent while the bot ran a tool replaced that turn,
		// and the stopped turn showed under the new prompt and its answer. The tail read that was in flight answered after
		// the stopped turn's commit, and the new prompt's picture filled the page budget, so the page began at it.
		const { commandForTab } = installTabRoutedMockOmp();
		const session = seedReadyTab("t-replaced");
		const image = (data: string) => [{ type: "image" as const, data, mimeType: "image/png" }];
		const earlier: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "earlier" }],
			stopReason: "stop",
			timestamp: 1_000,
			entryId: "agy:e-1",
		};
		const first: AgentMessage = { role: "user", content: image("Zmlyc3Q="), timestamp: 11_000, entryId: "agy:e-2" };
		const call: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id: "call-1", name: "momo_item", arguments: {} }],
			stopReason: "toolUse",
			timestamp: 12_000,
			entryId: "agy:e-3",
		};
		const result: AgentMessage = {
			role: "toolResult",
			toolCallId: "call-1",
			toolName: "momo_item",
			content: [{ type: "text", text: "Added item" }],
			timestamp: 13_000,
			entryId: "agy:e-4",
		};
		const next: AgentMessage = { role: "user", content: image("bmV4dA=="), timestamp: 43_000, entryId: "agy:e-5" };
		const stopped: AgentMessage = {
			role: "assistant",
			content: [],
			stopReason: "aborted",
			errorMessage: "Request was aborted",
			timestamp: 13_001,
			entryId: "agy:e-6",
		};
		const answer: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "answer" }],
			stopReason: "stop",
			timestamp: 44_000,
			entryId: "agy:e-7",
		};
		const messages = sessionRuntimeStore<MessagesStore>("t-replaced", "messages")!;
		messages.setState({ messages: [earlier], prevCursor: "before-earlier", historyRead: true });
		const apply = (...events: AgentSessionEvent[]) => {
			messages.getState().applyEvents(events);
			session.setState(state => ({ eventVersion: state.eventVersion + 1 }));
		};
		apply(
			{ type: "agent_start" },
			{ type: "message_end", message: first },
			{ type: "message_end", message: call },
			{ type: "message_end", message: result },
		);
		const tail = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) =>
			command.type === "get_transcript_page" ? tail.promise : original(tabId, command),
		);
		const hydration = hydrateTabSession("t-replaced");
		// The new prompt replaces the running turn: the host ends that turn, then starts the next with the prompt.
		apply(
			{ type: "message_start", message: stopped },
			{ type: "message_end", message: stopped },
			{ type: "turn_end" },
			{ type: "agent_end", messages: [first, call, result, stopped] },
			{ type: "agent_start" },
			{ type: "message_start", message: next },
			{ type: "message_end", message: next },
		);
		tail.resolve(success({ messages: [next], totalMessages: 6, startIndex: 5, prevCursor: "before-next" }));
		await hydration;
		apply({ type: "message_end", message: answer }, { type: "agent_end", messages: [next, answer] });
		const { messages: committed, liveMessages } = messages.getState();
		expect(transcriptRows(committed, liveMessages).map(message => message.entryId)).toEqual([
			"agy:e-1",
			"agy:e-2",
			"agy:e-3",
			"agy:e-4",
			"agy:e-6",
			"agy:e-5",
			"agy:e-7",
		]);
		// The rows above the page stay loaded, so the older read goes on from the first of them.
		expect(messages.getState().prevCursor).toBe("before-earlier");
	});

	it("a failed older page says so and keeps its cursor, so Retry loads it", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-fail");
		const row = (id: string, timestamp: number): AgentMessage => ({
			role: "user",
			content: id,
			timestamp,
			entryId: id,
		});
		const messages = sessionRuntimeStore<MessagesStore>("t-fail", "messages")!;
		messages.setState({ messages: [row("b", 2)], prevCursor: "p0" });
		const original = commandForTab.getMockImplementation()!;
		let fail = true;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			if (fail) return { type: "response", command: command.type, success: false, error: "disk read failed" };
			return success({ messages: [row("a", 1)], totalMessages: 2 });
		});
		expect(await loadOlderTranscript("t-fail")).toBe(false);
		expect(messages.getState()).toMatchObject({
			pageError: "disk read failed",
			isLoadingPage: false,
			prevCursor: "p0",
		});
		fail = false;
		expect(await loadOlderTranscript("t-fail")).toBe(true);
		expect(messages.getState().pageError).toBeNull();
		expect(messages.getState().messages.map(message => message.entryId)).toEqual(["a", "b"]);
	});

	it("re-reads only the tail if a live commit changes the initial paging snapshot", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-tail-race");
		const message: AgentMessage = { role: "assistant", content: "settled tail", timestamp: 1, entryId: "settled" };
		const original = commandForTab.getMockImplementation()!;
		let pages = 0;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			expect(command.fromEnd).toBe(true);
			if (pages++ === 0)
				return { type: "response", command: command.type, success: false, error: "stale", code: "stale_cursor" };
			return success({ messages: [message], totalMessages: 1 });
		});
		await hydrateTabSession("t-tail-race");
		expect(pages).toBe(2);
		expect(sessionRuntimeStore<MessagesStore>("t-tail-race", "messages")?.getState().messages).toEqual([message]);
	});

	it("asks for the tail only if the transcript changed since the rows the tab holds", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-unchanged");
		const row = (id: string, timestamp: number): AgentMessage => ({
			role: "user",
			content: id,
			timestamp,
			entryId: id,
		});
		const messages = sessionRuntimeStore<MessagesStore>("t-unchanged", "messages")!;
		let version = "v1";
		let rows = [row("a", 1), row("b", 2)];
		const asked: Array<string | undefined> = [];
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			asked.push(command.ifVersion);
			if (command.ifVersion === version)
				return success({ messages: [], totalMessages: rows.length, version, unchanged: true });
			return success({ messages: rows, totalMessages: rows.length, version });
		});
		await hydrateTabSession("t-unchanged");
		const shown = messages.getState().messages;
		expect(shown.map(message => message.entryId)).toEqual(["a", "b"]);
		expect(messages.getState().tailVersion).toBe("v1");
		// A tab switch back to an idle session: nothing to apply, the rows stay the same objects.
		await hydrateTabSession("t-unchanged");
		expect(messages.getState().messages).toBe(shown);
		version = "v2";
		rows = [...rows, row("c", 3)];
		await hydrateTabSession("t-unchanged");
		expect(messages.getState().messages.map(message => message.entryId)).toEqual(["a", "b", "c"]);
		expect(messages.getState().tailVersion).toBe("v2");
		expect(asked).toEqual([undefined, "v1", "v1"]);
	});

	it("a failed first transcript read says so instead of an empty session, and hydrating again clears it", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-first-fail");
		const original = commandForTab.getMockImplementation()!;
		let fail = true;
		const message: AgentMessage = { role: "assistant", content: "on the host", timestamp: 1, entryId: "h1" };
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			if (fail) throw new Error("tab.command timed out after 13000 ms");
			return success({ messages: [message], totalMessages: 1 });
		});
		const messages = sessionRuntimeStore<MessagesStore>("t-first-fail", "messages")!;
		await hydrateTabSession("t-first-fail");
		expect(messages.getState()).toMatchObject({
			messages: [],
			pageError: "tab.command timed out after 13000 ms",
			historyRead: false,
		});
		fail = false;
		await hydrateTabSession("t-first-fail");
		expect(messages.getState()).toMatchObject({ messages: [message], pageError: null, historyRead: true });
	});

	it("knows a conversation is empty only once its transcript was read (#996)", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-empty");
		const original = commandForTab.getMockImplementation()!;
		const page = Promise.withResolvers<void>();
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			await page.promise;
			return success({ messages: [], totalMessages: 0 });
		});
		const messages = sessionRuntimeStore<MessagesStore>("t-empty", "messages")!;
		const read = hydrateTabSession("t-empty");
		expect(messages.getState().historyRead).toBe(false);
		page.resolve();
		await read;
		expect(messages.getState()).toMatchObject({ messages: [], pageError: null, historyRead: true });
	});

	it("shares one in-flight tab hydration per session and refetches after a session change or reload", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		seedReadyTab("t-once");
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t-once" ? { ...tab, sessionId: "s1" } : tab)),
		}));
		const hydrated: AgentMessage = { role: "assistant", content: [{ type: "text", text: "once" }], timestamp: 3 };
		const pages: Array<PromiseWithResolvers<RpcResponse>> = [];
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type !== "get_transcript_page") return original(tabId, command);
			const page = Promise.withResolvers<RpcResponse>();
			pages.push(page);
			return page.promise;
		});
		const settle = async (expected: number) => {
			await flush();
			expect(pages).toHaveLength(expected);
			for (const page of pages) page.resolve(success({ messages: [hydrated], totalMessages: 1 }));
		};

		// TAB_STATUS ready, the full status channel, and the boot fallback land together.
		const joined = [attachTabSession("t-once"), attachTabSession("t-once"), attachTabSession("t-once")];
		await settle(1);
		await Promise.all(joined);
		expect(sessionRuntimeStore<MessagesStore>("t-once", "messages")?.getState().messages).toEqual([hydrated]);

		// Settled hydrations are not cached: the next attach fetches again.
		const later = attachTabSession("t-once");
		// An explicit reload never joins a fetch that started before it...
		const reload = hydrateTabSession("t-once");
		// ...but a following attach joins the reload.
		const joinedReload = attachTabSession("t-once");
		// A new session id on the same runtime starts its own fetch.
		useTabsStore.setState(state => ({
			tabs: state.tabs.map(tab => (tab.id === "t-once" ? { ...tab, sessionId: "s2" } : tab)),
		}));
		const switched = attachTabSession("t-once");
		await settle(4);
		await Promise.all([later, reload, joinedReload, switched]);
	});

	it("clears the stale streaming bubble when the hydrated tab has settled", async () => {
		const { omp } = installMockOmp();
		const optimistic: AgentMessage = {
			role: "user",
			content: "locally visible before RPC accepts it",
			timestamp: 1,
			optimistic: true,
		};
		const staleLive: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "stale live reply" }],
			timestamp: 1,
		};
		const finalized: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "settled reply" }],
			timestamp: 2,
		};
		// Zombie state: the tab's run settled in the background, so its
		// message_end/agent_end never forwarded — the restored bundle still
		// carries the mid-run slice while the transcript holds the final text.
		useMessagesStore.setState({
			messages: [],
			liveMessages: [optimistic, staleLive],
			streamingMessage: assistantMessage,
			streamingText: "partial reply",
			streamingThinking: "partial thinking",
		});
		omp.rpc.getTranscriptPage.mockResolvedValue(success({ messages: [finalized] }));

		await hydrateSession();

		const messages = useMessagesStore.getState();
		expect(messages.streamingMessage).toBeNull();
		expect(messages.streamingText).toBe("");
		expect(messages.streamingThinking).toBe("");
		expect(messages.liveMessages).toEqual([optimistic]);
		// The finalized content arrives via the transcript merge, not the bubble.
		expect(messages.messages).toEqual([finalized]);
		// Hydrate re-asserts the per-tab subagent subscription (switch-in path).
		expect(omp.rpc.setSubagentSubscription).toHaveBeenCalledWith("progress");
	});

	it("does not clear live deliveries that arrived after an idle hydration began", async () => {
		const { omp } = installMockOmp();
		const transcript = Promise.withResolvers<RpcResponse>();
		omp.rpc.getTranscriptPage.mockReturnValue(transcript.promise);
		const hydration = hydrateSession();
		const delivered: AgentMessage = { role: "user", content: "new run", timestamp: 3 };
		useMessagesStore.getState().applyEvents([{ type: "message_end", message: delivered }]);

		transcript.resolve(success({ messages: [] }));
		await hydration;

		expect(useMessagesStore.getState().liveMessages).toEqual([delivered]);
	});

	it("keeps the live stream while the hydrated tab is still streaming", async () => {
		const { omp } = installMockOmp();
		omp.rpc.getState.mockImplementation(async () =>
			success({
				sessionId: "s1",
				sessionName: null,
				sessionFile: null,
				cwd: "/tmp",
				isStreaming: true,
				isCompacting: false,
				contextUsage: null,
				messageCount: 3,
				queuedMessageCount: 0,
				todoPhases: [],
			}),
		);
		useMessagesStore.setState({
			streamingMessage: assistantMessage,
			streamingText: "partial reply",
			streamingThinking: "partial thinking",
		});

		await hydrateSession();

		// Mid-run attach: live deltas resume onto the restored buffers, so the
		// streaming slice must survive hydration untouched.
		const messages = useMessagesStore.getState();
		expect(messages.streamingMessage).toBe(assistantMessage);
		expect(messages.streamingText).toBe("partial reply");
		expect(messages.streamingThinking).toBe("partial thinking");
		expect(omp.rpc.setSubagentSubscription).toHaveBeenCalledWith("progress");
	});
});

describe("useRpcEvents tab-scoped routing guards", () => {
	function seedTwoTabs(): void {
		useTabsStore.setState({
			tabs: [
				{ kind: "agent", id: "t-live", cwd: "/alpha", status: "ready", unreadDone: false },
				{ kind: "agent", id: "t-dead", cwd: "/beta", status: "ready", unreadDone: false },
			],
			activeTabId: "t-live",
		});
		ensureTabRuntime("t-live");
		ensureTabRuntime("t-dead");
		setFocusedSessionRuntime("t-live");
	}

	it("refreshes automatic compaction without letting its delayed snapshot erase resumed work", async () => {
		const { emitTabBatch, commandForTab } = installTabRoutedMockOmp();
		seedTwoTabs();
		await mount(<RpcEventsProbe />);
		const transcript = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) =>
			command.type === "get_transcript_page" ? transcript.promise : original(tabId, command),
		);
		const shell: AgentMessage = { role: "assistant", content: [], timestamp: 100 };
		await act(async () => {
			emitTabBatch(
				[
					{ type: "auto_compaction_start", reason: "threshold", action: "compact" },
					{ type: "auto_compaction_end", action: "compact", result: {}, aborted: false, willRetry: false },
					{ type: "agent_start" },
					{ type: "message_start", message: shell },
					{
						type: "message_update",
						message: shell,
						assistantMessageEvent: {
							type: "text_delta",
							contentIndex: 0,
							delta: "Resumed reply",
							partial: shell,
						},
					},
					{
						type: "tool_execution_start",
						toolCallId: "resumed-tool",
						toolName: "read",
						args: { path: "src/current.ts" },
					},
				],
				"t-live",
			);
		});
		const compacted: AgentMessage = {
			role: "compactionSummary",
			summary: "Compacted history",
			content: "",
			entryId: "compacted",
			timestamp: 50,
		};
		transcript.resolve(success({ messages: [compacted] }));
		await flush();
		expect(useMessagesStore.getState().messages).toEqual([compacted]);
		expect(useMessagesStore.getState().streamingText).toBe("Resumed reply");
		expect(useSessionStore.getState()).toMatchObject({ isStreaming: true, isCompacting: false });
		expect(useToolsStore.getState().liveTools.get("resumed-tool")?.status).toBe("running");
	});

	it("drops in-flight event batches for a closed tab instead of polluting the focused pane", async () => {
		const { emitTabBatch } = installTabRoutedMockOmp();
		seedTwoTabs();
		await mount(<RpcEventsProbe />);
		await act(async () => {
			await useTabsStore.getState().closeTab("t-dead");
		});

		await act(async () => {
			emitTabBatch(
				[
					{ type: "agent_start" } as AgentSessionEvent,
					{ type: "agent_end", messages: [], isTerminal: true } as AgentSessionEvent,
				],
				"t-dead",
			);
		});

		// No ghost runtime resurrection for the closed tab…
		expect(sessionRuntime("t-dead")).toBeNull();
		// …and the live pane's stores are untouched by the dead tab's frames.
		expect(sessionRuntimeStore<MessagesStore>("t-live", "messages")?.getState().messages).toHaveLength(0);
		expect(sessionRuntimeStore<SessionStore>("t-live", "session")?.getState().isStreaming).toBe(false);
	});

	it("ignores a closed tab's late 'starting' status instead of resetting the focused pane", async () => {
		const { emitTabStatus } = installTabRoutedMockOmp();
		seedTwoTabs();
		await mount(<RpcEventsProbe />);
		await flush();
		// Append AFTER boot hydration — hydrate's transcript reconcile replaces
		// the message list, so seeding earlier would not survive mount.
		const kept = {
			role: "user",
			content: [{ type: "text", text: "keep me" }],
			timestamp: 1,
		} as AgentMessage;
		sessionRuntimeStore<MessagesStore>("t-live", "messages")?.getState().appendMessage(kept);
		await act(async () => {
			await useTabsStore.getState().closeTab("t-dead");
		});

		await act(async () => {
			emitTabStatus({ status: "starting", cwd: "/beta" } as IpcSidecarStatusPayload, "t-dead");
		});

		// Without the tombstone gate this frame falls through to the focused
		// runtime and resets its stores wholesale.
		expect(sessionRuntimeStore<MessagesStore>("t-live", "messages")?.getState().messages).toContain(kept);
	});

	it("keeps a paired host's tab on screen through a re-attach and merges what it missed; a new omp starts it over", async () => {
		const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
		seedTwoTabs();
		await mount(<RpcEventsProbe />);
		await flush();
		const kept = { role: "user", content: [{ type: "text", text: "keep me" }], timestamp: 1 } as AgentMessage;
		const missed = {
			role: "assistant",
			content: [{ type: "text", text: "finished while away" }],
			timestamp: 2,
			stopReason: "stop",
		} as AgentMessage;
		const messages = () => sessionRuntimeStore<MessagesStore>("t-live", "messages")?.getState().messages ?? [];
		sessionRuntimeStore<MessagesStore>("t-live", "messages")?.getState().appendMessage(kept);
		const base = commandForTab.getMockImplementation();
		commandForTab.mockImplementation(async (tabId, command) =>
			command.type === "get_transcript_page"
				? success({ messages: [kept, missed], totalMessages: 2 })
				: (base?.(tabId, command) ?? success({})),
		);

		await act(async () => {
			emitTabStatus({ status: "starting", cwd: "/alpha", reconnecting: true }, "t-live");
		});
		expect(messages()).toContain(kept);

		await act(async () => {
			emitTabStatus({ status: "ready", cwd: "/alpha" }, "t-live");
		});
		await flush();
		expect(messages().map(message => message.timestamp)).toEqual([1, 2]);

		await act(async () => {
			emitTabStatus({ status: "starting", cwd: "/alpha" }, "t-live");
		});
		expect(messages()).toEqual([]);
	});

	it("lands a ready status of a tab with no runtime yet in that tab, never in the focused pane", async () => {
		// A page that just loaded hears a tab's `ready` before that tab's runtime exists, while main still counts that
		// tab as the window's active one (the renderer's focus already moved on). The focused pane must keep its own
		// session; the new tab gets its own state.
		const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
		seedTwoTabs();
		commandForTab.mockImplementation(async (tabId, command) =>
			success(
				command.type === "get_state"
					? {
							sessionId: `session-of-${tabId}`,
							sessionName: null,
							sessionFile: null,
							cwd: `/cwd/${tabId}`,
							isStreaming: false,
							isCompacting: false,
							contextUsage: null,
							messageCount: 0,
							queuedMessageCount: 0,
							todoPhases: [],
						}
					: command.type === "get_transcript_page"
						? { messages: [], totalMessages: 0 }
						: {},
			),
		);
		// `rpc.command` is main's active tab: the tab that just came up.
		Object.assign(window.omp.rpc, { command: (command: RpcCommand) => commandForTab("t-new", command) });
		await mount(<RpcEventsProbe />);
		await flush();
		const live = sessionRuntimeStore<SessionStore>("t-live", "session")!;
		live.setState({ sessionId: "session-of-t-live", cwd: "/cwd/t-live" });

		await act(async () => {
			emitTabStatus({ status: "ready", cwd: "/cwd/t-new" } as IpcSidecarStatusPayload, "t-new");
		});
		await flush();

		expect(live.getState()).toMatchObject({ sessionId: "session-of-t-live", cwd: "/cwd/t-live" });
		expect(sessionRuntimeStore<SessionStore>("t-new", "session")?.getState()).toMatchObject({
			sessionId: "session-of-t-new",
			status: "ready",
		});
	});

	it("lands a ready status heard before any runtime exists in its own tab, even when another pane takes focus meanwhile", async () => {
		const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
		const stateOf = (tabId: string) => ({
			sessionId: `session-of-${tabId}`,
			sessionName: null,
			sessionFile: null,
			cwd: `/cwd/${tabId}`,
			isStreaming: false,
			isCompacting: false,
			contextUsage: null,
			messageCount: 0,
			queuedMessageCount: 0,
			todoPhases: [],
		});
		// The first get_state for t-first waits until the test answers it.
		const held = Promise.withResolvers<void>();
		let holding = true;
		commandForTab.mockImplementation(async (tabId, command) => {
			if (command.type === "get_state") {
				if (tabId === "t-first" && holding) {
					holding = false;
					await held.promise;
				}
				return success(stateOf(tabId));
			}
			return success(command.type === "get_transcript_page" ? { messages: [], totalMessages: 0 } : {});
		});
		// `rpc.command` is main's active tab, still t-first.
		Object.assign(window.omp.rpc, { command: (command: RpcCommand) => commandForTab("t-first", command) });
		await mount(<RpcEventsProbe />);
		await flush();

		await act(async () => {
			emitTabStatus({ status: "ready", cwd: "/cwd/t-first" } as IpcSidecarStatusPayload, "t-first");
		});
		// Another pane gets its runtime and the focus while that get_state is in flight.
		ensureTabRuntime("t-other");
		setFocusedSessionRuntime("t-other");
		const other = sessionRuntimeStore<SessionStore>("t-other", "session")!;
		other.setState({ sessionId: "session-of-t-other", cwd: "/cwd/t-other" });
		held.resolve();
		await flush();
		await flush();

		expect(other.getState()).toMatchObject({ sessionId: "session-of-t-other", cwd: "/cwd/t-other" });
		expect(sessionRuntimeStore<SessionStore>("t-first", "session")?.getState()).toMatchObject({
			sessionId: "session-of-t-first",
			status: "ready",
		});
	});

	it("drops a failed boot health check whose tab's runtime was replaced before it failed", async () => {
		const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
		seedTwoTabs();
		await mount(<RpcEventsProbe />);
		await flush();
		const failed = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) =>
			tabId === "t-live" && command.type === "get_state" ? failed.promise : original(tabId, command),
		);
		await act(async () => {
			emitTabStatus({ status: "ready", cwd: "/alpha" } as IpcSidecarStatusPayload, "t-live");
		});
		// The tab's session changes while the check waits: a new runtime speaks for it now.
		replaceTabRuntime("t-live");
		setFocusedSessionRuntime("t-live");
		failed.reject(new Error("link dropped"));
		await flush();
		expect(sessionRuntimeStore<SessionStore>("t-live", "session")?.getState().sidecarError).toBeNull();
	});
});

describe("useRpcEvents background tabs", () => {
	async function mountSubagentTransport() {
		installTabRoutedMockOmp();
		let push: (data: unknown) => void = () => {};
		window.omp.events = createOmpApi({
			invoke: vi.fn(),
			send: vi.fn(),
			on(channel, listener) {
				if (channel === IPC_EVENTS.SUBAGENT_FRAMES) push = listener;
				return () => {};
			},
		}).events;
		seedTabs();
		await mount(<RpcEventsProbe />);
		onTestFinished(installTabDehydration());
		return (tabId: string, payload: SubagentFrame[]) => push({ tabId, payload });
	}

	function seedTabs(): void {
		useTabsStore.setState({
			tabs: [
				{ kind: "agent", id: "t-front", cwd: "/alpha", status: "ready", unreadDone: false, title: "Front task" },
				{ kind: "agent", id: "t-back", cwd: "/beta", status: "running", unreadDone: false, title: "Back task" },
			],
			activeTabId: "t-front",
		});
		ensureTabRuntime("t-front");
		ensureTabRuntime("t-back");
		setFocusedSessionRuntime("t-front");
		sessionRuntimeStore<SessionStore>("t-front", "session")?.setState({ sessionName: "Front task" });
	}

	it.each(["t-front", "t-back"])("applies 60 interleaved subagent deltas in one batch on %s", async tabId => {
		const emit = await mountSubagentTransport();
		const store = sessionRuntimeStore<SubagentsStore>(tabId, "subagents")!;
		store.setState({ eventConsumers: 1 });
		const ids = ["a", "b", "c"];
		const surfaces = ids.map(id => store.getState().surface(id));
		const calls = surfaces.map(surface => vi.spyOn(surface.getState(), "applyEvents"));
		const notify = vi.fn();
		const unsubscribe = store.subscribe(notify);
		const frames: SubagentFrame[] = [];
		for (let output = 1; output <= 20; output++) {
			for (const id of ids) {
				const message: AgentMessage = {
					role: "assistant",
					timestamp: 1,
					usage: { output },
					content: [{ type: "toolCall", id: "call", name: "read", arguments: {} }],
				};
				const event: AgentSessionEvent = {
					type: "message_update",
					message,
					assistantMessageEvent: { type: "toolcall_delta", contentIndex: 0, delta: id + output, partial: message },
				};
				frames.push({ type: "subagent_event", payload: { id, event } });
			}
		}
		await act(async () => emit(tabId, frames));
		unsubscribe();
		expect(store.getState().surfaceVersion).toBe(1);
		expect(notify).toHaveBeenCalledTimes(1);
		expect(store.getState().observedTokens).toEqual(new Map(ids.map(id => [id, 20])));
		for (const [index, surface] of surfaces.entries()) {
			expect(calls[index]).toHaveBeenCalledTimes(1);
			expect(surface.getState().liveTools.get("call")?.streamingArgs).toBe(
				Array.from({ length: 20 }, (_, i) => ids[index] + (i + 1)).join(""),
			);
		}
	});

	it("keeps hidden progress deferred and skips unobserved tools and a replaced runtime", async () => {
		vi.useFakeTimers();
		const emit = await mountSubagentTransport();
		const tabId = "t-back";
		const store = sessionRuntimeStore<SubagentsStore>(tabId, "subagents")!;
		const agent = { index: 0, agent: "task", agentSource: "bundled", task: "check", assignment: "check" } as const;
		const progress = (tokens: number): SubagentFrame => ({
			type: "subagent_progress",
			payload: {
				...agent,
				progress: {
					...agent,
					id: "a",
					status: "running",
					tokens,
					recentTools: [],
					recentOutput: [],
					toolCount: 0,
					requests: 1,
					cost: 0,
					durationMs: 100,
				},
			},
		});
		emit(tabId, [
			progress(1),
			{ type: "subagent_event", payload: { id: "a", event: { type: "turn_start" } } },
			progress(2),
		]);
		const tokens = () => store.getState().subagents.get("a")?.progress?.tokens;
		expect(tokens()).toBe(1);
		expect(store.getState().surfaces.size).toBe(0);
		backgroundThrottle()?.flushTab(tabId);
		expect(tokens()).toBe(2);
		emit(tabId, [progress(3)]);
		replaceTabRuntime(tabId);
		backgroundThrottle()?.flushTab(tabId);
		expect(tokens()).toBe(2);
		expect(sessionRuntimeStore<SubagentsStore>(tabId, "subagents")?.getState().subagents.size).toBe(0);
	});

	it("settles tool cards whose end events were missed even while live events flow during the fetch", async () => {
		const { emitTabBatch, commandForTab } = installTabRoutedMockOmp();
		seedTabs();
		await mount(<RpcEventsProbe />);
		const tools = sessionRuntimeStore<ToolsStore>("t-back", "tools")!;
		// Seen running before the tab went to the background; its end never arrived.
		tools.getState().applyEvents([{ type: "tool_execution_start", toolCallId: "stale", toolName: "read", args: {} }]);

		const transcript = Promise.withResolvers<RpcResponse>();
		const original = commandForTab.getMockImplementation()!;
		commandForTab.mockImplementation((tabId, command) =>
			command.type === "get_transcript_page" ? transcript.promise : original(tabId, command),
		);
		const hydrated = hydrateTabSession("t-back");
		// The run is live, so events keep landing while the transcript is fetched.
		await act(async () => {
			emitTabBatch([{ type: "tool_execution_start", toolCallId: "fresh", toolName: "read", args: {} }], "t-back");
		});
		const staleCall: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id: "stale", name: "read", arguments: {} }],
			timestamp: 1,
		};
		const staleResult: AgentMessage = {
			role: "toolResult",
			toolCallId: "stale",
			toolName: "read",
			content: [{ type: "text", text: "ok" }],
			isError: false,
			timestamp: 2,
		};
		transcript.resolve(success({ messages: [staleCall, staleResult] }));
		await act(async () => {
			await hydrated;
		});

		expect(tools.getState().finishedTools.get("stale")?.status).toBe("done");
		expect(tools.getState().liveTools.get("fresh")?.status).toBe("running");
	});

	it("drops a stale retry row when the hydrated session is idle", async () => {
		installTabRoutedMockOmp();
		seedTabs();
		await mount(<RpcEventsProbe />);
		const session = sessionRuntimeStore<SessionStore>("t-back", "session")!;
		session.setState({
			retryInfo: { attempt: 1, maxAttempts: 3, delayMs: 1000, errorMessage: "529", startedAt: 1 },
			compactionInfo: { reason: "threshold", action: "compacting", startedAt: 1 },
		});
		await act(async () => {
			await hydrateTabSession("t-back");
		});
		expect(session.getState()).toMatchObject({ retryInfo: null, compactionInfo: null });
	});

	// 6 Nov 2026, the owner: a background session's subagent chip stayed stale until clicked. A frame can come for a tab
	// this page has no runtime for yet (a page that just loaded still shows the last load's ghosts; the tab list comes
	// after): it is that tab's, never the focused tab's, and the tab's row reads it once its list arrives.
	it("files a frame for a tab without a runtime under that tab, never the focused one", async () => {
		installTabRoutedMockOmp();
		let onSubagent: (frame: SubagentFrame, tabId: string) => void = () => {};
		(window.omp.events as unknown as Record<string, unknown>).onTabSubagentFrame = vi.fn(
			(callback: typeof onSubagent) => {
				onSubagent = callback;
				return () => {};
			},
		);
		seedTabs();
		await mount(<RpcEventsProbe />);
		expect(sessionRuntime("t-later")).toBeNull();
		await act(async () =>
			onSubagent(
				{
					type: "subagent_lifecycle",
					payload: { id: "sa-1", index: 0, agent: "task", agentSource: "bundled", status: "started" },
				},
				"t-later",
			),
		);
		const roster = (tabId: string) => sessionRuntimeStore<SubagentsStore>(tabId, "subagents")?.getState().subagents;
		expect([...(roster("t-front")?.keys() ?? [])]).toEqual([]);
		expect([...(roster("t-later")?.keys() ?? [])]).toEqual(["sa-1"]);
	});

	it("re-reads only its own tab when a tab without a runtime reports a slash command's result", async () => {
		const { commandForTab } = installTabRoutedMockOmp();
		let onPromptResult: (frame: PromptResultFrame, tabId: string) => void = () => {};
		(window.omp.events as unknown as Record<string, unknown>).onTabPromptResult = vi.fn(
			(callback: typeof onPromptResult) => {
				onPromptResult = callback;
				return () => {};
			},
		);
		seedTabs();
		await mount(<RpcEventsProbe />);
		commandForTab.mockClear();
		await act(async () => onPromptResult({ type: "prompt_result", agentInvoked: false }, "t-later"));
		await flush();
		const asked = commandForTab.mock.calls.map(([tabId, command]) => `${tabId}:${command.type}`);
		expect(asked).toContain("t-later:get_state");
		expect(asked.filter(call => !call.startsWith("t-later:"))).toEqual([]);
	});
});

it("opens a new window's pending session as its own tab, never switch_session, on a Claude Code lane (#196)", async () => {
	const { emitTabStatus, commandForTab } = installTabRoutedMockOmp();
	const route = commandForTab.getMockImplementation()!;
	commandForTab.mockImplementation(async (tabId, command) => {
		if (command.type === "get_state")
			return success({
				sessionId: "t0",
				sessionFile: null,
				cwd: "/alpha",
				isStreaming: false,
				isCompacting: false,
				messageCount: 0,
				queuedMessageCount: 0,
				backend: { kind: "provider_cli", provider: "claude_code" },
			});
		if (command.type === "switch_session")
			return {
				type: "response",
				command: "switch_session",
				success: false,
				error: "Command `switch_session` is only available on the OMP backend (active backend: claude_code)",
			};
		return route(tabId, command);
	});
	window.omp.sessions.consumePendingOpen = vi.fn(async () => "/alpha/saved.jsonl");
	const openTab = vi.fn(async () => "t1");
	useTabsStore.setState({
		tabs: [{ id: "t0", kind: "agent", cwd: "/alpha", status: "ready", unreadDone: false }],
		activeTabId: "t0",
		openTab,
	});
	useToastStore.setState({ toasts: [] });
	ensureTabRuntime("t0");
	setFocusedSessionRuntime("t0");
	await mount(<RpcEventsProbe />);
	emitTabStatus({ status: "ready", cwd: "/alpha" }, "t0");
	await flush();
	await flush();

	expect(commandForTab.mock.calls.some(([, command]) => command.type === "switch_session")).toBe(false);
	expect(openTab).toHaveBeenCalledWith({ sessionPath: "/alpha/saved.jsonl", kind: "agent" });
	expect(useToastStore.getState().toasts.some(toast => toast.variant === "error")).toBe(false);
});
