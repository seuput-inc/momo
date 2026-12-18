import { DOMParser, parseHTML } from "linkedom";
import { beforeAll, describe, expect, it } from "vitest";
import type { Row } from "../chat-stream-utils";
import { findMatches } from "./find-match";
import {
	countOccurrences,
	findHits,
	findScrollDelta,
	nearestFirst,
	prepareFind,
	rowFindTexts,
	startingHit,
} from "./transcript-find";

// Rows are read as drawn (find-text.ts): a DOM to draw them in.
const { document, window, Event, HTMLElement, Element, Node, Text } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, Text, DOMParser });
beforeAll(() => prepareFind());

const rowCount = (row: Row, query: string) =>
	(rowFindTexts(row) ?? []).reduce((sum, text) => sum + countOccurrences(text, query), 0);

const prompt = (text: string): Row => ({ kind: "message", message: { role: "user", content: text, timestamp: 1 } });
const reply = (text: string): Row => ({
	kind: "message",
	message: {
		role: "assistant",
		content: [
			{ type: "text", text },
			{ type: "thinking", thinking: "hidden apple" },
		],
		timestamp: 2,
	},
});

describe("transcript find", () => {
	it("visits rows lazily from the reader, breaking ties below first", () => {
		expect([...nearestFirst(0, 0)]).toEqual([]);
		expect([...nearestFirst(5, 2)]).toEqual([2, 3, 1, 4, 0]);
		expect([...nearestFirst(3, 4)]).toEqual([2, 1, 0]);
		expect([...nearestFirst(3, -1)]).toEqual([0, 1, 2]);
		const order = nearestFirst(50_000, 49_998);
		expect(order.next().value).toBe(49_998);
		expect(order.next().value).toBe(49_999);
		expect(order.next().value).toBe(49_997);
	});

	it("counts every occurrence in prompts and replies, mounted or not, and nothing else", () => {
		const rows: Row[] = [
			prompt("An apple a day"),
			{ kind: "pending" },
			reply("Apple pie and APPLE juice"),
			prompt("pear"),
		];
		expect(findHits(rows, "apple")).toEqual([
			{ row: 0, nth: 0 },
			{ row: 2, nth: 0 },
			{ row: 2, nth: 1 },
		]);
		expect(findHits(rows, "  ")).toEqual([]);
		// A reply's thinking is folded away: never counted.
		expect(rowFindTexts(rows[2] as Row)?.join(" ")).not.toContain("hidden");
		expect(countOccurrences("aaaa", "aa")).toBe(2);
	});

	it("starts at the first match at or below the reader's row, else the last above it", () => {
		const hits = [
			{ row: 1, nth: 0 },
			{ row: 5, nth: 0 },
			{ row: 9, nth: 0 },
		];
		expect(startingHit(hits, 4)).toBe(1);
		expect(startingHit(hits, 10)).toBe(2);
		expect(startingHit([], 0)).toBe(-1);
	});

	it("brings a match mid-view, below the bar when the bar covers it", () => {
		const view = { top: 0, bottom: 400 };
		expect(findScrollDelta({ top: 590, bottom: 610, left: 10, right: 50 }, view, null)).toBe(400);
		const bar = { bottom: 40, left: 0, right: 100 };
		expect(findScrollDelta({ top: 210, bottom: 230, left: 10, right: 50 }, view, bar)).toBe(0);
	});
});

describe("matching any Unicode text (round 4 P1)", () => {
	it("locates a match in the original text when lower-casing changes a character's length", () => {
		// "İ" lower-cases to "i" plus a combining dot: two code units for one.
		expect(countOccurrences("İX", "x")).toBe(1);
		expect(findMatches("İX", "x")).toEqual([[1, 2]]);
		expect(findMatches("aİb", "İ")).toEqual([[1, 2]]);
	});

	it("keeps surrogate pairs, combining marks and right-to-left text whole", () => {
		expect(findMatches("😀Hello", "hello")).toEqual([[2, 7]]);
		expect(findMatches("cafe\u0301", "CAFE\u0301")).toEqual([[0, 5]]);
		expect(findMatches("caf\u00e9!", "CAF\u00c9")).toEqual([[0, 4]]);
		expect(findMatches("שלום עולם", "עולם")).toEqual([[5, 9]]);
	});

	it("never yields an offset past the text, whatever the query", () => {
		for (const text of ["İİİ", "ẞß", "ǅ", "x".repeat(5000)])
			for (const query of ["i", "İ", "ss", "ǆ", "x".repeat(4000), "\u0307"])
				for (const [start, end] of findMatches(text, query)) {
					expect(start).toBeGreaterThanOrEqual(0);
					expect(end).toBeLessThanOrEqual(text.length);
					expect(start).toBeLessThan(end);
				}
	});
});

describe("counting what a row shows (round 4 P2-8)", () => {
	const reply = (text: string) =>
		({
			kind: "message",
			message: { role: "assistant", content: [{ type: "text", text }], timestamp: 1 },
		}) as unknown as Row;

	it("counts words across emphasis the way the reply draws them, and not a link's hidden address", () => {
		const row = reply("A **mixed** phrase, and [the docs](https://only-in-destination.example/page).");
		expect(rowCount(row, "mixed phrase")).toBe(1);
		expect(rowCount(row, "only-in-destination")).toBe(0);
		expect(rowCount(row, "the docs")).toBe(1);
	});

	it("drops each line's list and heading markers", () => {
		const row = reply("## Steps\n- first step\n- second step");
		expect(rowCount(row, "- second")).toBe(0);
		expect(rowCount(row, "second step")).toBe(1);
		expect(rowCount(row, "## ")).toBe(0);
	});
});

describe("keeping the current match (round 4 P2-7)", () => {
	it("finds the same match by its row's key after older rows came in front of it", async () => {
		const { keptHitIndex } = await import("./transcript-find");
		const before = {
			keys: ["alpha", "beta", "gamma"],
			hits: [
				{ row: 0, nth: 0 },
				{ row: 1, nth: 0 },
				{ row: 2, nth: 0 },
			],
		};
		const kept = { key: before.keys[1] ?? "", nth: 0 };
		const after = {
			keys: ["older", "alpha", "beta", "gamma"],
			hits: [
				{ row: 0, nth: 0 },
				{ row: 1, nth: 0 },
				{ row: 2, nth: 0 },
				{ row: 3, nth: 0 },
			],
		};
		expect(keptHitIndex(after.hits, after.keys, kept)).toBe(2);
		expect(keptHitIndex(after.hits, after.keys, { key: "gone", nth: 0 })).toBe(-1);
	});
});
