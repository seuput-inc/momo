/**
 * A bare `NO_REPLY` draws nothing in the transcript on any backend (#51, the owner's screenshot: four `NO_REPLY` lines
 * right under "✓ 48초 동안 작업함 (도구 3개 사용함)"). Stock ends a quiet answer with `stop`; ACP agents (Antigravity,
 * Claude Code) with `end_turn` or no stop reason; a reply may also write it beside its tool calls. The work card stays,
 * live and after a reload; a reply that only mentions NO_REPLY keeps every word.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import type { AgentMessage, AgentSessionEvent, RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { useSettingsStore } from "../../stores/settings";
import { useTabsStore } from "../../stores/tabs";
import { useTodoStore } from "../../stores/todo";
import { useToolsStore } from "../../stores/tools";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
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
const { MessageBubble } = await import("./MessageBubble");
const { useRpcEvents } = await import("../../hooks/use-rpc-events");
const { hydrateSession } = await import("../../hooks/session-hydration");

type Batch = (events: AgentSessionEvent[], tabId: string) => void;
let deliver: Batch = () => {};
let streaming = false;
/** What `get_transcript_page` serves: the host's transcript when the window opens. */
let served: AgentMessage[] = [];
/** What `get_state` says runs now (`runningToolCallIds`): a non-omp lane's, absent from stock's. */
let runningIds: string[] | undefined;
/** Runs as `get_transcript_page` is asked: live events that reach the window while the transcript is read. */
let onTranscriptRead: (() => void) | undefined;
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
					...(runningIds ? { runningToolCallIds: runningIds } : {}),
				}
			: command.type === "get_transcript_page"
				? { messages: served, totalMessages: served.length, startIndex: 0, version: `v${served.length}` }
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
			rpc: {
				command: async (command: RpcCommand) => {
					if (command.type === "get_transcript_page") onTranscriptRead?.();
					return respond(command);
				},
			},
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

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.innerHTML = "";
	streaming = false;
	served = [];
	runningIds = undefined;
	onTranscriptRead = undefined;
	deliver = () => {};
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	useSettingsStore.setState({ showTokenUsage: false });
	useToolsStore.getState().reset();
	useTodoStore.getState().reset();
	useTabsStore.getState().reset();
});

const now = Date.now();
const user: AgentMessage = { role: "user", content: [{ type: "text", text: "빌드 지켜봐줘" }], timestamp: now };
const call = { type: "toolCall" as const, id: "call-1", name: "bash", arguments: { command: "bun run build" } };
/** The call with a bare NO_REPLY written beside it. */
const step: AgentMessage = {
	role: "assistant",
	content: [call, { type: "text", text: "NO_REPLY" }],
	timestamp: now + 1,
	stopReason: "toolUse",
};
const result: AgentMessage = {
	role: "toolResult",
	toolCallId: "call-1",
	toolName: "bash",
	content: [{ type: "text", text: "built" }],
	timestamp: now + 2,
	isError: false,
};
/** The quiet ends as each backend writes them. */
const quiet: AgentMessage[] = [
	{ role: "assistant", content: [{ type: "text", text: "NO_REPLY" }], timestamp: now + 3, stopReason: "end_turn" },
	{ role: "assistant", content: [{ type: "text", text: " NO_REPLY\n" }], timestamp: now + 4 },
	{ role: "assistant", content: "NO_REPLY", timestamp: now + 5, stopReason: "stop" },
	{
		role: "assistant",
		content: [
			{ type: "thinking", thinking: "nothing new" },
			{ type: "text", text: "NO_REPLY" },
		],
		timestamp: now + 6,
		stopReason: "end_turn",
	},
];
const MENTION = "NO_REPLY가 아직 안고쳐졌고 계속 보입니다.";

