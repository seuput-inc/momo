/**
 * omp's automatic update (src/shared/omp-update.ts), mirrored from main:
 * `load()` reads it once and follows every push. The renderer only shows it
 * and may ask for "Update now"; main decides when and what to install.
 */

import { create } from "zustand";
import type { OmpUpdateState } from "../../shared/omp-update";
import { translate } from "../lib/i18n";
import { ensureSnapshot, mirrorState } from "./state-mirror";
import { toastError } from "./toast";

interface OmpUpdateStore {
	state: OmpUpdateState | null;
	loading: boolean;
	load: () => Promise<void>;
	/** `load()` unless a state is already here or a read is in flight. */
	ensureLoaded: () => void;
	updateNow: () => Promise<void>;
	reset: () => void;
}

export const useOmpUpdateStore = create<OmpUpdateStore>()((set, get) => ({
	state: null,
	loading: false,
	// The row stays on its checking text after a failed first read.
	...mirrorState(
		() => window.omp.ompUpdate,
		state => set({ state }),
		() => set({ state: null, loading: false }),
		loading => set({ loading }),
	),
	ensureLoaded: () => ensureSnapshot(get()),
	updateNow: async () => {
		try {
			await window.omp.ompUpdate.now();
		} catch (error) {
			toastError({ title: translate("ompUpdate.nowFailed"), error });
		}
	},
}));
