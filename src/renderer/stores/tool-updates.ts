import { create } from "zustand";
import { translate } from "../lib/i18n";
import { mirrorState, type StateSource } from "./state-mirror";
import { toastError } from "./toast";

interface UpdateSource<State, Id> extends StateSource<State> {
	now(id?: Id): Promise<unknown>;
}

interface UpdateStore<State, Id> {
	state: State | null;
	load(): Promise<void>;
	/** One tool or extension row, or all eligible rows when the id is omitted. */
	updateNow(id?: Id): Promise<void>;
	reset(): void;
}

export function createToolUpdateStore<State, Id>(source: () => UpdateSource<State, Id>, failureTitle: string) {
	return create<UpdateStore<State, Id>>(set => ({
		state: null,
		...mirrorState(
			source,
			state => set({ state }),
			() => set({ state: null }),
		),
		updateNow: async id => {
			try {
				await source().now(id);
			} catch (error) {
				toastError({ title: translate(failureTitle), error });
			}
		},
	}));
}
