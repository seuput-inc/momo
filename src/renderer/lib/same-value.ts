/**
 * Structural equality over JSON-shaped values (primitives, arrays, plain objects), for keeping the previous object
 * when a rebuilt one says the same: a wire row merged again (`stores/subagents.ts`), a tab a status push projected
 * again (`stores/tabs.ts`). A key holding `undefined` equals a missing key: a merge spells out every optional field,
 * while frames and fetches omit absent ones.
 */
export function sameValue(a: unknown, b: unknown): boolean {
	if (a === b) return true;
	if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
	if (Array.isArray(a)) {
		if (!Array.isArray(b) || a.length !== b.length) return false;
		return a.every((item, index) => sameValue(item, b[index]));
	}
	if (Array.isArray(b)) return false;
	const left = a as Record<string, unknown>;
	const right = b as Record<string, unknown>;
	for (const key of Object.keys(left)) if (!sameValue(left[key], right[key])) return false;
	for (const key of Object.keys(right)) if (!(key in left) && right[key] !== undefined) return false;
	return true;
}

/**
 * `record` with `entries` laid over it, or `record` itself when every entry already holds what it says: a store merging
 * an answer keeps its object (and notifies nobody) when nothing changed.
 */
export function withChanged<T>(
	record: Readonly<Record<string, T>>,
	entries: Iterable<readonly [string, T]>,
): Readonly<Record<string, T>> {
	let next: Record<string, T> | undefined;
	for (const [key, value] of entries) {
		if (sameValue(record[key], value)) continue;
		next ??= { ...record };
		next[key] = value;
	}
	return next ?? record;
}
