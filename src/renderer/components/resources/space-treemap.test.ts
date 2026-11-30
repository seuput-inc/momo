import { describe, expect, it } from "vitest";
import { buildTreemap } from "./space-treemap";

describe("buildTreemap", () => {
	it("fills the box with one rectangle per entry of some size, largest first, areas in proportion", () => {
		const rects = buildTreemap(
			[
				{ id: "a", label: "a", sizeBytes: 50 },
				{ id: "b", label: "b", sizeBytes: 30 },
				{ id: "z", label: "z", sizeBytes: 0 },
				{ id: "c", label: "c", sizeBytes: 20 },
			],
			0.5,
		);
		expect(rects.map(rect => rect.id)).toEqual(["a", "b", "c"]);
		const area = rects.reduce((sum, rect) => sum + rect.width * rect.height, 0);
		expect(area).toBeCloseTo(100 * 50);
		for (const rect of rects) expect((rect.width * rect.height) / area).toBeCloseTo(rect.sizeBytes / 100);
		for (const rect of rects) {
			expect(rect.x + rect.width).toBeLessThanOrEqual(100 + 1e-9);
			expect(rect.y + rect.height).toBeLessThanOrEqual(50 + 1e-9);
		}
	});

	it("draws nothing for nothing", () => {
		expect(buildTreemap([])).toEqual([]);
		expect(buildTreemap([{ id: "a", label: "a", sizeBytes: 0 }])).toEqual([]);
	});
});
