import { describe, expect, it } from "vitest";
import { formatChatDuration } from "./duration";
import { reasoningHeadline } from "./reasoning-headline";

describe("formatChatDuration", () => {
	it("writes seconds, then minutes, then hours, flooring and never negative", () => {
		expect(formatChatDuration(0)).toBe("0s");
		expect(formatChatDuration(42.9)).toBe("42s");
		expect(formatChatDuration(185)).toBe("3m 5s");
		expect(formatChatDuration(3723)).toBe("1h 2m 3s");
		expect(formatChatDuration(-5)).toBe("0s");
		expect(formatChatDuration(Number.NaN)).toBe("0s");
		expect(formatChatDuration(185, { s: "초", m: "분", h: "시간" })).toBe("3분 5초");
	});
});

describe("reasoningHeadline", () => {
	it("claims nothing while the block streams", () => {
		expect(reasoningHeadline({ live: true, startTime: 0, endTime: 5000 })).toEqual({ kind: "reasoning" });
	});

	it("names the span once the block ended, at least one second", () => {
		expect(reasoningHeadline({ live: false, startTime: 1000, endTime: 13_500 })).toEqual({
			kind: "thoughtFor",
			duration: "12s",
		});
		expect(reasoningHeadline({ live: false, startTime: 1000, endTime: 1200 })).toEqual({
			kind: "thoughtFor",
			duration: "1s",
		});
		expect(
			reasoningHeadline({ live: false, startTime: "2026-08-20T00:00:00Z", endTime: "2026-08-20T00:03:05Z" }),
		).toEqual({ kind: "thoughtFor", duration: "3m 5s" });
	});

	it("says only that it thought when no span is known", () => {
		expect(reasoningHeadline({ live: false })).toEqual({ kind: "thought" });
		expect(reasoningHeadline({ live: false, startTime: 5000, endTime: 1000 })).toEqual({ kind: "thought" });
		expect(reasoningHeadline({ live: false, startTime: "not a date", endTime: 1 })).toEqual({ kind: "thought" });
	});
});
