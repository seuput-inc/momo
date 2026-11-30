import { describe, expect, it } from "vitest";
import type { BotMemoryRow } from "../../../shared/bots";
import { lastTidy, rowLineChanges, undoMemoryLine, undoMemoryRow } from "./memory-lines";

const before = "# Memory\n- likes tea\n- repo is o/r\n- standup at 9\n";
const after = "# Memory\n- likes tea\n- standup at 10\n- uses pnpm\n";
const row: BotMemoryRow = {
	at: 1,
	by: { kind: "tidy", stamp: "2026-12-01-030000" },
	removed: ["- repo is o/r", "- standup at 9"],
	anchors: ["- likes tea", "- repo is o/r"],
	added: ["- standup at 10", "- uses pnpm"],
	notes: ["Replaced: - standup at 9 → - standup at 10"],
};

describe("a tidy-up's history row", () => {
	it("is the newest tidy row, read as the lines it took out and put in", () => {
		expect(lastTidy([{ ...row, by: { kind: "owner" } }, row])).toBe(row);
		expect(lastTidy([{ ...row, by: { kind: "chat" } }])).toBeNull();
		expect(rowLineChanges(row)).toEqual([
			{ kind: "removed", line: "- repo is o/r", after: "- likes tea" },
			{ kind: "removed", line: "- standup at 9", after: "- repo is o/r" },
			{ kind: "added", line: "- standup at 10" },
			{ kind: "added", line: "- uses pnpm" },
		]);
	});

	it("undone whole puts MEMORY.md back as it was, from the row alone", () => {
		expect(undoMemoryRow(after, row)).toBe(before);
	});
});

describe("undoMemoryLine", () => {
	it("puts a taken-out line back under the line it followed and leaves the rest as it is now", () => {
		expect(undoMemoryLine(after, { kind: "removed", line: "- repo is o/r", after: "- likes tea" })).toBe(
			"# Memory\n- likes tea\n- repo is o/r\n- standup at 10\n- uses pnpm\n",
		);
	});

	it("takes out a line the upkeep put in, once", () => {
		expect(undoMemoryLine(after, { kind: "added", line: "- uses pnpm" })).toBe(
			"# Memory\n- likes tea\n- standup at 10\n",
		);
	});

	it("changes nothing when the change is already undone", () => {
		const restored = undoMemoryLine(after, { kind: "removed", line: "- repo is o/r", after: "- likes tea" });
		expect(undoMemoryLine(restored, { kind: "removed", line: "- repo is o/r", after: "- likes tea" })).toBe(restored);
	});

	it("puts a line back first when the line it followed is gone", () => {
		expect(undoMemoryLine("- b\n", { kind: "removed", line: "- a", after: "" })).toBe("- a\n- b\n");
		expect(undoMemoryLine("- b\n", { kind: "removed", line: "- a", after: "- gone" })).toBe("- a\n- b\n");
	});
});
