import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, it } from "vitest";
import type { AgentMessage, AgentSessionEvent } from "../../shared/rpc-types";
import { reportLatency } from "../test-support/interaction-latency";
import { createMessagesStore, mergeFetchedTranscript, useMessagesStore } from "./messages";

const streamingMessage: AgentMessage = {
	role: "assistant",
	content: [],
	timestamp: 1,
};

function delta(text: string): AgentSessionEvent {
	return {
		type: "message_update",
		message: streamingMessage,
		assistantMessageEvent: {
			type: "text_delta",
			contentIndex: 0,
			delta: text,
			partial: streamingMessage,
		},
	};
}

function userMessage(entryId: string): AgentMessage {
	return { role: "user", content: entryId, timestamp: Number(entryId.length), entryId };
}

beforeEach(() => useMessagesStore.getState().reset());

describe("older transcript pages", () => {
	it("keeps a waiting echo stable through an idle refresh and matches duplicate deliveries one for one", () => {
		const store = createMessagesStore();
		const echo: AgentMessage = { ...userMessage("waiting"), optimistic: true };
		const delivery = userMessage("delivered");
		store.setState({ liveMessages: [delivery, echo, { ...delivery }] });
		store.getState().reconcileFetched([delivery]);
		expect(store.getState().liveMessages).toEqual([echo, delivery]);
		store.getState().clearDeliveredLiveMessages();
		const before = store.getState();
		expect(before.liveMessages).toEqual([echo]);
		before.clearDeliveredLiveMessages();
		expect(store.getState()).toBe(before);
	});

	it("prepends in transcript order and dedupes entry ids without a live-arrival signal", () => {
		const store = createMessagesStore();
		const newest = userMessage("newest");
		store.setState({ messages: [userMessage("middle"), newest], prevCursor: "older" });
		store.getState().prependPage({
			messages: [userMessage("first"), userMessage("first"), userMessage("second"), userMessage("middle")],
			totalMessages: 4,
		});
		expect(store.getState().messages.map(message => message.entryId)).toEqual([
			"first",
			"second",
			"middle",
			"newest",
		]);
		expect(store.getState().messages.at(-1)).toBe(newest);
		expect(store.getState().prevCursor).toBeUndefined();
		expect(store.getState().lastAppended).toEqual([]);
		store.getState().appendMessage(userMessage("live"));
		expect(store.getState().messages.at(-1)?.entryId).toBe("live");
	});
});

describe("messages streaming snapshots", () => {
	it("preserves the next reply and follow-up regardless of event batch boundaries", () => {
		const previous: AgentMessage = { role: "assistant", content: "previous", timestamp: 0, entryId: "previous" };
		const followUp: AgentMessage = { role: "user", content: "next request", timestamp: 2 };
		const events: AgentSessionEvent[] = [
			{ type: "message_end", message: previous },
			{ type: "agent_end", messages: [previous], isTerminal: false },
			{ type: "message_start", message: followUp },
			{ type: "message_end", message: followUp },
			{ type: "message_start", message: streamingMessage },
			delta("new reply"),
		];
		for (let cuts = 0; cuts < 2 ** (events.length - 1); cuts++) {
			const store = createMessagesStore();
			let start = 0;
			for (let end = 1; end <= events.length; end++) {
				if (end < events.length && !(cuts & (1 << (end - 1)))) continue;
				store.getState().applyEvents(events.slice(start, end));
				start = end;
			}
			expect(store.getState()).toMatchObject({
				messages: [previous],
				liveMessages: [followUp],
				streamingMessage,
				streamingText: "new reply",
			});
		}
	});

	it("starts a new stream from an empty buffer even when the start and delta share a batch", () => {
		useMessagesStore.setState({ streamingText: "old stream" });

		useMessagesStore.getState().applyEvents([{ type: "message_start", message: streamingMessage }, delta("new")]);

		expect(useMessagesStore.getState().streamingText).toBe("new");
	});

	it("keeps the assistant stream when an atomic background message arrives", () => {
		const notice: AgentMessage = {
			role: "custom",
			customType: "background",
			content: "Background task completed",
			timestamp: 2,
		};
		useMessagesStore
			.getState()
			.applyEvents([
				{ type: "message_start", message: streamingMessage },
				delta("Before "),
				{ type: "message_start", message: notice },
				{ type: "message_end", message: notice },
				delta("after"),
			]);
		expect(useMessagesStore.getState()).toMatchObject({
			streamingMessage,
			streamingText: "Before after",
			liveMessages: [notice],
		});
	});

	it("clears partial assistant buffers without deleting an optimistic user prompt", () => {
		const optimistic: AgentMessage = { role: "user", content: "send now", timestamp: 2, optimistic: true };
		useMessagesStore.getState().appendLiveMessage(optimistic);
		useMessagesStore.setState({
			streamingMessage,
			streamingText: "partial",
			streamingThinking: "thinking",
		});

		useMessagesStore.getState().clearStreaming();

		expect(useMessagesStore.getState().liveMessages).toEqual([optimistic]);
		expect(useMessagesStore.getState().streamingMessage).toBeNull();
	});
});

