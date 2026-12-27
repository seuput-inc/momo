/**
 * A computer's session list kept as one shared copy and sent on as what changed (main's `SessionListShare`): each
 * window, each paired computer and each of its windows holds the version it last got, applies the next change on it,
 * and asks for the whole list only when it holds no copy or missed a change. Used by main (both computers) and the
 * renderer's session-list feed, so the order and the rule for "the same row" are this one copy.
 */
import type { SessionInfo } from "./ipc-types";

export interface CatalogSources {
	stock: boolean;
	native: boolean;
	live: boolean;
}

export type CatalogRead = { sessions: SessionInfo[]; sources?: CatalogSources };

/** The whole list at one version (`epoch.n`: a new epoch each run, so a copy from another run never matches). */
export interface VersionedSessionList extends CatalogRead {
	version: string;
	sessions: SessionInfo[];
}

/** What changed from `base` to `version`: rows that are new or differ, and the paths no longer listed. */
export interface SessionListDelta {
	sources?: CatalogSources;
	base: string;
	version: string;
	set: SessionInfo[];
	remove: string[];
}

/**
 * Whether version `a` comes before `b` of the same run (`epoch.n`); versions of two runs are never compared. The one
 * rule for "this answer is behind what the copy holds": a copy that already applied `b` never takes a read at `a`
 * (`HostSessionList.#read`), and a change that names a later version than the read's makes the next ask read again.
 */
export function olderSessionListVersion(a: string, b: string): boolean {
	const [epochA, nA] = a.split(".");
	const [epochB, nB] = b.split(".");
	return epochA === epochB && Number(nA) < Number(nB);
}

const modified = (row: SessionInfo) => Date.parse(row.modified) || 0;

function compare(a: SessionInfo, b: SessionInfo, newer: number): number {
	return newer || (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
}

/** The order of every session list: the newest `modified` first, then by path, so a receiver rebuilds the same order. */
export function compareSessionRows(a: SessionInfo, b: SessionInfo): number {
	return compare(a, b, modified(b) - modified(a));
}

/** Every field equal (a row's fields are all strings, numbers, null or absent). */
export function sameSessionRow(a: SessionInfo, b: SessionInfo): boolean {
	const keys = Object.keys(a) as Array<keyof SessionInfo>;
	if (keys.length !== Object.keys(b).length) return false;
	return keys.every(key => a[key] === b[key]);
}

/** What turns `before` into `after` (both in {@link compareSessionRows} order); null when they list the same rows. */
export function diffSessionList(
	before: readonly SessionInfo[],
	after: readonly SessionInfo[],
): Pick<SessionListDelta, "set" | "remove"> | null {
	const old = new Map(before.map(row => [row.path, row]));
	const set: SessionInfo[] = [];
	for (const row of after) {
		const prior = old.get(row.path);
		old.delete(row.path);
		if (!prior || !sameSessionRow(prior, row)) set.push(row);
	}
	const remove = [...old.keys()];
	return set.length === 0 && remove.length === 0 ? null : { set, remove };
}

/** One feed's current immutable array and its path lookup. Only the feed advances this pair. */
export interface SessionRowIndex {
	rows: SessionInfo[];
	byPath: Map<string, SessionInfo>;
}

/** Check the host's order and path uniqueness once per full answer. Older hosts may supply neither. */
export function indexSessionRows(rows: SessionInfo[]): SessionRowIndex | null {
	const byPath = new Map<string, SessionInfo>();
	let previous = 0;
	for (let i = 0; i < rows.length; i++) {
		const row = rows[i];
		if (typeof row.path !== "string" || typeof row.modified !== "string" || byPath.has(row.path)) return null;
		const time = modified(row);
		if (i > 0 && compare(rows[i - 1], row, time - previous) > 0) return null;
		previous = time;
		byPath.set(row.path, row);
	}
	return { rows, byPath };
}

function insertionPoint(rows: readonly SessionInfo[], row: SessionInfo): number {
	let low = 0;
	let high = rows.length;
	while (low < high) {
		const mid = Math.floor((low + high) / 2);
		if (compareSessionRows(rows[mid], row) < 0) low = mid + 1;
		else high = mid;
	}
	return low;
}

/** Search both sides of each change in the old order, then copy the untouched ranges once. */
function merge(index: SessionRowIndex, delta: Pick<SessionListDelta, "set" | "remove">): SessionInfo[] {
	const { rows, byPath } = index;
	const changes = new Map<string, SessionInfo | null>();
	for (const path of delta.remove) changes.set(path, null);
	for (const row of delta.set) changes.set(row.path, row);
	const removed: number[] = [];
	const added: SessionInfo[] = [];
	for (const [path, row] of changes) {
		const old = byPath.get(path);
		if (old && row && sameSessionRow(old, row)) continue;
		if (old) removed.push(insertionPoint(rows, old));
		if (row) {
			added.push(row);
			byPath.set(path, row);
		} else byPath.delete(path);
	}
	if (!added.length && !removed.length) return rows;
	removed.sort((a, b) => a - b);
	added.sort(compareSessionRows);
	const next = new Array<SessionInfo>(byPath.size);
	let from = 0;
	let to = 0;
	let skip = 0;
	const keepUntil = (end: number) => {
		while (skip < removed.length && removed[skip] < end) {
			const cut = removed[skip++];
			while (from < cut) next[to++] = rows[from++];
			from++;
		}
		while (from < end) next[to++] = rows[from++];
	};
	for (const row of added) {
		keepUntil(insertionPoint(rows, row));
		next[to++] = row;
	}
	keepUntil(rows.length);
	index.rows = next;
	return next;
}

/** Advance an index only on its exact base. With an unknown base, keep the general deduplication and sort. */
export function applySessionListDelta(
	rows: readonly SessionInfo[],
	delta: Pick<SessionListDelta, "set" | "remove">,
	index?: SessionRowIndex | null,
): SessionInfo[] {
	if (index?.rows === rows && delta.set.every(row => typeof row.path === "string" && typeof row.modified === "string"))
		return merge(index, delta);
	const byPath = new Map(rows.map(row => [row.path, row]));
	for (const path of delta.remove) byPath.delete(path);
	for (const row of delta.set) byPath.set(row.path, row);
	return [...byPath.values()].sort(compareSessionRows);
}
