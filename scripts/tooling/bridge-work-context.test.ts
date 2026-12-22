import { expect, it, vi } from "vitest";
import { install, methods } from "../../resources/gui-bridge/modes/bots";
import { BOT_ENTRY, BOT_NOTE_TYPE } from "../../resources/gui-bridge/modes/bots-contracts";
import budgets from "../../resources/gui-bridge/modes/context-compiler.json";
import { bindEnv } from "../../resources/gui-bridge/modes/shared";
import { withTurnSections } from "../../resources/gui-bridge/prompt-sections";
import type { BridgeEnv, BridgeEvent } from "../../resources/gui-bridge/types";

vi.mock("../../resources/gui-bridge/health", () => ({ guard: (_feature: string, methods: unknown) => methods }));

function bridge() {
	const bot = { id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false };
	const journal: Record<string, unknown>[] = [{ type: "custom", customType: BOT_ENTRY, data: { bot } }];
	const identity = { file: "ada.jsonl", id: "session" };
	const sessionManager = {
		getBranch: () => journal,
		getSessionFile: () => identity.file,
		getSessionId: () => identity.id,
		getCwd: () => "/bots/ada",
	};
	const ctx = { agent: { kind: "main" }, sessionManager };
	const session = { sessionManager };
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
	const messages = [{ role: "compactionSummary", summary: "old" }];
	return {
		emit,
		identity,
		bot,
		ctx,
		messages,
		journal,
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
				.at(-1) as Promise<
				{ message: { customType: string; content: string; details?: Record<string, unknown> } } | undefined
			>,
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
			expect.objectContaining({ role: "custom", display: false, content: `${note}\n\nMEMORY.md snapshot` }),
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
		bot: "ada",
		session: "ada.jsonl",
		sessionId: "session",
	});
	expect(b.emit.mock.lastCall?.[0]).not.toHaveProperty("cursor");
	await b.memory(snapshot, cursor);
	const result = await initial;
	expect(result?.message.customType).toBe(BOT_NOTE_TYPE);
	expect(result?.message.content).toContain(snapshot);
	expect(result?.message.details).toEqual({ digest: expect.any(String), memoryId: expect.any(String) });
	b.journal.push({ type: "custom_message", ...result?.message });
}

it("uses a cursor only after delivery, with no memory copies in metadata or changes to static bytes", async () => {
	const b = bridge();
	const prefix = b.prefix();
	await firstTurn(b);
	const unchanged = b.start();
	expect(b.emit.mock.lastCall?.[0].cursor).toEqual(cursor);
	await b.memory(null, cursor);
	expect((await unchanged)?.message.customType).toBe("momo.turn-clock");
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
		expect((await invalid)?.message.customType).toBe("momo.turn-clock");
	}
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
