import { expect, it, vi } from "vitest";
import * as mcp from "../../resources/gui-bridge/extensions/mcp-bot-scope";
import { install, methods } from "../../resources/gui-bridge/modes/bots";
import { BOT_ENTRY, BOT_NOTE_TYPE } from "../../resources/gui-bridge/modes/bots-contracts";
import budgets from "../../resources/gui-bridge/modes/context-compiler.json";
import { bindEnv } from "../../resources/gui-bridge/modes/shared";
import { withTurnSections } from "../../resources/gui-bridge/prompt-sections";
import * as permissions from "../../resources/gui-bridge/turn-scope";
import type { BridgeEnv, BridgeEvent } from "../../resources/gui-bridge/types";

vi.mock("../../resources/gui-bridge/health", () => ({ guard: (_feature: string, methods: unknown) => methods }));
const approval = vi.hoisted(() => vi.fn<() => string | undefined>());
vi.mock(import("../../resources/gui-bridge/agent-control"), async original => ({
	...(await original()),
	mainApprovalMode: approval,
}));

const open = { number: 1, title: "Build", status: "working" };
const waiting = { number: 2, title: "Review", status: "needs_you", question: { text: "Ship?" } };
const full = "Open items:\n- #1 Build [working]\n\nWaiting on the owner:\n- #2 Review [needs_you] — asks: Ship?";
interface Note {
	customType: string;
	content: string;
	details?: Record<string, unknown>;
}

function bridge() {
	approval.mockReturnValue("write");
	const bot = { id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false };
	const board = { bot, items: [open, waiting], needsYou: [waiting] };
	const journal: Record<string, unknown>[] = [{ type: "custom", customType: BOT_ENTRY, data: board }];
	const identity = { file: "ada.jsonl", id: "session" };
	const sessionManager = {
		getBranch: () => journal,
		getSessionFile: () => identity.file,
		getSessionId: () => identity.id,
		getCwd: () => "/bots/ada",
	};
	const ctx = { agent: { kind: "main" }, sessionManager };
	const messages: Record<string, unknown>[] = [{ role: "compactionSummary", summary: "old" }];
	const session = { sessionManager, messages };
	const emit = vi.fn<(frame: BridgeEvent) => void>();
	const env = { emit, session: () => session } as unknown as BridgeEnv;
	bindEnv(env);
	type Handler = (event: unknown, context: typeof ctx) => unknown;
	const handlers = new Map<string, Handler[]>();
	install({
		extension: { handlers },
		on: (name: string, handler: Handler) => handlers.set(name, [...(handlers.get(name) ?? []), handler]),
		pi: { MAIN_AGENT_ID: "main", AgentRegistry: { global: () => ({ get: () => ({ session }) }) } },
	} as unknown as Parameters<typeof install>[0]);
	const resolve = (id: unknown, note: string | null, cursor?: object) =>
		methods["work_context.resolve"]?.({ id, note, cursor }, env);
	return {
		emit,
		identity,
		bot,
		ctx,
		messages,
		journal,
		payload: (changes: object) =>
			journal.push({ type: "custom", customType: BOT_ENTRY, data: { ...board, ...changes } }),
		deliver: (message: Note, stopReason = "stop") => {
			journal.push({ type: "custom_message", ...message });
			messages.push({ role: "custom", ...message });
			if (stopReason) messages.push({ role: "assistant", stopReason });
		},
		resolve,
		prefix: () => withTurnSections(["fixed"], ctx).join("\n"),
		compact: () => handlers.get("session_compact")?.[0]?.({}, ctx),
		request: () => handlers.get("context")?.[0]?.({ messages }, ctx),
		reply: async (note: string | null, memory?: string) => {
			const [work, snapshot] = emit.mock.calls.slice(-2);
			await resolve(snapshot?.[0].id, memory ?? null, memory ? {} : undefined);
			return resolve(work?.[0].id, note);
		},
		move: (name: string) =>
			handlers.get(name)?.forEach(handler => {
				handler({}, ctx);
			}),
		start: () =>
			handlers
				.get("before_agent_start")
				?.map(handler => handler({ prompt: "go", systemPrompt: [] }, ctx))
				.at(-1) as Promise<{ message: Note } | undefined>,
		memory: (note: string | null, cursor?: object) => resolve(emit.mock.lastCall?.[0].id, note, cursor),
	};
}

