/**
 * The running turn's work card (the owner's report, 4 Dec 2026: "채팅에 작업중일때 뭘 하는지 보여주는 작업박스가
 * 없어짐"). While a turn works, the transcript shows one live card under the prompt: what the agent thinks, the call it
 * streams or runs, the calls it finished; the reply streams below it, and the card settles into the turn's summary.
 *
 * Frames go through `useRpcEvents` as main delivers them. The Provider CLI turn is the frames the core's transcript
 * bridge sends for a Claude Code turn (`agent-live-work.json`, pinned by the Rust test `agent_live_work.rs`); the omp
 * turn is stock's shape. A bridge that kept one assistant message open for the whole turn lost the card between calls.
 */
import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { AgentMessage, AgentSessionEvent, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useTabsStore } from "../../stores/tabs";
import { useTodoStore } from "../../stores/todo";
import { useToolsStore } from "../../stores/tools";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const browser = {
	matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
	requestAnimationFrame: () => 0,
	cancelAnimationFrame: () => {},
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

// Loaded after the DOM above is installed: react-dom and the transcript's modules read it as they load.
const { createRoot } = await import("react-dom/client");
const { ChatStream } = await import("./ChatStream");
const { useRpcEvents } = await import("../../hooks/use-rpc-events");

const PROVIDER_CLI_TURN: AgentSessionEvent[] = JSON.parse(
	readFileSync(
		new URL("../../../../native/momo/crates/core/src/sidecar/tests/agent-live-work.json", import.meta.url),
		"utf8",
	),
);

type Batch = (events: AgentSessionEvent[], tabId: string) => void;
let deliver: Batch = () => {};
let streaming = false;
let root: Root | undefined;
let host: HTMLElement;

function respond(command: RpcCommand): RpcResponse {
	const data =
		command.type === "get_state"
			? {
					sessionId: "s1",
					cwd: "/repo",
					isStreaming: streaming,
					isCompacting: false,
					messageCount: 0,
					todoPhases: [],
				}
			: command.type === "get_transcript_page"
				? { messages: [], totalMessages: 0 }
				: {};
	return { type: "response", command: command.type, success: true, data };
}

/** Main's side of the window: every subscription is accepted, the tab batches reach `deliver`. */
function installOmp(): void {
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
	Object.assign(window, {
		omp: {
			events,
			rpc: { command: async (command: RpcCommand) => respond(command) },
			sidecar: { getStatus: async () => ({ status: "ready", cwd: "/repo" }) },
			sessions: { consumePendingOpen: async () => null },
			system: { notify: () => {} },
			prefs: { get: async () => null, set: async () => {} },
		},
	});
}

function Window() {
	useRpcEvents();
	return <ChatStream />;
}

async function open(): Promise<void> {
	installOmp();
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
}

async function play(events: AgentSessionEvent[]): Promise<void> {
	for (const event of events) {
		if (event.type === "agent_start") streaming = true;
		if (event.type === "agent_end") streaming = false;
	}
	await act(async () => deliver(events, useTabsStore.getState().activeTabId ?? ""));
}

/** The frames up to and including the `count`th one `match` picks. */
function upTo(frames: AgentSessionEvent[], match: (event: AgentSessionEvent) => boolean, count = 1): number {
	let seen = 0;
	const at = frames.findIndex(event => match(event) && ++seen === count);
	expect(at).toBeGreaterThanOrEqual(0);
	return at + 1;
}

const isType = (type: string) => (event: AgentSessionEvent) => event.type === type;
const isUpdate = (kind: string) => (event: AgentSessionEvent) =>
	event.type === "message_update" && event.assistantMessageEvent.type === kind;

/** The one work card the running turn shows, and where things are in the transcript's text. */
function transcript() {
	const cards = [...host.querySelectorAll("section.omp-execution-group")];
	const text = host.textContent ?? "";
	return {
		cards: cards.length,
		running: cards[0]?.getAttribute("data-state") === "running",
		cardText: cards[0]?.textContent ?? "",
		/** Where `needle` is: in the card (`card`), else its offset in the transcript text. */
		at: (needle: string) => text.indexOf(needle),
		cardAt: () => (cards[0] ? text.indexOf(cards[0].textContent ?? "\u0000") : -1),
	};
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
	streaming = false;
	deliver = () => {};
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useToolsStore.getState().reset();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
});

