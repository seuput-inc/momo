/**
 * One memory upkeep's changes to MEMORY.md, line by line, and the Undo of each (Orca's memory History rows,
 * `shared/bots/bot-memory-history.ts`: each change's added and removed lines with its own Undo). The core keeps the
 * upkeep's history row (`memoryHistory`): the lines it took out, each with the line it followed, and the ones it put
 * in. No copy of MEMORY.md is kept. An upkeep an older version ran left a copy and a change list in
 * `memory/history/`; those are still read (`legacyTidy`).
 */
import type { BotMemoryRow } from "../../../shared/bots";

export interface MemoryLineChange {
	kind: "added" | "removed";
	line: string;
	/** A taken-out line's: the line it followed ("" when it was first). */
	after?: string;
}

/** The newest memory upkeep in a bot's history (newest first) and the rows after it. */
export function lastTidy(history: readonly BotMemoryRow[]): { row: BotMemoryRow; later: BotMemoryRow[] } | null {
	const at = history.findIndex(row => row.by.kind === "tidy");
	return at < 0 ? null : { row: history[at] as BotMemoryRow, later: history.slice(0, at) };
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

const count = (lines: readonly string[], line: string): number => lines.filter(row => row === line).length;

/**
 * Whether a later change already moved past this one (Orca's later-row check): a line this row put in was taken out
 * again since, so putting its old lines back would undo the owner's own later edit too.
 */
export function superseded(row: BotMemoryRow, later: readonly BotMemoryRow[]): boolean {
	return row.added.some(line => later.some(next => next.removed.includes(line)));
}

/**
 * MEMORY.md with one change undone: a line taken out goes back after the line it followed when that is still there
 * (else first), as many times as the row took it out less the times a later change put it back already; a line put in
 * comes out once. Every other line stays as it is now.
 */
export function undoMemoryLine(
	current: string,
	change: MemoryLineChange,
	row?: BotMemoryRow,
	later: readonly BotMemoryRow[] = [],
): string {
	const rows = current.split("\n");
	if (change.kind === "added") {
		const at = rows.indexOf(change.line);
		return at < 0 ? current : [...rows.slice(0, at), ...rows.slice(at + 1)].join("\n");
	}
	if (row && superseded(row, later)) return current;
	const taken = row ? count(row.removed, change.line) : 1;
	const back = later.reduce((sum, next) => sum + count(next.added, change.line), 0);
	// Without its row, the line is put back only when it is not there at all.
	const owed = row ? taken - back : rows.includes(change.line) ? 0 : 1;
	let out = rows;
	for (let index = 0; index < owed; index += 1) {
		const at = change.after ? out.indexOf(change.after) : -1;
		out = at >= 0 ? [...out.slice(0, at + 1), change.line, ...out.slice(at + 1)] : [change.line, ...out];
	}
	return out.join("\n");
}

/** MEMORY.md with the whole upkeep undone: what it put in comes out, what it took out goes back where it stood. */
export function undoMemoryRow(current: string, row: BotMemoryRow, later: readonly BotMemoryRow[] = []): string {
	if (superseded(row, later)) return current;
	const done = new Set<string>();
	let text = current;
	for (const change of rowLineChanges(row).toSorted((a, b) => (a.kind === b.kind ? 0 : a.kind === "added" ? -1 : 1))) {
		// A line the row took out several times is put back as many times, once.
		if (change.kind === "removed") {
			if (done.has(change.line)) continue;
			done.add(change.line);
		}
		text = undoMemoryLine(text, change, row, later);
	}
	return text;
}

/**
 * `later` with what an Undo just wrote (MEMORY.md `before` → `after`) as one more later row, the owner's, so the next
 * Undo of the same review counts the lines it already put back or took out (each line comes back once).
 */
export function withUndone(later: readonly BotMemoryRow[], before: string, after: string): BotMemoryRow[] {
	const was = before.split("\n");
	const now = after.split("\n");
	const more = (from: string[], than: string[]): string[] => {
		const left = [...than];
		return from.filter(line => {
			const at = left.indexOf(line);
			if (at < 0) return true;
			left.splice(at, 1);
			return false;
		});
	};
	return [...later, { at: 0, by: { kind: "owner" }, added: more(now, was), removed: more(was, now) }];
}

// ---- an upkeep an older version ran: its copy of MEMORY.md and its change list in memory/history/ ----

/**
 * What the review shows of such an upkeep: its change list and its copy against MEMORY.md now. That difference holds
 * the owner's edits since as well as the upkeep's, and nothing tells them apart, so it is shown and never undone.
 */
export function legacyRun(
	copy: string,
	current: string,
	changeList: string,
): { lines: string[]; changes: MemoryLineChange[]; undoable: false } {
	return {
		lines: changeList
			.split("\n")
			.map(line => line.trim())
			.filter(Boolean),
		changes: legacyLineChanges(copy, current),
		undoable: false,
	};
}

/** The newest such upkeep in `history` (the `.md` files of `memory/history/`): its copy and its change list. */
export function legacyTidy(history: readonly string[]): { stamp: string; copy: string; changes: string } | null {
	const changes = history
		.filter(name => name.endsWith(".changes.md"))
		.toSorted()
		.at(-1);
	if (!changes) return null;
	const stamp = changes.slice(0, -".changes.md".length);
	return { stamp, copy: `${stamp}.md`, changes };
}

const lines = (text: string): string[] => text.split("\n").filter(line => line.trim() !== "");

/** What such an upkeep took out and put in: its copy against MEMORY.md now. */
export function legacyLineChanges(before: string, after: string): MemoryLineChange[] {
	const old = new Set(lines(before));
	const now = new Set(lines(after));
	const anchor = (line: string): string => {
		const copy = before.split("\n");
		const from = copy.indexOf(line);
		for (let index = from - 1; index >= 0; index -= 1) {
			const above = copy[index];
			if (above !== undefined && above.trim() !== "") return above;
		}
		return "";
	};
	return [
		...lines(before)
			.filter(line => !now.has(line))
			.map((line): MemoryLineChange => ({ kind: "removed", line, after: anchor(line) })),
		...lines(after)
			.filter(line => !old.has(line))
			.map((line): MemoryLineChange => ({ kind: "added", line })),
	];
}
