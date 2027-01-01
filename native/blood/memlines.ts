import { lastTidy, rowLineChanges, superseded } from "../../src/renderer/components/bots/memory-lines";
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
}
