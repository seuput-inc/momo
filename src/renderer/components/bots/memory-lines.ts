/**
 * One memory upkeep's changes to MEMORY.md, line by line, and the Undo of each (Orca's memory History rows,
 * `shared/bots/bot-memory-history.ts`: each change's added and removed lines with its own Undo). The core keeps the
 * upkeep's history row (`memoryHistory`): the lines it took out, each with the line it followed, and the ones it put
 * in. No copy of MEMORY.md is kept.
 */
import type { BotMemoryRow } from "../../../shared/bots";

export interface MemoryLineChange {
	kind: "added" | "removed";
	line: string;
	/** A taken-out line's: the line it followed ("" when it was first). */
	after?: string;
}

/** The newest memory upkeep in a bot's history (newest first). */
export function lastTidy(history: readonly BotMemoryRow[]): BotMemoryRow | null {
	return history.find(row => row.by.kind === "tidy") ?? null;
}

/** The lines the upkeep took out of MEMORY.md and the ones it put in, in file order. */
export function rowLineChanges(row: BotMemoryRow): MemoryLineChange[] {
	return [
		...row.removed.map(
			(line, index): MemoryLineChange => ({ kind: "removed", line, after: row.anchors?.[index] ?? "" }),
		),
		...row.added.map((line): MemoryLineChange => ({ kind: "added", line })),
	];
}

/**
 * MEMORY.md with one change undone: a line taken out goes back after the line it followed when that is still there
 * (else first); a line put in comes out. Every other line stays as it is now.
 */
export function undoMemoryLine(current: string, change: MemoryLineChange): string {
	const rows = current.split("\n");
	if (change.kind === "added") {
		const at = rows.indexOf(change.line);
		return at < 0 ? current : [...rows.slice(0, at), ...rows.slice(at + 1)].join("\n");
	}
	if (rows.includes(change.line)) return current;
	const at = change.after ? rows.indexOf(change.after) : -1;
	return at >= 0
		? [...rows.slice(0, at + 1), change.line, ...rows.slice(at + 1)].join("\n")
		: [change.line, ...rows].join("\n");
}

/** MEMORY.md with the whole upkeep undone: what it put in comes out, what it took out goes back where it stood. */
export function undoMemoryRow(current: string, row: BotMemoryRow): string {
	return rowLineChanges(row)
		.toSorted((a, b) => (a.kind === b.kind ? 0 : a.kind === "added" ? -1 : 1))
		.reduce(undoMemoryLine, current);
}
