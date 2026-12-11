/**
 * The provider CLIs' install and update state (src/shared/cli-tools.ts), mirrored from the core: `load()` reads the
 * snapshot and follows every push. The renderer shows it and asks for Install / Check / Update by CLI id; the core
 * decides what runs. Lives in the lazily loaded Settings and account-sign-in code only.
 */

import { create } from "zustand";
import type { CliToolKind, CliToolsState } from "../../shared/cli-tools";
import { TOOLS_AUTO_UPDATE_PREF } from "../../shared/desktop-prefs";
import { translate } from "../lib/i18n";
import { mirrorState } from "./state-mirror";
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

export const useCliToolsStore = create<CliToolsStore>()(set => {
	const mirror = mirrorState(
		() => ({
			getState: () => window.omp.cliTools.getState(),
			onState: apply => {
				const offTools = window.omp.cliTools.onState(apply);
				const offPrefs = window.omp.prefs?.onChanged?.(({ key }) => {
					if (key === TOOLS_AUTO_UPDATE_PREF) void useCliToolsStore.getState().load();
				});
				return () => {
					offTools();
					offPrefs?.();
				};
			},
		}),
		state => set({ state }),
		() => set({ state: null }),
	);
	return {
		state: null,
		load: async () => {
			if (window.omp?.cliTools) return mirror.load();
		},
		reset: mirror.reset,
		run: async (action, cli) => {
			try {
				const api = window.omp.cliTools;
				// The action replies with the snapshot from before its work. The subscription follows the work itself.
				if (action === "install" && cli) await api.install(cli);
				else if (action === "update" && cli) await api.update(cli);
				else await api.check(cli);
			} catch (error) {
				toastError({ title: translate(`cliTools.failed.${action}`), error });
			}
		},
		setAutoUpdate: on => set(store => (store.state ? { state: { ...store.state, autoUpdate: on } } : store)),
	};
});
