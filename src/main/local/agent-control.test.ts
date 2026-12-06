/**
 * The bot pass's payload through main's real handler (`agent_control_bot`): what the core sends reaches the bridge
 * whole. Main parses it with zod, which drops any key its schema does not name, so a field the bridge enforces (the
 * owner's host MCP scope) or shows (an item's several questions) must be in the schema or it never arrives.
 */
import { describe, expect, it, vi } from "vitest";
import { BOT_METHOD } from "../../../resources/gui-bridge/modes/bots-contracts";
import { handlers } from "./agent-control";
import type { LocalCommandContext } from "./types";

function context() {
	const request = vi.fn(async (_method: string, _params?: unknown): Promise<unknown> => ({ changed: true }));
	const ctx: LocalCommandContext = {
		cwd: "/tmp",
		omp: { bin: "omp", version: "19.2.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
		send: async <T>() => undefined as T,
		bridge: {
			request: async <T>(method: string, params?: unknown): Promise<T> => (await request(method, params)) as T,
			connected: true,
		},
	};
	return { ctx, request };
}

/** What the core's `bot_context` + `bot_command` send (bots.rs, bot_first_run.rs). */
function command(hostMcp: string[] | null) {
	const question = {
		text: "Two calls to make",
		options: [],
		id: 7,
		decisions: [
			{ question: "Ship on Friday?", options: ["yes", "no"], recommended: 0 },
			{ question: "Which reviewers?", options: ["Ada", "Lin"], multi: true },
		],
	};
	return {
		type: "agent_control_bot",
		context: {
			bot: { id: "b1", name: "Scout", paused: false, folder: "/Users/me/.omp/bots/scout", firstRun: false },
			items: [{ number: 1, title: "Triage CI", status: "needs_you", question }],
			needsYou: [{ number: 1, title: "Triage CI", status: "needs_you", question }],
			live: [],
			hostMcp,
		},
		kickoff: "mail-1",
	};
}

describe("main's agent_control_bot handler", () => {
	it.each([[["linear"]], [[]], [null]])(
		"forwards the owner's host MCP scope %j to the bridge as sent",
		async hostMcp => {
			const { ctx, request } = context();
			await handlers.agent_control_bot(command(hostMcp), ctx);
			expect(request).toHaveBeenCalledTimes(1);
			const [method, params] = request.mock.calls[0] ?? [];
			expect(method).toBe(BOT_METHOD);
			expect(params).toHaveProperty("hostMcp", hostMcp);
		},
	);

	it("forwards the host's current Home to the live title engine", async () => {
		const { ctx, request } = context();
		const payload = command(null);
		await handlers.agent_control_bot(
			{ ...payload, context: { ...payload.context, bot: { ...payload.context.bot, home: "/s/home.jsonl" } } },
			ctx,
		);
		expect(request.mock.calls[0]?.[1]).toMatchObject({ bot: { home: "/s/home.jsonl" } });
	});

	it("forwards an item's several questions, which the bot's turn note lists", async () => {
		const { ctx, request } = context();
		await handlers.agent_control_bot(command(null), ctx);
		const params = request.mock.calls[0]?.[1] as { items: Array<{ question: { decisions?: unknown } }> };
		expect(params.items[0]?.question.decisions).toEqual(command(null).context.items[0]?.question.decisions);
	});

	it("forwards an older core's payload without a scope as no scope", async () => {
		const { ctx, request } = context();
		const old = command(null);
		delete (old.context as { hostMcp?: unknown }).hostMcp;
		await handlers.agent_control_bot(old, ctx);
		expect(request.mock.calls[0]?.[1]).not.toHaveProperty("hostMcp");
	});
});

describe("main's agent_turn_scope handler", () => {
	const token = "0123456789abcdef0123456789abcdef";

	it("hands the scope and its wake-up to the bridge in one request, and a clear with its token alone", async () => {
		const { ctx, request } = context();
		const start = {
			type: "agent_turn_scope",
			action: "start",
			scope: "read_only_look_around",
			bot: "b1",
			token,
			content: "Look around",
			details: { id: "wake-1", turnScope: "read_only_look_around" },
		};
		await handlers.agent_turn_scope(start, ctx);
		await handlers.agent_turn_scope({ type: "agent_turn_scope", action: "clear", token }, ctx);
		expect(request.mock.calls).toEqual([
			[
				"turn_scope.start",
				{ scope: "read_only_look_around", bot: "b1", token, content: "Look around", details: start.details },
			],
			["turn_scope.clear", { token }],
		]);
	});

	it("refuses another scope, a clear without its token and a short token before the bridge hears them", async () => {
		const { ctx, request } = context();
		for (const command of [
			{
				type: "agent_turn_scope",
				action: "start",
				scope: "anything_goes",
				bot: "b1",
				token,
				content: "x",
				details: {},
			},
			{ type: "agent_turn_scope", action: "clear" },
			{ type: "agent_turn_scope", action: "clear", token: "short" },
		])
			await expect(handlers.agent_turn_scope(command, ctx), JSON.stringify(command)).rejects.toThrow();
		expect(request).not.toHaveBeenCalled();
	});
});
