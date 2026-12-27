import { useSyncExternalStore } from "react";
import { loadChunk } from "../../lib/chunk-load";
import { loadDeferredChunk } from "../../lib/deferred-chunk";
import { webRuntime } from "../../web/runtime";

const idle = () => () => {};

/** Share one request between boot, intent and visible rows. Never suspend a live surface.
 * A cold view draws its own fallback until the module arrives, including across a lost link. */
export function viewChunk<T>(load: () => Promise<T>) {
	let loaded: T | undefined;
	let pending: Promise<T> | undefined;
	const listeners = new Set<() => void>();
	const current = () => loaded;
	function preload(): Promise<T> {
		pending ??= loadChunk(load).then(
			module => {
				loaded = module;
				for (const notify of listeners) notify();
				return module;
			},
			(error: unknown) => {
				pending = undefined;
				throw error;
			},
		);
		return pending;
	}

	let cancel: (() => void) | undefined;
	function subscribe(notify: () => void) {
		if (loaded) return idle();
		listeners.add(notify);
		if (listeners.size === 1) {
			const stop = loadDeferredChunk({ load: preload, start: "now", onLoaded: () => {} });
			const disconnect = webRuntime()?.onConnectionState(state => {
				if (state === "open") void preload().catch(() => {});
			});
			cancel = () => {
				stop();
				disconnect?.();
			};
		}
		return () => {
			listeners.delete(notify);
			if (!listeners.size) {
				cancel?.();
				cancel = undefined;
			}
		};
	}
	return { current, preload, subscribe };
}

/** Start listening only when this view is wanted. Close animations still have the loaded module. */
export function useViewChunk<T>(view: ReturnType<typeof viewChunk<T>>, wanted = true): T | undefined {
	return useSyncExternalStore(wanted && !view.current() ? view.subscribe : idle, view.current, view.current);
}