describe("attaching to a message already streaming", () => {
	// A background tab's frames are not forwarded, so after the user switches to
	// it mid-reply the first event it sees is a message_update, not message_start.
	function partialUpdate(timestamp: number, text: string, delta: string): AgentSessionEvent {
		const partial: AgentMessage = {
			role: "assistant",
			content: [
				{ type: "thinking", thinking: "plan" },
				{ type: "text", text },
			],
			timestamp,
		};
		return {
			type: "message_update",
			message: partial,
			assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta, partial },
		};
	}

	it("adopts the in-flight message from the update's snapshot without doubling its delta", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([partialUpdate(5, "Hello", "lo")]);
		expect(store.getState()).toMatchObject({
			streamingMessage: { role: "assistant", content: [], timestamp: 5 },
			streamingText: "Hello",
			streamingThinking: "plan",
		});

		store.getState().applyEvents([partialUpdate(5, "Hello!", "!")]);
		expect(store.getState().streamingText).toBe("Hello!");
	});

	it("replaces a stale stream left from a message that ended while the tab was away", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([{ type: "message_start", message: streamingMessage }, delta("old reply")]);
		store.getState().applyEvents([partialUpdate(5, "New", "New")]);
		expect(store.getState()).toMatchObject({ streamingMessage: { timestamp: 5 }, streamingText: "New" });
	});

	it("takes a whole snapshot of the message it streams over a buffer that missed deltas (a page that lost its link)", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([partialUpdate(5, "One. ", "One. ")]);
		// Deltas in the middle never arrived; main then sends the message whole again (resnapshotWindow).
		store.getState().applyEvents([partialUpdate(5, "One. Two. Three. ", "Three. ")]);
		expect(store.getState().streamingText).toBe("One. Two. Three. ");
	});

	it("resumes a delta-only reply with its text and thinking before more tokens or a history read", () => {
		const shown = createMessagesStore();
		const restored = createMessagesStore();
		const message = { role: "assistant" as const, timestamp: 12, entryId: "reply" };
		const native = (text: string): AgentSessionEvent[] => [
			{
				type: "message_update",
				messageId: "step",
				message,
				assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: text.toLowerCase() },
			},
			{
				type: "message_update",
				messageId: "step",
				message,
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: text },
			},
		];
		for (const store of [shown, restored]) {
			store.getState().applyEvents([{ type: "message_start", messageId: "step", message }, ...native("A")]);
		}
		shown.getState().applyEvents(native("B"));
		restored.getState().applyEvents([
			{
				type: "message_update",
				messageId: "step",
				message: {
					...message,
					content: [
						{ type: "thinking", thinking: "ab" },
						{ type: "text", text: "AB" },
					],
				},
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "" },
			},
		]);
		expect(restored.getState()).toMatchObject({ streamingText: "AB", streamingThinking: "ab" });
		for (const store of [shown, restored]) {
			store.getState().applyEvents(native("C"));
			store.getState().reconcileFetched([]);
			expect(store.getState()).toMatchObject({
				streamingMessage: message,
				streamingText: "ABC",
				streamingThinking: "abc",
			});
		}
	});

	it("restores narration when a hidden window missed only thinking_end and ignores older snapshots", () => {
		const shown = createMessagesStore();
		const restored = createMessagesStore();
		const message = { role: "assistant" as const, timestamp: 12 };
		const thinking = { type: "thinking" as const, thinking: "AB" };
		const open: AgentSessionEvent = {
			type: "message_update",
			message: { ...message, content: [thinking] },
			assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: "AB" },
		};
		const narrated = { ...message, content: [{ ...thinking, narration: true }] };
		const end: AgentSessionEvent = {
			type: "message_update",
			message: narrated,
			assistantMessageEvent: { type: "thinking_end", contentIndex: 0, partial: narrated },
		};
		for (const store of [shown, restored]) store.getState().applyEvents([open]);
		shown.getState().applyEvents([{ ...end, message }]);
		restored.getState().applyEvents([
			{
				type: "message_update",
				message: narrated,
				assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "" },
			},
		]);
		for (const store of [restored, shown]) {
			expect(store.getState()).toMatchObject({
				streamingText: "AB",
				streamingThinking: "",
				streamingTextBlocks: [{ index: 0, start: 0 }],
			});
			store.getState().applyEvents([
				open,
				{
					type: "message_update",
					message,
					assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "C" },
				},
			]);
			expect(store.getState()).toMatchObject({ streamingText: "ABC", streamingThinking: "" });
			store.getState().applyEvents([end]);
			expect(store.getState()).toMatchObject({ streamingText: "ABC", streamingThinking: "" });
		}
	});

	it("does not add the delta of a snapshot it already holds (a replayed frame, equal or older)", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([partialUpdate(5, "Hello", "lo")]);
		store.getState().applyEvents([partialUpdate(5, "Hello", "lo")]);
		expect(store.getState().streamingText).toBe("Hello");
		store.getState().applyEvents([partialUpdate(5, "Hell", "l")]);
		expect(store.getState().streamingText).toBe("Hello");
		// A slim delta of the same message after it still streams on.
		const slim: AgentMessage = { role: "assistant", timestamp: 5 };
		store.getState().applyEvents([
			{
				type: "message_update",
				message: slim,
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "!", partial: slim },
			},
		]);
		expect(store.getState().streamingText).toBe("Hello!");
	});

	it("applies the delta of an update whose snapshot holds no text yet", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([{ type: "message_start", message: streamingMessage }, delta("a"), delta("b")]);
		expect(store.getState().streamingText).toBe("ab");
	});

	it("closes a stream the fetched transcript already holds: it ended while the tab was away", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([{ type: "message_start", message: streamingMessage }, delta("Here is the plan.")]);
		// Back on the tab, the next model call is silent: only the transcript says the reply ended.
		const ended: AgentMessage = {
			role: "assistant",
			content: [
				{ type: "text", text: "Here is the plan." },
				{ type: "toolCall", id: "call-1", name: "bash", arguments: {} },
			],
			timestamp: 1,
			entryId: "reply",
		};
		store.getState().reconcileFetched([userMessage("prompt"), ended]);
		expect(store.getState()).toMatchObject({ streamingMessage: null, streamingText: "", streamingThinking: "" });

		// A reply still streaming is not in the transcript yet: it keeps streaming.
		const next: AgentMessage = { ...streamingMessage, timestamp: 2 };
		store.getState().applyEvents([
			{ type: "message_start", message: next },
			{
				type: "message_update",
				message: next,
				assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "More", partial: next },
			},
		]);
		store.getState().reconcileFetched([userMessage("prompt"), ended]);
		expect(store.getState()).toMatchObject({ streamingMessage: { timestamp: 2 }, streamingText: "More" });
	});
});

