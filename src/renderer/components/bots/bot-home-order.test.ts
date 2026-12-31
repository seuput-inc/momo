import { describe, expect, it } from "vitest";
import { ITEM_STATUSES } from "../../../shared/bots";
import { compareHomeItems, type HomeWork, homeItemOrder, homeItemRank } from "./bot-home-order";

const row = (id: string, status: string, number = 1, closedAt?: string) => ({ id, number, status, closedAt });
const ids = (rows: readonly { id: string }[]) => rows.map(item => item.id);

describe("a bot Home's item order (#323)", () => {
	it("puts questions ahead of work and ordinary waits after work and omits canceled rows", () => {
		const rows = ITEM_STATUSES.map(status => row(status, status));
		const order = homeItemOrder(rows).map(item => item.status);
		expect(order.slice(0, 4)).toEqual(["needs_you", "working", "waiting", "planned"]);
		expect(order.slice(4)).toEqual(["done"]);
		expect(order).not.toContain("canceled");
		// A status ranks over any number, and one this build does not know sorts last.
		expect(
			ids(
				homeItemOrder([row("x", "later", 1), row("d", "done", 2), row("p", "planned", 3), row("w", "working", 9)]),
			),
		).toEqual(["w", "p", "d", "x"]);
	});

	it("ranks setup with active work, only queued work with waits and approval after review", () => {
		expect(homeItemRank("working", "starting")).toBe(homeItemRank("working", "running"));
		expect(homeItemRank("planned", "queued")).toBe(homeItemRank("planned"));
		expect(homeItemRank("working", "queued")).toBe(homeItemRank("waiting"));
		expect(homeItemRank("working", "merge")).toBeGreaterThan(homeItemRank("working", "review"));
	});

	it("lists running workers first, then other work in progress, then items under or awaiting review (#899)", () => {
		const work: Record<string, HomeWork> = {
			"316": "review",
			"319": "reviewing",
			merge: "merge",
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
			row("merge", "working", 99),
		];
		const expected = ["ask", "311", "318", "320", "317", "316", "319", "merge", "wait"];
		expect(ids(homeItemOrder(rows, item => work[item.id]))).toEqual(expected);
		expect(ids(homeItemOrder([...rows].reverse(), item => work[item.id]))).toEqual(expected);
	});

	it("keeps waiting and planned items in place when a linked worker runs or awaits review", () => {
		expect(homeItemRank("planned", "running")).toBe(homeItemRank("planned"));
		expect(homeItemRank("waiting", "review")).toBe(homeItemRank("waiting"));
		expect(homeItemRank("working")).toBeLessThan(homeItemRank("working", "review"));
		expect(homeItemRank("working", "reviewing")).toBe(homeItemRank("working", "review"));
		expect(homeItemRank("working", "running")).toBeLessThan(homeItemRank("working"));
		expect(homeItemRank("needs_you", "running")).toBe(homeItemRank("needs_you"));
		expect(homeItemRank("needs_you", "review")).toBeLessThan(homeItemRank("working", "review"));
		expect(homeItemRank("done", "running")).toBeLessThan(homeItemRank("canceled"));
	});

	it("reads an open status by number, lowest first, then id, whatever order they came in", () => {
		const rows = [row("b", "planned", 2), row("z", "planned", 1), row("a", "planned", 2), row("c", "planned", 10)];
		const expected = ["z", "a", "b", "c"];
		expect(ids(homeItemOrder(rows))).toEqual(expected);
		expect(ids(homeItemOrder([...rows].reverse()))).toEqual(expected);
		expect(compareHomeItems(rows[0], rows[0])).toBe(0);
	});

	it("orders done by descending number even if a lower number closed later, skipping canceled items", () => {
		const rows = [
			row("892", "done", 892, "2026-12-10T03:00:00Z"),
			row("893-b", "canceled", 893, "2026-12-10T02:00:00Z"),
			row("894", "done", 894, "2026-12-10T01:00:00Z"),
			row("893-a", "done", 893),
		];
		const expected = ["894", "893-a", "892"];
		expect(ids(homeItemOrder(rows))).toEqual(expected);
		expect(ids(homeItemOrder([...rows].reverse()))).toEqual(expected);
	});

	it("keeps reminders last in each group and honors the owning bot's pause", () => {
		const snoozedUntil = "2999-01-01T00:00:00Z";
		const rows = [
			{ ...row("later", "needs_you", 1), snoozedUntil },
			{ ...row("future", "planned", 2), snoozedUntil },
			row("live", "working", 3),
			row("paused", "working", 4),
			row("ask", "needs_you", 5),
			row("next", "planned", 6),
			row("review", "working", 7),
			row("approved", "working", 8),
		];
		const work: Record<string, HomeWork> = { review: "review", approved: "merge" };
		const order = homeItemOrder(
			rows,
			item => work[item.id],
			item => item.id !== "live",
		);
		expect(ids(order)).toEqual(["ask", "later", "live", "review", "approved", "paused", "next", "future"]);
	});

	it("leaves the list it was given as it was", () => {
		const rows = [row("p", "planned"), row("w", "working")];
		homeItemOrder(rows);
		expect(ids(rows)).toEqual(["p", "w"]);
	});
});
