import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach } from "vitest";
import type { Bot } from "../../../shared/bots";
import type { AgentMessage, AgentSessionEvent, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { type SessionTab, useTabsStore } from "../../stores/tabs";
import { useTodoStore } from "../../stores/todo";
import { useToolsStore } from "../../stores/tools";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	requestAnimationFrame: (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0),
	cancelAnimationFrame: (handle: number) => clearTimeout(handle),
	ResizeObserver: class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
};
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
	...browser,
});
Object.assign(window, browser);

const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");
const { useRpcEvents } = await import("../../hooks/use-rpc-events");
const { hydrateSession } = await import("../../hooks/session-hydration");
// A bot chat draws each mail row through `lazyChunk(() => import("./BotCards"))`: loaded here, before anything renders,
// so the live screen and the reloaded one both draw it. Left to the first render, how soon the import lands is the
// machine's: the live text was read before it did and the reload after it (CI, Run 48214403867).
await import("./bots/BotCards");

type Batch = (events: AgentSessionEvent[], tabId: string) => void;
let deliver: Batch = () => {};
/** The host's transcript a reload reads (`get_transcript_page`). */
let served: AgentMessage[] = [];
let root: Root | undefined;
export let host: HTMLElement;

function respond(command: RpcCommand): RpcResponse {
	const data =
		command.type === "get_state"
			? { sessionId: "s1", cwd: "/bot", isStreaming: false, isCompacting: false, messageCount: 0, todoPhases: [] }
			: command.type === "get_transcript_page"
				? { messages: served, totalMessages: served.length, startIndex: 0, version: `v${served.length}` }
				: {};
	return { type: "response", command: command.type, success: true, data };
}

function installOmp(): void {
	const events = new Proxy(
		{},
		{
			get: (_target, key) =>
				key === "onTabBatch"
					? (callback: Batch) => {
							deliver = callback;
							return () => {};
						}
					: () => () => {},
		},
	);
	Object.assign(window, {
		omp: {
			events,
			rpc: { command: async (command: RpcCommand) => respond(command) },
			sidecar: { getStatus: async () => ({ status: "ready", cwd: "/bot" }) },
			sessions: { consumePendingOpen: async () => null },
			system: { notify: () => {} },
			prefs: { get: async () => null, set: async () => {} },
		},
	});
}

const bot = {
	id: "yuyu",
	name: "유유",
	folder: "/bot",
	home: "/bot/home.jsonl",
	sessions: ["/bot/home.jsonl"],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	quiet: [],
	createdAt: "2026-12-01T00:00:00Z",
} as unknown as Bot;

function Window() {
	useRpcEvents();
	return <ChatStream />;
}

/** A bot chat when `botChat` (`useBotChat`: its tab's folder is a bot's), else a plain chat. */
export async function open(botChat: boolean, transcript: AgentMessage[] = []): Promise<void> {
	served = transcript;
	installOmp();
	if (botChat) {
		useBotsStore.setState({ state: { ...useBotsStore.getState().state, bots: [bot], items: [], remote: [] } });
		const tab = {
			id: "yuyu",
			cwd: "/bot",
			sessionPath: bot.home,
			status: "ready",
			kind: "agent",
			unreadDone: false,
		} as SessionTab;
		useTabsStore.setState({ tabs: [tab] });
		// The transcript reads the focused tab's bot (`useBotChat`); its stores stay the window's own here.
		setFocusedSessionRuntime(tab.id);
	}
	host = document.createElement("div") as unknown as HTMLElement;
	document.body.append(host as never);
	root = createRoot(host as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<Window />
			</I18nProvider>,
		),
	);
	await act(async () => hydrateSession());
}

export async function reload(transcript: AgentMessage[]): Promise<void> {
	served = transcript;
	await act(async () => hydrateSession());
}

export async function play(events: AgentSessionEvent[]): Promise<void> {
	await act(async () => deliver(events, ""));
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	setFocusedSessionRuntime(null);
	document.body.innerHTML = "";
	served = [];
	deliver = () => {};
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useToolsStore.getState().reset();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
	useBotsStore.setState({ state: { ...useBotsStore.getState().state, bots: [], items: [], remote: [] } });
});

// ---- The timeline, as the core's transcript bridge sends it (agent_lane.rs, agent_lane/mail.rs) ----------------------

export const at = Date.parse("2026-12-09T00:25:00+09:00");

export function mail(key: string, ts: number, kind = "progress"): AgentMessage {
	return {
		role: "custom",
		customType: "momo.mail",
		display: true,
		details: { id: key, from: "worker", kind, text: `${key} report` },
		content: `<momo-mail from="worker" kind="${kind}">${key} report</momo-mail>`,
		timestamp: ts,
		entryId: `momo-mail:${key}`,
	} as AgentMessage;
}

/** `show_mail`: the row goes out on its own, committed by no run. */
export const shown = (row: AgentMessage): AgentSessionEvent[] => [
	{ type: "message_start", message: row },
	{ type: "message_end", message: row },
];

interface Wake {
	frames: AgentSessionEvent[];
	committed: AgentMessage[];
}

/** Each transcript numbers messages and tool calls in the same sequence. */
export function wakeSequence(entry = 0) {
	const id = () => `a82b4cb7:e-${++entry}`;

	/** One run: each tool a step and its result, then the closing words; `agent_end` commits them in order. */
	function run(start: number, tools: string[], words: string, prompt?: AgentMessage): Wake {
		let ts = start;
		const frames: AgentSessionEvent[] = [{ type: "agent_start" }, { type: "turn_start" }];
		const committed: AgentMessage[] = [];
		if (prompt) {
			frames.push({ type: "message_start", message: prompt }, { type: "message_end", message: prompt });
			committed.push(prompt);
		}
		for (const name of tools) {
			const callId = `call-${++entry}`;
			const step = {
				role: "assistant",
				entryId: id(),
				content: [{ type: "toolCall", id: callId, name, arguments: {} }],
				stopReason: "toolUse",
				timestamp: ++ts,
			} as AgentMessage;
			const result = {
				role: "toolResult",
				entryId: id(),
				toolCallId: callId,
				toolName: name,
				content: [{ type: "text", text: `${name} ok` }],
				isError: false,
				timestamp: ++ts,
			} as AgentMessage;
			frames.push(
				{ type: "message_start", message: { ...step, content: [] } },
				{ type: "message_end", message: step },
				{ type: "turn_end" },
				{ type: "tool_execution_start", toolCallId: callId, toolName: name, args: {} },
				{ type: "tool_execution_end", toolCallId: callId, toolName: name, result: { content: result.content } },
				{ type: "message_start", message: result },
				{ type: "message_end", message: result },
				{ type: "turn_start" },
			);
			committed.push(step, result);
		}
		const last = {
			role: "assistant",
			entryId: id(),
			content: [{ type: "text", text: words }],
			stopReason: "end_turn",
			timestamp: ++ts,
		} as AgentMessage;
		frames.push(
			{ type: "message_start", message: { ...last, content: [] } },
			{ type: "message_end", message: last },
			{ type: "turn_end" },
		);
		committed.push(last);
		return { frames, committed };
	}

	return { id, run };
}

export const end = (wake: Wake): AgentSessionEvent[] => [
	{ type: "agent_end", messages: wake.committed } as AgentSessionEvent,
];
