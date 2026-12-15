/**
 * A prompt stays above the reply it started (the owner's report, 3 Dec 2026: on a paired desktop's Antigravity tab
 * "안녕하세요! 무엇을 도와드릴까요?" showed above "안녕"). Rows keep the host's order whatever the clocks say, whether
 * the host delivers the prompt (stock omp; the core's bridge for every other backend) or not (a core before that).
 */
import { beforeEach, describe, expect, it } from "vitest";
import type { AgentMessage, AgentSessionEvent } from "../../shared/rpc-types";
import { extractResultImage } from "../lib/format";
import { createMessagesStore, mergeFetchedTranscript, transcriptRows } from "./messages";

const PROMPT = "안녕";
const REPLY = "안녕하세요! 무엇을 도와드릴까요?";
/** The host's clock runs 30 s behind this window's. */
const SKEW_MS = 30_000;

let store: ReturnType<typeof createMessagesStore>;
beforeEach(() => {
	store = createMessagesStore();
});

function textOf(message: AgentMessage): string {
	const { content } = message;
	if (typeof content === "string") return content;
	return (content ?? []).map(block => (block.type === "text" ? block.text : "")).join("");
}

/** What the transcript shows, top to bottom (ChatStream renders `transcriptRows`). */
function shown(): string[] {
	const { messages, liveMessages } = store.getState();
	return transcriptRows(messages, liveMessages).map(message => `${message.role}:${textOf(message)}`);
}

/** The composer's local echo, stamped by this window's clock. */
function echo(text: string, afterEntryId: string | null = null): AgentMessage {
	const message: AgentMessage = {
		role: "user",
		content: [{ type: "text", text }],
		timestamp: Date.now(),
		optimistic: true,
		optimisticAfterEntryId: afterEntryId,
	};
	store.getState().appendLiveMessage(message);
	return message;
}

const user = (text: string, timestamp: number, entryId?: string): AgentMessage => ({
	role: "user",
	content: [{ type: "text", text }],
	timestamp,
	...(entryId ? { entryId } : {}),
});
const assistant = (text: string, timestamp: number, entryId?: string): AgentMessage => ({
	role: "assistant",
	content: text ? [{ type: "text", text }] : [],
	timestamp,
	...(entryId ? { entryId } : {}),
});

/** A reply streamed and ended as the core's bridge sends it. */
function replyFrames(text: string, timestamp: number): AgentSessionEvent[] {
	const partial = assistant("", timestamp);
	return [
		{ type: "message_start", message: partial },
		{
			type: "message_update",
			message: partial,
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: text, partial },
		},
		{ type: "message_end", message: assistant(text, timestamp) },
	];
}

const apply = (...events: AgentSessionEvent[]) => store.getState().applyEvents(events);

