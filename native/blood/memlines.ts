import {
	lastTidy,
	rowLineChanges,
	superseded,
	undoMemoryLine,
	undoMemoryRow,
} from "../../src/renderer/components/bots/memory-lines";
import type { BotMemoryRow } from "../../src/shared/bots";
import type { Compare } from "./verify";

export function verifyMemlines(compare: Compare) {
	const kinds: BotMemoryRow["by"]["kind"][] = ["owner", "chat", "tidy", "guard", "outside"];
	const histories = Array.from({ length: 5 }, (_, n) =>
		Array.from({ length: 5 ** n }, (_, seed) =>
			Array.from({ length: n }, (_, i) => kinds[Math.floor(seed / 5 ** i) % 5]),
		),
	).flat();
	compare("memory_tidy", histories, history => {
		const result = lastTidy(history.map((kind, at) => ({ by: { kind }, at, added: [], removed: [] })));
		return result && { row: result.row.at, later: result.later.map(row => row.at) };
	});
	const sets = [[], ["a"], ["b"], [""], ["a", "a"], ["a", "b"], ["한글🚀", "a"], ["b", "a", "b"]];
	const rows: BotMemoryRow[] = sets.flatMap(removed =>
		sets.flatMap(added =>
			[undefined, [], ["x"], ["", "a", "b"], ["x", "y", "z"]].map(anchors => ({
				at: 1,
				by: { kind: "tidy" as const },
				added,
				removed,
				anchors,
			})),
		),
	);
	compare("memory_changes", rows, row =>
		rowLineChanges(row).map(change => ({ ...change, after: change.after ?? null })),
	);
	const follow = (added: string[], removed: string[]): BotMemoryRow => ({
		by: { kind: "owner" },
		at: 2,
		added,
		removed,
	});
	const laterRows = [
		[],
		...sets.map(lines => [follow(lines, [])]),
		...sets.map(lines => [follow([], lines)]),
		[follow(["a"], []), follow(["a"], ["b"])],
		[follow(["b"], ["a"]), follow(["a"], [])],
	];
	compare(
		"memory_superseded",
		sets.flatMap(added => laterRows.map(later => ({ row: follow(added, []), later }))),
		({ row, later }) => superseded(row, later),
	);
	const texts = ["", "a", "a\nb\na", "x\ny\n", "x\nx\nb", "\na\n", "한글🚀\r\na", "x\n한글🚀\nb\n"];
	const edits = [
		follow(["b"], ["a", "a"]),
		follow(["a"], ["b", "a"]),
		follow([""], ["한글🚀", ""]),
		follow(["a", "b"], ["a", "a", "b"]),
	];
	const single = [undefined, ...edits].flatMap(row =>
		rowLineChanges(row ?? follow(["a", ""], ["a", "b", "한글🚀"])).flatMap(change =>
			texts.flatMap(current =>
				laterRows.map(later => ({
					current,
					row,
					later,
					change: { ...change, after: change.kind === "removed" ? "x" : undefined },
				})),
			),
		),
	);
	compare("memory_line", single, ({ current, change, row, later }) => undoMemoryLine(current, change, row, later));
	const batches = rows.flatMap((row, i) =>
		texts.map((current, j) => ({ current, row, later: laterRows[(i + j) % laterRows.length] })),
	);
	const chained = { ...follow(["new"], ["a", "b", "a"]), anchors: ["x", "a", "y"] };
	for (const later of laterRows)
		for (const current of ["x\ny\nnew\n", "new\nx\nnew", "x\ny\n"]) batches.push({ current, row: chained, later });
	compare("memory_row", batches, ({ current, row, later }) => undoMemoryRow(current, row, later));
}
