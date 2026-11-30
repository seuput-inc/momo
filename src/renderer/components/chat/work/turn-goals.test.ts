import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { buildHistoryRows } from "../chat-stream-utils";
import { turnGoals } from "./work-run";

let at = 1_000;
const next = () => {
	at += 1000;
	return at;
};
const user = (text: string): AgentMessage => ({
	role: "user",
	content: [{ type: "text", text }],
	timestamp: next(),
});
const call = (id: string, name: string, args: Record<string, unknown>): AgentMessage =>
	({
		role: "assistant",
		content: [{ type: "toolCall", id, name, arguments: args }],
		stopReason: "toolUse",
		timestamp: next(),
	}) as AgentMessage;
const result = (id: string, name: string, details?: unknown): AgentMessage =>
	({
		role: "toolResult",
		toolCallId: id,
		toolName: name,
		content: [{ type: "text", text: "ok" }],
		...(details ? { details } : {}),
		isError: false,
		timestamp: next(),
	}) as AgentMessage;
const reply = (text: string): AgentMessage =>
	({
		role: "assistant",
		content: [{ type: "text", text }],
		stopReason: "stop",
		timestamp: next(),
	}) as AgentMessage;

describe("the goal each work card's turn worked under, read back from the transcript", () => {
	it("carries a goal set in one turn to the later turns, and ends it where it completed", () => {
		const messages = [
			user("Set the goal"),
			call("g1", "goal", { op: "set", objective: "Ship release" }),
			result("g1", "goal", { op: "set", goal: { objective: "Ship release", status: "active" } }),
			reply("Goal set."),
			user("Where are we?"),
			call("p1", "bash", { command: "pwd" }),
			result("p1", "bash"),
			reply("In the repo."),
			user("Finish it"),
			call("g2", "goal", { op: "complete" }),
			result("g2", "goal", { op: "complete", goal: { objective: "Ship release", status: "complete" } }),
			reply("Done."),
			user("Anything else?"),
			call("p2", "bash", { command: "ls" }),
			result("p2", "bash"),
			reply("Nothing."),
		];
		const rows = buildHistoryRows(messages, "compact");
		const cards = rows.filter(row => row.kind === "process");
		const goals = turnGoals(rows);
		expect(cards.map(card => goals.get(card))).toEqual(["Ship release", "Ship release", "Ship release", undefined]);
	});

	it("reads a goal call without its result from its arguments", () => {
		const rows = buildHistoryRows(
			[
				user("Go"),
				call("g", "goal", { op: "set", objective: "Fix the flake" }),
				user("Next"),
				call("b", "bash", { command: "pwd" }),
				result("b", "bash"),
				reply("ok"),
			],
			"compact",
		);
		const cards = rows.filter(row => row.kind === "process");
		expect(turnGoals(rows).get(cards.at(-1) as never)).toBe("Fix the flake");
	});
});
