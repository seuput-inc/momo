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
	let lastRead = 0;
	let pushes = 0;
	return {
		load: async () => {
			const read = ++lastRead;
			const before = pushes;
			reading?.(true);
			try {
				stop ??= source().onState(state => {
					pushes++;
					apply(state);
				});
				const snapshot = await source().getState();
				if (read === lastRead && before === pushes) apply(snapshot);
			} catch (error) {
				// Keep the last snapshot on IPC failure. The next open reads again.
				if (read === lastRead && before === pushes) failed?.(error);
			} finally {
				if (read === lastRead) reading?.(false);
			}
		},
		reset: () => {
			lastRead++;
			stop?.();
			stop = undefined;
			clear();
		},
	};
}

export function ensureSnapshot(store: { state: unknown; loading: boolean; load(): Promise<void> }): void {
	if (store.state === null && !store.loading) void store.load();
}
