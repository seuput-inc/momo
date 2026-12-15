import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import type { AgentMessage, AgentSessionEvent, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { useTodoStore } from "../../stores/todo";
import { useToolsStore } from "../../stores/tools";

const dom = parseHTML("<html><body></body></html>");
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	// Frames run: the work card redraws what the store says on the next one (`useFrameSelector`).
	requestAnimationFrame: (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0),
	cancelAnimationFrame: (handle: number) => clearTimeout(handle),
	ResizeObserver: class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
};
Object.assign(globalThis as Record<string, unknown>, {
	document: dom.document,
	window: dom.window,
	Event: dom.Event,
	HTMLElement: dom.HTMLElement,
	Element: dom.Element,
	Node: dom.Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	...browser,
});
Object.assign(window, browser);

// Loaded after the DOM above is installed: react-dom and the transcript's modules read it as they load.
const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");
const { useRpcEvents } = await import("../../hooks/use-rpc-events");
export const { hydrateSession } = await import("../../hooks/session-hydration");

type Batch = (events: AgentSessionEvent[], tabId: string) => void;
export let deliver: Batch = () => {};
let root: Root | undefined;
export let host: HTMLElement;

interface StreamState {
	served: AgentMessage[];
	streaming: boolean;
	/** A non-omp lane can report its running tool calls. */
	runningIds?: string[];
	/** Live events that reach the window while the transcript is read. */
	onTranscriptRead?: () => void;
}

export let stream: StreamState = { served: [], streaming: false };

function respond(command: RpcCommand, cwd: string): RpcResponse {
	const { served, streaming, runningIds } = stream;
	const data =
		command.type === "get_state"
			? {
					sessionId: "s1",
					cwd,
					isStreaming: streaming,
					isCompacting: false,
					messageCount: 0,
					todoPhases: [],
					...(runningIds ? { runningToolCallIds: runningIds } : {}),
				}
			: command.type === "get_transcript_page"
				? { messages: served, totalMessages: served.length, startIndex: 0, version: `v${served.length}` }
				: {};
	return { type: "response", command: command.type, success: true, data };
}

/** Only a window with tab RPC checks the target before answering a command. */
export function installOmp(cwd = "/repo", checkTab?: (tabId: string) => void): void {
	const unsubscribe = () => () => {};
	const events = new Proxy(
		{},
		{
			get: (_target, key) =>
				key === "onTabBatch"
					? (callback: Batch) => {
							deliver = callback;
							return () => {};
						}
					: unsubscribe,
		},
	);
	const commandForTab = async (tabId: string, command: RpcCommand) => {
		checkTab?.(tabId);
		return respond(command, cwd);
	};
	Object.assign(window, {
		omp: {
			events,
			rpc: {
				...(checkTab ? { commandForTab } : {}),
				command: async (command: RpcCommand) => {
					if (command.type === "get_transcript_page") stream.onTranscriptRead?.();
					return respond(command, cwd);
				},
			},
			sidecar: { getStatus: async () => ({ status: "ready", cwd }) },
			sessions: { consumePendingOpen: async () => null },
			system: { notify: () => {} },
			prefs: { get: async () => null, set: async () => {} },
		},
	});
}

export function StreamWindow() {
	useRpcEvents();
	return <ChatStream />;
}

export async function mount(children: ReactNode = <StreamWindow />): Promise<void> {
	host = document.createElement("div");
	document.body.append(host);
	root = createRoot(host);
	await act(async () => root?.render(<I18nProvider>{children}</I18nProvider>));
}

export async function unmount(): Promise<void> {
	await act(async () => root?.unmount());
	root = undefined;
}

export async function play(events: AgentSessionEvent[]): Promise<void> {
	for (const event of events) {
		if (event.type === "agent_start") stream.streaming = true;
		if (event.type === "agent_end") stream.streaming = false;
	}
	await act(async () => deliver(events, useTabsStore.getState().activeTabId ?? ""));
}

export function resetStream(): void {
	document.body.innerHTML = "";
	stream = { served: [], streaming: false };
	deliver = () => {};
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useToolsStore.getState().reset();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
}
