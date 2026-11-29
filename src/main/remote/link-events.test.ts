import { readFileSync } from "node:fs";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AgentProgress, AgentSessionEvent, MessageContent, SubagentFrame } from "../../shared/rpc-types";
import { BATCH_INTERVAL_MS } from "../event-batcher";
import { createMessageUpdateSlimmer } from "../message-update-slim";
import { slimSubagentFrame } from "../subagent-frames";
import {
	createLinkEventDecoder,
	createLinkEventEncoder,
	createLinkEventSender,
	createReadDecoder,
	createReadEncoder,
	type LinkEventDecoder,
	type WireSubagentFrame,
} from "./link-events";
import { writeCaptured } from "./link-events-capture";

vi.mock("./link-events", async importOriginal =>
	(await import("./link-events-capture")).captureModule(await importOriginal<object>()),
);
afterAll(() => writeCaptured("link-events"));

type Update = Extract<AgentSessionEvent, { type: "message_update" }>;

const usageOf = (output: number) => ({
	input: 1200,
	output,
	cacheRead: 8000,
	totalTokens: 9200 + output,
	cost: { input: 0.003, output: 0.0004, total: 0.0034 },
});

/** One assistant message as stock streams it: thinking, text and a tool call, every update carrying the whole message. */
function stockStream(timestamp: number, deltas = 3): AgentSessionEvent[] {
	const content: MessageContent[] = [];
	const message = { role: "assistant" as const, content, usage: usageOf(0), timestamp };
	const events: AgentSessionEvent[] = [{ type: "message_start", message: { ...message, content: [] } }];
	const update = (assistantMessageEvent: object): void => {
		const snapshot = structuredClone(message);
		events.push({
			type: "message_update",
			message: snapshot,
			assistantMessageEvent: { ...assistantMessageEvent, partial: structuredClone(snapshot) },
		} as unknown as AgentSessionEvent);
	};
	const words = (label: string): string[] => Array.from({ length: deltas }, (_, i) => `${label}${i} `);
	for (const [type, parts] of [
		["thinking", words("think")],
		["text", words("say")],
	] as const) {
		const block = type === "thinking" ? { type, thinking: "" } : { type, text: "" };
		const contentIndex = content.push(block) - 1;
		update({ type: `${type}_start`, contentIndex });
		for (const delta of parts) {
			if (block.type === "thinking") block.thinking += delta;
			else block.text += delta;
			update({ type: `${type}_delta`, contentIndex, delta });
		}
		update({ type: `${type}_end`, contentIndex, content: type === "thinking" ? block.thinking : block.text });
	}
	const call = { type: "toolCall" as const, id: "call-1", name: "bash", arguments: {} };
	const contentIndex = content.push(call) - 1;
	update({ type: "toolcall_start", contentIndex });
	call.arguments = { command: "ls" };
	update({ type: "toolcall_delta", contentIndex, delta: '{"command":"ls"}' });
	message.usage = usageOf(42);
	update({ type: "toolcall_end", contentIndex, toolCall: call });
	events.push({ type: "message_end", message: structuredClone(message) });
	return events;
}

const overTheWire = <T>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

/** The renderer binds a streaming call by its id and name; arguments arrive as deltas. */
const toolIdentity = (block: MessageContent | undefined): unknown =>
	block?.type === "toolCall" ? { id: block.id, name: block.name } : block;

/** What the renderer reads of a window's first update and of every later one (message-update-slim.ts). */
function rendererView(events: AgentSessionEvent[]): unknown {
	return events.map(event => {
		if (event.type !== "message_update") return event.type;
		const blocks = Array.isArray(event.message.content) ? event.message.content : [];
		const increment = event.assistantMessageEvent as unknown as {
			type: string;
			contentIndex: number;
			delta?: string;
			partial?: { content?: MessageContent[] };
		};
		return {
			role: event.message.role,
			timestamp: event.message.timestamp,
			usage: event.message.usage,
			text: blocks
				.flatMap(block =>
					block.type === "text" ? [block.text] : block.type === "thinking" ? [block.thinking] : [],
				)
				.join("|"),
			increment: { type: increment.type, contentIndex: increment.contentIndex, delta: increment.delta },
			call:
				increment.type === "toolcall_delta"
					? toolIdentity(increment.partial?.content?.[increment.contentIndex])
					: undefined,
		};
	});
}

function carried(raw: AgentSessionEvent[], batchSize: number): AgentSessionEvent[] {
	const encoder = createLinkEventEncoder();
	const decoder = createLinkEventDecoder();
	const out: AgentSessionEvent[] = [];
	for (let at = 0; at < raw.length; at += batchSize)
		out.push(...decoder.events(overTheWire(encoder.events(raw.slice(at, at + batchSize)))));
	return out;
}

describe("a slim events frame", () => {
	it("is far smaller than the whole updates and holds no repeated usage", () => {
		const raw = stockStream(1_760_000_000_001, 80);
		const encoded = createLinkEventEncoder().events(raw);
		expect(JSON.stringify(encoded).length * 10).toBeLessThan(JSON.stringify(raw).length);
		const updates = encoded.filter((event): event is Update => event.type === "message_update");
		expect(updates[0]?.message.usage).toEqual(usageOf(0));
		expect(updates.slice(1, -1).every(update => update.message.usage === undefined)).toBe(true);
		expect(updates.at(-1)?.message.usage).toEqual(usageOf(42));
	});

	it("reaches a window that watched from the start as the same events a local tab sends it", () => {
		const raw = stockStream(1_760_000_000_001);
		for (const batchSize of [1, 4, raw.length]) {
			const local = createMessageUpdateSlimmer()(raw);
			const remote = createMessageUpdateSlimmer()(carried(raw, batchSize));
			expect(remote).toEqual(local);
		}
	});

	it("gives a window that attaches mid-message the text, thinking and tool call it would get locally", () => {
		const raw = stockStream(1_760_000_000_001);
		const arrived = carried(raw, 3);
		for (let from = 1; from < raw.length - 1; from++) {
			const local = rendererView(createMessageUpdateSlimmer()(raw.slice(from)));
			const remote = rendererView(createMessageUpdateSlimmer()(arrived.slice(from)));
			expect(remote).toEqual(local);
		}
	});

	it("carries two messages one after the other, each starting whole", () => {
		const raw = [...stockStream(1_760_000_000_001), ...stockStream(1_760_000_000_002)];
		const local = createMessageUpdateSlimmer()(raw);
		expect(createMessageUpdateSlimmer()(carried(raw, 5))).toEqual(local);
	});

	it("passes whole updates from an older host through untouched", () => {
		const raw = overTheWire(stockStream(1_760_000_000_001));
		const decoder = createLinkEventDecoder();
		const out = decoder.events(raw);
		expect(out).toBe(raw);
	});
});

