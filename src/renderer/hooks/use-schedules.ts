import { useMemo, useRef, useSyncExternalStore } from "react";
import type { SchedulesState } from "../../shared/schedules";

const EMPTY: SchedulesState = { paused: false, schedules: [], runs: [], nextRuns: {} };

type Feed = { read: () => SchedulesState; subscribe: (changed: () => void) => () => void };
const feeds = new Map<string | undefined, Feed>();
const emptyFeed: Feed = { read: () => EMPTY, subscribe: () => () => {} };

/** One schedules read and subscription per computer, shared by Activity, the board and the inbox badge. */
function schedulesFeed(device?: string): Feed {
	const known = feeds.get(device);
	if (known) return known;
	let state = EMPTY;
	const listeners = new Set<() => void>();
	let stop: (() => void) | undefined;
	const feed: Feed = {
		read: () => state,
		subscribe: changed => {
			listeners.add(changed);
			if (listeners.size === 1 && typeof window.omp?.schedules?.command === "function") {
				let pushed = false;
				const receive = (next: SchedulesState) => {
					state = next;
					for (const listener of listeners) listener();
				};
				const push = (next: SchedulesState) => {
					pushed = true;
					receive(next);
				};
				const unsubscribe = device
					? window.omp.schedules.onHostState((from, next) => {
							if (from === device) push(next);
						})
					: window.omp.schedules.onState(push);
				stop = () => {
					pushed = true;
					unsubscribe();
				};
				void window.omp.schedules
					.command({ action: "get" }, device)
					.then(next => {
						if (!pushed) receive(next);
					})
					.catch(() => {});
			}
			return () => {
				listeners.delete(changed);
				if (listeners.size === 0) {
					stop?.();
					state = EMPTY;
				}
			};
		},
	};
	feeds.set(device, feed);
	return feed;
}

export function useSchedulesOf(device: string | undefined, enabled = true): SchedulesState {
	const feed = useMemo(() => (enabled ? schedulesFeed(device) : emptyFeed), [device, enabled]);
	return useSyncExternalStore(feed.subscribe, feed.read);
}

/** The schedules of several paired hosts at once, by device id (`useSchedulesOf`'s feeds). */
export function useHostSchedules(devices: readonly string[]): ReadonlyMap<string, SchedulesState> {
	const key = JSON.stringify([...devices].sort());
	const kept = useRef<ReadonlyMap<string, SchedulesState>>(new Map());
	const joined = useMemo(() => {
		const ids = JSON.parse(key) as string[];
		return {
			subscribe: (changed: () => void) => {
				const stops = ids.map(id => schedulesFeed(id).subscribe(changed));
				return () => {
					for (const stop of stops) stop();
				};
			},
			read: () => {
				const now = ids.map(id => [id, schedulesFeed(id).read()] as const);
				if (kept.current.size !== now.length || now.some(([id, state]) => kept.current.get(id) !== state))
					kept.current = new Map(now);
				return kept.current;
			},
		};
	}, [key]);
	return useSyncExternalStore(joined.subscribe, joined.read);
}
