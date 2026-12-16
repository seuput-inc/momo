import { afterEach, describe, expect, it, vi } from "vitest";
import {
	LIVE_BLOCK_LINES,
	type LiveLines,
	lastNonBlankLine,
	liveBlocks,
	liveLineTexts,
	splitLiveLines,
} from "./live-lines";

const numbered = (from: number, to: number) => Array.from({ length: to - from }, (_, index) => `line ${from + index}`);
const text = (lines: readonly string[], open = "") => `${lines.join("\n")}\n${open}`;
/** Each line's number by its text: what a line keeps while it stays. */
const numbers = (lines: LiveLines) =>
	new Map(liveLineTexts(lines).map((line, index) => [line, lines.ids[index] ?? lines.tailId]));

/** Total length of the strings `split` ran over while `run` ran: what an update split again. */
function splitLength(run: () => void): number {
	const split = vi.spyOn(String.prototype, "split");
	try {
		run();
		let total = 0;
		for (const receiver of split.mock.contexts) total += String(receiver).length;
		return total;
	} finally {
		split.mockRestore();
	}
}

/** A small seeded generator, so a failing sequence repeats. */
function random(seed: number) {
	let state = seed >>> 0;
	return () => {
		state = (Math.imul(state ^ (state >>> 15), 0x2c1b3c6d) + 0x6d2b79f5) >>> 0;
		return state / 2 ** 32;
	};
}

afterEach(() => vi.restoreAllMocks());

describe("splitLiveLines", () => {
	it("splits only what an append added, keeping the complete lines already split", () => {
		const first = splitLiveLines(text(numbered(0, 1800), "compiling"));
		const appended = `${first.text} done\n${numbered(1800, 1803).join("\n")}\npartial`;
		let next = first;
		// The old code split the whole 1,800-line log again on every update.
		const split = splitLength(() => {
			next = splitLiveLines(appended, first);
		});
		expect(split).toBeLessThanOrEqual(appended.length - first.text.length + "compiling".length);
		expect(liveLineTexts(next)).toEqual(appended.split("\n"));
		// The same array of complete lines carries on: no line of it was copied or split again.
		expect(next.lines).toBe(first.lines);
		expect(next.count).toBe(first.count + 4);
		// The open line that completed keeps its number; the earlier lines keep theirs.
		expect(next.ids[first.count]).toBe(first.tailId);
		expect(next.ids.slice(0, first.count)).toEqual([...first.ids.slice(0, first.count)]);
		// The earlier snapshot still reads its own lines.
		expect(liveLineTexts(first)).toEqual(first.text.split("\n"));
	});

	it("redraws a progress line in place without touching the lines above it", () => {
		const first = splitLiveLines(text(numbered(0, 40), "[=>   ] 10%"));
		const redrawn = text(numbered(0, 40), "[===> ] 60%");
		let next = first;
		const split = splitLength(() => {
			next = splitLiveLines(redrawn, first);
		});
		expect(split).toBe("[===> ] 60%".length);
		expect(liveLineTexts(next)).toEqual(redrawn.split("\n"));
		expect(next.lines).toBe(first.lines);
		expect(next.tailId).toBe(first.tailId);
	});

	it("keeps every staying line's number while the oldest leave a log past the cap", () => {
		const first = splitLiveLines(text(numbered(0, 3000), ""));
		const slid = splitLiveLines(text(numbered(3, 3004), ""), first);
		expect(liveLineTexts(slid)).toEqual(text(numbered(3, 3004), "").split("\n"));
		const before = numbers(first);
		for (const [line, id] of numbers(slid)) if (before.has(line) && line) expect(id, line).toBe(before.get(line));
		// The first new line continues where the old open line stood.
		expect(numbers(slid).get("line 3000")).toBe(first.tailId);
	});

	it("keeps stock's kept head and sliding tail numbered while its elision marker counts on", () => {
		const head = numbered(0, 500);
		const first = splitLiveLines(text([...head, "[…1200ln elided…]", ...numbered(1700, 2900)], "tail"));
		const next = splitLiveLines(
			text([...head, "[…1205ln elided…]", ...numbered(1705, 2900)], "tail grows\nline 2901"),
			first,
		);
		expect(liveLineTexts(next)).toEqual(next.text.split("\n"));
		const before = numbers(first);
		const after = numbers(next);
		for (const line of [...head, ...numbered(1705, 2900)]) expect(after.get(line), line).toBe(before.get(line));
		// The marker takes the number of the line it replaces, so the lines below never renumber.
		expect(after.get("[…1205ln elided…]")).toBe(before.get("[…1200ln elided…]"));
		expect(after.get("tail grows")).toBe(first.tailId);
		expect(next.ids.every((id, index) => index === 0 || id > (next.ids[index - 1] ?? -1))).toBe(true);
	});

	it("numbers an unrelated text by position, as a fresh split would", () => {
		const first = splitLiveLines("alpha\nbeta\ngamma");
		const next = splitLiveLines("one\ntwo\nthree\nfour", first);
		expect(liveLineTexts(next)).toEqual(["one", "two", "three", "four"]);
		expect([...next.ids.slice(0, next.count), next.tailId]).toEqual([0, 1, 2, 3]);
	});

	it("always reads as the text's own lines, with rising numbers, over any run of updates", () => {
		const next = random(715);
		for (let run = 0; run < 40; run++) {
			let lines: string[] = numbered(0, Math.floor(next() * 50));
			let open = "";
			let made = 1000;
			let current = splitLiveLines(text(lines, open));
			const history: LiveLines[] = [current];
			for (let step = 0; step < 60; step++) {
				const pick = next();
				if (pick < 0.3) {
					open += "x";
					if (next() < 0.6) {
						lines.push(open);
						open = "";
					}
				} else if (pick < 0.45) open = `progress ${Math.floor(next() * 100)}`;
				else if (pick < 0.6) lines = lines.slice(Math.floor(next() * 4));
				else if (pick < 0.75 && lines.length > 6) {
					const drop = Math.floor(next() * 3);
					lines = [...lines.slice(0, 3), `[…${made++}ln elided…]`, ...lines.slice(4 + drop)];
				} else if (pick < 0.85) lines.push(...Array.from({ length: Math.floor(next() * 5) }, () => "same"));
				else if (pick < 0.9) lines = lines.map((line, index) => (index % 7 === 3 ? `${line}!` : line));
				else lines.push(`line ${made++}`);
				const shown = next() < 0.1 ? lines.join("\n") : text(lines, open);
				current = splitLiveLines(shown, current);
				history.push(current);
				expect(liveLineTexts(current), shown).toEqual(shown.split("\n"));
				const ids = [...current.ids.slice(0, current.count), current.tailId];
				expect(
					ids.every((id, index) => index === 0 || id > (ids[index - 1] ?? -1)),
					shown,
				).toBe(true);
			}
			// A snapshot an update extended still reads its own text.
			for (const snapshot of history) expect(liveLineTexts(snapshot)).toEqual(snapshot.text.split("\n"));
		}
	});
});

