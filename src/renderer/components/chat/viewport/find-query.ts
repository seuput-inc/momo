/**
 * What the transcript's Find bar searches for while it is open, per tab (Orca's `native-chat-find-query.ts`, MIT, see
 * THIRD_PARTY_NOTICES.txt): a row that keeps text out of view while folded (a long prompt) reads it to open on a
 * match, so the bar can show the match it steps to.
 */
import { useSyncExternalStore } from "react";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";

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

/** Whether this tab's open Find bar searches for something in `text` (case-insensitive, as the bar matches). */
export function useFindMatches(text: string): boolean {
	const tabId = useRuntimeTabId();
	const query = useSyncExternalStore(
		subscribe,
		() => tabFindQuery(tabId).trim(),
		() => "",
	);
	return query.length > 0 && text.toLocaleLowerCase().includes(query.toLocaleLowerCase());
}
