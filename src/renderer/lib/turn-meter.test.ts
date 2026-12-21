import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../shared/rpc-types";
import { applyTurnMeterEvent, EMPTY_TURN_METER, summarizeMessagesUsage, turnMeterTokens } from "./turn-meter";

const assistant: AgentMessage = { role: "assistant", content: [], timestamp: 1 };
describe("stock live meter", () => {
	it("uses host rate without estimating tokens from streamed characters", () => {
		let meter = applyTurnMeterEvent(EMPTY_TURN_METER, { type: "agent_start" }, 0);
		meter = applyTurnMeterEvent(meter, { type: "message_start", message: assistant }, 10);
		meter = applyTurnMeterEvent(
			meter,
			{
				type: "message_update",
				message: assistant,
				assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "a".repeat(1000), partial: assistant },
			},
			20,
		);
		expect(turnMeterTokens(meter)).toBe(0);
		meter = applyTurnMeterEvent(meter, { type: "token_rate", rate: 83.5 }, 30);
		expect(meter.rate).toBe(83.5);
		meter = applyTurnMeterEvent(meter, { type: "token_rate", rate: null }, 40);
		expect(meter.rate).toBeNull();
	});
	it("aggregates provider totals and keeps nonterminal turns running", () => {
		let meter = applyTurnMeterEvent(EMPTY_TURN_METER, { type: "agent_start" }, 0);
		for (const output of [42, 18]) {
			meter = applyTurnMeterEvent(meter, { type: "message_start", message: assistant }, 10);
			meter = applyTurnMeterEvent(
				meter,
				{ type: "message_end", message: { ...assistant, usage: { output } } },
				1010,
			);
		}
		expect(turnMeterTokens(meter)).toBe(60);
		expect(meter.generationMs).toBe(2000);
		expect(applyTurnMeterEvent(meter, { type: "agent_end", isTerminal: false }, 1020)).toBe(meter);
		expect(applyTurnMeterEvent(meter, { type: "agent_end" }, 1030).endedAt).toBe(1030);
	});
	it("keeps finalized work totals independent of live stock throughput", () => {
		expect(
			summarizeMessagesUsage([
				{ ...assistant, usage: { output: 40 }, duration: 1000 },
				{ ...assistant, usage: { output: 20 }, duration: 1000 },
			]),
		).toMatchObject({ tokens: 60, rate: 30 });
	});
	it("counts untimed output in the total without charging it to a timed reply", () => {
		const untimed = { ...assistant, usage: { output: 1280 } };
		const timed = { ...assistant, usage: { output: 40 }, duration: 1000 };
		for (const duration of [undefined, 0, -1, Number.NaN, Number.POSITIVE_INFINITY, 50]) {
			expect(summarizeMessagesUsage([{ ...untimed, duration }, timed])).toMatchObject({ tokens: 1320, rate: 40 });
		}
		expect(summarizeMessagesUsage([untimed])).toMatchObject({ tokens: 1280, rate: 0 });
	});
	it("uses reported totals or the cache-inclusive sum, pricing only assistant requests", () => {
		const known = {
			...assistant,
			usage: { input: 10, output: 5, cacheRead: 40, cacheWrite: 3, reasoning: 2, cost: { total: 0.12 } },
		};
		const missing = { ...assistant, usage: { totalTokens: 100, output: 10 } };
		const free = { ...assistant, usage: { input: 10, cost: { total: 0 } } };
		expect(summarizeMessagesUsage([known, free, { ...known, role: "user" }, assistant])).toMatchObject({
			tokens: 68,
			cost: 0.12,
			costKnown: true,
			costPartial: false,
		});
		expect(summarizeMessagesUsage([known, missing])).toMatchObject({
			tokens: 158,
			cost: 0.12,
			costKnown: true,
			costPartial: true,
		});
		expect(summarizeMessagesUsage([missing])).toMatchObject({ tokens: 100, costKnown: false, costPartial: false });
	});
	it("holds the model's wait from the request until a usable answer, output or the run's end", () => {
		const sent = { type: "model_request", phase: "sent" } as const;
		let meter = applyTurnMeterEvent(EMPTY_TURN_METER, { type: "agent_start" }, 0);
		expect(meter.modelWaitSince).toBeNull();
		meter = applyTurnMeterEvent(meter, sent, 100);
		expect(meter.modelWaitSince).toBe(100);
		// A rebuilt body sent again inside the call keeps the first request's time.
		meter = applyTurnMeterEvent(meter, sent, 400);
		expect(meter.modelWaitSince).toBe(100);
		expect(applyTurnMeterEvent(meter, { type: "model_request", phase: "answered" }, 500).modelWaitSince).toBeNull();
		const update = {
			type: "message_update",
			message: assistant,
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "a", partial: assistant },
		} as const;
		expect(applyTurnMeterEvent(meter, update, 500).modelWaitSince).toBeNull();
		// A failed attempt stock retries ends its run unanswered: the retry's own status takes over.
		expect(applyTurnMeterEvent(meter, { type: "agent_end", isTerminal: false }, 500).modelWaitSince).toBeNull();
		expect(applyTurnMeterEvent(meter, { type: "agent_end" }, 500).modelWaitSince).toBeNull();
		expect(applyTurnMeterEvent(meter, { type: "agent_start" }, 500).modelWaitSince).toBeNull();
	});
});