describe("a subagent's slim frames", () => {
	const frame = (id: string, update: Update): SubagentFrame => ({
		type: "subagent_event",
		payload: { id, event: update },
	});
	const updates = (timestamp: number) =>
		stockStream(timestamp).filter((event): event is Update => event.type === "message_update");

	it("arrive as the frames the local batcher slims them to", () => {
		const raw = [
			...updates(1).map(update => frame("a", update)),
			...updates(2).map(update => frame("b", update)),
			{ type: "subagent_lifecycle", payload: { id: "a", status: "started" } } as unknown as SubagentFrame,
		];
		const encoder = createLinkEventEncoder();
		const decoder = createLinkEventDecoder();
		const arrived = raw.flatMap(item => decoder.subagentFrame(overTheWire(encoder.subagentFrame(item))) ?? []);
		expect(arrived.map(slimSubagentFrame)).toEqual(raw.map(slimSubagentFrame));
		expect(JSON.stringify(raw.map(item => encoder.subagentFrame(item))).length * 3).toBeLessThan(
			JSON.stringify(raw).length,
		);
	});

	it("slim again to themselves, so the device's own batcher changes nothing", () => {
		for (const update of updates(1)) {
			const local = slimSubagentFrame(frame("a", update));
			expect(slimSubagentFrame(overTheWire(local))).toEqual(local);
		}
	});
});

const ASSIGNMENT =
	"Find every place the host pushes state to a device and report the file, the line and how often it fires. ".repeat(
		12,
	);

/**
 * One stock `AgentProgress` snapshot of a running subagent after `step` coalesced emits. As in task/executor.ts, a
 * tool's start and end are stamped once; `durationMs` and the streamed output move on every emit.
 */
function snapshot(id: string, step: number): AgentProgress {
	const finished = Math.floor(step / 3);
	return {
		index: 0,
		id,
		agent: "explore",
		agentSource: "bundled",
		status: "running",
		task: `Complete assignment thoroughly:\n\n${ASSIGNMENT}`,
		assignment: ASSIGNMENT,
		description: "Map host pushes",
		lastIntent: "Reading the host's event forwarding",
		currentTool: "grep",
		currentToolArgs: `pattern=emit( path=src/main/remote round=${finished}`,
		currentToolStartMs: 1_760_000_000_000 + finished * 900,
		recentTools: Array.from({ length: Math.min(finished, 5) }, (_, i) => ({
			tool: i % 2 === 0 ? "read" : "grep",
			args: `src/main/remote/host-services.ts:${100 + i * 40}-${140 + i * 40}`,
			intent: "Reading the host's event forwarding",
			endMs: 1_760_000_000_000 + (finished - i) * 900 - 100,
		})),
		recentOutput: Array.from({ length: Math.min(step, 8) }, (_, i) => `line ${step - i} of what it said so far`),
		toolCount: finished,
		requests: finished + 1,
		tokens: 4000 + finished * 900,
		contextTokens: 22000,
		contextWindow: 200000,
		cost: 0.01 * finished,
		durationMs: step * 150,
	};
}

const progressFrame = (progress: AgentProgress): SubagentFrame => ({
	type: "subagent_progress",
	payload: {
		index: progress.index,
		agent: progress.agent,
		agentSource: progress.agentSource,
		task: progress.task,
		assignment: progress.assignment,
		parentToolCallId: "call-task",
		progress,
	},
});

const lifecycleFrame = (id: string, status: "started" | "completed"): SubagentFrame => ({
	type: "subagent_lifecycle",
	payload: { id, agent: "explore", agentSource: "bundled", status, index: 0, parentToolCallId: "call-task" },
});

const taskUpdate = (progress: AgentProgress[], toolCallId = "call-task"): AgentSessionEvent => ({
	type: "tool_execution_update",
	toolCallId,
	toolName: "task",
	args: { agent: "explore" },
	partialResult: {
		content: [{ type: "text", text: "Running 2 agents..." }],
		details: { results: [], totalDurationMs: 1_000, progress },
	},
});

type Item = { frames: SubagentFrame[] } | { events: AgentSessionEvent[] };

/**
 * A parent's task call running two subagents, in the order stock reports them: an emit's frame first, then the
 * parent's update holding the latest snapshot of each running subagent. The last items are one batch of two updates and
 * a grandchild's own task update, which reaches the device as a `subagent_event`.
 */
function parallelRun(steps: number): Item[] {
	const items: Item[] = [{ frames: [lifecycleFrame("0-A", "started"), lifecycleFrame("1-B", "started")] }];
	let a = snapshot("0-A", 0);
	let b = snapshot("1-B", 0);
	for (let step = 1; step <= steps; step++) {
		a = snapshot("0-A", step);
		items.push({ frames: [progressFrame(a)] }, { events: [taskUpdate([a, b])] });
		b = snapshot("1-B", step + 1);
		items.push({ frames: [progressFrame(b)] }, { events: [taskUpdate([a, b])] });
	}
	const nested = (step: number): SubagentFrame => ({
		type: "subagent_event",
		payload: { id: "0-A", event: taskUpdate([snapshot("0-A.0-C", step)], "call-nested") },
	});
	items.push({ events: [taskUpdate([a, b]), taskUpdate([a, b])] });
	items.push({ frames: [nested(1), nested(2), nested(3)] });
	items.push({ frames: [lifecycleFrame("0-A", "completed"), lifecycleFrame("1-B", "completed")] });
	return items;
}

const framesOf = (items: Item[]): SubagentFrame[] => items.flatMap(item => ("frames" in item ? item.frames : []));
const eventsOf = (items: Item[]): AgentSessionEvent[] => items.flatMap(item => ("events" in item ? item.events : []));

