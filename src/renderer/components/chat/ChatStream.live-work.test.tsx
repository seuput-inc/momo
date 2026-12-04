/**
 * The running turn's work card (the owner's report, 4 Dec 2026: "채팅에 작업중일때 뭘 하는지 보여주는 작업박스가
 * 없어짐"). While a turn works, the transcript shows one live card under the prompt: what the agent thinks, the call it
 * streams or runs, the calls it finished; the reply streams below it, and the card settles into the turn's summary.
 *
 * Frames go through `useRpcEvents` as main delivers them. The Provider CLI turns are the frames the core's transcript
 * bridge sends (`agent-live-work*.json`, pinned by the Rust tests in `agent_live_work.rs`); the omp turn is stock's
 * shape. A bridge that kept one assistant message open for the whole turn lost the card between calls.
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
import { selectToolEntry, useToolsStore } from "../../stores/tools";
import { selectLiveStep } from "./work/live-step";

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
const { useRpcEvents } = await import("../../hooks/use-rpc-events");
const { hydrateSession } = await import("../../hooks/session-hydration");

/** The frames of a bridge fixture `agent-live-work*.json`. */
function fixture(name: string): AgentSessionEvent[] {
	return JSON.parse(
		readFileSync(new URL(`../../../../native/momo/crates/core/src/sidecar/tests/${name}`, import.meta.url), "utf8"),
	);
}

const PROVIDER_CLI_TURN = fixture("agent-live-work.json");

type Batch = (events: AgentSessionEvent[], tabId: string) => void;
let deliver: Batch = () => {};
let streaming = false;
/** What `get_transcript_page` serves: the host's transcript when the window opens. */
let served: AgentMessage[] = [];
/** What `get_state` says runs now (`runningToolCallIds`): a non-omp lane's, absent from stock's. */
let runningIds: string[] | undefined;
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
	served = [];
	runningIds = undefined;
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

/** The messages `frames` ended, in order: what the host's transcript holds after them. */
function endedMessages(frames: AgentSessionEvent[]): AgentMessage[] {
	return frames.flatMap(event => (event.type === "message_end" ? [event.message] : []));
}

/** The tool entries of the store, live and finished, by entry key. */
function toolEntries() {
	const state = useToolsStore.getState();
	return new Map([...state.finishedTools, ...state.liveTools]);
}

/** The entry the running card previews live (`selectLiveStep` over every call the store holds). */
function liveStepEntry() {
	const state = useToolsStore.getState();
	const keys = [...toolEntries().keys()];
	const step = selectLiveStep(keys, { get: key => selectToolEntry(state, key) }, false);
	return step?.kind === "tool" ? selectToolEntry(state, step.id) : undefined;
}

describe("a window that opens a Provider CLI tab mid-turn", () => {
	// Item 176 review, BLOCKER 1: the Read call ended and the Bash call runs without output when another window (a
	// paired computer, or this one back on the tab) reads the tab. It reads the host's transcript so far.
	const frames = PROVIDER_CLI_TURN;
	const cut = upTo(frames, isType("tool_execution_start"), 2);

	it("shows the steps so far and the call running now, then commits each once", async () => {
		served = endedMessages(frames.slice(0, cut));
		streaming = true;
		await open();
		// The window reads the tab as one opening it, or coming back to it, does.
		await act(async () => hydrateSession());
		let view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(true);
		const live = [...useToolsStore.getState().liveTools.values()];
		expect(live).toHaveLength(1);
		expect(live[0]?.toolName).toBe("Bash");
		expect(live[0]?.args).toEqual({ command: "bun test" });
		expect(view.cardText).toContain("bun test");
		expect(view.at("설정 포트를 확인하고 테스트를 돌려줘")).toBeLessThan(view.cardAt());

		await play(frames.slice(cut));
		view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(false);
		const rows = useMessagesStore.getState().messages;
		const ids = rows.map(message => message.entryId);
		expect(new Set(ids).size).toBe(ids.length);
		expect(rows.map(message => message.role)).toEqual([
			"user",
			"assistant",
			"toolResult",
			"assistant",
			"toolResult",
			"assistant",
		]);
		expect(useMessagesStore.getState().liveMessages).toHaveLength(0);
		const tools = [...toolEntries().values()];
		expect(tools.map(entry => [entry.toolName, entry.status])).toEqual([
			["Read", "done"],
			["Bash", "done"],
		]);
		expect(view.at("포트는 5199이고 테스트 3개가 통과합니다.")).toBeGreaterThan(view.cardAt());
	});
});

