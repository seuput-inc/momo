/**
 * What the transcript's Find bar searches for while it is open, per tab (Orca's `native-chat-find-query.ts`, MIT, see
 * THIRD_PARTY_NOTICES.txt): a row that keeps text out of view while folded (a long prompt) reads it to open on a
 * match, so the bar can show the match it steps to.
 */
import { type RefObject, useLayoutEffect, useState, useSyncExternalStore } from "react";
import { onSessionRuntimeReleased, useRuntimeTabId } from "../../../stores/session-runtime-context";
import { countIn } from "./find-text";

/** Each tab's query: a split window can have a Find bar open in every pane. */
const queries = new Map<string | null, string>();
const listeners = new Set<() => void>();

export function setFindQuery(tabId: string | null, query: string): void {
	if ((queries.get(tabId) ?? "") === query) return;
	if (query) queries.set(tabId, query);
	else queries.delete(tabId);
	for (const listener of listeners) listener();
}

/** What `tabId`'s open Find bar searches for, "" when none. */
export function tabFindQuery(tabId: string | null): string {
	return queries.get(tabId) ?? "";
}

onSessionRuntimeReleased(tabId => setFindQuery(tabId, ""));

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

/**
 * Whether this tab's open Find bar finds its query in the prompt drawn under `root`: read from the drawn text and
 * compared exactly as the bar counts (find-text.ts, find-match.ts), so the prompt opens exactly on a match. `text`
 * changes with what is drawn.
 */
export function useFindMatches(root: RefObject<HTMLElement | null>, text: string): boolean {
	const tabId = useRuntimeTabId();
	const query = useSyncExternalStore(
		subscribe,
		() => tabFindQuery(tabId),
		() => "",
	);
	const [found, setFound] = useState(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `text` stands for what is drawn under `root`
	useLayoutEffect(() => {
		const element = root.current;
		let next = false;
		if (element && query.trim()) {
			// This runs in the row, outside the bar's error boundary: a failure leaves the prompt folded, never takes the
			// transcript down.
			try {
				next = countIn(element, query) > 0;
			} catch (error) {
				console.warn("[find] matching a folded prompt failed", error);
			}
		}
		setFound(next);
	}, [query, root, text]);
	return found;
}