/** The items through an encoder, JSON and a decoder, in order: what the host sends and the device's sidecar delivers. */
function carriedItems(
	items: Item[],
	options: { progress: boolean; decoder?: LinkEventDecoder },
): { frames: SubagentFrame[]; events: AgentSessionEvent[]; bytes: number } {
	const encoder = createLinkEventEncoder({ progress: options.progress });
	const decoder = options.decoder ?? createLinkEventDecoder();
	const out = { frames: [] as SubagentFrame[], events: [] as AgentSessionEvent[], bytes: 0 };
	for (const item of items) {
		if ("frames" in item) {
			for (const frame of item.frames) {
				const wire = overTheWire(encoder.subagentFrame(frame));
				out.bytes += JSON.stringify(wire).length;
				const decoded = decoder.subagentFrame(wire);
				if (decoded) out.frames.push(decoded);
			}
		} else {
			const wire = overTheWire(encoder.events(item.events));
			out.bytes += JSON.stringify(wire).length;
			out.events.push(...decoder.events(wire));
		}
	}
	return out;
}

describe("a subagent's progress snapshots", () => {
	const run = parallelRun(14);
	const raw = { frames: overTheWire(framesOf(run)), events: overTheWire(eventsOf(run)) };
	/** What each item costs as the host sends it today: one tab event a frame, one an events batch. */
	const rawBytes = run.reduce(
		(sum, item) =>
			sum +
			("frames" in item
				? item.frames.reduce((bytes, frame) => bytes + JSON.stringify(frame).length, 0)
				: JSON.stringify(item.events).length),
		0,
	);

	it("reach the device as the frames and updates its local sidecar would deliver", () => {
		const carried = carriedItems(run, { progress: true });
		expect(carried.frames).toEqual(raw.frames);
		expect(carried.events).toEqual(raw.events);
	});

	it("cost a fifth of the bytes or less", () => {
		const { bytes } = carriedItems(run, { progress: true });
		expect(bytes * 5, `${bytes} B against ${rawBytes} B`).toBeLessThan(rawBytes);
	});

	it("add almost nothing in the parent's update once the frame carried the same snapshot", () => {
		const encoder = createLinkEventEncoder({ progress: true });
		const current = snapshot("0-A", 4);
		encoder.subagentFrame(progressFrame(snapshot("0-A", 3)));
		encoder.subagentFrame(progressFrame(current));
		const update = taskUpdate([current]);
		expect(JSON.stringify(encoder.events([update])).length * 5).toBeLessThan(JSON.stringify([update]).length);
	});

	it("stay whole for a device that did not ask for them", () => {
		const carried = carriedItems(run, { progress: false });
		expect(carried.frames).toEqual(raw.frames);
		expect(carried.events).toEqual(raw.events);
		expect(carried.bytes).toBe(rawBytes);
	});

	it("are rebuilt by a device that kept an earlier link's snapshots, from an encoder that starts over", () => {
		const decoder = createLinkEventDecoder();
		carriedItems(run.slice(0, 20), { progress: true, decoder });
		const rest = run.slice(10);
		const carried = carriedItems(rest, { progress: true, decoder });
		expect(carried.frames).toEqual(overTheWire(framesOf(rest)));
		expect(carried.events).toEqual(overTheWire(eventsOf(rest)));
	});

	it("are never delivered half rebuilt: what a device has no earlier snapshot for is dropped", () => {
		const encoder = createLinkEventEncoder({ progress: true });
		const decoder = createLinkEventDecoder();
		const frames: WireSubagentFrame[] = [];
		const events: AgentSessionEvent[] = [];
		for (const [index, item] of run.entries()) {
			if ("frames" in item) {
				const wire = item.frames.map(frame => overTheWire(encoder.subagentFrame(frame)));
				if (index >= 12) frames.push(...wire);
			} else {
				const wire = overTheWire(encoder.events(item.events));
				if (index >= 12) events.push(...wire);
			}
		}
		const decodedFrames = frames.map(frame => decoder.subagentFrame(frame)).filter(frame => frame !== null);
		const decodedEvents = decoder.events(events);
		expect(decodedFrames.length).toBeLessThan(frames.length);
		expect(decodedEvents.length).toBeLessThan(events.length);
		for (const frame of decodedFrames) expect(raw.frames).toContainEqual(frame);
		for (const event of decodedEvents) expect(raw.events).toContainEqual(event);
	});

	it("pass an older host's whole snapshots through untouched", () => {
		const decoder = createLinkEventDecoder();
		const events = overTheWire(eventsOf(run));
		expect(decoder.events(events)).toBe(events);
		for (const frame of overTheWire(framesOf(run))) expect(decoder.subagentFrame(frame)).toBe(frame);
	});
});

describe("a connection's event sender", () => {
	beforeEach(() => {
		vi.useFakeTimers();
	});
	afterEach(() => {
		vi.useRealTimers();
	});

	function connection(options: { progress: boolean; failing?: number }) {
		const sent: Array<{ name: string; arg: unknown }> = [];
		const sender = createLinkEventSender({
			slim: { progress: options.progress },
			send: (name, arg) => {
				sent.push({ name, arg: overTheWire(arg) });
				return sent.length !== options.failing;
			},
		});
		/** The frames of the `index`th tab event the sender sent. */
		const batch = (index: number): WireSubagentFrame[] => {
			const { arg } = sent[index] ?? { arg: [] };
			return Array.isArray(arg) ? arg : [];
		};
		return { sender, sent, batch };
	}

	const frames = [
		progressFrame(snapshot("0-A", 1)),
		lifecycleFrame("1-B", "started"),
		progressFrame(snapshot("0-A", 2)),
	];

	it("sends the frames of one flush as one tab event, in order, and a device rebuilds them", () => {
		const { sender, sent, batch } = connection({ progress: true });
		for (const frame of frames) sender.subagentFrame(frame);
		expect(sent).toEqual([]);
		vi.advanceTimersByTime(BATCH_INTERVAL_MS);
		expect(sent).toHaveLength(1);
		expect(sent[0]?.name).toBe("subagentFrame");
		const decoder = createLinkEventDecoder();
		const arrived = batch(0).map(frame => decoder.subagentFrame(frame));
		expect(arrived).toEqual(overTheWire(frames));
	});

	it("sends the frames that came first before an events batch", () => {
		const { sender, sent } = connection({ progress: true });
		sender.subagentFrame(frames[0] as SubagentFrame);
		sender.events([{ type: "turn_start" }]);
		expect(sent.map(entry => entry.name)).toEqual(["subagentFrame", "events"]);
		vi.advanceTimersByTime(BATCH_INTERVAL_MS * 4);
		expect(sent).toHaveLength(2);
	});

	it("sends what is pending when asked to, and nothing again when the timer runs out", () => {
		const { sender, sent } = connection({ progress: true });
		sender.subagentFrame(frames[0] as SubagentFrame);
		sender.flush();
		expect(sent).toHaveLength(1);
		vi.advanceTimersByTime(BATCH_INTERVAL_MS * 4);
		expect(sent).toHaveLength(1);
	});

	it("sends each frame alone, whole and at once to a device that did not ask for progress batches", () => {
		const { sender, sent } = connection({ progress: false });
		for (const frame of frames) sender.subagentFrame(frame);
		expect(sent.map(entry => entry.arg)).toEqual(overTheWire(frames));
	});

	it("starts over after a send that failed, so a device that missed it still rebuilds what follows", () => {
		const { sender, batch } = connection({ progress: true, failing: 1 });
		sender.subagentFrame(progressFrame(snapshot("0-A", 1)));
		sender.flush();
		const next = progressFrame(snapshot("0-A", 2));
		sender.subagentFrame(next);
		sender.flush();
		const decoder = createLinkEventDecoder();
		const [delivered] = batch(1).map(frame => decoder.subagentFrame(frame));
		expect(delivered).toEqual(overTheWire(next));
	});

	it("sends nothing it dropped on disposal", () => {
		const { sender, sent } = connection({ progress: true });
		sender.subagentFrame(frames[0] as SubagentFrame);
		sender.dispose();
		vi.advanceTimersByTime(BATCH_INTERVAL_MS * 4);
		expect(sent).toEqual([]);
	});
});