describe("a prompt and its reply", () => {
	it("keep their order when the host delivers the prompt and its clock runs behind", () => {
		const hostNow = Date.now() - SKEW_MS;
		echo(PROMPT);
		apply(
			{ type: "agent_start" },
			{ type: "message_start", message: user(PROMPT, hostNow, "agy:e-1") },
			{ type: "message_end", message: user(PROMPT, hostNow, "agy:e-1") },
		);
		expect(shown()).toEqual([`user:${PROMPT}`]);

		apply(...replyFrames(REPLY, hostNow + 1_000).slice(0, 2));
		expect(store.getState().streamingText).toBe(REPLY);
		expect(shown()).toEqual([`user:${PROMPT}`]);

		apply(replyFrames(REPLY, hostNow + 1_000)[2] as AgentSessionEvent);
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);

		apply({
			type: "agent_end",
			isTerminal: true,
			messages: [user(PROMPT, hostNow, "agy:e-1"), assistant(REPLY, hostNow + 1_000, "agy:e-2")],
		});
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
		expect(store.getState().liveMessages).toEqual([]);
	});

	it("keep their order when the host never delivers the prompt (a core before the bridge sent it)", () => {
		const hostNow = Date.now() - SKEW_MS;
		echo(PROMPT);
		apply({ type: "agent_start" }, ...replyFrames(REPLY, hostNow));
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);

		// The run commits the reply alone; the echo goes above it, not below.
		apply({ type: "agent_end", isTerminal: true, messages: [assistant(REPLY, hostNow, "agy:e-2")] });
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
		expect(store.getState().liveMessages).toEqual([]);

		// The transcript read back holds the prompt the host recorded: one bubble each, same order.
		store.getState().reconcileFetched([user(PROMPT, hostNow - 500, "agy:e-1"), assistant(REPLY, hostNow, "agy:e-2")]);
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
	});

	it("keep their order when the reply ends before the prompt's delivery", () => {
		const hostNow = Date.now() - SKEW_MS;
		echo(PROMPT);
		apply({ type: "agent_start" }, ...replyFrames(REPLY, hostNow + 1_000));
		apply({ type: "message_end", message: user(PROMPT, hostNow, "agy:e-1") });
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);

		apply({
			type: "agent_end",
			isTerminal: true,
			messages: [user(PROMPT, hostNow, "agy:e-1"), assistant(REPLY, hostNow + 1_000, "agy:e-2")],
		});
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
	});

	it("keep their order through a transcript read mid-run and a reload", () => {
		const hostNow = Date.now() - SKEW_MS;
		echo(PROMPT);
		apply({ type: "agent_start" });
		// A hydration lands while the reply streams: the host's transcript holds the prompt already.
		const before = store.getState().messages;
		const fetched = mergeFetchedTranscript([user(PROMPT, hostNow, "agy:e-1")], before, store.getState().messages);
		store.getState().reconcileFetched(fetched);
		expect(shown()).toEqual([`user:${PROMPT}`]);

		apply(...replyFrames(REPLY, hostNow + 1_000), {
			type: "agent_end",
			isTerminal: true,
			messages: [assistant(REPLY, hostNow + 1_000, "agy:e-2")],
		});
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);

		// A reload starts from the transcript alone.
		store.getState().reset();
		store
			.getState()
			.reconcileFetched([user(PROMPT, hostNow, "agy:e-1"), assistant(REPLY, hostNow + 1_000, "agy:e-2")]);
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
	});

	it("keep a placed prompt when a transcript read that began before the run lands after it", () => {
		const hostNow = Date.now() - SKEW_MS;
		const before = store.getState().messages;
		echo(PROMPT);
		apply({ type: "agent_start" }, ...replyFrames(REPLY, hostNow), {
			type: "agent_end",
			isTerminal: true,
			messages: [assistant(REPLY, hostNow, "agy:e-2")],
		});
		// The read answered before the host recorded the prompt.
		store.getState().reconcileFetched(mergeFetchedTranscript([], before, store.getState().messages));
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
	});

	it("keep every turn in order across several runs on a host that never delivers prompts", () => {
		const hostNow = Date.now() - SKEW_MS;
		echo(PROMPT);
		apply({ type: "agent_start" }, ...replyFrames(REPLY, hostNow), {
			type: "agent_end",
			isTerminal: true,
			messages: [assistant(REPLY, hostNow, "agy:e-2")],
		});
		echo("날씨 알려줘", "agy:e-2");
		apply({ type: "agent_start" }, ...replyFrames("맑음", hostNow + 5_000), {
			type: "agent_end",
			isTerminal: true,
			messages: [assistant("맑음", hostNow + 5_000, "agy:e-4")],
		});
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`, "user:날씨 알려줘", "assistant:맑음"]);

		store
			.getState()
			.reconcileFetched([
				user(PROMPT, hostNow - 1, "agy:e-1"),
				assistant(REPLY, hostNow, "agy:e-2"),
				user("날씨 알려줘", hostNow + 4_999, "agy:e-3"),
				assistant("맑음", hostNow + 5_000, "agy:e-4"),
			]);
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`, "user:날씨 알려줘", "assistant:맑음"]);
		expect(store.getState().liveMessages).toEqual([]);
	});

	it("leave a prompt sent after the run began below that run's reply", () => {
		const hostNow = Date.now() - SKEW_MS;
		apply({ type: "agent_start" }, ...replyFrames(REPLY, hostNow));
		// This window had not heard the run start when it echoed the next prompt; the host queued it.
		echo("다음 질문");
		apply({ type: "agent_end", isTerminal: true, messages: [assistant(REPLY, hostNow, "agy:e-2")] });
		expect(shown()).toEqual([`assistant:${REPLY}`, "user:다음 질문"]);
		expect(store.getState().liveMessages[0]?.optimisticDelivered).toBeUndefined();
	});

	it("matches a shared tab's echo before the stock router added its note", () => {
		store.getState().setSharedTab(true);
		echo(PROMPT);
		const enriched = user(
			`${PROMPT}\n\n<momo-bot-note>\n<momo-routed-skills>["qa"]</momo-routed-skills>\nProcedure\n</momo-bot-note>`,
			1,
			"entry",
		);
		apply({ type: "message_end", message: enriched });
		expect(store.getState().liveMessages).toMatchObject([{ optimisticDelivered: true, content: enriched.content }]);
		apply({ type: "agent_end", isTerminal: true, messages: [enriched] });
		expect(store.getState().liveMessages).toEqual([]);
		expect(store.getState().messages).toEqual([enriched]);

		// A paired tab reconnecting can see the persisted prompt before message_end.
		store.getState().reset();
		store.getState().setSharedTab(true);
		echo(PROMPT);
		store.getState().reconcileFetched([enriched]);
		expect(store.getState().liveMessages).toEqual([]);
		expect(store.getState().messages).toEqual([enriched]);
	});

	it("never put another viewer's run under this window's prompt on a shared tab whose host never delivers prompts", () => {
		store.getState().setSharedTab(true);
		const hostNow = Date.now() - SKEW_MS;
		// Device A sent its prompt; device B echoed its own just before A's run start reached it.
		echo("B의 질문");
		apply({ type: "agent_start" }, ...replyFrames("A에게 답", hostNow), {
			type: "agent_end",
			isTerminal: true,
			messages: [assistant("A에게 답", hostNow, "agy:e-2")],
		});
		// B's prompt is not committed above A's reply: it still waits, below it.
		expect(store.getState().messages.map(message => message.role)).toEqual(["assistant"]);
		expect(shown()).toEqual(["assistant:A에게 답", "user:B의 질문"]);
		expect(store.getState().liveMessages[0]?.optimisticDelivered).toBeUndefined();
		// Only the host's transcript knows whose prompt started the run: it is asked for once.
		expect(store.getState().takeTranscriptResync()).toBe(true);
		expect(store.getState().takeTranscriptResync()).toBe(false);

		store
			.getState()
			.reconcileFetched([
				user("A의 질문", hostNow - 1, "agy:e-1"),
				assistant("A에게 답", hostNow, "agy:e-2"),
				user("B의 질문", hostNow + 10, "agy:e-3"),
			]);
		expect(shown()).toEqual(["user:A의 질문", "assistant:A에게 답", "user:B의 질문"]);
		expect(store.getState().liveMessages).toEqual([]);
	});

	it("matches fresh web picture URLs to the same delivery, keeping the newest URL through replay", () => {
		const picture = (blobUrl: string): AgentMessage => ({
			...user(PROMPT, 1, "entry"),
			content: [
				{ type: "text", text: PROMPT },
				{ type: "image", data: "", mimeType: "image/png", blobUrl },
			],
		});
		const delivery = picture("/blob/live");
		const page = picture("/blob/page");
		apply({ type: "message_end", message: delivery });
		store.getState().reconcileFetched([page, assistant(REPLY, 2, "answer")]);
		apply({ type: "message_end", message: delivery });
		expect(shown()).toEqual([`user:${PROMPT}`, `assistant:${REPLY}`]);
		expect(extractResultImage(store.getState().messages[0]?.content)?.src).toBe("/blob/page");
	});

	it("keeps a different picture waiting even when another viewer sends identical text", () => {
		store.getState().setSharedTab(true);
		const picture = (data: string): AgentMessage => ({
			role: "user",
			content: [
				{ type: "text", text: PROMPT },
				{ type: "image", mimeType: "image/png", data },
			],
		});
		const mine = { ...picture("YQ=="), optimistic: true, optimisticAfterEntryId: null };
		store.getState().appendLiveMessage(mine);
		const theirs = { ...picture("Yg=="), entryId: "other", timestamp: 1 };
		apply({ type: "message_end", message: theirs });
		store.getState().reconcileFetched([theirs]);
		expect(store.getState().liveMessages).toEqual([mine]);
	});

	it("does not retire a repeat attachment against an older copy when a tail omits the anchor", () => {
		const first: AgentMessage = {
			role: "user",
			entryId: "old",
			timestamp: 1,
			content: [{ type: "image", mimeType: "image/png", data: "aGk=" }],
		};
		store.getState().reconcileFetched([first, assistant(REPLY, 2, "anchor")]);
		const echo: AgentMessage = {
			role: "user",
			content: first.content,
			timestamp: 3,
			optimistic: true,
			optimisticAfterEntryId: "anchor",
		};
		store.getState().appendLiveMessage(echo);
		store.getState().reconcileFetched([first], true);
		expect(store.getState().liveMessages).toEqual([echo]);
	});

	it("show an image-only prompt once above its reply after a transcript read mid-run", () => {
		const hostNow = Date.now() - SKEW_MS;
		const image = { type: "image" as const, data: "aGk=", mimeType: "image/png" };
		// The composer's echo carries an empty text block beside the picture; the core records the picture alone.
		const local: AgentMessage = {
			role: "user",
			content: [{ type: "text", text: "" }, image],
			timestamp: Date.now(),
			optimistic: true,
			optimisticAfterEntryId: null,
		};
		store.getState().appendLiveMessage(local);
		apply({ type: "agent_start" });
		const recorded: AgentMessage = { role: "user", content: [image], timestamp: hostNow, entryId: "agy:e-1" };
		const before = store.getState().messages;
		store.getState().reconcileFetched(mergeFetchedTranscript([recorded], before, store.getState().messages));
		apply(...replyFrames(REPLY, hostNow + 1_000), {
			type: "agent_end",
			isTerminal: true,
			messages: [assistant(REPLY, hostNow + 1_000, "agy:e-2")],
		});

		const { messages, liveMessages } = store.getState();
		const rows = transcriptRows(messages, liveMessages);
		expect(rows.map(message => message.role)).toEqual(["user", "assistant"]);
		expect(rows[0]?.content).toEqual([image]);
		expect(textOf(rows[1] as AgentMessage)).toBe(REPLY);
	});

	it("keep a replaced turn's reply under its own prompt when a transcript read already holds the next prompt", () => {
		const hostNow = Date.now() - SKEW_MS;
		// The core records the replacing prompt on receipt: a read just before the replaced turn ends holds both.
		store.getState().reconcileFetched([user("Q1", hostNow, "agy:e-1"), user("Q2", hostNow + 1_000, "agy:e-3")]);
		const partial = { ...assistant("R1-partial", hostNow + 500, "agy:e-2"), stopReason: "aborted" as const };
		apply({ type: "agent_end", isTerminal: true, messages: [user("Q1", hostNow, "agy:e-1"), partial] });
		expect(shown()).toEqual(["user:Q1", "assistant:R1-partial", "user:Q2"]);
		// Only the new reply is appended news; the prompt it went above is not.
		expect(store.getState().lastAppended).toEqual([partial]);

		apply({
			type: "agent_end",
			isTerminal: true,
			messages: [user("Q2", hostNow + 1_000, "agy:e-3"), assistant("R2", hostNow + 2_000, "agy:e-4")],
		});
		expect(shown()).toEqual(["user:Q1", "assistant:R1-partial", "user:Q2", "assistant:R2"]);
		expect(store.getState().messages.map(message => message.entryId)).toEqual([
			"agy:e-1",
			"agy:e-2",
			"agy:e-3",
			"agy:e-4",
		]);
	});
});
