import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { RpcCommand } from "../shared/rpc-types";
import { dispatchedCommand, recordTurnStop, setTurnStopLog, type TurnStopFacts } from "./turn-stop-log";

// Who asked is the core's to decide (crates/services/src/logs/turn_stop.rs); main hands it what it knows.
let lines: TurnStopFacts[];
const SESSION = "/Users/me/.omp/agent/sessions/-p/2026_one.jsonl";

beforeEach(() => {
	lines = [];
	setTurnStopLog({ write: stop => lines.push(stop), sessionOf: tab => (tab === "t1" ? SESSION : undefined) });
});

afterEach(() => setTurnStopLog(null));

describe("dispatchedCommand", () => {
	it("hands the core a Stop's site and origin, and takes the origin off before omp", () => {
		const command: RpcCommand = { type: "abort_and_restore_queue", origin: { surface: "esc" } };
		const site = { tab: "t1", window: 3, channel: "rpc:command-for-tab" };
		expect(dispatchedCommand(command, site)).toEqual({ type: "abort_and_restore_queue" });
		expect(lines).toEqual([
			{ ...site, command: "abort_and_restore_queue", origin: { surface: "esc" }, session: SESSION },
		]);
	});

	it("never passes on the text of an abort_and_prompt, and leaves other commands alone", () => {
		dispatchedCommand({ type: "abort_and_prompt", message: "secret plan" }, { tab: "t2", window: 1 });
		const prompt: RpcCommand = { type: "prompt", message: "hi" };
		expect(dispatchedCommand(prompt, { tab: "t1", window: 1 })).toBe(prompt);
		expect(lines).toHaveLength(1);
		expect(JSON.stringify(lines)).not.toContain("secret plan");
	});

	it("keeps the origin on a command bound for a paired host, which logs it again", () => {
		const command: RpcCommand = { type: "abort", origin: { surface: "send-menu" } };
		expect(dispatchedCommand(command, { tab: "t1", window: 4, host: "mac-mini" })).toBe(command);
		expect(lines[0]).toMatchObject({ host: "mac-mini", origin: { surface: "send-menu" } });
	});
});

it("logs a Stop main sends itself with what it knows", () => {
	recordTurnStop({ command: "abort", tab: "t1", by: "quit" });
	expect(lines).toEqual([{ command: "abort", tab: "t1", by: "quit", session: SESSION }]);
});