describe("committed transcript ownership", () => {
	it("retains only the matching reply's missing fields through a commit and a late page", () => {
		const store = createMessagesStore();
		const saved: AgentMessage = { role: "assistant", content: "Done.", timestamp: 30, entryId: "a" };
		const live = {
			...saved,
			entryId: undefined,
			model: "actual",
			thinkingLevel: "auto",
			thinkingAutoResolved: "high",
		};
		store.getState().applyEvents([
			{ type: "message_end", message: live },
			{ type: "agent_end", messages: [saved] },
		]);
		expect(store.getState().messages[0]).toMatchObject({ model: "actual", thinkingLevel: "high" });
		const page = [{ ...saved, model: "@default", usage: { output: 15 } }];
		store.getState().reconcileFetched(mergeFetchedTranscript(page, [], store.getState().messages));
		expect(store.getState().messages[0]).toMatchObject({
			model: "actual",
			thinkingLevel: "high",
			usage: { output: 15 },
		});
		store.getState().applyEvents([{ type: "agent_end", messages: [saved] }]);
		expect(store.getState().messages[0]).toMatchObject({ model: "actual", thinkingLevel: "high" });
		store.getState().reconcileFetched([{ ...saved, thinkingLevel: "low" }]);
		expect(store.getState().messages[0]).toMatchObject({ model: "actual", thinkingLevel: "low" });
		for (const other of [{ entryId: "b" }, { content: "Changed." }, { model: "different" }, { timestamp: 31 }]) {
			const row = { ...saved, ...other };
			store.setState({ messages: [{ ...live, entryId: "a" }] });
			store.getState().reconcileFetched([row]);
			expect(store.getState().messages[0]).toBe(row);
		}
	});

	it("does not copy one live answer onto two indistinguishable entries", () => {
		const store = createMessagesStore();
		const row: AgentMessage = { role: "assistant", timestamp: 1, content: "Done." };
		store.getState().appendLiveMessage({ ...row, model: "first", thinkingLevel: "high" });
		const page = [
			{ ...row, entryId: "a" },
			{ ...row, entryId: "b" },
		];
		store.getState().reconcileFetched(page);
		expect(store.getState().messages).toEqual(page);
	});

	it("keeps the original prompt when steering and follow-up deliveries join the same run", () => {
		const original: AgentMessage = { role: "user", content: [{ type: "text", text: "original" }], timestamp: 10 };
		useMessagesStore.getState().appendLiveMessage({ ...original, optimistic: true, optimisticAfterEntryId: null });
		useMessagesStore.getState().applyEvents([
			{ type: "message_end", message: { ...original, content: "expanded original", timestamp: 11 } },
			{ type: "message_end", message: { role: "user", content: "correction", steering: true, timestamp: 12 } },
			{ type: "message_end", message: { role: "user", content: "follow-up", timestamp: 13 } },
		]);
		expect(useMessagesStore.getState().liveMessages.map(message => message.content)).toEqual([
			"expanded original",
			"correction",
			"follow-up",
		]);
	});

	it("reconciles delivered messages without dropping another delivery sharing its timestamp", () => {
		const first: AgentMessage = { role: "assistant", content: "saved reply", timestamp: 20 };
		const next: AgentMessage = { ...first, content: "next reply" };
		useMessagesStore.getState().applyEvents([
			{ type: "message_end", message: first },
			{ type: "message_end", message: next },
		]);
		useMessagesStore.getState().reconcileFetched([{ ...first, entryId: "saved" }]);
		expect(useMessagesStore.getState().messages).toEqual([{ ...first, entryId: "saved" }]);
		expect(useMessagesStore.getState().liveMessages).toEqual([next]);
	});
	it("keeps message_end deliveries temporary and commits the turn once by entry id", () => {
		const optimistic: AgentMessage = {
			role: "user",
			content: "question",
			timestamp: 10,
			optimistic: true,
			optimisticAfterEntryId: null,
		};
		const user: AgentMessage = { role: "user", content: "question", timestamp: 10 };
		const assistant: AgentMessage = { role: "assistant", content: "answer", timestamp: 11 };
		useMessagesStore.getState().appendLiveMessage(optimistic);

		useMessagesStore.getState().applyEvents([{ type: "message_end", message: user }]);
		useMessagesStore.getState().applyEvents([{ type: "message_end", message: assistant }]);
		expect(useMessagesStore.getState().messages).toEqual([]);
		expect(useMessagesStore.getState().liveMessages).toEqual([
			{ ...user, optimistic: true, optimisticDelivered: true, optimisticAfterEntryId: null },
			assistant,
		]);

		useMessagesStore.getState().applyEvents([
			{
				type: "agent_end",
				messages: [
					{ ...user, entryId: "user-entry" },
					{ ...assistant, entryId: "assistant-entry" },
				],
			},
		]);

		expect(useMessagesStore.getState().messages).toEqual([
			{ ...user, entryId: "user-entry" },
			{ ...assistant, entryId: "assistant-entry" },
		]);
		expect(useMessagesStore.getState().liveMessages).toEqual([]);
	});

	it("upserts repeated or maintenance-rewritten settlements by entry id", () => {
		const first = userMessage("entry-1");
		useMessagesStore.getState().applyEvents([{ type: "agent_end", messages: [first] }]);
		const rewritten = { ...first, content: "rewritten" };
		useMessagesStore.getState().applyEvents([{ type: "agent_end", messages: [rewritten] }]);

		expect(useMessagesStore.getState().messages).toEqual([rewritten]);
	});

	it("keeps anchors stable across middle insertions, duplicate ids and rewrites in the same commit", () => {
		const store = createMessagesStore();
		const [a, b, c, d, tail] = ["a", "b", "c", "d", "tail"].map(userMessage);
		const original = [a, b, { ...a, content: "duplicate" }, tail];
		store.setState({ messages: original });
		const rewritten = { ...c, content: "corrected" };
		const last = userMessage("last");
		store.getState().applyEvents([{ type: "agent_end", messages: [a, c, b, d, rewritten, last] }]);
		expect(store.getState().messages).toEqual([a, rewritten, last, b, d, original[2], tail]);
		expect(store.getState().lastAppended).toEqual([rewritten, last, d]);
		expect(original).toHaveLength(4);
	});

	it("scans a large transcript once for a batch of commits", () => {
		const store = createMessagesStore();
		let reads = 0;
		const messages = Array.from({ length: 512 }, (_, i) => ({
			...userMessage(String(i)),
			get entryId() {
				reads++;
				return String(i);
			},
		}));
		store.setState({ messages });
		store
			.getState()
			.applyEvents([
				{ type: "agent_end", messages: Array.from({ length: 256 }, (_, i) => userMessage(`new-${i}`)) },
			]);
		expect(store.getState().messages).toHaveLength(768);
		expect(reads).toBeLessThanOrEqual(messages.length * 2);
	});

	it("does not erase a live response without a persisted replacement", () => {
		const transient: AgentMessage = { role: "custom", customType: "notice", content: "temporary", timestamp: 1 };
		useMessagesStore.getState().applyEvents([{ type: "message_end", message: transient }]);
		useMessagesStore.getState().applyEvents([{ type: "agent_end", messages: [transient] }]);

		expect(useMessagesStore.getState().messages).toEqual([]);
		expect(useMessagesStore.getState().liveMessages).toEqual([transient]);
	});
});

