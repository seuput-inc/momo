import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { latestResponseRow } from "./ChatStream";
import type { HistoryRow } from "./chat-stream-utils";

const reply = (text: string, timestamp: number): HistoryRow =>
	({
		kind: "message",
		message: { role: "assistant", content: [{ type: "text", text }], stopReason: "stop", timestamp } as AgentMessage,
	}) as HistoryRow;
const prompt = (text: string, timestamp: number): HistoryRow =>
	({
		kind: "message",
		message: { role: "user", content: [{ type: "text", text }], timestamp } as AgentMessage,
	}) as HistoryRow;

describe("the latest response row (Orca's assistant row)", () => {
	const rows = [prompt("Go", 1), reply("First clause before more work", 2)];

	it("is the newest finished reply while nothing works", () => {
		expect(latestResponseRow(rows, false)).toBe(rows[1]);
	});

	it("is none while a turn works, so an earlier reply never keeps its controls in view over the new one", () => {
		expect(latestResponseRow(rows, true)).toBeUndefined();
		expect(latestResponseRow([...rows, prompt("And then?", 3)], true)).toBeUndefined();
	});
});
