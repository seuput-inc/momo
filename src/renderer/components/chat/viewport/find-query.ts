/**
 * What the transcript's Find bar searches for while it is open, per tab (Orca's `native-chat-find-query.ts`, MIT, see
 * THIRD_PARTY_NOTICES.txt): a row that keeps text out of view while folded (a long prompt) reads it to open on a
 * match, so the bar can show the match it steps to.
 */
import { useMemo, useSyncExternalStore } from "react";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { findableText, findMatches } from "./find-match";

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

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

/** Whether this tab's open Find bar finds its query in `text`, as the bar counts matches. */
export function useFindMatches(text: string): boolean {
	const tabId = useRuntimeTabId();
	const query = useSyncExternalStore(
		subscribe,
		() => tabFindQuery(tabId),
		() => "",
	);
	// The same words and the same matching as the bar's count (find-match.ts), so the prompt opens exactly on a match.
	return useMemo(() => {
		if (!query.trim()) return false;
		// This runs in the row's render, outside the bar's error boundary: a failure leaves the prompt folded, never
		// takes the transcript down.
		try {
			return findMatches(findableText(text), query).length > 0;
		} catch (error) {
			console.warn("[find] matching a folded prompt failed", error);
			return false;
		}
	}, [text, query]);
}