describe("late and replayed deliveries", () => {
	const read: AgentMessage = {
		role: "assistant",
		content: [{ type: "toolCall", id: "r1", name: "read", arguments: { path: "a.ts" } }],
		timestamp: 30,
		usage: { output: 12 },
	};
	// The transcript and agent_end carry the bridge's read metadata; live message_end does not.
	const committedRead: AgentMessage = {
		...read,
		content: [
			{ type: "toolCall", id: "r1", name: "read", arguments: { path: "a.ts", __ompReadGroup: { path: "a.ts" } } },
		],
		entryId: "read-entry",
	};

	it("drops a message_end for a message the snapshot already holds", () => {
		const store = createMessagesStore();
		store.getState().reconcileFetched([committedRead]);
		const meter = store.getState().turnMeter;
		store.getState().applyEvents([
			{ type: "message_start", message: { ...read, content: [] } },
			{ type: "message_end", message: read },
		]);

		expect(store.getState().messages).toEqual([committedRead]);
		expect(store.getState().liveMessages).toEqual([]);
		expect(store.getState().streamingMessage).toBeNull();
		// Its tokens were counted once, when it first ended.
		expect(store.getState().turnMeter).toBe(meter);
	});

	it("delivers a replayed message_end once", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([{ type: "message_end", message: read }]);
		store.getState().applyEvents([
			{ type: "message_end", message: read },
			{ type: "message_end", message: read },
		]);

		expect(store.getState().liveMessages).toEqual([read]);
	});

	it("indexes replay candidates in a backlog, including earlier deliveries, until the next commit", () => {
		const store = createMessagesStore();
		let visits = 0;
		const messages: AgentMessage[] = Array.from({ length: 256 }, (_, i) => ({
			role: "assistant",
			get timestamp() {
				visits++;
				return 1000 + i;
			},
		}));
		store.setState({ messages: [...messages, committedRead] });
		const incoming = Array.from(
			{ length: 128 },
			(_, i): AgentMessage => ({
				role: "assistant",
				content: String(i),
				timestamp: 2000 + i,
			}),
		);
		const ends: AgentSessionEvent[] = incoming.map(message => ({ type: "message_end", message }));
		store.getState().applyEvents([...ends, ...ends, { type: "message_end", message: read }]);
		expect(visits).toBeLessThanOrEqual(messages.length * 6);
		expect(store.getState().liveMessages).toEqual(incoming);
		const last = incoming.at(-1) as AgentMessage;
		store
			.getState()
			.applyEvents([
				...ends,
				{ type: "agent_end", messages: [committedRead] },
				{ type: "message_end", message: last },
				{ type: "message_end", message: read },
			]);
		expect(store.getState().liveMessages).toEqual([last]);
	});

	it("never reopens the stream of a message that already ended", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([{ type: "message_end", message: read }]);
		store.getState().applyEvents([
			{
				type: "message_update",
				message: read,
				assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "late", partial: read },
			},
		]);

		expect(store.getState().streamingMessage).toBeNull();
		expect(store.getState().streamingText).toBe("");
	});

	it("still delivers a different message that shares the timestamp", () => {
		const store = createMessagesStore();
		const other: AgentMessage = { ...read, content: [{ type: "text", text: "other" }] };
		store.getState().applyEvents([
			{ type: "message_end", message: read },
			{ type: "message_end", message: other },
		]);

		expect(store.getState().liveMessages).toEqual([read, other]);
	});

	it("keeps the bridge's read metadata for the running turn until its messages commit", () => {
		const store = createMessagesStore();
		const metadata: Extract<AgentSessionEvent, { type: "read_group_metadata" }> = {
			type: "read_group_metadata",
			toolCallId: "r1",
			target: { path: "a.ts" },
		};
		store.getState().applyEvents([{ type: "message_end", message: read }, metadata]);
		expect(store.getState().readTargets.get("r1")).toEqual({ path: "a.ts" });
		const targets = store.getState().readTargets;
		store.getState().applyEvents([{ ...metadata, target: { path: "a.ts" } }]);
		expect(store.getState().readTargets).toBe(targets);

		store.getState().applyEvents([
			{ ...metadata, toolCallId: "r2" },
			{ ...metadata, toolCallId: "r3" },
			{ type: "agent_end", messages: [committedRead] },
			{ ...metadata, toolCallId: "next" },
		]);
		expect([...targets.keys()]).toEqual(["r1"]);
		expect([...store.getState().readTargets.keys()]).toEqual(["next"]);
		store.getState().applyEvents([{ type: "agent_end", messages: [committedRead] }]);
		expect(store.getState().readTargets.size).toBe(0);
	});
});

