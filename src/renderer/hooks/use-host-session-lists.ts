import { useCallback, useEffect, useRef, useSyncExternalStore } from "react";
import type { SessionInfo } from "../../shared/ipc-types";
import { sessionListFeed } from "../stores/session-list";

const NO_ROWS: readonly SessionInfo[] = [];
const NO_LISTS: ReadonlyMap<string, readonly SessionInfo[]> = new Map();

/**
 * Each paired host's whole session list (`useSessionList("global", device)`), by device id, for the views that read a
 * host's bots outside its own section (a bot's working arc needs the host's openers, `botWorkRuns`). `online`: the
 * hosts whose lists are read now (held open while shown); an offline host keeps its last known rows.
 */
export function useHostSessionLists(
	devices: readonly string[],
	online: readonly string[],
): ReadonlyMap<string, readonly SessionInfo[]> {
	const key = devices.join("\n");
	const onlineKey = online.join("\n");
	useEffect(() => {
		const releases = onlineKey ? onlineKey.split("\n").map(device => sessionListFeed("global", device).retain()) : [];
		return () => {
			for (const release of releases) release();
		};
	}, [onlineKey]);
	const subscribe = useCallback(
		(changed: () => void) => {
			const unsubscribes = key
				? key.split("\n").map(device => sessionListFeed("global", device).store.subscribe(changed))
				: [];
			return () => {
				for (const unsubscribe of unsubscribes) unsubscribe();
			};
		},
		[key],
	);
	const last = useRef<ReadonlyMap<string, readonly SessionInfo[]>>(NO_LISTS);
	const snapshot = useCallback(() => {
		if (!key) return NO_LISTS;
		const next = new Map(
			key
				.split("\n")
				.map(device => [device, sessionListFeed("global", device).store.getState().sessions ?? NO_ROWS]),
		);
		const held = last.current;
		if (held.size === next.size && [...next].every(([device, rows]) => held.get(device) === rows)) return held;
		last.current = next;
		return next;
	}, [key]);
	return useSyncExternalStore(subscribe, snapshot);
}
