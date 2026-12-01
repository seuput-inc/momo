import { describe, expect, it } from "vitest";
import type { BotMemoryRow } from "../../../shared/bots";
import {
	lastTidy,
	legacyLineChanges,
	legacyRun,
	legacyTidy,
	rowLineChanges,
	undoMemoryLine,
	undoMemoryRow,
	withUndone,
} from "./memory-lines";

const before = "# Memory\n- likes tea\n- repo is o/r\n- standup at 9\n";
const after = "# Memory\n- likes tea\n";
const row: BotMemoryRow = {
	at: 1,
	by: { kind: "tidy", stamp: "2026-12-01-030000" },
	removed: ["- repo is o/r", "- standup at 9"],
	anchors: ["- likes tea", "- repo is o/r"],
	added: [],
	notes: ["Archived: - repo is o/r", "Archived: - standup at 9"],
};

describe("a tidy-up's history row", () => {
	it("is the newest tidy row, read with the rows after it", () => {
		const owner: BotMemoryRow = { ...row, by: { kind: "owner" } };
		expect(lastTidy([owner, row])).toEqual({ row, later: [owner] });
		expect(lastTidy([{ ...row, by: { kind: "chat" } }])).toBeNull();
		expect(rowLineChanges(row)[0]).toEqual({ kind: "removed", line: "- repo is o/r", after: "- likes tea" });
	});

	it("undone whole puts MEMORY.md back as it was, from the row alone", () => {
		expect(undoMemoryRow(after, row)).toBe(before);
	});

	it("puts back as many copies of a repeated line as it took out, and none a later change already put back", () => {
		const merged: BotMemoryRow = { ...row, removed: ["- tea", "- tea"], anchors: ["- a", "- a"], added: [] };
		expect(undoMemoryRow("- a\n- tea\n", merged)).toBe("- a\n- tea\n- tea\n- tea\n");
		const restored: BotMemoryRow = { at: 2, by: { kind: "owner" }, removed: [], added: ["- tea"] };
		expect(undoMemoryRow("- a\n- tea\n- tea\n", merged, [restored])).toBe("- a\n- tea\n- tea\n- tea\n");
		expect(undoMemoryRow("- a\n- tea\n- tea\n- tea\n", merged, [restored, restored])).toBe(
			"- a\n- tea\n- tea\n- tea\n",
		);
	});

	it("does not undo a change a later edit moved past (old → new, then the owner wrote latest)", () => {
		const replaced: BotMemoryRow = {
			at: 1,
			by: { kind: "tidy" },
			removed: ["- old"],
			anchors: [""],
			added: ["- new"],
		};
		const owner: BotMemoryRow = { at: 2, by: { kind: "owner" }, removed: ["- new"], added: ["- latest"] };
		expect(undoMemoryRow("- latest\n", replaced, [owner])).toBe("- latest\n");
		expect(undoMemoryRow("- new\n", replaced, [])).toBe("- old\n");
	});
});

describe("undoMemoryLine", () => {
	it("puts a taken-out line back under the line it followed and leaves the rest as it is now", () => {
		expect(undoMemoryLine(after, { kind: "removed", line: "- repo is o/r", after: "- likes tea" }, row)).toBe(
			"# Memory\n- likes tea\n- repo is o/r\n",
		);
	});

	it("takes out a line the upkeep put in, once", () => {
		expect(undoMemoryLine("- a\n- b\n", { kind: "added", line: "- b" })).toBe("- a\n");
	});

	it("puts a line back first when the line it followed is gone", () => {
		expect(undoMemoryLine("- b\n", { kind: "removed", line: "- a", after: "- gone" })).toBe("- a\n- b\n");
	});
});

describe("an upkeep an older version recorded as files", () => {
	it("is found by its change list and read against its copy", () => {
		expect(legacyTidy(["2026-11-26-0300.md", "2026-11-26-0300.changes.md"])).toEqual({
			stamp: "2026-11-26-0300",
			copy: "2026-11-26-0300.md",
			changes: "2026-11-26-0300.changes.md",
		});
		expect(legacyTidy(["notes.md"])).toBeNull();
		expect(legacyLineChanges(before, after)).toEqual([
			{ kind: "removed", line: "- repo is o/r", after: "- likes tea" },
			{ kind: "removed", line: "- standup at 9", after: "- repo is o/r" },
		]);
	});
});

describe("Undo in one review (re-review B5)", () => {
	it("counts an Undo it just wrote, so a line is never put back twice", () => {
		const [repo] = rowLineChanges(row);
		if (!repo) throw new Error("no change");
		const one = undoMemoryLine(after, repo, row, []);
		expect(one).toBe("# Memory\n- likes tea\n- repo is o/r\n");
		const later = withUndone([], after, one);
		// The same line's Undo again, then the whole Undo: each line is back once.
		expect(undoMemoryLine(one, repo, row, later)).toBe(one);
		expect(undoMemoryRow(one, row, later)).toBe(before);
		expect(undoMemoryRow(before, row, withUndone(later, one, before))).toBe(before);
	});
});

describe("an older version's upkeep after an upgrade (re-review B4)", () => {
	it("is shown but cannot be undone: its copy against MEMORY.md now cannot tell the upkeep from the owner's later lines", () => {
		const run = legacyRun("- a\n- old\n", "- a\n- the owner's new line\n", "- Archived: - old\n");
		expect(run.lines).toEqual(["- Archived: - old"]);
		expect(run.changes).toContainEqual({ kind: "added", line: "- the owner's new line" });
		expect(run.undoable).toBe(false);
	});
});