describe("a Provider CLI turn's work card", () => {
	const frames = PROVIDER_CLI_TURN;
	const PROMPT = "설정 포트를 확인하고 테스트를 돌려줘";
	const REPLY = "포트는 5199이고 테스트 3개가 통과합니다.";

	it("shows under the prompt while the agent thinks and streams its first call", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isUpdate("toolcall_delta"), 3)));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(true);
		expect(view.cardText).toContain("config.ts");
		expect(view.at(PROMPT)).toBeGreaterThanOrEqual(0);
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());
	});

	it("keeps the finished call while the next one streams and runs", async () => {
		await open();
		// The Read call ran and ended; the Bash call is running.
		await play(frames.slice(0, upTo(frames, isType("tool_execution_start"), 2)));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(true);
		expect(view.cardText).toContain("bun test");
		expect(useToolsStore.getState().liveTools.size).toBe(1);
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());
	});

	it("stays above the reply as it streams, then settles into the turn's summary", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isUpdate("text_delta"))));
		let view = transcript();
		expect(view.cards).toBe(1);
		expect(view.at(REPLY)).toBeGreaterThan(view.cardAt());
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());

		await play(frames.slice(upTo(frames, isUpdate("text_delta"))));
		view = transcript();
		expect(useSessionStore.getState().isStreaming).toBe(false);
		expect(view.cards).toBe(1);
		expect(view.running).toBe(false);
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());
		expect(view.at(REPLY)).toBeGreaterThan(view.cardAt());
	});
});

describe("an omp turn's work card", () => {
	const now = Date.now();
	const user: AgentMessage = { role: "user", content: [{ type: "text", text: "빌드해줘" }], timestamp: now };
	const call = { type: "toolCall" as const, id: "call-1", name: "bash", arguments: { command: "bun run build" } };
	const step: AgentMessage = { role: "assistant", content: [call], timestamp: now + 1, stopReason: "toolUse" };
	const reply: AgentMessage = {
		role: "assistant",
		content: [{ type: "text", text: "빌드가 끝났습니다." }],
		timestamp: now + 3,
		stopReason: "stop",
	};
	const result: AgentMessage = {
		role: "toolResult",
		toolCallId: "call-1",
		toolName: "bash",
		content: [{ type: "text", text: "built" }],
		timestamp: now + 2,
	};
	const frames: AgentSessionEvent[] = [
		{ type: "agent_start" },
		{ type: "turn_start" },
		{ type: "message_start", message: user },
		{ type: "message_end", message: user },
		{ type: "message_start", message: { ...step, content: [] } },
		{
			type: "message_update",
			message: { ...step, content: [{ ...call, arguments: {} }] },
			assistantMessageEvent: {
				type: "toolcall_delta",
				contentIndex: 0,
				delta: '{"command":"bun run build"}',
				partial: { ...step, content: [{ ...call, arguments: {} }] },
			},
		},
		{ type: "message_end", message: step },
		{ type: "turn_end" },
		{ type: "tool_execution_start", toolCallId: "call-1", toolName: "bash", args: call.arguments },
		{
			type: "tool_execution_update",
			toolCallId: "call-1",
			toolName: "bash",
			args: call.arguments,
			partialResult: { content: [{ type: "text", text: "bundling" }] },
		},
		{ type: "tool_execution_end", toolCallId: "call-1", toolName: "bash", result: { content: result.content } },
		{ type: "message_start", message: result },
		{ type: "message_end", message: result },
		{ type: "turn_start" },
		{ type: "message_start", message: { ...reply, content: [] } },
		{
			type: "message_update",
			message: { ...reply, content: [] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "빌드가 끝났습니다." },
		},
	] as AgentSessionEvent[];

	it("shows the streaming call, the running call and the finished call under the prompt", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isUpdate("toolcall_delta"))));
		expect(transcript().cards).toBe(1);
		expect(transcript().cardText).toContain("bun run build");

		await play(frames.slice(upTo(frames, isUpdate("toolcall_delta")), upTo(frames, isType("tool_execution_update"))));
		expect(transcript().cards).toBe(1);
		expect(transcript().running).toBe(true);

		await play(frames.slice(upTo(frames, isType("tool_execution_update"))));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.at("빌드해줘")).toBeLessThan(view.cardAt());
		expect(view.at("빌드가 끝났습니다.")).toBeGreaterThan(view.cardAt());
	});
});
