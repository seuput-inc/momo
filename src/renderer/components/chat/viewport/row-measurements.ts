/**
 * What the transcript's virtualizer knows of its rows' heights, kept so the reader's place survives the virtualizer
 * starting over (Orca's `use-native-chat-retired-measurements.ts` and the reading position's return; MIT, see
 * THIRD_PARTY_NOTICES.txt).
 *
 * - A row's first estimate holds until the row is measured. The virtualizer lays every row out again when the count
 *   changes, and an estimate that had moved since (a phone's guess learns from what rows measured) moved every row
 *   below it: a reply that arrived pulled the reader's row up by a pixel for each unmeasured row above it.
 * - A remount starts from every row's size as the last layout had it, laid end to end. TanStack reads
 *   `initialMeasurementsCache` as the list from the first row on, so the measured rows alone (`takeSnapshot`) put
 *   every row after the first gap in the wrong place, and a long transcript reopened far from where it was left.
 */
import type { VirtualItem } from "@tanstack/react-virtual";

/** Estimates by row key, each kept from its first use. */
export class FrozenEstimates {
	readonly #sizes = new Map<string, number>();

	get(key: string, guess: () => number): number {
		let size = this.#sizes.get(key);
		if (size === undefined) {
			size = guess();
			this.#sizes.set(key, size);
		}
		return size;
	}

	/** Takes the sizes a remount laid its rows out with, so the rows keep them until they are measured. */
	seed(items: readonly VirtualItem[]): void {
		for (const item of items) this.#sizes.set(String(item.key), item.size);
	}
}

/** Every row as the virtualizer laid it out, measured or estimated: what the next mount of this transcript starts from. */
export function layoutSnapshot(items: ArrayLike<VirtualItem>): VirtualItem[] {
	const snapshot: VirtualItem[] = [];
	for (let i = 0; i < items.length; i++) {
		const item = items[i];
		if (item)
			snapshot.push({
				index: item.index,
				key: item.key,
				start: item.start,
				end: item.end,
				size: item.size,
				lane: 0,
			});
	}
	return snapshot;
}

/**
 * The measurements a remount starts from: every current row in order, at the size the saved layout had for its key,
 * else its estimate, laid end to end from `paddingStart`.
 */
export function restoredMeasurements(
	saved: readonly VirtualItem[],
	keys: readonly string[],
	estimate: (index: number) => number,
	paddingStart = 0,
): VirtualItem[] {
	const sizes = new Map(saved.map(item => [String(item.key), item.size]));
	let start = paddingStart;
	return keys.map((key, index) => {
		const size = sizes.get(key) ?? estimate(index);
		const item = { index, key, start, end: start + size, size, lane: 0 };
		start += size;
		return item;
	});
}