describe("an Autopilot run's status", () => {
	/** A cycle as the status carries it: its summary, clipped to 400 characters, is most of it. */
	const cycle = (n: number, extra: object = {}) => ({
		n,
		startedAt: 1_792_600_000_000 + n * 600_000,
		durationMs: 540_000,
		tokens: 12_000_000,
		usd: 3.1,
		area: "bugs",
		title: `사이클 ${n}: 끊긴 링크에서 조용히 실패하던 호출을 고침`,
		summary: `감사에서 찾은 문제를 고치고 회귀 테스트를 더했어요. `.repeat(12).slice(0, 400),
		followups: [`사이클 ${n}에서 남긴 후속 작업`],
		verify: "green",
		commit: `${n}`.padStart(40, "a"),
		change: { files: 3, insertions: 40, deletions: 6, commits: 1 },
		...extra,
	});
	const status = (cycles: object[], extra: object = {}) => ({
		active: true,
		role: "parent",
		state: "running",
		run: "2026-10-21",
		branch: "autopilot/2026-10-21",
		cycle: cycles.length + 1,
		settings: { ship: { level: "land" } },
		cycles,
		backlog: [],
		ship: { queue: [], landing: null },
		totals: { cycles: cycles.length, tokens: 1, usd: 1 },
		...extra,
	});
	const update = (value: object): AgentSessionEvent =>
		({ type: "autopilot_update", status: value }) as unknown as AgentSessionEvent;

	const history = Array.from({ length: 90 }, (_, index) => cycle(index + 1));
	const statuses = [
		status(history),
		status(history, { ship: { queue: [{ kind: "land", cycle: 90, state: "running" }], landing: null } }),
		status([...history, cycle(91)]),
		status([...history.slice(0, 10), cycle(11, { reverted: true }), ...history.slice(11), cycle(91)], {
			reason: "user",
		}),
		status([...history.slice(0, 10), cycle(11, { reverted: true }), ...history.slice(11), cycle(91)]),
	];

	function send(options: { autopilot: boolean }) {
		const encoder = createLinkEventEncoder({ progress: true, autopilot: options.autopilot });
		const decoder = createLinkEventDecoder();
		const wire = statuses.map(value => overTheWire(encoder.events([update(value)])) as AgentSessionEvent[]);
		return { wire, delivered: wire.map(batch => decoder.events(batch)) };
	}

	it("reaches the device as every status the host sent", () => {
		const { delivered } = send({ autopilot: true });
		expect(delivered).toEqual(statuses.map(value => overTheWire([update(value)])));
	});

	it("crosses whole once, then as a small fraction of it", () => {
		const { wire } = send({ autopilot: true });
		const [first = 0, ...rest] = wire.map(batch => JSON.stringify(batch).length);
		expect(first).toBeGreaterThan(JSON.stringify(statuses[0]).length);
		for (const size of rest) expect(size).toBeLessThan(first / 20);
	});

	it("stays whole for a device that did not ask for it", () => {
		const { wire } = send({ autopilot: false });
		expect(wire).toEqual(statuses.map(value => overTheWire([update(value)])));
	});

	it("is never delivered half rebuilt: a delta a device holds no status for is dropped, the rest of the batch kept", () => {
		const { wire } = send({ autopilot: true });
		const late = createLinkEventDecoder();
		const turn = { type: "turn_start" } as AgentSessionEvent;
		expect(late.events([...(wire[1] ?? []), turn])).toEqual([turn]);
	});

	it("passes an older host's whole statuses through untouched", () => {
		const decoder = createLinkEventDecoder();
		for (const value of statuses) {
			const batch = overTheWire([update(value)]) as AgentSessionEvent[];
			expect(decoder.events(batch)).toBe(batch);
		}
	});

	it("starts whole again after a send that failed", () => {
		const sent: unknown[] = [];
		const sender = createLinkEventSender({
			slim: { progress: true, autopilot: true },
			send: (_name, arg) => {
				sent.push(overTheWire(arg));
				return sent.length !== 2;
			},
		});
		for (const value of statuses.slice(0, 3)) sender.events([update(value)]);
		// A device that holds no status (it missed the first too) still rebuilds it: it came whole.
		expect(createLinkEventDecoder().events(sent[2] as AgentSessionEvent[])).toEqual(
			overTheWire([update(statuses[2] as object)]),
		);
	});
});