it("restores live goals and evidence after stock compaction in the request tail only", async () => {
	const b = bridge();
	const before = b.prefix();
	const initial = b.request();
	await b.reply(null);
	expect(await initial).toBeUndefined();
	b.compact();
	const answer = b.request();
	expect(b.emit).toHaveBeenLastCalledWith(
		expect.objectContaining({ type: "work_context", session: "ada.jsonl", sessionId: "session", bot: "ada" }),
	);
	const note =
		'Active goal "출시 🚀"\n#2 [working] "Build" · done_means "tests"\n#2 Check Stale "check"\n#2 Worker Unknown "test"';
	expect(b.emit.mock.lastCall?.[0]).toMatchObject({ memory: true });
	await b.reply(note, "MEMORY.md snapshot");
	expect(await answer).toEqual({
		messages: [
			...b.messages,
			expect.objectContaining({
				role: "custom",
				display: false,
				content: `${note}\n\n<momo-bot-note>\n${full}\n\nMEMORY.md snapshot\n</momo-bot-note>`,
			}),
		],
	});
	expect(b.messages).toHaveLength(1);
	expect(b.journal).toHaveLength(1);
	expect(b.prefix()).toBe(before);
	expect(await b.request()).toBeUndefined();
	expect(b.emit).toHaveBeenCalledTimes(4);
	b.move("session_switch");
	const revoked = b.request();
	expect(b.emit).toHaveBeenCalledTimes(6);
	await b.reply(null);
	expect(await revoked).toBeUndefined();
	expect(await b.reply(note)).toBe(false);
});

it("accepts only one reply even when two resolutions arrive in the same tick", async () => {
	const b = bridge();
	const initial = b.start();
	const first = b.memory("first", {});
	const duplicate = b.memory("second", {});
	expect(await first).toBe(true);
	expect(await duplicate).toBe(false);
	expect((await initial)?.message.content).toContain("first");
});

it("projects work once per prompt even if stock re-arms the hook while a reply is pending", async () => {
	const b = bridge();
	for (const live of ["active", null]) {
		const start = b.start();
		await b.memory(null);
		await start;
		const answer = b.request();
		expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("memory");
		b.move("agent_start");
		const concurrent = b.request();
		expect(b.emit).toHaveBeenCalledTimes(2);
		await b.memory(live);
		expect(await concurrent).toBeUndefined();
		if (live) expect(await answer).toMatchObject({ messages: [...b.messages, { content: live }] });
		else expect(await answer).toBeUndefined();
		expect(await b.request()).toBeUndefined();
		expect(b.emit).toHaveBeenCalledTimes(2);
		b.emit.mockClear();
	}
});

it.each(["file", "id", "bot"])("discards a late reply after the %s changes", async key => {
	const b = bridge();
	const answer = b.request();
	await b.memory("private memory", {});
	if (key === "bot") b.bot.id = "other";
	else if (key === "id") b.identity.id = "other";
	else b.identity.file = "other.jsonl";
	await b.reply("private", "private memory");
	expect(await answer).toBeUndefined();
});

it("never sends subagents the main session's work", async () => {
	const b = bridge();
	b.ctx.agent.kind = "subagent";
	expect(await b.request()).toBeUndefined();
	expect(b.emit).not.toHaveBeenCalled();
});

const snapshot = "MEMORY.md\n<<<\n- kept\n- [redacted-secret]\n>>>";
const delta = "Added:\n<<<\n- 캐시 🚀\n>>>\nRemoved:\n<<<\n- [redacted-secret]\n>>>";
const cursor = { scope: "opaque", lines: ["hash"] };

async function firstTurn(b: ReturnType<typeof bridge>) {
	const initial = b.start();
	expect(b.emit.mock.lastCall?.[0]).toMatchObject({
		type: "work_context",
		memory: true,
		bot: b.bot.id,
		session: b.identity.file,
		sessionId: b.identity.id,
	});
	expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("cursor");
	await b.memory(snapshot, cursor);
	const result = await initial;
	expect(result?.message.customType).toBe(BOT_NOTE_TYPE);
	expect(result?.message.content).toContain(snapshot);
	expect(result?.message.content).toContain(full);
	expect(result?.message.details).toEqual({ memoryId: expect.any(String) });
	b.deliver(result!.message);
}

it("sends only changed sections and marks removals, falling back when a receipt loses its original text", async () => {
	const b = bridge();
	await firstTurn(b);
	for (const [payload, text] of [
		[{ host: "busy" }, "Host: busy."],
		[{ host: "busy", items: [open], needsYou: [] }, "Removed from list: #2."],
		[{ host: "free", items: [], needsYou: [] }, "Removed from list: #1.\n\nNo open items.\n\nHost: free."],
	] as const) {
		b.payload(payload);
		const pending = b.start();
		expect(b.emit.mock.lastCall?.[0].cursor).toEqual(cursor);
		await b.memory(null, cursor);
		const turn = await pending;
		expect(turn?.message.content.split("<momo-bot-note>\n")[1]).toBe(`${text}\n</momo-bot-note>`);
		expect(turn?.message.details).toEqual({ memoryId: expect.any(String) });
		b.deliver(turn!.message);
	}
	b.messages[3]!.content = "summarized";
	b.payload({});
	await firstTurn(b);
});

