import type * as AccountOps from "./account-ops";

/** A core restart resets both registries' revisions. Each account or orchestration store (including
 * a paired host's) owns its own subscription, revision history and restart epoch. */
interface RegistryRevision {
	revision: number;
	coreInstanceId?: string | null;
}

export interface RegistryState {
	revision: number;
	coreInstanceId: string | null;
	loaded: boolean;
	loading: boolean;
	error: string | null;
}

export const initialRegistry: RegistryState = {
	revision: 0,
	coreInstanceId: null,
	loaded: false,
	loading: false,
	error: null,
};

type Subscribe<Snapshot> = (apply: (snapshot: Snapshot) => void) => () => void;

export function createRegistrySync<
	Snapshot extends RegistryRevision,
	State extends RegistryState & { applySnapshot(snapshot: Snapshot): void },
	Api extends { onChanged?: Subscribe<Snapshot> },
	Value,
>(
	getApi: () => Api | undefined,
	get: () => State,
	set: (patch: Partial<RegistryState>) => void,
	read: (api: Api, revalidate: boolean) => Promise<Snapshot>,
	select: (state: State) => Value,
) {
	let bound: Subscribe<Snapshot> | undefined;
	let unsubscribe: (() => void) | undefined;
	const retired = new Set<string>();
	let epoch = 0;
	let readId = 0;
	const isRetiredCoreInstance = (id: string | null | undefined) => Boolean(id && retired.has(id));

	function ensureSync() {
		const subscribe = getApi()?.onChanged;
		if (!subscribe || (bound === subscribe && unsubscribe)) return;
		unsubscribe?.();
		bound = subscribe;
		unsubscribe = subscribe(snapshot => get().applySnapshot(snapshot));
	}

	return {
		ensureSync,
		isRetiredCoreInstance,
		getCoreInstanceEpoch: () => epoch,
		accept(state: State, snapshot: Snapshot): RegistryState | null {
			// R9 P2-12: a delayed snapshot cannot revive a superseded core, even with a higher revision.
			const next = snapshot.coreInstanceId ?? state.coreInstanceId;
			if (isRetiredCoreInstance(snapshot.coreInstanceId)) return null;
			// R8 P2-13: only a genuine restart can reset the monotonic revision floor.
			if (next && state.coreInstanceId && next !== state.coreInstanceId) {
				retired.add(state.coreInstanceId);
				epoch++;
			} else if (state.loaded && snapshot.revision < state.revision) return null;
			return { revision: snapshot.revision, coreInstanceId: next, loaded: true, loading: false, error: null };
		},
		async load(force = false, revalidate = false): Promise<Value> {
			const api = getApi();
			if (!api) {
				set({ loading: false });
				return select(get());
			}
			ensureSync();
			const start = get();
			if (start.loaded && !force && !start.error) return select(start);
			const startedAt = epoch;
			const request = ++readId;
			set({ loading: true, error: null });
			try {
				const result = await read(api, revalidate);
				const current = get();
				const id = result.coreInstanceId;
				const restarted = id && current.coreInstanceId && id !== current.coreInstanceId;
				const sameInstance = !id || !start.coreInstanceId || id === start.coreInstanceId;
				const previousCore =
					isRetiredCoreInstance(id) || (epoch !== startedAt && (!id || id !== current.coreInstanceId));
				const outdated =
					(current.loaded && result.revision < current.revision) ||
					(sameInstance && current.revision > start.revision && result.revision <= start.revision);
				if (previousCore || (!restarted && outdated)) {
					set({ loading: false });
					return select(current);
				}
				get().applySnapshot(result);
			} catch (cause) {
				// Only a snapshot establishes loaded. A failed refresh keeps the last good revision,
				// and a late failure cannot invalidate a newer read or a pushed snapshot.
				if (request === readId && get().loading)
					set({ loading: false, error: cause instanceof Error ? cause.message : String(cause) });
			}
			return select(get());
		},
		reset() {
			unsubscribe?.();
			unsubscribe = undefined;
			bound = undefined;
			retired.clear();
			epoch = 0;
			readId++;
		},
	};
}

/** Settings can register its already loaded actions. Calls from the first screen load them on demand. */
export function accountOpsLoader() {
	let loaded: typeof AccountOps | undefined;
	return {
		register: (ops: typeof AccountOps) => {
			loaded = ops;
		},
		run: <T>(action: (ops: typeof AccountOps) => Promise<T>) =>
			loaded
				? action(loaded)
				: import("./account-ops").then(ops => {
						loaded = ops;
						return action(ops);
					}),
	};
}