describe("an Autopilot status a device reads", () => {
	const cycle = (n: number) => ({ n, title: `사이클 ${n}`, summary: "요약 ".repeat(80), verify: "green" });
	const status = (count: number, extra: object = {}) => ({
		active: true,
		state: "running",
		cycles: Array.from({ length: count }, (_, index) => cycle(index + 1)),
		...extra,
	});
	const first = status(90);
	const second = status(91, { reason: "user" });

	it("crosses whole once, then as a delta the device rebuilds into the status the host read", () => {
		const encode = createReadEncoder();
		const decode = createReadDecoder();
		const wire = [overTheWire(encode(first, false)), overTheWire(encode(second, false))];
		expect(JSON.stringify(wire[1]).length * 20).toBeLessThan(JSON.stringify(wire[0]).length);
		expect(wire.map(decode)).toEqual([first, second]);
	});

	it("answers null for a delta of a copy it lacks, and takes the fresh answer the device asks for then", () => {
		const encode = createReadEncoder();
		encode(first, false);
		const decode = createReadDecoder();
		expect(decode(overTheWire(encode(second, false)))).toBeNull();
		expect(decode(overTheWire(encode(second, true)))).toEqual(second);
	});

	it("compares a list that moved on at its offset only for a device that reads shifts", () => {
		// A running session's tail page read again: two messages left the front of the window, three came at its end.
		const page = (from: number, to: number) => ({
			startIndex: from,
			messages: Array.from({ length: to - from }, (_, i) => ({
				role: "assistant",
				text: `답 ${from + i} `.repeat(40),
			})),
		});
		const before = page(100, 300);
		const after = page(102, 303);
		const shifting = createReadEncoder(true);
		const plain = createReadEncoder();
		shifting(before, false);
		plain(before, false);
		const shifted = overTheWire(shifting(after, false));
		const indexed = overTheWire(plain(after, false));
		expect(JSON.stringify(shifted).length * 20).toBeLessThan(JSON.stringify(indexed).length);
		const device = createReadDecoder();
		const shiftingHost = createReadEncoder(true);
		expect(device(overTheWire(shiftingHost(before, false)))).toEqual(before);
		expect(device(overTheWire(shiftingHost(after, false)))).toEqual(after);
		// Rewound (a page read after a branch switch) or reordered: no offset fits better, items go by index.
		const rewound = page(90, 290);
		expect(device(overTheWire(shiftingHost(rewound, false)))).toEqual(rewound);
	});

	it("never rebuilds from a copy an earlier connection's encoder sent", () => {
		const decode = createReadDecoder();
		const before = createReadEncoder();
		// The same length as `first`, so a delta of `first` would apply to it cleanly and rebuild the wrong status.
		const stale = status(90, { state: "paused" });
		expect(decode(overTheWire(before(stale, false)))).toEqual(stale);
		// The link came back: a new encoder, whose first answer this side never read.
		const replacement = createReadEncoder();
		replacement(first, false);
		expect(decode(overTheWire(replacement(second, false)))).toBeNull();
	});

	it("passes an older host's plain status through", () => {
		expect(createReadDecoder()(first)).toBe(first);
		expect(createReadDecoder()({ active: false })).toEqual({ active: false });
	});
});

describe("messages a connection already carried", () => {
	/** Stock frames recorded from a real run (e2e/real-advisor.e2e.ts): prompts, replies, tool results, custom cards. */
	const recording: { events: AgentSessionEvent[] } = JSON.parse(
		readFileSync("e2e/fixtures/real-advisor-frames.json", "utf8"),
	);
	const ENDS: ReadonlySet<string> = new Set(["message_start", "message_end", "agent_end"]);
	const endsBytes = (batches: AgentSessionEvent[][]): number =>
		batches.flat().reduce((sum, event) => sum + (ENDS.has(event.type) ? JSON.stringify(event).length : 0), 0);

	function send(
		events: AgentSessionEvent[],
		ends: boolean,
		decoder = createLinkEventDecoder(),
		readGroups = ends,
		endFields = ends,
	) {
		const encoder = createLinkEventEncoder({ progress: true, autopilot: true, ends, readGroups, endFields });
		const wire = events.map(event => overTheWire(encoder.events([event])));
		return { wire, delivered: wire.map(batch => decoder.events(batch)) };
	}

	it("reach the device as every event the host sent", () => {
		const { delivered } = send(recording.events, true);
		expect(delivered.flat()).toEqual(overTheWire(recording.events));
	});

	it("cross whole once: every committed message of a recorded run is a reference", () => {
		const whole = send(recording.events, false).wire;
		const slim = send(recording.events, true).wire;
		// What is left is each message_start, the one whole copy.
		expect(endsBytes(slim)).toBeLessThan(endsBytes(whole) * 0.55);
		const agentEnds = slim.flat().filter(event => event.type === "agent_end");
		expect(agentEnds.flatMap(event => event.messages ?? []).every(message => "~sent" in message)).toBe(true);
	});

	it("stay whole for a device that did not ask for references", () => {
		expect(send(recording.events, false).wire.flat()).toEqual(overTheWire(recording.events));
	});

	it("go whole again when the committed copy differs from the one the stream carried", () => {
		const prompt = { role: "user", content: "hi", timestamp: 7 } as const;
		const decorated = { ...prompt, content: "hi (edited)", entryId: "e1" };
		const events = [
			{ type: "message_start", message: prompt },
			{ type: "message_end", message: prompt },
			{ type: "agent_end", messages: [decorated] },
		] as AgentSessionEvent[];
		const { wire, delivered } = send(events, true);
		expect(JSON.stringify(wire[1])).toContain("~sent");
		expect(JSON.stringify(wire[2])).toContain("hi (edited)");
		expect(delivered.flat()).toEqual(overTheWire(events));
	});

	it("a committed reply whose read calls the bridge decorated crosses as a reference with only those groups", () => {
		// The bridge adds `__ompReadGroup` to each read call of an agent_end message (sessions.attach_entry_ids); the live
		// message_end has none, so without the groups beside the reference every reply that read a file crossed whole.
		const call = (id: string, path: string) => ({
			type: "toolCall",
			id,
			name: "read",
			arguments: { path, intent: "Reading the notes ".repeat(20) },
		});
		const reply = {
			role: "assistant",
			content: [{ type: "text", text: "Reading both. ".repeat(60) }, call("c1", "a.md"), call("c2", "b.md:10-20")],
			timestamp: 9,
			stopReason: "toolUse",
		};
		const decorated = {
			...reply,
			entryId: "e9",
			content: reply.content.map(block =>
				block.type === "toolCall"
					? {
							...block,
							arguments: {
								...(block as ReturnType<typeof call>).arguments,
								__ompReadGroup: { path: (block as ReturnType<typeof call>).arguments.path },
							},
						}
					: block,
			),
		};
		const events = [
			{ type: "message_start", message: { ...reply, content: [] } },
			{ type: "message_end", message: reply },
			{ type: "agent_end", messages: [decorated] },
		] as unknown as AgentSessionEvent[];
		const slim = send(events, true);
		expect(slim.delivered.flat()).toEqual(overTheWire(events));
		expect(JSON.stringify(slim.wire[2]).length).toBeLessThan(JSON.stringify(decorated).length / 4);
		// A 0.54.0 device reads no groups: it still gets the decorated reply whole.
		const older = send(events, true, createLinkEventDecoder(), false);
		expect(JSON.stringify(older.wire[2])).toContain("Reading both.");
		expect(older.delivered.flat()).toEqual(overTheWire(events));
	});

	it("a committed reply stock stamped after its message_end crosses as a reference with the fields that changed", () => {
		// omp 18.12.6 adds `completedAt` to a reply after its message_end (and a stock change may drop a field): every
		// reply of an agent_end crossed whole again before references carried those fields.
		const reply = {
			role: "assistant",
			content: [{ type: "text", text: "Done with the change. ".repeat(60) }],
			timestamp: 11,
			stopReason: "stop",
			responseId: "r1",
		};
		const { responseId: _gone, ...rest } = reply;
		const committed = { ...rest, completedAt: 12, entryId: "e11" };
		const events = [
			{ type: "message_start", message: { ...reply, content: [] } },
			{ type: "message_end", message: reply },
			{ type: "agent_end", messages: [committed] },
		] as unknown as AgentSessionEvent[];
		const slim = send(events, true);
		expect(slim.delivered.flat()).toEqual(overTheWire(events));
		expect(JSON.stringify(slim.wire[2])).not.toContain("Done with the change.");
		// A device without the capability (0.56.0 and older) parses a reference strictly: it gets the reply whole.
		const older = send(events, true, createLinkEventDecoder(), true, false);
		expect(JSON.stringify(older.wire[2])).toContain("Done with the change.");
		expect(older.delivered.flat()).toEqual(overTheWire(events));
	});

	it("are never delivered half rebuilt: a reference a device holds nothing for is dropped, the rest kept", () => {
		const { wire } = send(recording.events, true);
		const end = wire.findIndex(batch => JSON.stringify(batch).includes("~sent"));
		const turn = { type: "turn_start" } as AgentSessionEvent;
		expect(createLinkEventDecoder().events([...(wire[end] ?? []), turn])).toEqual([turn]);
	});

	it("start whole again after a send that failed", () => {
		const prompt = { role: "user", content: "hi", timestamp: 7 } as const;
		const sent: unknown[] = [];
		const sender = createLinkEventSender({
			slim: { progress: true, ends: true },
			send: (_name, arg) => {
				sent.push(overTheWire(arg));
				return sent.length !== 1;
			},
		});
		sender.events([{ type: "message_start", message: prompt }]);
		sender.events([{ type: "message_end", message: prompt }]);
		// The device never got the start, so the end comes whole.
		expect(createLinkEventDecoder().events(sent[1] as AgentSessionEvent[])).toEqual([
			{ type: "message_end", message: prompt },
		]);
	});
});