describe("transcript hydration", () => {
	it("preserves a committed tail that arrived while the snapshot was in flight", () => {
		const a = userMessage("a");
		const before = [a];
		const b = userMessage("b");
		const current = [a, b];

		useMessagesStore.getState().reconcileFetched(mergeFetchedTranscript([a], before, current));
		expect(useMessagesStore.getState().messages).toEqual([a, b]);
	});

	it("preserves the tail when an existing committed row was replaced by the same entry id", () => {
		const a = userMessage("a");
		const b = userMessage("b");
		const refreshedA = { ...a, content: "refreshed" };
		const fetchedA = { ...a, content: "fetched" };

		expect(mergeFetchedTranscript([fetchedA], [a], [refreshedA, b])).toEqual([fetchedA, b]);
	});

	it("puts a committed row the page lacks where the host wrote it, not under the page", () => {
		const [earlier, prompt, call, stopped, next, answer] = ["e1", "e2", "e3", "e5", "e4", "e6"].map(userMessage);
		// The page holds the stopped turn's rows and the prompt that replaced it, but was read before the turn's end was
		// written above that prompt: the end goes under the row before it.
		expect(
			mergeFetchedTranscript([earlier, prompt, call, next], [earlier], [earlier, prompt, call, stopped]),
		).toEqual([earlier, prompt, call, stopped, next]);
		// The page began at the replacing prompt: the stopped turn goes above it, and above a later commit's rows too.
		expect(mergeFetchedTranscript([next, answer], [earlier], [earlier, prompt, call, stopped, next, answer])).toEqual(
			[prompt, call, stopped, next, answer],
		);
		expect(mergeFetchedTranscript([next], [earlier], [earlier, prompt, call, stopped], [next])).toEqual([
			prompt,
			call,
			stopped,
			next,
		]);
		// Read before the turn ended, the page holds none of what came after: its rows go under it.
		expect(mergeFetchedTranscript([earlier], [earlier], [earlier, prompt, call, stopped])).toEqual([
			earlier,
			prompt,
			call,
			stopped,
		]);
	});

	it("clears delivered live rows after idle hydration but preserves local echo", () => {
		const optimistic: AgentMessage = { role: "user", content: "pending", timestamp: 1, optimistic: true };
		const delivered: AgentMessage = { role: "assistant", content: "stale", timestamp: 2 };
		useMessagesStore.setState({ liveMessages: [optimistic, delivered] });

		useMessagesStore.getState().clearDeliveredLiveMessages();

		expect(useMessagesStore.getState().liveMessages).toEqual([optimistic]);
	});

	it("retires the live user echo when streaming hydration persists that turn", () => {
		const previous = userMessage("previous-entry");
		const optimistic: AgentMessage = {
			role: "user",
			content: "new question",
			timestamp: 2,
			optimistic: true,
			optimisticAfterEntryId: previous.entryId ?? null,
		};
		const delivered: AgentMessage = { role: "user", content: "new question", timestamp: 3 };
		const persisted = { ...delivered, entryId: "current-entry" };
		useMessagesStore.setState({ messages: [previous] });
		useMessagesStore.getState().appendLiveMessage(optimistic);
		useMessagesStore.getState().applyEvents([{ type: "message_end", message: delivered }]);

		useMessagesStore.getState().reconcileFetched([previous, persisted]);

		expect(useMessagesStore.getState().messages).toEqual([previous, persisted]);
		expect(useMessagesStore.getState().liveMessages).toEqual([]);
	});

	it("replaces a different persisted branch instead of guessing by content or timestamp", () => {
		const a = userMessage("a");
		useMessagesStore.setState({ messages: [a] });
		const next = userMessage("other");
		useMessagesStore.getState().reconcileFetched([next]);
		expect(useMessagesStore.getState().messages).toEqual([next]);
	});
});

