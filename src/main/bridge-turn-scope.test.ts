/**
 * gui-bridge turn-scope.ts: a bot's Look around holds every bind's tool calls to reading, from the core's `start` (the
 * scope and its wake-up in one step, refused while the chat works) until the turn it started ended and the core's
 * clear named its token. The cases are the core's (`permission_scope_cases.json`), so the omp bridge and the core
 * refuse the same calls.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import CASES from "../../native/momo/crates/core/src/agent/permission_scope_cases.json" with { type: "json" };
import {
	clearScopedTurn,
	installTurnScopeGuard,
	READ_ONLY_LOOK_AROUND,
	STARTING_MS,
	startScopedTurn,
	TurnScopeBusy,
	toolRefusal,
	turnScope,
} from "../../resources/gui-bridge/turn-scope";

type Handler = (event: unknown, ctx?: unknown) => unknown;
type Call = { toolName: string; input?: unknown };

const TOKEN = "0123456789abcdef0123456789abcdef";
const OTHER = "fedcba9876543210fedcba9876543210";
const MAIN = { agent: { kind: "main" } };
const SUB = { agent: { kind: "task" } };

/** One extension instance: its tool guard and the turn events stock would send it. */
function bind() {
	const handlers = new Map<string, Handler>();
	installTurnScopeGuard({
		on: (event: string, handler: Handler) => handlers.set(event, handler),
	} as unknown as Parameters<typeof installTurnScopeGuard>[0]);
	const fire = (event: string, payload: unknown = {}, ctx: unknown = MAIN) => handlers.get(event)?.(payload, ctx);
	return {
		call: (call: Call) => fire("tool_call", call) as { block: true; reason: string } | undefined,
		prompt: (ctx: unknown = MAIN) => fire("before_agent_start", {}, ctx),
		start: (ctx: unknown = MAIN) => fire("agent_start", {}, ctx),
		end: (ctx: unknown = MAIN, isTerminal = true) => fire("agent_end", { isTerminal }, ctx),
	};
}

const look = (token = TOKEN) => ({ scope: READ_ONLY_LOOK_AROUND, bot: "bot1", token });
const write: Call = { toolName: "write", input: { path: "a.txt", content: "x" } };

afterEach(() => {
	// Whatever a test left held goes: its turn ends, then its clear comes while nothing runs.
	bind().end();
	clearScopedTurn({ token: TOKEN }, false);
	expect(turnScope()).toBeUndefined();
	vi.useRealTimers();
});

describe("the read-only Look around policy", () => {
	it("allows the core's read and suggestion cases and refuses every other one, naming the scope", () => {
		expect(CASES.length).toBeGreaterThan(60);
		for (const { tool, input, allowed } of CASES) {
			const reason = toolRefusal(tool, input);
			expect(reason === undefined, `${tool} ${JSON.stringify(input)}: ${reason}`).toBe(allowed);
			if (reason) expect(reason).toContain(READ_ONLY_LOOK_AROUND);
		}
	});

	it("lets lsp query but never rename, apply a code action, send a raw request or take an unknown action", () => {
		for (const action of ["definition", "references", "hover", "diagnostics", "symbols", "type_definition"])
			expect(toolRefusal("lsp", { action, file: "a.ts", line: 1 })).toBeUndefined();
		for (const input of [
			{ action: "rename", new_name: "g" },
			{ action: "rename_file", new_name: "b.ts" },
			{ action: "code_actions", apply: true },
			{ action: "request", payload: "{}" },
			{ action: "format" },
			{ action: "hover", apply: true },
			{},
		])
			expect(toolRefusal("lsp", input), JSON.stringify(input)).toContain("lsp");
	});

	it("refuses git config and diff helpers and what cmd.exe reads inside quotes, telling the safe form", () => {
		const safe = "git --no-optional-locks -c core.fsmonitor=false";
		expect(toolRefusal("bash", { command: `${safe} status` })).toBeUndefined();
		for (const command of [
			"git status",
			"git -c diff.external=/tmp/x diff",
			`${safe} diff --no-ext-diff --no-textconv --ext-diff`,
			`${safe} diff --no-ext-diff --no-textconv --textconv`,
			`${safe} log --no-ext-diff --no-textconv`,
			`${safe} status --git-dir=/tmp/x`,
			`${safe} status "a & calc"`,
			`${safe} status 'a | calc'`,
			`${safe} status %COMSPEC%`,
			`${safe} status ^& calc`,
		])
			expect(toolRefusal("run_command", { command }), command).toContain("--no-optional-locks");
	});
});