describe("a tool result its call's end already carried", () => {
	/** Stock's order (pi-agent-core agent-loop.ts `emitToolResult`): the end, then the result message from the same result. */
	function call(id: string, text: string, details: unknown = { exitCode: 0 }): AgentSessionEvent[] {
		const result = { content: [{ type: "text", text }], details };
		const message = {
			role: "toolResult",
			toolCallId: id,
			toolName: "bash",
			content: result.content,
			details: result.details,
			isError: false,
			timestamp: 100,
		};
		return [
			{ type: "tool_execution_start", toolCallId: id, toolName: "bash", args: { command: "ls" } },
			{ type: "tool_execution_end", toolCallId: id, toolName: "bash", result, isError: false },
			{ type: "message_start", message },
			{ type: "message_end", message },
		] as unknown as AgentSessionEvent[];
	}

	function send(events: AgentSessionEvent[], toolResults: boolean, decoder = createLinkEventDecoder()) {
		const encoder = createLinkEventEncoder({ progress: true, ends: true, readGroups: true, toolResults });
		const wire = events.map(event => overTheWire(encoder.events([event])));
		return { wire, delivered: wire.map(batch => decoder.events(batch)) };
	}

	const output = "file.txt\n".repeat(400);

	it("crosses as a reference to that end and reaches the device as stock sent it", () => {
		const events = [...call("c1", output), ...call("c2", "second"), { type: "agent_end", messages: [] }];
		const { wire, delivered } = send(events as AgentSessionEvent[], true);
		expect(delivered.flat()).toEqual(overTheWire(events));
		const start = JSON.stringify(wire[2]);
		expect(start).toContain('"~tool":"c1"');
		expect(start).not.toContain("file.txt");
		expect(start.length).toBeLessThan(400);
	});

	it("goes whole when its content or details differ from the end's, or the device did not ask", () => {
		const events = call("c1", output);
		const edited = events.map(event =>
			event.type === "message_start" ? { ...event, message: { ...event.message, details: { exitCode: 1 } } } : event,
		) as AgentSessionEvent[];
		const changed = send(edited, true);
		expect(JSON.stringify(changed.wire[2])).toContain("file.txt");
		expect(changed.delivered.flat()).toEqual(overTheWire(edited));
		const older = send(events, false);
		expect(JSON.stringify(older.wire[2])).toContain("file.txt");
		expect(older.delivered.flat()).toEqual(overTheWire(events));
	});

	it("crosses with the key order JavaScript gives the reference: an index-like field of the message first", () => {
		const events = call("c1", output).map(event =>
			event.type === "message_start" || event.type === "message_end"
				? { ...event, message: { "0": "extra", ...event.message } }
				: event,
		) as AgentSessionEvent[];
		const { wire, delivered } = send(events, true);
		expect(JSON.stringify(wire[2])).toContain('"message":{"0":"extra","~tool":"c1"');
		expect(delivered.flat()).toEqual(overTheWire(events));
	});

	it("is dropped, never delivered half, on a device that never saw the call end", () => {
		const { wire } = send(call("c1", output), true);
		const turn = { type: "turn_start" } as AgentSessionEvent;
		expect(createLinkEventDecoder().events([...(wire[2] ?? []), turn])).toEqual([turn]);
	});

	it("goes whole after the run ended: both ends forget the calls at a terminal agent_end", () => {
		const [start, end, resultStart] = call("c1", output);
		const events = [start, end, { type: "agent_end", messages: [] }, resultStart] as AgentSessionEvent[];
		const { wire, delivered } = send(events, true);
		expect(JSON.stringify(wire[3])).toContain("file.txt");
		expect(delivered.flat()).toEqual(overTheWire(events));
	});
});

