/**
 * What a window and a paired device read of a streaming `message_update` and of a subagent's frames: the link's copy
 * of the slimming rule (`link-events.ts`; the core slims the windows' stream, `remote/events/slim.rs`, held to these
 * rows by `link-events-core.test.ts`). Captured as `message-update-slim` and, for {@link slimSubagentFrame}, beside it.
 */
import { afterAll, describe, expect, it, vi } from "vitest";
import { createMessagesStore } from "../../renderer/stores/messages";
import { createToolsStore, selectToolEntry } from "../../renderer/stores/tools";
import type {
	AgentMessage,
	AgentSessionEvent,
	AssistantMessageEvent,
	MessageContent,
	SubagentFrame,
} from "../../shared/rpc-types";
import {
	createLinkEventDecoder,
	createLinkEventEncoder,
	createMessageUpdateSlimmer,
	slimMessageUpdate,
	slimSubagentFrame,
} from "./link-events";
import { writeCaptured } from "./link-events-capture";

vi.mock("./link-events", async importOriginal =>
	(await import("./link-events-capture")).captureModule(await importOriginal<object>()),
);
afterAll(() => writeCaptured("message-update-slim"));

type MessageUpdate = Extract<AgentSessionEvent, { type: "message_update" }>;

const usage = { input: 10, output: 42, totalTokens: 52 };

function snapshot(timestamp: number): AgentMessage {
	return {
		role: "assistant",
		timestamp,
		usage,
		api: "anthropic-messages",
		provider: "anthropic",
		model: "claude",
		content: [
			{ type: "thinking", thinking: "plan ".repeat(200) },
			{ type: "text", text: "answer ".repeat(200) },
			{
				type: "toolCall",
				id: "call-1",
				name: "write",
				arguments: { path: "a.ts", content: "x".repeat(500) },
				partialArgs: `{"path":"a.ts","content":"${"x".repeat(500)}`,
			},
		],
	};
}

function update(timestamp: number, assistantMessageEvent: AssistantMessageEvent): MessageUpdate {
	return { type: "message_update", messageId: "msg-1", message: snapshot(timestamp), assistantMessageEvent };
}

describe("slimMessageUpdate", () => {
	it("text_delta keeps role, timestamp, usage and the delta", () => {
		const slim = slimMessageUpdate(
			update(7, { type: "text_delta", contentIndex: 1, delta: "next", partial: snapshot(7) }),
		);
		expect(slim).toEqual({
			type: "message_update",
			messageId: "msg-1",
			message: { role: "assistant", timestamp: 7, usage },
			assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "next" },
		});
	});

	it("thinking_delta keeps role, timestamp, usage and the delta", () => {
		const slim = slimMessageUpdate(
			update(7, { type: "thinking_delta", contentIndex: 0, delta: "hmm", partial: snapshot(7) }),
		);
		expect(slim.message).toEqual({ role: "assistant", timestamp: 7, usage });
		expect(slim.assistantMessageEvent).toEqual({ type: "thinking_delta", contentIndex: 0, delta: "hmm" });
	});

	it("toolcall_delta keeps only the streamed toolCall block's id and name at its index", () => {
		const slim = slimMessageUpdate(
			update(7, { type: "toolcall_delta", contentIndex: 2, delta: '"}', partial: snapshot(7) }),
		);
		expect(slim.message).toEqual({ role: "assistant", timestamp: 7, usage });
		const ame = slim.assistantMessageEvent;
		expect(ame).toMatchObject({ type: "toolcall_delta", contentIndex: 2, delta: '"}' });
		const content = ame.partial?.content;
		if (!Array.isArray(content)) throw new Error("toolCall block missing");
		expect(Object.keys(content)).toEqual(["2"]);
		expect(content[2]).toEqual({ type: "toolCall", id: "call-1", name: "write", arguments: {} });
		expect(Object.keys(ame.partial ?? {}).sort()).toEqual(["content", "role"]);
	});

	it("drops snapshot fields of stream events outside the declared union", () => {
		// text_end carries the finished block text; done carries the whole message.
		const textEnd = { type: "text_end", contentIndex: 1, content: "answer ".repeat(200), partial: snapshot(7) };
		const done = { type: "done", reason: "stop", message: snapshot(7) };
		for (const [wire, kept] of [
			[textEnd, { type: "text_end", contentIndex: 1 }],
			[done, { type: "done", reason: "stop" }],
		] as const) {
			const slim = slimMessageUpdate({
				type: "message_update",
				message: snapshot(7),
				assistantMessageEvent: wire as unknown as AssistantMessageEvent,
			});
			expect(slim.assistantMessageEvent).toEqual(kept);
		}
	});

	it("omits absent timestamp and usage instead of inventing them", () => {
		const slim = slimMessageUpdate({
			type: "message_update",
			message: { role: "assistant", content: [{ type: "text", text: "a" }] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "b" },
		});
		expect(slim.message).toEqual({ role: "assistant" });
	});
});