describe("a Look around's scope", () => {
	it("holds every bind's tools from its start, and the chat's next turn after its own runs freely", () => {
		const main = bind();
		const subagent = bind();
		const delivered = vi.fn();
		expect(main.call(write)).toBeUndefined();

		expect(startScopedTurn(look(), false, delivered)).toEqual({ scope: READ_ONLY_LOOK_AROUND });
		expect(delivered).toHaveBeenCalledOnce();
		main.start();
		for (const guard of [main, subagent]) {
			expect(guard.call(write)?.block).toBe(true);
			expect(guard.call({ toolName: "momo_session_open", input: {} })?.block).toBe(true);
			expect(guard.call({ toolName: "read", input: { path: "README.md" } })).toBeUndefined();
			expect(guard.call({ toolName: "momo_bot", input: { action: "suggest" } })).toBeUndefined();
		}
		// A subagent's turn ending is not the Look around's.
		main.end(SUB);
		expect(main.call(write)?.block).toBe(true);
		main.end();
		expect(turnScope()).toBeUndefined();
		main.prompt();
		main.start();
		expect(main.call(write)).toBeUndefined();
	});

	it("never starts in a chat that works or is held, and lets go when its wake-up could not be sent", () => {
		const deliver = vi.fn();
		expect(() => startScopedTurn(look(), true, deliver)).toThrow(TurnScopeBusy);
		expect(deliver).not.toHaveBeenCalled();
		expect(turnScope()).toBeUndefined();

		expect(() =>
			startScopedTurn(look(), false, () => {
				throw new Error("no sendMessage");
			}),
		).toThrow("no sendMessage");
		expect(turnScope()).toBeUndefined();

		startScopedTurn(look(), false, deliver);
		expect(() => startScopedTurn(look(OTHER), false, deliver)).toThrow(TurnScopeBusy);
		expect(() => startScopedTurn({ ...look(), token: "short" }, false, deliver)).toThrow(/token/);
		expect(() => startScopedTurn({ ...look(OTHER), scope: "anything_goes" }, false, deliver)).toThrow(
			/unknown turn scope/,
		);
	});

	it("is released only by its own token, and never while a turn runs", () => {
		const main = bind();
		startScopedTurn(look(), false, () => undefined);
		main.start();
		expect(() => clearScopedTurn({ token: OTHER }, false)).toThrow(/token mismatch/);
		expect(() => clearScopedTurn({}, false)).toThrow(/token/);
		expect(main.call(write)?.block).toBe(true);
		// A stop's clear comes before its abort finished: the scope waits for the turn's end.
		expect(clearScopedTurn({ token: TOKEN }, true)).toEqual({ released: false });
		expect(main.call(write)?.block).toBe(true);
		main.end();
		expect(main.call(write)).toBeUndefined();
		// Asked again once the tab is idle: nothing holds it.
		expect(clearScopedTurn({ token: TOKEN }, false)).toEqual({ released: true });
	});

	it("holds a user's turn that slipped in first, then the wake-up's own, and frees the turn after it", () => {
		const main = bind();
		startScopedTurn(look(), false, () => undefined);
		// The person's prompt was on its way: its turn runs held, and its end is not the Look around's.
		main.prompt();
		main.start();
		expect(main.call(write)?.block).toBe(true);
		main.end();
		expect(main.call(write)?.block).toBe(true);
		// The wake-up's own turn (stock's mail wake runs no `before_agent_start`).
		main.start();
		main.end(MAIN, false);
		expect(main.call(write)?.block).toBe(true);
		main.end();
		expect(main.call(write)).toBeUndefined();
	});

	it("lets go of a wake-up that started no turn after the core's own wait", () => {
		vi.useFakeTimers();
		const main = bind();
		startScopedTurn(look(), false, () => undefined);
		vi.advanceTimersByTime(STARTING_MS - 1);
		expect(main.call(write)?.block).toBe(true);
		vi.advanceTimersByTime(1);
		expect(main.call(write)).toBeUndefined();
	});
});
