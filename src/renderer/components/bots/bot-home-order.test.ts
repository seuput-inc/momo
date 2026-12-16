import { describe, expect, it } from "vitest";
import { ITEM_STATUSES } from "../../../shared/bots";
import { compareHomeItems, type HomeWork, homeItemOrder, homeItemRank } from "./bot-home-order";

const row = (id: string, status: string, number = 1, closedAt?: string) => ({ id, number, status, closedAt });
const ids = (rows: readonly { id: string }[]) => rows.map(item => item.id);

describe("a bot Home's item order (#323)", () => {
	it("puts status first: needs you, in progress, waiting, planned, then the closed ones", () => {
		const rows = ITEM_STATUSES.map(status => row(status, status));
		const order = homeItemOrder(rows).map(item => item.status);
		expect(order.slice(0, 4)).toEqual(["needs_you", "working", "waiting", "planned"]);
		// Done and canceled are one group, read by when they closed.
		expect(order.slice(4).sort()).toEqual(["canceled", "done"]);
		// A status ranks over any number, and one this build does not know sorts last.
		expect(
			ids(
				homeItemOrder([row("x", "later", 1), row("d", "done", 2), row("p", "planned", 3), row("w", "working", 9)]),
			),
		).toEqual(["w", "p", "d", "x"]);
	});

	it("reads in-progress items by their worker: ready to merge, at work, then the ones no worker is at", () => {
		const work: Record<string, HomeWork> = {
			"316": "review",
			"319": "review",
			"311": "running",
			"318": "running",
			"320": "running",
		};
		const rows = [
			row("311", "working", 311),
			row("319", "working", 319),
			row("320", "working", 320),
			row("317", "working", 317),
			row("318", "working", 318),
			row("316", "working", 316),
			row("ask", "needs_you", 400),
			row("wait", "waiting", 100),
		];
		const expected = ["ask", "316", "319", "311", "318", "320", "317", "wait"];
		expect(ids(homeItemOrder(rows, item => work[item.id]))).toEqual(expected);
		expect(ids(homeItemOrder([...rows].reverse(), item => work[item.id]))).toEqual(expected);
	});

	it("ranks a waiting or planned item a worker took with the ones at work, and never moves needs you or a closed one", () => {
		expect(homeItemRank("planned", "running")).toBe(homeItemRank("working", "running"));
		expect(homeItemRank("waiting", "review")).toBe(homeItemRank("working", "review"));
		expect(homeItemRank("working", "review")).toBeLessThan(homeItemRank("working", "running"));
		expect(homeItemRank("working", "reviewing")).toBe(homeItemRank("working", "review"));
		expect(homeItemRank("working", "running")).toBeLessThan(homeItemRank("working"));
		expect(homeItemRank("needs_you", "running")).toBe(homeItemRank("needs_you"));
		expect(homeItemRank("needs_you", "review")).toBeLessThan(homeItemRank("working", "review"));
		expect(homeItemRank("done", "running")).toBe(homeItemRank("canceled"));
	});

	it("reads an open status by number, lowest first, then id, whatever order they came in", () => {
		const rows = [row("b", "planned", 2), row("z", "planned", 1), row("a", "planned", 2), row("c", "planned", 10)];
		const expected = ["z", "a", "b", "c"];
		expect(ids(homeItemOrder(rows))).toEqual(expected);
		expect(ids(homeItemOrder([...rows].reverse()))).toEqual(expected);
		expect(compareHomeItems(rows[0], rows[0])).toBe(0);
	});

	it("reads the closed ones by the latest closed first, then the higher number", () => {
		const rows = [
			row("309", "done", 309, "2026-12-10T01:00:00Z"),
			row("314", "done", 314, "2026-12-10T02:00:00Z"),
			row("gone", "canceled", 312, "2026-12-10T02:30:00Z"),
			row("315", "done", 315, "2026-12-10T03:00:00Z"),
			row("310", "done", 310, "2026-12-10T03:00:00Z"),
			// No close time: its last change stands in; with neither it reads last.
			{ id: "moved", number: 300, status: "done", updatedAt: "2026-12-10T02:45:00Z" },
			row("bare", "done", 999),
		];
		const expected = ["315", "310", "moved", "gone", "314", "309", "bare"];
		expect(ids(homeItemOrder(rows))).toEqual(expected);
		expect(ids(homeItemOrder([...rows].reverse()))).toEqual(expected);
	});

	it("leaves the list it was given as it was", () => {
		const rows = [row("p", "planned"), row("w", "working")];
		homeItemOrder(rows);
		expect(ids(rows)).toEqual(["p", "w"]);
	});
});