describe("createMessageUpdateSlimmer", () => {
	it("forwards each message's first update in full and slims the rest", () => {
		const slimmer = createMessageUpdateSlimmer();
		const first = update(1, { type: "text_delta", contentIndex: 1, delta: "a", partial: snapshot(1) });
		const second = update(1, { type: "text_delta", contentIndex: 1, delta: "b", partial: snapshot(1) });
		const start: AgentSessionEvent = { type: "agent_start" };
		const batch = [start, first, second];
		const out = slimmer(batch);
		expect(out[0]).toBe(start);
		expect(out[1]).toBe(first);
		expect(out[2]).toEqual(slimMessageUpdate(second));
		// The shared batch is never mutated (the run-tracking listener reads it too).
		expect(batch[2]).toBe(second);

		const third = update(1, { type: "text_delta", contentIndex: 1, delta: "c", partial: snapshot(1) });
		expect(slimmer([third])[0]).toEqual(slimMessageUpdate(third));
		// A new message (new timestamp) opens with a full snapshot again.
		const next = update(2, { type: "text_delta", contentIndex: 1, delta: "d", partial: snapshot(2) });
		expect(slimmer([next])[0]).toBe(next);
	});

	it("returns the batch itself when nothing is slimmed", () => {
		const slimmer = createMessageUpdateSlimmer();
		const batch: AgentSessionEvent[] = [{ type: "agent_start" }, { type: "turn_start" }];
		expect(slimmer(batch)).toBe(batch);
	});

	it("a fresh slimmer (tab became visible) resends the full snapshot of an in-flight message", () => {
		const before = createMessageUpdateSlimmer();
		before([update(1, { type: "text_delta", contentIndex: 1, delta: "a", partial: snapshot(1) })]);
		const after = createMessageUpdateSlimmer();
		const resumed = update(1, { type: "text_delta", contentIndex: 1, delta: "b", partial: snapshot(1) });
		expect(after([resumed])[0]).toBe(resumed);
	});

	it("gives slimmers that stand at the same message the very same batch, and one that stands elsewhere its own", () => {
		const delta = (timestamp: number, text: string) =>
			update(timestamp, { type: "text_delta", contentIndex: 1, delta: text, partial: snapshot(timestamp) });
		const first = delta(1, "a");
		const windows = [createMessageUpdateSlimmer(), createMessageUpdateSlimmer()];
		for (const slim of windows) slim([first]);
		// A window that became visible just now has sent nothing whole yet.
		const joined = createMessageUpdateSlimmer();
		const batch = [delta(1, "b"), delta(1, "c")];
		const [one, two] = windows.map(slim => slim(batch));
		expect(one).toBe(two);
		expect(one).toEqual(batch.map(slimMessageUpdate));
		const own = joined(batch);
		expect(own).not.toBe(one);
		expect(own).toEqual([batch[0], slimMessageUpdate(batch[1] as MessageUpdate)]);
		// Each went on from where its own batch left it: all three now stand at the same message.
		const next = [delta(1, "d")];
		const outs = [...windows, joined].map(slim => slim(next));
		expect(new Set(outs).size).toBe(1);
		expect(outs[0]).toEqual(next.map(slimMessageUpdate));
	});
});

