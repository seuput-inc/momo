export interface StateSource<State> {
	onState(apply: (state: State) => void): () => void;
	getState(): Promise<State>;
}

/** Subscribe before the first read. Each later load reads again, sharing the subscription until reset. */
export function mirrorState<State>(
	source: () => StateSource<State>,
	apply: (state: State) => void,
	clear: () => void,
	reading?: (loading: boolean) => void,
	failed?: (error: unknown) => void,
) {
	let stop: (() => void) | undefined;
	return {
		load: async () => {
			reading?.(true);
			try {
				stop ??= source().onState(apply);
				apply(await source().getState());
			} catch (error) {
				// Keep the last snapshot on IPC failure. The next open reads again.
				failed?.(error);
			} finally {
				reading?.(false);
			}
		},
		reset: () => {
			stop?.();
			stop = undefined;
			clear();
		},
	};
}

export function ensureSnapshot(store: { state: unknown; loading: boolean; load(): Promise<void> }): void {
	if (store.state === null && !store.loading) void store.load();
}