describe("a step with two calls run one after the other", () => {
	// Item 176 review, BLOCKER 2: a direct API response asks for `sleep 10`, then README.md; the adapter runs them in
	// that order. The step ends once and each call starts when it runs.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));
	const second = upTo(frames, isType("tool_execution_start"), 2);

	it("shows the first call running and the second waiting, then each in its turn", async () => {
		await open();
		await play(frames.slice(0, first));
		const waiting = [...toolEntries().values()];
		expect(waiting.map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "running"],
			["read_file", "pending"],
		]);
		expect(liveStepEntry()?.args).toEqual({ command: "sleep 10" });
		expect(transcript().running).toBe(true);

		await play(frames.slice(first, second));
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "done"],
			["read_file", "running"],
		]);
		expect(liveStepEntry()?.args).toEqual({ path: "README.md" });

		await play(frames.slice(second));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(false);
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "done"],
			["read_file", "done"],
		]);
	});

	it("never runs the second call when the turn stops during the first", async () => {
		await open();
		const played = frames.slice(0, first);
		await play(played);
		// The bridge's end of a turn stopped there: the step keeps its end, an empty aborted step ends the turn.
		const ended = endedMessages(played);
		const step = ended.at(-1);
		const stop: AgentMessage = {
			role: "assistant",
			content: [],
			timestamp: Number(step?.timestamp ?? 0) + 1,
			stopReason: "aborted",
			errorMessage: "Request was aborted",
			entryId: "direct:s3:e-9",
		} as AgentMessage;
		await play([
			{ type: "message_start", message: stop },
			{ type: "message_end", message: stop },
			{ type: "turn_end", message: stop },
			{ type: "agent_end", messages: [...ended, stop], isTerminal: true },
		] as AgentSessionEvent[]);
		const view = transcript();
		expect(view.running).toBe(false);
		expect(view.cards).toBe(1);
		const settled = [...toolEntries().values()].map(entry => [entry.toolName, entry.status]);
		expect(settled).toEqual([
			["run_command", "aborted"],
			["read_file", "aborted"],
		]);
		expect(cardState()).toBe("interrupted");
	});
});

/** The work card's `data-state`. */
function cardState(): string | null {
	return host.querySelector("section.omp-execution-group")?.getAttribute("data-state") ?? null;
}

describe("a turn that stops or fails after its call succeeded", () => {
	// Item 176 review, BLOCKER 3: the Read call succeeded, then the person stopped the turn, or the model's next
	// request failed, before the model said anything more.
	for (const [name, state] of [
		["agent-live-work-stopped.json", "interrupted"],
		["agent-live-work-failed.json", "failed"],
	] as const) {
		it(`keeps the call's success and reads the card as ${state}`, async () => {
			const frames = fixture(name);
			await open();
			await play(frames);
			const view = transcript();
			expect(view.cards).toBe(1);
			expect(view.running).toBe(false);
			expect(cardState()).toBe(state);
			expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([["Read", "done"]]);
			expect(useSessionStore.getState().isStreaming).toBe(false);
		});
	}
});

/** Order of the transcript's messages by entry. */
function entryOrder(): (string | undefined)[] {
	return useMessagesStore.getState().messages.map(message => message.entryId);
}

describe("a window that opens a step's two calls mid-turn", () => {
	// Item 176 delta review, BLOCKER 1: `sleep 10` runs and README.md waits for it when another window reads the tab.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));

	it("shows the call the host runs as running and the other waiting", async () => {
		served = endedMessages(frames.slice(0, first));
		streaming = true;
		runningIds = ["call_sleep"];
		await open();
		await act(async () => hydrateSession());
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "running"],
			["read_file", "pending"],
		]);
		expect(liveStepEntry()?.args).toEqual({ command: "sleep 10" });
		expect(transcript().running).toBe(true);
		expect(host.querySelector(".omp-work-parallel")).toBeNull();

		await play(frames.slice(first));
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "done"],
			["read_file", "done"],
		]);
		const ids = entryOrder();
		expect(new Set(ids).size).toBe(ids.length);
	});
});