describe("renderer stores on slimmed updates", () => {
	it("a tab that joins mid-message streams the same text and tool call as from full snapshots", () => {
		// Progressive snapshots of one reply: text "Hello world", then a write call.
		const at = (text: string, args?: string): AgentMessage => ({
			role: "assistant",
			timestamp: 5,
			usage,
			content: [
				{ type: "text", text },
				...(args === undefined
					? []
					: [{ type: "toolCall" as const, id: "call-9", name: "write", arguments: {}, partialArgs: args }]),
			],
		});
		// omp aliases the snapshot as both `message` and `partial`.
		const progressive = (ame: AssistantMessageEvent & { partial: AgentMessage }): MessageUpdate => ({
			type: "message_update",
			message: ame.partial,
			assistantMessageEvent: ame,
		});
		const wire: AgentSessionEvent[] = [
			// The tab became visible here: it never saw message_start.
			progressive({ type: "text_delta", contentIndex: 0, delta: "lo", partial: at("Hello") }),
			progressive({ type: "text_delta", contentIndex: 0, delta: " world", partial: at("Hello world") }),
			progressive({ type: "toolcall_delta", contentIndex: 1, delta: '{"pa', partial: at("Hello world", '{"pa') }),
			progressive({
				type: "toolcall_delta",
				contentIndex: 1,
				delta: 'th":"a"}',
				partial: at("Hello world", '{"path":"a"}'),
			}),
		];
		const slimmed = createMessageUpdateSlimmer()(wire);
		expect(slimmed.filter((event, index) => event !== wire[index])).toHaveLength(3);

		const full = createMessagesStore();
		const slim = createMessagesStore();
		full.getState().applyEvents(wire);
		slim.getState().applyEvents(slimmed);
		expect(slim.getState().streamingText).toBe("Hello world");
		expect(slim.getState().streamingText).toBe(full.getState().streamingText);
		const { liveReportedTokens } = full.getState().turnMeter;
		expect(slim.getState().turnMeter).toMatchObject({ liveReportedTokens });

		const fullTools = createToolsStore();
		const slimTools = createToolsStore();
		fullTools.getState().applyEvents(wire);
		slimTools.getState().applyEvents(slimmed);
		const entry = selectToolEntry(slimTools.getState(), "call-9");
		expect(entry).toMatchObject({ toolName: "write", status: "pending", streamingArgs: '{"path":"a"}' });
		expect({ ...entry, startTime: 0 }).toEqual({ ...selectToolEntry(fullTools.getState(), "call-9"), startTime: 0 });
	});
});

