import { describe, expect, it } from "vitest";
import { ITEM_STATUSES } from "../../../shared/bots";
import { compareHomeItems, homeItemOrder } from "./bot-home-order";

const row = (id: string, status: string, title: string, number = 1) => ({ id, number, title, status });

describe("a bot Home's item order (#234)", () => {
	it("puts status first: needs you, in progress, waiting, planned, done, canceled", () => {
		const rows = ITEM_STATUSES.map(status => row(status, status, "Same title"));
		expect(homeItemOrder(rows).map(item => item.status)).toEqual([
			"needs_you",
			"working",
			"waiting",
			"planned",
			"done",
			"canceled",
		]);
		// A status ranks over any title, and one this build does not know sorts last.
		expect(
			homeItemOrder([row("x", "later", "A"), row("p", "planned", "A"), row("w", "working", "Z")]).map(
				item => item.id,
			),
		).toEqual(["w", "p", "x"]);
	});

	it("reads one status by title in natural order, case aside", () => {
		const rows = [
			row("10", "waiting", "Deploy 10"),
			row("b", "waiting", "banana"),
			row("2", "waiting", "Deploy 2"),
			row("A", "waiting", "Apple"),
			row("나", "waiting", "나"),
			row("가", "waiting", "가"),
		];
		expect(homeItemOrder(rows).map(item => item.id)).toEqual(["A", "b", "2", "10", "가", "나"]);
	});

	it("breaks equal titles by number, then id, whatever order they came in", () => {
		const rows = [row("b", "planned", "Same", 2), row("z", "planned", "same", 1), row("a", "planned", "SAME", 2)];
		const expected = ["z", "a", "b"];
		expect(homeItemOrder(rows).map(item => item.id)).toEqual(expected);
		expect(homeItemOrder([...rows].reverse()).map(item => item.id)).toEqual(expected);
		expect(compareHomeItems(rows[0], rows[0])).toBe(0);
	});

	it("leaves the list it was given as it was", () => {
		const rows = [row("p", "planned", "A"), row("w", "working", "B")];
		homeItemOrder(rows);
		expect(rows.map(item => item.id)).toEqual(["p", "w"]);
	});
});
