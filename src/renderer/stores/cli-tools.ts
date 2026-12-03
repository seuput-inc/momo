/**
 * The provider CLIs' install and update state (src/shared/cli-tools.ts), mirrored from the core: `load()` reads the
 * snapshot and follows every push. The renderer shows it and asks for Install / Check / Update by CLI id; the core
 * decides what runs. Lives in the lazily loaded Settings and account-sign-in code only.
 */

import { create } from "zustand";
import type { CliToolKind, CliToolsState } from "../../shared/cli-tools";
import { translate } from "../lib/i18n";
import { toastError } from "./toast";

type Action = "install" | "check" | "update";

interface CliToolsStore {
	state: CliToolsState | null;
	load: () => Promise<void>;
	run: (action: Action, cli?: CliToolKind) => Promise<void>;
	/** The switch was flipped (written to the pref by the caller); shown at once. */
	setAutoUpdate: (on: boolean) => void;
	reset: () => void;
}

let unsubscribe: (() => void) | null = null;

export const useCliToolsStore = create<CliToolsStore>()(set => ({
	state: null,
	load: async () => {
		if (!window.omp?.cliTools) return;
		try {
			unsubscribe ??= window.omp.cliTools.onState(state => set({ state }));
			set({ state: await window.omp.cliTools.getState() });
		} catch {
			// The block keeps what it has; the next open reads again.
		}
	},
	run: async (action, cli) => {
		try {
			const api = window.omp.cliTools;
			const state =
				action === "install" && cli
					? await api.install(cli)
					: action === "update" && cli
						? await api.update(cli)
						: await api.check(cli);
			set({ state });
		} catch (error) {
			toastError({ title: translate(`cliTools.failed.${action}`), error });
		}
	},
	setAutoUpdate: on => set(store => (store.state ? { state: { ...store.state, autoUpdate: on } } : store)),
	reset: () => {
		unsubscribe?.();
		unsubscribe = null;
		set({ state: null });
	},
}));
