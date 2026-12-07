import { readFileSync } from "node:fs";
import { afterAll, describe, expect, it, vi } from "vitest";
import type { AgentSessionEvent, SubagentFrame } from "../shared/rpc-types";
import { EventBatcher } from "./event-batcher";
import { createSubagentFrameBatcher } from "./subagent-frames";

vi.hoisted(() => {
	vi.stubEnv("MOMO_TEST_BATCH_INTERVAL_MS", "32");
});
afterAll(() => vi.unstubAllEnvs());

describe("the pool drain's shared replay", () => {
	it("matches the core's ordered batches at timers, responses, settle, detach and restart", () => {
		const fixture = JSON.parse(
			readFileSync(new URL("../../native/momo/crates/core/src/pool/drain-cases.json", import.meta.url), "utf8"),
		) as {
			frames: Record<string, AgentSessionEvent | SubagentFrame>;
			steps: [string, ...(string | number | string[])[]][];
		};
		vi.useFakeTimers();
		const sent: string[] = [];
		const subagents = createSubagentFrameBatcher(frames => sent.push(JSON.stringify(["subagents", ...frames])));
		const events = new EventBatcher(batch => {
			subagents.flush();
			sent.push(JSON.stringify(["events", ...batch]));
		});
		try {
			for (const [op, ...args] of fixture.steps) {
				switch (op) {
					case "event":
						events.push(fixture.frames[String(args[0])] as AgentSessionEvent);
						break;
					case "subagent":
						subagents.push(fixture.frames[String(args[0])] as SubagentFrame);
						break;
					case "advance":
						vi.advanceTimersByTime(Number(args[0]));
						break;
					case "settle":
						events.flushNow();
						break;
					case "detach":
						subagents.flush();
						break;
					case "restart":
					case "response":
						events.flushNow();
						subagents.flush();
						break;
					case "expect":
						expect(sent.splice(0)).toEqual(
							args.map(row => {
								if (!Array.isArray(row)) throw new Error("expected batch");
								return JSON.stringify([row[0], ...row.slice(1).map(name => fixture.frames[name])]);
							}),
						);
						break;
					default:
						throw new Error(op);
				}
			}
		} finally {
			events.dispose();
			vi.useRealTimers();
		}
	});
});
