/**
 * gui-bridge turn-scope.ts: a bot's Look around holds every bind's tool calls to reading, from main's
 * `agent_turn_scope` to its clear or the setting connection's close. The cases are the core's
 * (`permission_scope_cases.json`), so the omp bridge and the core refuse the same calls.
 */
import { describe, expect, it } from "vitest";
import CASES from "../../native/momo/crates/core/src/agent/permission_scope_cases.json" with { type: "json" };
import {
	installTurnScopeGuard,
	READ_ONLY_LOOK_AROUND,
	releaseTurnScope,
	setTurnScope,
	toolRefusal,
	turnScope,
} from "../../resources/gui-bridge/turn-scope";

type Guard = (event: { toolName: string; input?: unknown }) => { block: true; reason: string } | undefined;

function guard(): Guard {
	const handlers: Guard[] = [];
	installTurnScopeGuard({ on: (_event, handler) => handlers.push(handler) });
	expect(handlers).toHaveLength(1);
	return handlers[0];
}

describe("the read-only Look around scope", () => {
	it("allows the core's read and suggestion cases and refuses every other one, naming the scope", () => {
		expect(CASES.length).toBeGreaterThan(30);
		for (const { tool, input, allowed } of CASES) {
			const reason = toolRefusal(tool, input);
			expect(reason === undefined, `${tool} ${JSON.stringify(input)}: ${reason}`).toBe(allowed);
			if (reason) expect(reason).toContain(READ_ONLY_LOOK_AROUND);
		}
	});

	it("blocks writes only while main holds the scope, and the next turn after the clear runs freely", () => {
		const call = guard();
		const main = {};
		const write = { toolName: "write", input: { path: "a.txt", content: "x" } };
		const read = { toolName: "read", input: { path: "README.md" } };
		const suggest = { toolName: "momo_bot", input: { action: "suggest", text: "look at #12" } };
		expect(call(write)).toBeUndefined();

		expect(setTurnScope(main, { scope: READ_ONLY_LOOK_AROUND, bot: "bot1" })).toEqual({
			scope: READ_ONLY_LOOK_AROUND,
		});
		expect(turnScope()).toEqual({ scope: READ_ONLY_LOOK_AROUND, bot: "bot1" });
		expect(call(write)?.block).toBe(true);
		expect(call({ toolName: "bash", input: { command: "git push origin main" } })?.block).toBe(true);
		expect(call({ toolName: "momo_session_open", input: {} })?.block).toBe(true);
		expect(call(read)).toBeUndefined();
		expect(call(suggest)).toBeUndefined();

		expect(setTurnScope(main, { scope: null })).toEqual({ scope: null });
		expect(call(write)).toBeUndefined();
	});

	it("goes with the main connection that set it, and never with another one", () => {
		const call = guard();
		const main = {};
		setTurnScope(main, { scope: READ_ONLY_LOOK_AROUND });
		releaseTurnScope({});
		expect(call({ toolName: "edit", input: {} })?.block).toBe(true);
		releaseTurnScope(main);
		expect(turnScope()).toBeUndefined();
		expect(call({ toolName: "edit", input: {} })).toBeUndefined();
	});

	it("refuses a scope it does not know", () => {
		expect(() => setTurnScope({}, { scope: "anything_goes" })).toThrow(/unknown turn scope/);
		expect(turnScope()).toBeUndefined();
	});
});