describe("a narration block streaming", () => {
	// Anthropic streams prose to the person as a thinking block; stock flags it `narration` only when the block closes.
	const reasoning = "Split the CI timing first.";
	const said = "CI 시간도 같이 볼게요.";
	function stream(timestamp: number): AgentSessionEvent[] {
		const at = (content: MessageContent[]): AgentMessage => ({ role: "assistant", timestamp, content });
		const events: AgentSessionEvent[] = [{ type: "message_start", message: at([]) }];
		const push = (content: MessageContent[], event: AssistantMessageEvent) =>
			events.push({
				type: "message_update",
				messageId: "m",
				message: at(content),
				assistantMessageEvent: { ...event, partial: at(content) },
			});
		const thought: MessageContent = { type: "thinking", thinking: reasoning };
		push([thought], { type: "thinking_delta", contentIndex: 0, delta: reasoning });
		push([thought, { type: "thinking", thinking: said }], { type: "thinking_delta", contentIndex: 1, delta: said });
		const closed: MessageContent[] = [thought, { type: "thinking", thinking: said, narration: true }];
		push(closed, { type: "thinking_end", contentIndex: 1, content: said } as AssistantMessageEvent);
		push([...closed, { type: "toolCall", id: "c1", name: "bash", arguments: {} }], {
			type: "toolcall_delta",
			contentIndex: 2,
			delta: "{",
		});
		return events;
	}

	it("becomes the streaming reply once stock closes it, in this computer's window and on a paired device", () => {
		const raw = stream(11);
		const encoder = createLinkEventEncoder();
		const decoder = createLinkEventDecoder();
		const paired = raw.flatMap(event => decoder.events(JSON.parse(JSON.stringify(encoder.events([event])))));
		for (const delivered of [createMessageUpdateSlimmer()(raw), paired]) {
			const store = createMessagesStore();
			store.getState().applyEvents(delivered.slice(0, 3));
			expect(store.getState()).toMatchObject({ streamingText: "", streamingThinking: reasoning + said });
			store.getState().applyEvents(delivered.slice(3));
			expect(store.getState()).toMatchObject({ streamingText: said, streamingThinking: reasoning });
		}
	});
});

const subagentReply = (text: string): AgentMessage => ({
	role: "assistant",
	content: [{ type: "text", text }],
	timestamp: 7,
	usage: { input: 1, output: 9, totalTokens: 10 },
});

const delta = (text: string): SubagentFrame => ({
	type: "subagent_event",
	payload: {
		id: "scout",
		event: {
			type: "message_update",
			message: subagentReply(text),
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "!", partial: subagentReply(text) },
		},
	},
});

describe("slimSubagentFrame", () => {
	it("drops the accumulated reply from message updates but keeps what the surface reads", () => {
		const frame = delta("x".repeat(10_000));
		const forwarded = slimSubagentFrame(frame);
		if (forwarded?.type !== "subagent_event" || forwarded.payload.event.type !== "message_update")
			throw new Error("expected a message update");
		expect(forwarded.payload.id).toBe("scout");
		expect(forwarded.payload.event.message).toEqual({
			role: "assistant",
			timestamp: 7,
			usage: { input: 1, output: 9, totalTokens: 10 },
		});
		expect(forwarded.payload.event.assistantMessageEvent).toEqual({
			type: "text_delta",
			contentIndex: 0,
			delta: "!",
		});
		expect(JSON.stringify(forwarded).length).toBeLessThan(400);
		// The sidecar's frame (shared with other listeners) is never mutated.
		expect(frame.type === "subagent_event" && frame.payload.event.type === "message_update").toBe(true);
		if (frame.type === "subagent_event" && frame.payload.event.type === "message_update")
			expect(frame.payload.event.assistantMessageEvent.partial).toBeDefined();
	});

	it("sends a subagent's turn end as its type and its messages without request bookkeeping", () => {
		const event = (value: unknown): SubagentFrame =>
			({ type: "subagent_event", payload: { id: "scout", event: value } }) as SubagentFrame;
		const bookkept = {
			...subagentReply("done"),
			inputTransformations: [{ type: "thinking_dropped" }],
			requestControls: {},
		};
		const result = { role: "toolResult", toolCallId: "c1", content: [{ type: "text", text: "x".repeat(4000) }] };
		expect(slimSubagentFrame(event({ type: "turn_end", message: bookkept, toolResults: [result] }))).toEqual(
			event({ type: "turn_end" }),
		);
		expect(slimSubagentFrame(event({ type: "message_end", message: bookkept }))).toEqual(
			event({ type: "message_end", message: subagentReply("done") }),
		);
		const plain = event({ type: "tool_execution_start", toolCallId: "c1", toolName: "read", args: {} });
		expect(slimSubagentFrame(plain)).toBe(plain);
	});
});
