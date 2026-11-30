/**
 * Rows that arrived while the reader was away (row 117): where the "New" line goes, the last row they saw, and the count on Jump to latest.
 */
import type { Row } from "../chat-stream-utils";

/**
 * Where the "New" line goes when the person comes back to a session (Orca's unread divider): the key of the first
 * finalized row after the last one they had when they left (`seenKey`, saved with the transcript's view), or null when
 * nothing finalized arrived since, or that row is no longer in the transcript (a reload, a compaction, a page dropped).
 */
export function firstUnseenRowKey(
	rows: readonly Row[],
	rowKeys: readonly string[],
	seenKey: string | undefined,
): string | null {
	if (!seenKey) return null;
	const seen = rowKeys.indexOf(seenKey);
	if (seen < 0) return null;
	const next = rows[seen + 1];
	if (!next || next.kind === "streaming" || next.kind === "pending" || next.kind === "expander") return null;
	return rowKeys[seen + 1] ?? null;
}

/** The key of the transcript's last finalized row: what the person has seen when the transcript closes. */
export function lastFinalizedRowKey(rows: readonly Row[], rowKeys: readonly string[]): string | undefined {
	const index = rows.findLastIndex(
		row => row.kind !== "streaming" && row.kind !== "pending" && row.kind !== "expander",
	);
	return index < 0 ? undefined : rowKeys[index];
}

/**
 * Count finalized conversational rows that arrived after `sinceKey` while the reader was scrolled away from the tail.
 * Ignores live placeholders (`streaming`, `pending`), `expander`, and `todoSnapshot` rows so the unread pill counts
 * only substantive messages or work runs.
 */
export function countUnseenRowsSince(
	rows: readonly Row[],
	rowKeys: readonly string[],
	sinceKey: string | undefined,
): number {
	if (!sinceKey) return 0;
	const seenIndex = rowKeys.indexOf(sinceKey);
	if (seenIndex < 0) return 0;
	let count = 0;
	for (let index = seenIndex + 1; index < rows.length; index++) {
		const row = rows[index];
		if (
			!row ||
			row.kind === "streaming" ||
			row.kind === "pending" ||
			row.kind === "expander" ||
			row.kind === "todoSnapshot"
		) {
			continue;
		}
		count++;
	}
	return count;
}