function liveFrames(final: AgentMessage): AgentSessionEvent[] {
	return [
		{ type: "agent_start" },
		{ type: "turn_start" },
		{ type: "message_start", message: user },
		{ type: "message_end", message: user },
		{ type: "message_start", message: { ...step, content: [] } },
		{ type: "message_end", message: step },
		{ type: "turn_end" },
		{ type: "tool_execution_start", toolCallId: "call-1", toolName: "bash", args: call.arguments },
		{ type: "tool_execution_end", toolCallId: "call-1", toolName: "bash", result: { content: result.content } },
		{ type: "message_start", message: result },
		{ type: "message_end", message: result },
		{ type: "turn_start" },
		{ type: "message_start", message: { ...final, content: [] } },
		{
			type: "message_update",
			message: { ...final, content: [] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "NO_REP" },
		},
		{
			type: "message_update",
			message: { ...final, content: [] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "LY" },
		},
	] as AgentSessionEvent[];
}

const cards = () => host.querySelectorAll("section.omp-execution-group").length;
const text = () => host.textContent ?? "";

it("keeps the same reply footer through the live batch and a fresh transcript read", async () => {
	const answer: AgentMessage = {
		role: "assistant",
		content: [{ type: "text", text: "Done." }],
		timestamp: now + 1,
		model: "gemini-4-neon",
		reasoningEffort: "high",
	};
	await open();
	await play([
		{ type: "agent_start" },
		{ type: "message_end", message: user },
		{ type: "message_end", message: answer },
	]);
	expect(host.querySelector("[data-turn-meta]")).toBeNull();
	await play([{ type: "agent_end", messages: [user, answer] }]);
	const expectFooter = () => {
		const footer = host.querySelector("[data-turn-meta]");
		expect(footer?.querySelector('[data-turn-meta-part="model"]')?.textContent).toBe("4 Neon");
		expect(footer?.querySelector('[data-turn-meta-part="effort"]')?.textContent).toBe("· High");
		expect(footer?.getAttribute("title")).toContain("gemini-4-neon");
		return footer;
	};
	expectFooter();
	served = [
		user,
		{
			...answer,
			entryId: "saved",
			reasoningEffort: undefined,
			thinkingLevel: "high",
			usage: { input: 30, output: 12 },
		},
	];
	await act(async () => {
		useMessagesStore.getState().reset();
		await hydrateSession();
	});
	expect(expectFooter()?.querySelector('[data-turn-meta-part="tokens"]')?.textContent).toContain("30");
});

