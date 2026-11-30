import { describe, expect, it } from "vitest";
import type { Row } from "../chat-stream-utils";
import { countOccurrences, findHits, findScrollDelta, matchSpans, rowFindText, startingHit } from "./transcript-find";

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
		expect(rowFindText(rows[2] as Row)).not.toContain("hidden");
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

	it("finds a match across the text nodes of inline elements, as the reader sees it", () => {
		// "Fix the <b>bu</b>ild now": three text nodes.
		expect(matchSpans(["Fix the ", "bu", "ild now"], "BUILD")).toEqual([{ start: [1, 0], end: [2, 3] }]);
		expect(matchSpans(["ab", "ab"], "ab")).toEqual([
			{ start: [0, 0], end: [1, 0] },
			{ start: [1, 0], end: [1, 2] },
		]);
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
		expect(matchSpans(["İX"], "x")).toEqual([{ start: [0, 1], end: [0, 2] }]);
		expect(matchSpans(["aİb"], "İ")).toEqual([{ start: [0, 1], end: [0, 2] }]);
	});

	it("keeps surrogate pairs, combining marks and right-to-left text whole", () => {
		expect(matchSpans(["😀Hello"], "hello")).toEqual([{ start: [0, 2], end: [0, 7] }]);
		expect(matchSpans(["cafe\u0301"], "CAFE\u0301")).toEqual([{ start: [0, 0], end: [0, 5] }]);
		expect(matchSpans(["caf\u00e9!"], "CAF\u00c9")).toEqual([{ start: [0, 0], end: [0, 4] }]);
		expect(matchSpans(["שלום עולם"], "עולם")).toEqual([{ start: [0, 5], end: [0, 9] }]);
	});

	it("never yields an offset past the text, whatever the query", () => {
		const texts = ["İİİ", "ẞß", "ǅ", "x".repeat(5000)];
		for (const query of ["i", "İ", "ss", "ǆ", "x".repeat(4000), "̇"]) {
			for (const span of matchSpans(texts, query)) {
				expect(span.start[1]).toBeLessThanOrEqual(texts[span.start[0]]?.length ?? 0);
				expect(span.end[1]).toBeLessThanOrEqual(texts[span.end[0]]?.length ?? 0);
			}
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
		expect(countOccurrences(rowFindText(row), "mixed phrase")).toBe(1);
		expect(countOccurrences(rowFindText(row), "only-in-destination")).toBe(0);
		expect(countOccurrences(rowFindText(row), "the docs")).toBe(1);
	});

	it("drops each line's list and heading markers", () => {
		const row = reply("## Steps\n- first step\n- second step");
		expect(countOccurrences(rowFindText(row), "- second")).toBe(0);
		expect(countOccurrences(rowFindText(row), "second step")).toBe(1);
		expect(countOccurrences(rowFindText(row), "## ")).toBe(0);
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
