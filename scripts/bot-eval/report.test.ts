import { describe, expect, it } from "vitest";
import { bridgeScores } from "./bridge";
import { nativeScores, report, summary } from "./report";

const native = {
	falseContinuation: [6, 6],
	falsePass: [10, 10],
	requiredTurn: [5, 5],
	validEvidence: [3, 3],
	toolHit: [6, 6],
	liveNotices: [3, 3],
	duplicateNotices: [1, 1],
	expiredNotices: [1, 1],
	deletedNotices: [2, 2],
};

describe("offline bot decisions", () => {
	it("checks actual bridge decisions against the thresholds", () => {
		const scores = bridgeScores();
		expect(scores).toEqual(bridgeScores());
		const result = report({ ...native, ...scores });
		expect(result.passed, summary(result)).toBe(true);
		expect(summary(result)).toContain("0/6");
	});

	it("recalls every relevant memory in every ordering and rejects the old baseline", () => {
		for (const extended of [false, true]) {
			const scores = bridgeScores(extended);
			const expected = extended ? 11 * 7 : 11;
			expect(scores.memoryRecall).toEqual([expected, expected]);
			expect(scores.memoryPrecision).toEqual([expected, expected]);
			const result = report({ ...native, ...scores });
			expect(result.passed, summary(result)).toBe(true);
			expect(report({ ...native, ...scores, memoryRecall: [4, 5] }).passed).toBe(false);
		}
	});

	it("fails each gate independently, including a single bad notice", () => {
		const scores = { ...native, ...bridgeScores() };
		for (const name of Object.keys(scores)) {
			const result = report({ ...scores, [name]: [0, 1] });
			expect(result.passed).toBe(false);
			expect(result.metrics.filter(row => !row.passed).map(row => row.name)).toEqual([name]);
		}
	});

	it("rejects missing, empty or impossible samples", () => {
		for (const score of [undefined, [0, 0], [-1, 1], [2, 1], [0.8, 1], [1, Number.NaN]]) {
			expect(() => report({ ...native, ...bridgeScores(), toolHit: score })).toThrow("toolHit");
		}
	});

	it("requires one native result even if cargo found no matching test", () => {
		const output = `running 1 test\nMOMO_BOT_EVAL ${JSON.stringify(native)}\r\n.\n`;
		expect(nativeScores(output)).toEqual(native);
		expect(() => nativeScores("running 0 tests")).toThrow();
		expect(() => nativeScores(output + output)).toThrow();
	});
});
