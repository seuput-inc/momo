import { describe, expect, it } from "vitest";
import { FrozenEstimates, layoutSnapshot, restoredMeasurements } from "./row-measurements";

describe("transcript row measurements", () => {
	it("keeps a row's first estimate though the guess changes, so laying the rows out again moves none", () => {
		const estimates = new FrozenEstimates();
		let guess = 196;
		expect(estimates.get("a", () => guess)).toBe(196);
		guess = 195;
		expect(estimates.get("a", () => guess)).toBe(196);
		expect(estimates.get("b", () => guess)).toBe(195);
	});

	it("restores every row end to end from a saved layout, by key, estimating only rows it did not have", () => {
		const saved = layoutSnapshot([
			{ index: 0, key: "a", start: 0, end: 100, size: 100, lane: 0 },
			{ index: 1, key: "b", start: 100, end: 160, size: 60, lane: 0 },
			{ index: 2, key: "c", start: 160, end: 400, size: 240, lane: 0 },
		]);
		const restored = restoredMeasurements(saved, ["a", "new", "b", "c"], () => 50);
		expect(restored.map(item => [item.key, item.start, item.size])).toEqual([
			["a", 0, 100],
			["new", 100, 50],
			["b", 150, 60],
			["c", 210, 240],
		]);
	});

	it("is a whole prefix from the first row: a sparse snapshot of measured rows alone misplaces every row after it", () => {
		const restored = restoredMeasurements(
			[{ index: 177, key: "row-177", start: 27_762, end: 27_987, size: 225, lane: 0 }],
			["row-0", "row-1", "row-177"],
			() => 144,
		);
		expect(restored.map(item => item.index)).toEqual([0, 1, 2]);
		expect(restored[2]?.start).toBe(288);
	});
});