it("sends check-only changes once, then restores the current flags with the board on compaction", async () => {
	const b = bridge();
	const rows = Array.from({ length: 50 }, (_, i) => ({
		number: i + 1,
		title: `작업 ${i + 1} #99 🚀`,
		status: i === 3 ? "waiting" : "working",
	}));
	const turn = async (items: object[]) => {
		b.payload({ items, needsYou: [] });
		const pending = b.start();
		await b.memory(null, cursor);
		const { message } = (await pending)!;
		b.deliver(message);
		// The session clock precedes the note and is independent of the board budget.
		return { ...message, content: message.content.split("\n").slice(1).join("\n") };
	};
	const before = await turn(rows);
	const flagged = rows.map(row => ({ ...row, needsCheck: row.number === 3 || row.number === 4 }));
	const change = await turn(flagged);
	const line = "Check #3 (no active worker). Recheck #4 (wait due).";
	expect(change.content).toBe(`<momo-bot-note>\n${line}\n</momo-bot-note>`);
	expect(Buffer.byteLength(change.content) * 5).toBeLessThan(Buffer.byteLength(before.content));
	expect((await turn(flagged)).customType).toBe("momo.turn-clock");
	b.compact();
	const restored = await turn(flagged);
	expect(restored.content).toContain("Open items:\n- #1 작업 1 #99 🚀 [working]");
	expect(restored.content).toContain(line);
	expect((await turn(rows)).content).toBe("<momo-bot-note>\nBoard flags cleared.\n</momo-bot-note>");
});

it.each(["", "error", "aborted"])("never builds on a note without a successful response (%s)", async reason => {
	const b = bridge();
	await firstTurn(b);
	b.payload({ host: "busy" });
	const pending = b.start();
	await b.memory(null, cursor);
	const update = (await pending)!.message;
	expect(update.content).not.toContain("Build");
	b.deliver(update, reason);
	await firstTurn(b);
});

it("cannot credit a later user's answer to a turn that never received a response", async () => {
	const b = bridge();
	await firstTurn(b);
	b.messages.pop();
	b.messages.push({ role: "user", content: "unrelated" }, { role: "assistant", stopReason: "stop" });
	await firstTurn(b);
});

it("drops an overtaken prompt and recovers both lists on the next authorized turn", async () => {
	const b = bridge();
	await firstTurn(b);
	const pending = b.start();
	const id = b.emit.mock.lastCall?.[0].id;
	await firstTurn(b);
	await b.resolve(id, delta, cursor);
	expect(await pending).toBeUndefined();
	const next = b.start();
	expect(b.emit.mock.lastCall?.[0].cursor).toEqual(cursor);
	await b.memory(null, cursor);
	expect((await next)?.message.customType).toBe("momo.turn-clock");
});

it("restarts the board and memory on permission or bot scope changes, including a change during the read", async () => {
	const b = bridge();
	await firstTurn(b);
	approval.mockReturnValue("yolo");
	await firstTurn(b);
	b.payload({ hostMcp: [] });
	await firstTurn(b);
	b.payload({ bot: { ...b.bot, folder: "/bots/other" } });
	await firstTurn(b);
	const pending = b.start();
	approval.mockReturnValue("always-ask");
	await b.memory(delta, cursor);
	expect(await pending).toBeUndefined();
	const restored = b.request();
	expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("cursor");
	await b.reply(null, snapshot);
	expect(await restored).toMatchObject({ messages: [...b.messages, { content: expect.stringContaining(full) }] });
	await firstTurn(b);
});

it("isolates a one-turn permission scope from the owner's receipts in both directions", async () => {
	const b = bridge();
	await firstTurn(b);
	const held = vi
		.spyOn(permissions, "turnScope")
		.mockReturnValue({ scope: "memory_upkeep", bot: "ada", phase: "running" });
	try {
		const pending = b.start();
		expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("cursor");
		await b.memory(snapshot, cursor);
		const message = (await pending)!.message;
		expect(message.content).toContain(full);
		expect(message.details).toBeUndefined();
		b.deliver(message);
	} finally {
		held.mockRestore();
	}
	await firstTurn(b);
});