interface RecordedEntry {
	id: string;
	timestamp: string;
	customType?: string;
	message?: AgentMessage;
}

describe("a run that carries custom messages", () => {
	// Real omp 18.11 frames of three turns in which stock's advisor filed two cards and a
	// background job delivered its result (e2e/real-advisor.e2e.ts records them). The bridge
	// stamps each `agent_end` message with its journal entry id (sessions.attach_entry_ids; pinned
	// against the same recording in src/main/bridge-attach-entry-ids.test.ts).
	const recording: { events: AgentSessionEvent[]; entries: RecordedEntry[] } = JSON.parse(
		readFileSync("e2e/fixtures/real-advisor-frames.json", "utf8"),
	);
	const stamped = (message: AgentMessage): AgentMessage => {
		const entry = recording.entries.find(candidate =>
			message.role === "custom"
				? candidate.customType === message.customType && Date.parse(candidate.timestamp) === message.timestamp
				: candidate.message?.role === message.role && candidate.message.timestamp === message.timestamp,
		);
		return entry ? { ...message, entryId: entry.id } : message;
	};

	it("keeps the advisor and background-job cards live once the run's agent_end commits them", () => {
		const store = createMessagesStore();
		for (const event of recording.events) {
			store
				.getState()
				.applyEvents([event.type === "agent_end" ? { ...event, messages: event.messages?.map(stamped) } : event]);
		}
		const { messages, liveMessages } = store.getState();
		expect(messages.filter(message => message.role === "custom").map(message => message.customType)).toEqual([
			"xdev-mount-notice",
			"advisor",
			"advisor",
			"async-result",
		]);
		expect(messages.every(message => message.entryId !== undefined)).toBe(true);
		expect(liveMessages).toEqual([]);
	});
});

