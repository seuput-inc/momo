import { expect, it, vi } from "vitest";
import { install, methods } from "../../resources/gui-bridge/modes/bots";
import { BOT_ENTRY } from "../../resources/gui-bridge/modes/bots-contracts";
import { bindEnv } from "../../resources/gui-bridge/modes/shared";
import { withTurnSections } from "../../resources/gui-bridge/prompt-sections";
import type { BridgeEnv, BridgeEvent } from "../../resources/gui-bridge/types";

vi.mock("../../resources/gui-bridge/health", () => ({ guard: (_feature: string, methods: unknown) => methods }));

function bridge() {
	const bot = { id: "ada", name: "Ada", folder: "/bots/ada", firstRun: false };
	const journal = [{ type: "custom", customType: BOT_ENTRY, data: { bot } }];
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
		reply: (note: string | null) => methods["work_context.resolve"]?.({ id: emit.mock.lastCall?.[0].id, note }, env),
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
	await b.reply(note);
	expect(await answer).toEqual({
		messages: [...b.messages, expect.objectContaining({ role: "custom", display: false, content: note })],
	});
	expect(b.messages).toHaveLength(1);
	expect(b.journal).toHaveLength(1);
	expect(b.prefix()).toBe(before);
	const revoked = b.request();
	expect(b.emit).toHaveBeenCalledTimes(3);
	await b.reply(null);
	expect(await revoked).toBeUndefined();
	expect(await b.reply(note)).toBe(false);
});

it.each(["file", "id", "bot"])("discards a late reply after the %s changes", async key => {
	const b = bridge();
	const answer = b.request();
	if (key === "bot") b.bot.id = "other";
	else if (key === "id") b.identity.id = "other";
	else b.identity.file = "other.jsonl";
	await b.reply("private");
	expect(await answer).toBeUndefined();
});

it("never sends subagents the main session's work", async () => {
	const b = bridge();
	b.ctx.agent.kind = "subagent";
	expect(await b.request()).toBeUndefined();
	expect(b.emit).not.toHaveBeenCalled();
});