it("checks the live identity and compaction boundary even without a session event", async () => {
	const b = bridge();
	await firstTurn(b);
	b.identity.file = "new.jsonl";
	await firstTurn(b);
	b.identity.id = "changed";
	await firstTurn(b);
	b.bot.id = "other";
	await firstTurn(b);
	b.journal.push({ type: "compaction" });
	await firstTurn(b);
});

it("uses the actual host grants and cannot reuse an unknown approval mode", async () => {
	const b = bridge();
	b.payload({ hostMcp: ["revoked"] });
	await firstTurn(b);
	const told = vi.spyOn(mcp, "botMcpScopeTold").mockReturnValue(true);
	const scope = vi.spyOn(mcp, "botMcpScope").mockReturnValue([]);
	try {
		for (const mode of ["write", undefined, undefined]) {
			approval.mockReturnValue(mode);
			const pending = b.start();
			expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("cursor");
			await b.memory(snapshot, cursor);
			const message = (await pending)!.message;
			expect(message.content).toContain(full);
			expect(message.content).toContain("no host MCP servers");
			expect(message.content).not.toContain("revoked");
			if (!mode) expect(message.details).toBeUndefined();
			b.deliver(message);
		}
	} finally {
		scope.mockRestore();
		told.mockRestore();
	}
});

it("uses a cursor only after delivery, with no memory copies in metadata or changes to static bytes", async () => {
	const b = bridge();
	const prefix = b.prefix();
	await firstTurn(b);
	const unchanged = b.start();
	expect(b.emit.mock.lastCall?.[0].cursor).toEqual(cursor);
	await b.memory(null, cursor);
	const clock = (await unchanged)!.message;
	expect(clock.customType).toBe("momo.turn-clock");
	b.messages.push({ role: "user", content: "unchanged" });
	b.deliver(clock);
	const update = b.start();
	expect(b.emit.mock.lastCall?.[0].cursor).toEqual(cursor);
	await b.memory(delta, { ...cursor, lines: ["next"] });
	const result = await update;
	expect(result?.message.content).toContain(delta);
	expect(JSON.stringify(result)).not.toContain("- kept");
	expect(Buffer.from(b.prefix())).toEqual(Buffer.from(prefix));
	// Stock did not append that note. The next turn has no receipt.
	await firstTurn(b);
});

it.each(["session_compact", "session_switch", "session_start", "session_branch", "session_tree"])(
	"requests a snapshot after %s and discards replies from the prior branch",
	async name => {
		const b = bridge();
		await firstTurn(b);
		const pending = b.start();
		b.move(name);
		await b.memory(delta, cursor);
		expect(await pending).toBeUndefined();
		await firstTurn(b);
	},
);

it("does not inject a denied read or cut a UTF-8 fence to fit, then asks for a fresh snapshot", async () => {
	const b = bridge();
	for (const [note, next] of [
		[null, undefined],
		[delta, undefined],
		["🚀".repeat(budgets.memory / 4 + 1), cursor],
	] as const) {
		await firstTurn(b);
		const invalid = b.start();
		await b.memory(note, next);
		const message = (await invalid)!.message;
		expect(message.content.split("<momo-bot-note>\n")[1]).toBe(`${full}\n</momo-bot-note>`);
		expect(message.details).toBeUndefined();
		b.deliver(message);
	}
	await firstTurn(b);
});

it("still tells a paused bot about the pause if its memory read cannot be delivered", async () => {
	const b = bridge();
	await firstTurn(b);
	b.payload({ bot: { ...b.bot, paused: true } });
	b.emit.mockImplementationOnce(() => {
		throw new Error("disconnected");
	});
	const paused = (await b.start())!.message;
	expect(paused.content).toContain("You are paused:");
	expect(paused.content).toContain(full);
	expect(paused.content).not.toContain("MEMORY.md");
	expect(paused.details).toBeUndefined();
	b.deliver(paused);
	b.payload({});
	await firstTurn(b);
});

it("discards a delta if its live base disappears while the read is in flight", async () => {
	const b = bridge();
	await firstTurn(b);
	const pending = b.start();
	b.messages.splice(1);
	await b.memory(delta, cursor);
	expect(await pending).toBeUndefined();
	const restored = b.request();
	expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("cursor");
	await b.reply(null, snapshot);
	expect(await restored).toMatchObject({ messages: [...b.messages, { content: expect.stringContaining(full) }] });
	await firstTurn(b);
});

it("ignores journaled cursors and legacy memory after a restart", async () => {
	const b = bridge();
	b.journal.push({
		type: "custom_message",
		customType: BOT_NOTE_TYPE,
		details: { memory: "private", memoryId: "old", cursor },
	});
	await firstTurn(b);
});