describe("a tab another window shows too (multi-viewer)", () => {
	const echo = (text: string, timestamp: number): AgentMessage => ({
		role: "user",
		content: text,
		timestamp,
		optimistic: true,
	});
	const delivery = (text: string, timestamp: number, extra: Partial<AgentMessage> = {}): AgentMessage => ({
		role: "user",
		content: [{ type: "text", text }],
		timestamp,
		...extra,
	});
	const shared = () => {
		const store = createMessagesStore();
		store.getState().setSharedTab(true);
		return store;
	};

	it("does not let another viewer's prompt absorb this window's echo", () => {
		const store = shared();
		const mine = echo("mine", 1);
		store.getState().appendLiveMessage(mine);

		// The other viewer's prompt reaches the host first and is delivered ahead of ours.
		store.getState().applyEvents([{ type: "message_end", message: delivery("theirs", 2) }]);
		expect(store.getState().liveMessages[0]).toBe(mine);
		expect(store.getState().liveMessages[0]?.optimisticDelivered).toBeUndefined();
		expect(store.getState().liveMessages.map(message => message.fromOtherViewer)).toEqual([undefined, true]);

		store.getState().applyEvents([{ type: "message_end", message: delivery("mine", 3) }]);
		expect(store.getState().liveMessages).toHaveLength(2);
		expect(store.getState().liveMessages[0]?.optimisticDelivered).toBe(true);
		expect(store.getState().liveMessages[1]?.fromOtherViewer).toBe(true);
	});

	it("keeps the unshared rule: the next user delivery claims the echo whatever its text (the host may expand it)", () => {
		const store = createMessagesStore();
		store.getState().appendLiveMessage(echo("/skill:review", 1));
		store.getState().applyEvents([{ type: "message_end", message: delivery("Review the diff", 2) }]);
		expect(store.getState().liveMessages).toHaveLength(1);
		expect(store.getState().liveMessages[0]?.optimisticDelivered).toBe(true);
		expect(store.getState().liveMessages[0]?.fromOtherViewer).toBeUndefined();
	});

	it("claims an echo by text even when the host queued the prompt as a steer", () => {
		const store = shared();
		store.getState().appendLiveMessage(echo("mine", 1));
		store.getState().applyEvents([{ type: "message_end", message: delivery("mine", 2, { steering: true }) }]);
		expect(store.getState().liveMessages).toHaveLength(1);
		expect(store.getState().liveMessages[0]?.optimisticDelivered).toBe(true);
	});

	it("recognizes this window's own echo-less sends (a steer) so they are not marked as another viewer's", () => {
		const store = shared();
		store.getState().noteOwnSend("steer me");
		store.getState().applyEvents([
			{ type: "message_end", message: delivery("steer me", 2, { steering: true }) },
			{ type: "message_end", message: delivery("steer me", 3, { steering: true }) },
		]);
		const [first, second] = store.getState().liveMessages;
		expect(first?.fromOtherViewer).toBeUndefined();
		expect(second?.fromOtherViewer).toBe(true);
		expect(store.getState().ownSends).toEqual([]);
	});

	it("never marks a prompt the host already names a sender for, nor an assistant message", () => {
		const store = shared();
		store.getState().applyEvents([
			{ type: "message_end", message: delivery("from the phone", 2, { promptFrom: "iPhone" }) },
			{ type: "message_end", message: { role: "assistant", content: [{ type: "text", text: "ok" }], timestamp: 3 } },
		]);
		expect(store.getState().liveMessages.some(message => message.fromOtherViewer)).toBe(false);
	});

	it("carries the other-viewer mark onto the committed prompt at agent_end", () => {
		const store = shared();
		store.getState().applyEvents([{ type: "message_end", message: delivery("theirs", 2) }]);
		store.getState().applyEvents([
			{
				type: "agent_end",
				isTerminal: true,
				messages: [{ ...delivery("theirs", 2), entryId: "entry-1" }],
			},
		]);
		expect(store.getState().messages.find(message => message.entryId === "entry-1")?.fromOtherViewer).toBe(true);
	});

	it("does not assign a same-text sender to a second prompt on commit", () => {
		const store = shared();
		const theirs = delivery("same", 1, { promptFrom: "tablet", entryId: "a" });
		const mine = delivery("same", 2, { entryId: "b" });
		const third = delivery("same", 3, { entryId: "c" });
		store.getState().appendLiveMessage({ ...echo("same", 0), optimisticAfterEntryId: null });
		store.getState().applyEvents([{ type: "message_end", message: theirs }]);
		expect(store.getState().liveMessages[0].optimisticDelivered).toBeUndefined();
		store.getState().applyEvents([
			{ type: "message_end", message: mine },
			{ type: "message_end", message: third },
			{ type: "agent_end", messages: [theirs, mine, third] },
		]);
		expect(store.getState().messages).toEqual([theirs, mine, { ...third, fromOtherViewer: true }]);
		expect(store.getState().liveMessages).toEqual([]);
	});

	it.each(["live", "snapshot"])("uses one receipt just once across a %s, a refresh and a replay", source => {
		const store = shared();
		const first = delivery("repeat", 1, { entryId: "a" });
		const second = delivery("repeat", 2, { entryId: "b" });
		const a = store.getState().noteOwnSend("repeat");
		const b = store.getState().noteOwnSend("repeat");
		expect(a).not.toBe(b);
		if (source === "live") store.getState().applyEvents([{ type: "message_end", message: first }]);
		store.getState().reconcileFetched([first]);
		store.getState().reconcileFetched([first]);
		store.getState().applyEvents([{ type: "agent_end", messages: [first] }]);
		expect(store.getState().ownSends).toEqual([b]);
		store.getState().applyEvents([{ type: "message_end", message: second }]);
		expect(store.getState().liveMessages).toEqual([second]);
		expect(store.getState().ownSends).toEqual([]);
	});

	it("keeps an identical picture from a second device distinct through a follow-up and replay", () => {
		const store = shared();
		const image = { type: "image" as const, data: "AQ==", mimeType: "image/png", clientMessageId: "mine" };
		store.getState().noteOwnSend("", [image]);
		const other = delivery("", 1, { content: [{ ...image, clientMessageId: "other" }] });
		const mine = delivery("", 2, { content: [{ ...image, data: "", blobUrl: "/blob/new", mimeType: "image/webp" }] });
		store.getState().applyEvents([
			{ type: "message_end", message: other },
			{ type: "message_end", message: mine },
			{ type: "message_end", message: mine },
		]);
		expect(store.getState().liveMessages).toEqual([{ ...other, fromOtherViewer: true }, mine]);
		expect(store.getState().ownSends).toEqual([]);
	});

	it("matches a re-encoded picture and bot note from a snapshot before its event", () => {
		const store = shared();
		const picture = { type: "image" as const, mimeType: "image/png", data: "AQ==", clientMessageId: "mine" };
		store.getState().appendLiveMessage({
			...echo("look", 0),
			content: [{ type: "text", text: "look" }, picture],
			optimisticAfterEntryId: null,
		});
		const message = delivery("", 1, {
			entryId: "host",
			content: [
				{ type: "text", text: "look\n\n<momo-bot-note>\nprivate\n</momo-bot-note>" },
				{ ...picture, mimeType: "image/webp", data: "Ag==" },
			],
		});
		store.getState().reconcileFetched([message]);
		store.getState().applyEvents([{ type: "message_end", message }]);
		expect(store.getState().liveMessages).toEqual([]);
		expect(store.getState().messages).toEqual([message]);
	});

	it("marks nothing on a single-window tab", () => {
		const store = createMessagesStore();
		store.getState().applyEvents([{ type: "message_end", message: delivery("typed elsewhere", 2) }]);
		expect(store.getState().liveMessages[0]?.fromOtherViewer).toBeUndefined();
	});
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times returning to a long loaded transcript",
	() => {
		const store = createMessagesStore();
		const messages = Array.from({ length: 20_000 }, (_, i) => ({ ...userMessage(String(i)), timestamp: i }));
		store.setState({ messages });
		const samples: number[] = [];
		for (let i = 0; i < 200; i++) {
			const fetched = messages.slice();
			const start = performance.now();
			const state = store.getState();
			state.reconcileFetched(mergeFetchedTranscript(fetched, messages, state.messages));
			state.clearDeliveredLiveMessages();
			samples.push(performance.now() - start);
		}
		reportLatency("Reconcile 20k retained messages", samples);
	},
	30_000,
);
