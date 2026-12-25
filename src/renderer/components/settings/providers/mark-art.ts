/**
 * The paths of a provider's symbol. Those of `FIRST_MARKS` are here at once; the rest come with `more-marks.ts`, asked
 * for in the first idle moment and by the first of them drawn, so a mark is rarely waited for.
 */
import { useSyncExternalStore } from "react";
import { loadChunk } from "../../../lib/chunk-load";
import { whenIdle } from "../../../lib/idle";
import { FIRST_MARKS, type MarkArt, type MarkId, parseMark } from "./provider-marks";

let sources: Partial<Record<MarkId, string>> = FIRST_MARKS;
let loading: Promise<void> | undefined;
const parsed = new Map<MarkId, MarkArt>();
const listeners = new Set<() => void>();

/** Loads the marks the first screen left out, once; a failed load is asked for again by the next mark drawn. */
export function loadMoreMarks(): Promise<void> {
	loading ??= loadChunk(() => import("./more-marks")).then(
		({ MORE_MARKS }) => {
			sources = { ...FIRST_MARKS, ...MORE_MARKS };
			for (const listener of listeners) listener();
		},
		(error: unknown) => {
			loading = undefined;
			throw error;
		},
	);
	return loading;
}

/** The symbol of `mark`; undefined while its chunk is on its way. */
export function markArt(mark: MarkId): MarkArt | undefined {
	const known = parsed.get(mark);
	if (known) return known;
	const source = sources[mark];
	if (source === undefined) return undefined;
	const art = parseMark(source);
	parsed.set(mark, art);
	return art;
}

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

/** `markArt`, drawn again once it is here. */
export function useMarkArt(mark: MarkId | null): MarkArt | undefined {
	const read = () => (mark === null ? undefined : markArt(mark));
	return useSyncExternalStore(
		listener => {
			if (mark !== null && !markArt(mark)) void loadMoreMarks().catch(() => {});
			return subscribe(listener);
		},
		read,
		read,
	);
}

if (typeof window !== "undefined") whenIdle(() => void loadMoreMarks().catch(() => {}), 2000);