describe("a running tool's output", () => {
	/** Stock's bash updates: every one carries the call's whole output so far, or its kept tail once that runs long. */
	function bash(id: string, lines: number, keep = Number.POSITIVE_INFINITY): AgentSessionEvent[] {
		const events: AgentSessionEvent[] = [
			{ type: "tool_execution_start", toolCallId: id, toolName: "bash", args: { command: "bun test" } },
		] as unknown as AgentSessionEvent[];
		let text = "";
		for (let line = 0; line < lines; line++) {
			text += `✓ test ${id} ${line} passed in ${line % 7} ms\n`;
			const shown = text.length > keep ? text.slice(text.length - keep) : text;
			events.push({
				type: "tool_execution_update",
				toolCallId: id,
				toolName: "bash",
				args: { command: "bun test" },
				partialResult: { content: [{ type: "text", text: shown }], details: {} },
			} as unknown as AgentSessionEvent);
		}
		events.push({
			type: "tool_execution_end",
			toolCallId: id,
			toolName: "bash",
			result: { content: [{ type: "text", text }], details: { exitCode: 0 } },
			isError: false,
		} as unknown as AgentSessionEvent);
		return events;
	}

	function send(events: AgentSessionEvent[], toolOutputs: boolean, decoder = createLinkEventDecoder()) {
		const encoder = createLinkEventEncoder({ progress: true, toolOutputs });
		const wire = events.map(event => overTheWire(encoder.events([event])));
		return { wire, delivered: wire.map(batch => decoder.events(batch)), bytes: JSON.stringify(wire).length };
	}

	it("reaches the device as every update stock sent, growing or as a sliding tail", () => {
		for (const events of [bash("grow", 120), bash("tail", 300, 2000), [...bash("a", 40), ...bash("b", 40)]]) {
			expect(send(events, true).delivered.flat()).toEqual(overTheWire(events));
		}
	});

	it("crosses as what follows the last update: a tenth of the bytes or less", () => {
		for (const events of [bash("grow", 200), bash("tail", 400, 3000)]) {
			const slim = send(events, true).bytes;
			const whole = send(events, false).bytes;
			expect(slim * 10, `${slim} B against ${whole} B`).toBeLessThanOrEqual(whole);
		}
	});

	it("crosses in a subagent's frames the same way", () => {
		const frames = bash("sub", 80).map(
			event => ({ type: "subagent_event", payload: { id: "a1", event } }) as unknown as SubagentFrame,
		);
		const encoder = createLinkEventEncoder({ progress: true, toolOutputs: true });
		const decoder = createLinkEventDecoder();
		const wire = frames.map(frame => overTheWire(encoder.subagentFrame(frame)));
		expect(wire.map(frame => decoder.subagentFrame(frame as WireSubagentFrame))).toEqual(
			frames.map(frame => overTheWire(slimSubagentFrame(frame))),
		);
		expect(JSON.stringify(wire).length * 4).toBeLessThan(JSON.stringify(frames).length);
	});

	it("is never delivered half: an update that continues one the device never held is dropped", () => {
		const { wire } = send(bash("c1", 10), true);
		const turn = { type: "turn_start" } as AgentSessionEvent;
		expect(createLinkEventDecoder().events([...(wire[5] ?? []), turn])).toEqual([turn]);
	});
});

describe("a running tool's repetitive output", () => {
	it("is encoded in linear time: a long run of one character that ends differently each update", () => {
		const update = (text: string) =>
			({
				type: "tool_execution_update",
				toolCallId: "rep",
				toolName: "bash",
				args: {},
				partialResult: { content: [{ type: "text", text }], details: {} },
			}) as unknown as AgentSessionEvent;
		const encoder = createLinkEventEncoder({ toolOutputs: true });
		const decoder = createLinkEventDecoder();
		const run = "a".repeat(200_000);
		const events = [update(`${run}b`), update(`${run}c`), update(`${run}cd`)];
		const started = performance.now();
		const delivered = events.map(event => decoder.events(overTheWire(encoder.events([event]))));
		expect(performance.now() - started).toBeLessThan(500);
		expect(delivered.flat()).toEqual(overTheWire(events));
	});
});

describe("a running tool's output that got shorter", () => {
	it("reaches the device as sent, never with the earlier text's tail glued on", () => {
		const update = (text: string) =>
			({
				type: "tool_execution_update",
				toolCallId: "short",
				toolName: "bash",
				args: {},
				partialResult: { content: [{ type: "text", text }], details: {} },
			}) as unknown as AgentSessionEvent;
		const encoder = createLinkEventEncoder({ toolOutputs: true });
		const decoder = createLinkEventDecoder();
		const events = [update(`x${"a".repeat(64)}TAIL`), update("a".repeat(64))];
		const delivered = events.map(event => decoder.events(overTheWire(encoder.events([event]))));
		expect(delivered.flat()).toEqual(overTheWire(events));
	});
});

describe("a running tool's output, any sequence of updates", () => {
	/** A small seeded generator, so a failing sequence reproduces. */
	function random(seed: number): () => number {
		let state = seed >>> 0;
		return () => {
			state = (state * 1664525 + 1013904223) >>> 0;
			return state / 2 ** 32;
		};
	}

	it("reaches the device exactly as stock sent it: grown, shrunk, slid, replaced, repetitive or empty", () => {
		for (let seed = 1; seed <= 200; seed++) {
			const next = random(seed);
			const pick = (n: number) => Math.floor(next() * n);
			const alphabet = pick(2) === 0 ? "a" : "ab\nc";
			const chunk = () => Array.from({ length: pick(90) }, () => alphabet[pick(alphabet.length)]).join("");
			let text = "";
			const events: AgentSessionEvent[] = [];
			for (let step = 0; step < 30; step++) {
				const move = pick(6);
				if (move <= 1) text += chunk();
				else if (move === 2) text = text.slice(pick(text.length + 1));
				else if (move === 3) text = text.slice(0, pick(text.length + 1));
				else if (move === 4) text = text.slice(pick(text.length + 1)) + chunk();
				else text = chunk();
				events.push({
					type: "tool_execution_update",
					toolCallId: `call-${pick(2)}`,
					toolName: "bash",
					args: {},
					partialResult: { content: [{ type: "text", text }], details: {} },
				} as unknown as AgentSessionEvent);
			}
			const encoder = createLinkEventEncoder({ toolOutputs: true });
			const decoder = createLinkEventDecoder();
			const delivered = events.map(event => decoder.events(overTheWire(encoder.events([event]))));
			expect(delivered.flat(), `seed ${seed}`).toEqual(overTheWire(events));
		}
	});
});

