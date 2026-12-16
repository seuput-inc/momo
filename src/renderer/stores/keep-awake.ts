import { useEffect } from "react";
import { create } from "zustand";
import { KEEP_AWAKE_WORKING_PREF } from "../../shared/desktop-prefs";
import type { KeepAwakeState } from "../../shared/ipc-types";
import { shellActive } from "../hooks/use-shell-mode";
import { translate } from "../lib/i18n";
import { mirrorState } from "./state-mirror";
import { toastError } from "./toast";

// The switch and the status bar follow this computer, even when viewing a paired computer's tab.
const useSnapshot = create<KeepAwakeState | null>(() => null);
const mirror = mirrorState(
	() => window.omp.keepAwake,
	state => useSnapshot.setState(state ?? null, true),
	() => useSnapshot.setState(null),
);
let readers = 0;

export function useKeepAwake() {
	const state = useSnapshot();
	useEffect(() => {
		const api = window.omp?.keepAwake;
		if (shellActive() || !api?.getState || !api.onState || !api.setManualHold) return;
		if (++readers === 1) void mirror.load();
		return () => {
			if (--readers === 0) mirror.reset();
		};
	}, []);
	return state;
}

let changing = false;

export async function cycleKeepAwake(): Promise<void> {
	const state = useSnapshot.getState();
	if (!state || changing) return;
	changing = true;
	try {
		const { keepAwake, prefs } = window.omp;
		if (!state.manualHold && !state.workingEnabled) {
			// A second click can come after the save but before the preference push.
			const before = useSnapshot.getState();
			await prefs.set(KEEP_AWAKE_WORKING_PREF, true);
			if (before && useSnapshot.getState() === before) {
				useSnapshot.setState({ ...before, workingEnabled: true }, true);
			}
			return;
		}
		// Turn off work first so releasing the pin goes straight to off, even during a turn.
		const turnOffWorking = state.manualHold && state.workingEnabled;
		if (turnOffWorking) await prefs.set(KEEP_AWAKE_WORKING_PREF, false);
		const before = useSnapshot.getState();
		let reply: KeepAwakeState;
		try {
			reply = await keepAwake.setManualHold(!state.manualHold);
		} catch (error) {
			if (turnOffWorking) await prefs.set(KEEP_AWAKE_WORKING_PREF, true).catch(() => {});
			throw error;
		}
		// A blocker change can arrive between the core answering and the reply reaching this window.
		if (before && useSnapshot.getState() === before) useSnapshot.setState(reply, true);
	} catch (error) {
		toastError({ title: translate("settings.saveFailed"), error });
	} finally {
		changing = false;
	}
}
