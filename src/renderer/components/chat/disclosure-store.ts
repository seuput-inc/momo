/**
 * A transcript row's open state kept outside the row, adapted from Orca's `native-chat-disclosure-store.ts` (MIT, see
 * THIRD_PARTY_NOTICES.txt): the virtual list unmounts rows a reader scrolls past and remounts them, and a reasoning or
 * tool row the reader opened must come back open. Keys are per tab (the session runtime's tab) and the store keeps
 * the newest 512 choices, as Orca bounds it.
 *
 * Momo's change: a choice belongs to the `generation` it was made under. A Settings change of the reasoning display
 * (`thinkingExpanded`) or a ⌃O expand/collapse-all starts a new generation, and the rows then follow it again until
 * the reader toggles one, as they did before the store existed.
 */
import { useCallback, useState, useSyncExternalStore } from "react";
import { useRuntimeTabId } from "../../stores/session-runtime-context";

export const MAX_DISCLOSURES = 512;

type Choice = { open: boolean; generation: unknown };

const choices = new Map<string, Choice>();
const listeners = new Set<() => void>();

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

function choose(key: string, open: boolean, generation: unknown): void {
	choices.delete(key);
	choices.set(key, { open, generation });
	if (choices.size > MAX_DISCLOSURES) {
		const oldest = choices.keys().next().value;
		if (oldest !== undefined && oldest !== key) choices.delete(oldest);
	}
	for (const listener of listeners) listener();
}

/** For tests: forget every choice. */
export function resetDisclosures(): void {
	choices.clear();
	for (const listener of listeners) listener();
}

export interface Disclosure {
	open: boolean;
	/** A reader's choice: remembered past this row's lifetime when keyed. */
	setOpen: (next: boolean) => void;
}

/**
 * `key` names the row in its tab (a tool call's id, a reasoning block's message and place); without one the state
 * is the row's own. `initialOpen` is what the row shows before the reader chooses; `generation` is what that default
 * follows (see the header), compared with `Object.is`.
 */
export function useDisclosure(
	key: string | undefined,
	initialOpen: boolean,
	generation: unknown = initialOpen,
): Disclosure {
	const tabId = useRuntimeTabId();
	const storeKey = key === undefined ? undefined : `${tabId ?? ""}\u0000${key}`;
	const stored = useSyncExternalStore(
		subscribe,
		() => (storeKey === undefined ? undefined : choices.get(storeKey)),
		() => undefined,
	);
	const [local, setLocal] = useState({ key, generation, open: initialOpen });
	const localOpen = local.key === key && Object.is(local.generation, generation) ? local.open : initialOpen;
	const open = stored && Object.is(stored.generation, generation) ? stored.open : localOpen;
	const setOpen = useCallback(
		(next: boolean) => {
			setLocal({ key, generation, open: next });
			if (storeKey !== undefined) choose(storeKey, next, generation);
		},
		[generation, key, storeKey],
	);
	return { open, setOpen };
}