describe("a running call's arguments", () => {
	const assignment = "Title: Read the board\n".padEnd(3000, "x");
	const args = { agent: "task", tasks: [{ id: "A", assignment }] };
	const start = (id: string) =>
		({ type: "tool_execution_start", toolCallId: id, toolName: "task", args }) as unknown as AgentSessionEvent;
	const update = (id: string, n: number, withArgs: unknown = args) =>
		({
			type: "tool_execution_update",
			toolCallId: id,
			toolName: "task",
			args: withArgs,
			partialResult: { content: [{ type: "text", text: `step ${n}` }], details: {} },
		}) as unknown as AgentSessionEvent;
	const end = (id: string) =>
		({
			type: "tool_execution_end",
			toolCallId: id,
			toolName: "task",
			result: {},
			isError: false,
		}) as AgentSessionEvent;

	function cross(events: AgentSessionEvent[], toolArgs: boolean) {
		const encoder = createLinkEventEncoder({ toolArgs });
		const decoder = createLinkEventDecoder();
		const wire = events.map(event => overTheWire(encoder.events([event])));
		return { wire, delivered: wire.flatMap(batch => decoder.events(batch)), bytes: JSON.stringify(wire).length };
	}

	it("cross once: every update after the start reaches the device with them, at a tenth of the bytes", () => {
		const events = [start("t1"), ...Array.from({ length: 20 }, (_, n) => update("t1", n)), end("t1")];
		const slim = cross(events, true);
		expect(slim.delivered).toEqual(overTheWire(events));
		expect(slim.bytes * 10).toBeLessThan(cross(events, false).bytes);
	});

	it("go whole when they changed, for another call, and after the call ended", () => {
		const changed = { ...args, tasks: [] };
		const events = [start("t1"), update("t1", 1), update("t1", 2, changed), update("t1", 3, changed)];
		const later = [start("t2"), update("t2", 1), end("t2"), update("t2", 2)];
		const { wire, delivered } = cross([...events, ...later], true);
		expect(delivered).toEqual(overTheWire([...events, ...later]));
		const refs = wire.flat().map(event => JSON.stringify((event as { args?: unknown }).args) === '{"~args":true}');
		expect(refs).toEqual([false, true, false, true, false, true, false, false]);
	});

	it("cross in a subagent's frames the same way", () => {
		const frames = [start("s1"), update("s1", 1), update("s1", 2)].map(
			event => ({ type: "subagent_event", payload: { id: "a1", event } }) as unknown as SubagentFrame,
		);
		const encoder = createLinkEventEncoder({ toolArgs: true });
		const decoder = createLinkEventDecoder();
		const wire = frames.map(frame => overTheWire(encoder.subagentFrame(frame)));
		expect(wire.map(frame => decoder.subagentFrame(frame as WireSubagentFrame))).toEqual(
			frames.map(frame => overTheWire(slimSubagentFrame(frame))),
		);
		expect(JSON.stringify(wire).length * 2).toBeLessThan(JSON.stringify(frames).length);
	});

	it("are never delivered half: an update naming arguments the device never held is dropped", () => {
		const { wire } = cross([start("t1"), update("t1", 1)], true);
		const turn = { type: "turn_start" } as AgentSessionEvent;
		expect(createLinkEventDecoder().events([...(wire[1] ?? []), turn])).toEqual([turn]);
	});

	it("stay whole for a device that did not ask", () => {
		const events = [start("t1"), update("t1", 1)];
		expect(cross(events, false).wire.flat()).toEqual(overTheWire(events));
	});
});

describe("a running call's arguments past the kept window", () => {
	it("reach the device when other calls started between its updates", () => {
		const args = { command: "x".repeat(200) };
		const start = (id: string) =>
			({ type: "tool_execution_start", toolCallId: id, toolName: "bash", args }) as unknown as AgentSessionEvent;
		const update = (id: string) =>
			({
				type: "tool_execution_update",
				toolCallId: id,
				toolName: "bash",
				args,
				partialResult: { content: [{ type: "image" }], details: {} },
			}) as unknown as AgentSessionEvent;
		const others = Array.from({ length: 255 }, (_, n) => start(`o${n}`));
		const events = [start("A"), ...others, update("A"), start("late"), update("A")];
		const encoder = createLinkEventEncoder({ toolArgs: true });
		const decoder = createLinkEventDecoder();
		const delivered = events.flatMap(event => decoder.events(overTheWire(encoder.events([event]))));
		expect(delivered).toEqual(overTheWire(events));
	});
});

describe("R3-P2-1: interleaved reasoning and text deltas on separate content indices", () => {
	it("preserves both thinking and text blocks intact across incremental decoder reconstruction", () => {
		const decoder = createLinkEventDecoder();
		const ts = 1_700_000_000_000;
		const events = [
			{
				type: "message_update",
				message: { role: "assistant", content: [{ type: "thinking", thinking: "Step 1. " }], timestamp: ts },
				assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: "Step 1. " },
			},
			{
				type: "message_update",
				message: { role: "assistant", timestamp: ts },
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "Answer: " },
			},
			{
				type: "message_update",
				message: { role: "assistant", timestamp: ts },
				assistantMessageEvent: { type: "thinking_delta", contentIndex: 0, delta: "Step 2." },
			},
			{
				type: "message_update",
				message: { role: "assistant", timestamp: ts },
				assistantMessageEvent: { type: "text_delta", contentIndex: 1, delta: "42" },
			},
		] as unknown as AgentSessionEvent[];

		const decoded = events.flatMap(ev => decoder.events(overTheWire([ev]) as AgentSessionEvent[]));
		const last = decoded.at(-1) as { message?: { content?: Array<Record<string, unknown>> } } | undefined;
		expect(last?.message?.content).toEqual([
			{ type: "thinking", thinking: "Step 1. Step 2." },
			{ type: "text", text: "Answer: 42" },
		]);
	});
});
