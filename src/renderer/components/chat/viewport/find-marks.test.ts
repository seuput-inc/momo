import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { clearBarMarks, setBarMarks } from "./find-marks";
import { setFindQuery, tabFindQuery } from "./find-query";

class FakeHighlight extends Set<unknown> {
	constructor(...ranges: unknown[]) {
		super(ranges);
	}
}
const registry = new Map<string, FakeHighlight>();

beforeAll(() => {
	Object.assign(globalThis, { Highlight: FakeHighlight, CSS: { highlights: registry } });
});
afterEach(() => {
	clearBarMarks("a");
	clearBarMarks("b");
	setFindQuery("tab-a", "");
	setFindQuery("tab-b", "");
});

describe("two Find bars open side by side (round 4 P2-5)", () => {
	const range = (name: string) => ({ name }) as unknown as Range;

	it("paints every bar's matches and each bar's current one, and keeps one bar's when the other closes", () => {
		setBarMarks("a", [range("a1"), range("a2")], range("a1"));
		setBarMarks("b", [range("b1")], range("b1"));
		expect(registry.get("omp-find")?.size).toBe(3);
		expect(registry.get("omp-find-active")?.size).toBe(2);
		clearBarMarks("b");
		expect(registry.get("omp-find")?.size).toBe(2);
		expect([...(registry.get("omp-find-active") ?? [])]).toEqual([range("a1")].map(() => expect.anything()));
	});

	it("keeps each tab's query, so one bar never folds the other tab's rows", () => {
		setFindQuery("tab-a", "alpha");
		setFindQuery("tab-b", "beta");
		expect(tabFindQuery("tab-a")).toBe("alpha");
		expect(tabFindQuery("tab-b")).toBe("beta");
	});
});