describe("the running card's list of calls running at once", () => {
	// Item 176 delta review, BLOCKER 2: one call runs and the next waits: nothing runs at the same time.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));

	/** The list shows once calls have overlapped for a moment (`PICKS_APPEAR_MS`): wait past it. */
	async function settle(): Promise<void> {
		await act(async () => {
			await new Promise(resolve => setTimeout(resolve, 300));
		});
	}

	it("lists no parallel calls while one runs and the next waits", async () => {
		await open();
		await play(frames.slice(0, first));
		await settle();
		expect(host.querySelector(".omp-work-parallel")).toBeNull();
	});

	it("lists both calls when both run", async () => {
		await open();
		await play(frames.slice(0, first));
		await play([
			{
				type: "tool_execution_start",
				toolCallId: "call_readme",
				toolName: "read_file",
				args: { path: "README.md" },
			},
		] as AgentSessionEvent[]);
		await settle();
		expect([...toolEntries().values()].map(entry => entry.status)).toEqual(["running", "running"]);
		expect(host.querySelector(".omp-work-parallel")?.querySelectorAll("li")).toHaveLength(2);
	});
});

describe("a prompt sent while the turn runs", () => {
	// Item 176 delta review, BLOCKER 3: the steer reads after the build call both when the turn commits and when a
	// window reads the tab afterwards.
	const frames = fixture("agent-live-work-steer.json");
	const end = frames.at(-1) as Extract<AgentSessionEvent, { type: "agent_end" }>;

	it("sits in the same place in the commit and in a reload", async () => {
		await open();
		await play(frames);
		const committed = entryOrder();
		expect(committed).toEqual(end.messages?.map(message => message.entryId));
		expect(useMessagesStore.getState().messages.map(message => message.role)).toEqual([
			"user",
			"assistant",
			"toolResult",
			"user",
			"assistant",
		]);
		await act(async () => root?.unmount());
		useMessagesStore.getState().reset();
		useToolsStore.getState().reset();
		served = end.messages ?? [];
		await open();
		await act(async () => hydrateSession());
		expect(entryOrder()).toEqual(committed);
	});
});

describe("a turn the provider's content filter stopped after a call", () => {
	// Item 176 delta review, BLOCKER 4: `finish_reason: "content_filter"` and `[DONE]`, no error of its own.
	it("reads the card as failed", async () => {
		await open();
		await play(fixture("agent-live-work-filtered.json"));
		expect(transcript().running).toBe(false);
		expect(cardState()).toBe("failed");
	});
});

describe("an omp turn whose error the auto-retry answered past", () => {
	// Item 176 delta review, BLOCKER 5: stock keeps the error it recovered from (`retryRecovery`) in the transcript.
	const at = Date.now() - 60_000;
	const user: AgentMessage = {
		role: "user",
		content: [{ type: "text", text: "빌드해줘" }],
		timestamp: at,
		entryId: "e1",
	};
	const call = { type: "toolCall" as const, id: "call-1", name: "bash", arguments: { command: "bun run build" } };
	const step: AgentMessage = {
		role: "assistant",
		content: [call],
		timestamp: at + 1,
		stopReason: "toolUse",
		entryId: "e2",
	};
	const result: AgentMessage = {
		role: "toolResult",
		toolCallId: "call-1",
		toolName: "bash",
		content: [{ type: "text", text: "built" }],
		timestamp: at + 2,
		entryId: "e3",
	};
	const error = (recovered: boolean): AgentMessage => ({
		role: "assistant",
		content: [],
		timestamp: at + 3,
		stopReason: "error",
		errorMessage: "overloaded_error",
		entryId: "e4",
		...(recovered ? { retryRecovery: { status: "recovered" } } : {}),
	});
	const reply: AgentMessage = {
		role: "assistant",
		content: [{ type: "text", text: "빌드가 끝났습니다." }],
		timestamp: at + 4,
		stopReason: "stop",
		entryId: "e5",
	};

	it("reads the card as complete when the retry answered", async () => {
		served = [user, step, result, error(true), reply];
		await open();
		await act(async () => hydrateSession());
		expect(cardState()).toBe("complete");
	});

	it("reads the card as failed when the error ended the turn", async () => {
		served = [user, step, result, error(false)];
		await open();
		await act(async () => hydrateSession());
		expect(cardState()).toBe("failed");
	});
});