describe("a bare NO_REPLY in the transcript", () => {
	it.each([
		["end_turn", "end_turn"],
		["no stop reason", undefined],
		["JSON null", null as unknown as string | undefined],
		["empty string", ""],
		["stop", "stop"],
	])("never shows while it streams or after it ends with %s, beside the work card", async (_, stopReason) => {
		const final: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: "NO_REPLY" }],
			timestamp: now + 3,
			...(stopReason !== undefined ? { stopReason } : {}),
		};
		await open();
		await play(liveFrames(final));
		expect(useMessagesStore.getState().streamingText).toBe("NO_REPLY");
		expect(cards()).toBe(1);
		expect(text()).not.toContain("NO_REP");
		await play([
			{ type: "message_end", message: final },
			{ type: "turn_end" },
			{ type: "agent_end" },
		] as AgentSessionEvent[]);
		expect(useSessionStore.getState().isStreaming).toBe(false);
		expect(cards()).toBe(1);
		expect(text()).toContain("빌드 지켜봐줘");
		expect(text()).not.toContain("NO_REPLY");
	});

	it.each(["NO_REPLY", "I received the error."])(
		"keeps the failed tool on its step when the turn answered %s",
		async answer => {
			useSettingsStore.setState({ showTokenUsage: true });
			const name = "MCP Tool momo_session_answer";
			served = [
				user,
				...["read-1", "read-2"].flatMap((id, i) => [
					{
						...step,
						timestamp: now + 1 + i * 2,
						content: [{ ...call, name: "File notes.txt", id, arguments: {} }],
					},
					{ ...result, timestamp: now + 2 + i * 2, toolName: "File notes.txt", toolCallId: id },
				]),
				{ ...step, timestamp: now + 5, content: [{ ...call, name, arguments: {} }] },
				{ ...result, timestamp: now + 6, toolName: name, isError: true, content: "Invalid arguments" },
				{
					timestamp: now + 7,
					stopReason: "end_turn",
					role: "assistant",
					content: answer,
					usage: { input: 4800, output: 218, cacheRead: 535300 },
				},
			];
			await open();
			await act(async () => hydrateSession());
			expect(host.querySelector(".omp-live-step")?.getAttribute("data-state")).toBe("complete");
			expect(host.querySelector('[data-work-finding="error"]')).toBeNull();
			expect(host.querySelector('[data-work-finding="intermediate"]')).toBeTruthy();
			if (answer === "NO_REPLY") {
				expect(host.querySelector(".omp-output-meter")?.textContent).toContain("218");
				await act(async () => host.querySelector(".omp-output-meter")?.closest("button")?.click());
				expect(host.querySelectorAll(".omp-usage-row")).toHaveLength(1);
				expect(text()).not.toContain("NO_REPLY");
			}
		},
	);

	it("names the failed check when the model subsequently answered", async () => {
		served = [
			user,
			step,
			{ ...result, isError: true, details: { exitCode: 1 }, content: "Build failed" },
			{ role: "assistant", content: "NO_REPLY", stopReason: "end_turn", timestamp: now + 3 },
		];
		await open();
		await act(async () => hydrateSession());
		expect(host.querySelector(".omp-execution-group")?.getAttribute("data-state")).toBe("complete");
		expect(host.querySelector('[data-work-finding="error"]')?.textContent).toContain("build failed");
	});

	it.each([
		["error", "Provider stream failed", "failed"],
		["aborted", "Request was aborted", "stopped"],
	])("preserves a real %s end after a tool error", async (stopReason, errorMessage, expected) => {
		const name = "MCP Tool momo_session_answer";
		served = [
			user,
			{ ...step, content: [{ ...call, name }] },
			{ ...result, toolName: name, isError: true, content: "Invalid arguments" },
			{ role: "assistant", content: [], stopReason, errorMessage, timestamp: now + 5_000 },
		];
		await open();
		await act(async () => hydrateSession());
		expect(host.querySelector(".omp-live-step")?.getAttribute("data-state")).toBe(expected);
	});

	it("hides repeated markers as separate live blocks, after message_end and after reload", async () => {
		const token = { type: "text", text: "NO_REPLY" } as const;
		const final: AgentMessage = {
			role: "assistant",
			content: [token, token],
			entryId: "wake-2",
			timestamp: now + 3,
			model: "gemini-4-neon",
			thinkingLevel: "medium",
		};
		await open();
		await play(liveFrames(final));
		await play([
			{
				type: "message_update",
				message: { ...final, content: [] },
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "NO_REPLY" },
			},
		] as AgentSessionEvent[]);
		expect(text()).not.toContain("NO_REPLY");
		expect(useMessagesStore.getState().streamingText).toBe("NO_REPLYNO_REPLY");
		// A paired window can receive the complete in-flight content instead of the earlier deltas.
		const snapshot = { ...final, content: [token, { type: "text", text: "**NO_REPLY**" }] };
		await play([
			{
				type: "message_update",
				message: snapshot,
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "**" },
			},
		] as AgentSessionEvent[]);
		expect(useMessagesStore.getState().streamingText).toBe("NO_REPLY**NO_REPLY**");
		expect(text()).not.toContain("NO_REPLY");
		await play([{ type: "message_end", message: final }, { type: "agent_end" }] as AgentSessionEvent[]);
		expect(cards()).toBe(1);
		expect(text()).not.toContain("NO_REPLY");
		expect(host.querySelector("[data-turn-meta]")).toBeNull();
		served = [
			user,
			{
				...final,
				content: [
					{ type: "thinking", thinking: "checked" },
					{ ...token, text: "NO_REPLY\n\nNO_REPLY" },
				],
			},
		];
		await act(async () => hydrateSession());
		expect(text()).not.toContain("NO_REPLY");
		expect(host.querySelector("[data-turn-meta]")).toBeNull();
		expect(cards()).toBe(0);
		expect(host.querySelector(".omp-assistant-turn")).toBeNull();
	});

	it("never shows for Antigravity ACP message_end payloads, split text chunks, thinking+NO_REPLY, toolCall+NO_REPLY, or journal restore", async () => {
		// Exact shape emitted by AgentTranscriptBridge (agent_lane.rs) for an Antigravity ACP turn.
		const acpMessageEnd: AgentMessage = {
			role: "assistant",
			entryId: "agy-conv-1:e-2",
			model: "gemini-3.5-pro",
			timestamp: now + 10,
			stopReason: "stop",
			content: [
				{ type: "thinking", thinking: "Nothing actionable for the owner." },
				{ type: "text", text: "NO_REPLY" },
			],
		};
		const splitChunks: AgentMessage = {
			role: "assistant",
			entryId: "agy-conv-1:e-3",
			timestamp: now + 11,
			stopReason: null as unknown as string,
			content: [
				{ type: "text", text: "NO_" },
				{ type: "text", text: "REPLY" },
			],
		};
		const narratedBare: AgentMessage = {
			role: "assistant",
			entryId: "agy-conv-1:e-4",
			timestamp: now + 12,
			stopReason: "",
			content: [{ type: "thinking", narration: true, thinking: "NO_REPLY" }],
		};
		const toolAndDressed: AgentMessage = {
			role: "assistant",
			entryId: "agy-conv-1:e-5",
			timestamp: now + 13,
			stopReason: "toolUse",
			content: [
				call,
				{ type: "text", text: "`NO_REPLY`" },
				{ ...call, id: "call-2" },
				{ type: "text", text: "NO_REPLY" },
			],
		};
		// Restored from momo-journal (journal.rs conversation_messages_to_omp_transcript: no stopReason, no timestamp).
		const journalRestored: AgentMessage = {
			role: "assistant",
			entryId: "agy-conv-1:e-6",
			content: [{ type: "text", text: "**NO_REPLY**" }],
		};
		served = [
			user,
			toolAndDressed,
			result,
			{ ...result, toolCallId: "call-2" },
			acpMessageEnd,
			splitChunks,
			narratedBare,
			journalRestored,
		];
		await open();
		await act(async () => hydrateSession());
		expect(cards()).toBe(1);
		expect(text()).toContain("빌드 지켜봐줘");
		expect(text()).not.toContain("NO_REPLY");
		expect(text()).not.toContain("NO_");
	});

	it("never renders bare NO_REPLY even when MessageBubble is mounted directly", async () => {
		installOmp();
		host = document.createElement("div") as unknown as HTMLElement;
		document.body.append(host as never);
		root = createRoot(host as unknown as Element);
		const direct: AgentMessage[] = [
			{
				role: "assistant",
				stopReason: null as unknown as string,
				content: [
					{ type: "text", text: "NO_" },
					{ type: "text", text: "REPLY" },
				],
				timestamp: now + 20,
			},
			{
				role: "assistant",
				stopReason: "stop",
				content: [{ type: "text", text: "NO_REPLY 또 있네" }],
				timestamp: now + 21,
			},
			{
				role: "assistant",
				stopReason: "stop",
				content: [{ type: "text", text: "NO_REPLY를 숨겼습니다" }],
				timestamp: now + 22,
			},
		];
		await act(async () =>
			root?.render(
				<I18nProvider>
					{direct.map((message, index) => (
						<MessageBubble key={index} message={message} />
					))}
				</I18nProvider>,
			),
		);
		expect(text()).toContain("NO_REPLY 또 있네");
		expect(text()).toContain("NO_REPLY를 숨겼습니다");
		expect(host.querySelectorAll(".omp-assistant-turn")).toHaveLength(2);
	});

	it("never shows in a reloaded history of a worked turn and its four quiet ends", async () => {
		served = [user, step, result, ...quiet];
		await open();
		await act(async () => hydrateSession());
		expect(useMessagesStore.getState().messages).toHaveLength(served.length);
		expect(cards()).toBe(1);
		expect(text()).toContain("빌드 지켜봐줘");
		expect(text()).not.toContain("NO_REPLY");
	});

	it("keeps a reply that only mentions NO_REPLY, live and reloaded", async () => {
		const mention: AgentMessage = {
			role: "assistant",
			content: [{ type: "text", text: MENTION }],
			timestamp: now + 3,
			stopReason: "end_turn",
		};
		served = [user, step, result, mention];
		await open();
		await act(async () => hydrateSession());
		expect(text()).toContain(MENTION);
		expect(cards()).toBe(1);
	});
});