describe("liveBlocks", () => {
	it("draws lines in blocks by number, the open line in the last, so one append touches one block", () => {
		const lines = splitLiveLines(text(numbered(0, 2000), "open"));
		const blocks = liveBlocks(lines);
		expect(blocks).toHaveLength(Math.ceil(2001 / LIVE_BLOCK_LINES));
		expect(blocks.map(block => block.to - block.from + (block.holdsTail ? 1 : 0))).toEqual(
			blocks.map((_, index) => (index < blocks.length - 1 ? LIVE_BLOCK_LINES : 2001 % LIVE_BLOCK_LINES)),
		);
		expect(blocks.filter(block => block.holdsTail)).toEqual([blocks.at(-1)]);
		// Contiguous and in order: every line drawn once.
		expect(blocks.every((block, index) => index === 0 || block.from === blocks[index - 1]?.to)).toBe(true);
	});

	it("keeps a line in its block while lines before it leave", () => {
		const first = splitLiveLines(text(numbered(0, 300), ""));
		const slid = splitLiveLines(text(numbered(10, 301), ""), first);
		const blockOf = (lines: LiveLines, line: string) => {
			const index = liveLineTexts(lines).indexOf(line);
			return liveBlocks(lines).find(block => index >= block.from && (index < block.to || block.holdsTail))?.key;
		};
		for (const line of ["line 10", "line 63", "line 64", "line 200", "line 299"]) {
			expect(blockOf(slid, line), line).toBe(blockOf(first, line));
		}
	});
});

describe("lastNonBlankLine", () => {
	it("is the last line with text on it, trimmed, as a split of every line finds it", () => {
		const cases = ["", "\n", "a", "a\n", "a\n\n  \n", "  one \n two  \r\n\t\n", "x\ny\n   z   ", "\n\nlast\n \n"];
		const next = random(7);
		for (let index = 0; index < 200; index++) {
			cases.push(Array.from({ length: Math.floor(next() * 6) }, () => (next() < 0.4 ? " " : "w")).join("\n"));
		}
		for (const text of cases) {
			const expected =
				text
					.split("\n")
					.map(line => line.trim())
					.findLast(Boolean) ?? "";
			expect(lastNonBlankLine(text), JSON.stringify(text)).toBe(expected);
		}
	});
});
