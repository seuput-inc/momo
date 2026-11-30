/**
 * This machine's automatic setup (src/shared/setup.ts), mirrored from main:
 * `load()` reads it once and subscribes to every pushed change. The renderer
 * only shows it and may ask for a retry or a cancel; main installs on its own.
 */

import { useEffect } from "react";
import { create } from "zustand";
import type { SetupItemId, SetupState } from "../../shared/setup";
import { translate } from "../lib/i18n";
import { useSessionStore } from "./session";
import { useRuntimeTabId } from "./session-runtime-context";
import { useTabsStore } from "./tabs";
import { toastError } from "./toast";

interface MachineSetupStore {
	state: SetupState | null;
	/** The last `getState` failed (before any state arrived). */
	loadError: unknown;
	loading: boolean;
	/**
	 * omp was missing or being installed at some point since the last ready
	 * session: the install step stays up (as "Starting omp…") until main's
	 * restart brings the session back, instead of flashing the empty hero.
	 */
	installSeen: boolean;
	/**
	 * omp was not installed at all when this launch looked, and machine setup has
	 * since installed it: an omp that never ran holds no provider, so the
	 * first-run provider step can show before the session is ready.
	 */
	ompInstalled: boolean;
	/**
	 * The full-window setup screen is up (App publishes `useMachineSetupNeeded()`
	 * here), so non-React entry points (menu actions, deep links, shortcuts) can
	 * tell that the rest of the app is blocked.
	 */
	takeover: boolean;
	load: () => Promise<void>;
	/** `load()` unless a state is already here or a read is in flight. */
	ensureLoaded: () => void;
	retry: (item: SetupItemId) => Promise<void>;
	cancel: () => Promise<void>;
	clearInstallSeen: () => void;
	setTakeover: (takeover: boolean) => void;
	reset: () => void;
}

let unsubscribe: (() => void) | null = null;

export const useMachineSetupStore = create<MachineSetupStore>()((set, get) => {
	/** omp's presence was `missing` in a state this launch saw. */
	let ompSeenMissing = false;
	const apply = (state: SetupState) => {
		const presence = state.items.find(item => item.id === "omp")?.presence?.kind;
		if (presence === "missing") ompSeenMissing = true;
		set({
			state,
			loadError: null,
			installSeen: get().installSeen || !state.ompReady || state.requiredRunning,
			ompInstalled: ompSeenMissing && presence === "present",
		});
	};
	return {
		state: null,
		loadError: null,
		loading: false,
		installSeen: false,
		ompInstalled: false,
		takeover: false,
		load: async () => {
			set({ loading: true });
			try {
				unsubscribe ??= window.omp.setup.onState(apply);
				apply(await window.omp.setup.getState());
			} catch (error) {
				set({ loadError: error });
			} finally {
				set({ loading: false });
			}
		},
		ensureLoaded: () => {
			const { state, loading, load } = get();
			if (state === null && !loading) void load();
		},
		retry: async item => {
			try {
				await window.omp.setup.retry(item);
			} catch (error) {
				toastError({ title: translate("machineSetup.retryFailed"), error });
			}
		},
		cancel: async () => {
			try {
				await window.omp.setup.cancel();
			} catch (error) {
				toastError({ title: translate("machineSetup.cancelFailed"), error });
			}
		},
		clearInstallSeen: () => set({ installSeen: false }),
		setTakeover: takeover => set({ takeover }),
		reset: () => {
			unsubscribe?.();
			unsubscribe = null;
			ompSeenMissing = false;
			set({
				state: null,
				loadError: null,
				loading: false,
				installSeen: false,
				ompInstalled: false,
				takeover: false,
			});
		},
	};
});

/**
 * True while this tab is local, its omp is not usable (the session is
 * `waiting` for omp, or in `error`/`exited`) and machine setup says omp is
 * missing, being installed, or was until main's restart brings the session
 * back. Remote tabs never show this machine's setup: their host sets itself up.
 */
export function useMachineSetupNeeded(): boolean {
	const tabId = useRuntimeTabId();
	const local = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.device === undefined);
	const status = useSessionStore(state => state.status);
	const state = useMachineSetupStore(store => store.state);
	const installSeen = useMachineSetupStore(store => store.installSeen);
	const down = local && (status === "waiting" || status === "error" || status === "exited");
	useEffect(() => {
		if (down) useMachineSetupStore.getState().ensureLoaded();
	}, [down]);
	useEffect(() => {
		if (status === "ready" && installSeen) useMachineSetupStore.getState().clearInstallSeen();
	}, [installSeen, status]);
	return down && state !== null && (!state.ompReady || state.requiredRunning || installSeen);
}
