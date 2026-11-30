/**
 * What the transcript's Find bar searches for while it is open, per tab (Orca's `native-chat-find-query.ts`, MIT, see
 * THIRD_PARTY_NOTICES.txt): a row that keeps text out of view while folded (a long prompt) reads it to open on a
 * match, so the bar can show the match it steps to.
 */
import { useSyncExternalStore } from "react";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";

let current: { tabId: string | null; query: string } = { tabId: null, query: "" };
const listeners = new Set<() => void>();

export function setFindQuery(tabId: string | null, query: string): void {
	if (current.tabId === tabId && current.query === query) return;
	current = { tabId, query };
	for (const listener of listeners) listener();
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
		() => (current.tabId === tabId ? current.query.trim() : ""),
		() => "",
	);
	return query.length > 0 && text.toLocaleLowerCase().includes(query.toLocaleLowerCase());
}
