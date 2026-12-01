/**
 * This computer's local VM recipes and the VMs they own, as the page knows them (contract
 * `src/shared/ephemeral-vms.ts`; recipes, ledger, trust and runner in the core). Loaded only by Settings › Projects &
 * launch › Ephemeral VMs, which is not on the first screen; every window follows the core's `vms:changed`, so a step
 * finishing in the background or a change in another window replaces what was read before.
 */
import { useEffect } from "react";
import { create } from "zustand";
import { parseVmsState, type VmsChange, type VmsRequest, type VmsState } from "../../shared/ephemeral-vms";
import { webRuntime } from "../web/runtime";

/** This computer's own windows only: a paired page has no VM channel (its policy and the core refuse it). */
export function vmsApi() {
	return typeof window === "undefined" || webRuntime() ? undefined : window.omp?.vms;
}

interface VmsStore {
	state: VmsState | null;
	load: () => Promise<VmsState | null>;
	/** A change made here; the answer's state replaces the known one at once (other windows hear the push). */
	change: (request: Exclude<VmsRequest, { action: "list" }>) => Promise<VmsChange>;
	reset: () => void;
}

export const useVms = create<VmsStore>(set => ({
	state: null,
	load: async () => {
		const api = vmsApi();
		if (!api) return null;
		const state = parseVmsState(await api.command({ action: "list" }));
		set({ state });
		return state;
	},
	change: async request => {
		const api = vmsApi();
		if (!api) throw new Error("Local VMs are managed on this computer only");
		const answer = await api.command(request);
		const state = parseVmsState(answer?.state);
		set({ state });
		return { ...answer, state };
	},
	reset: () => set({ state: null }),
}));

/** The VMs, read at mount and kept current by every change while mounted. */
export function useVmsState(onLoadError?: (error: unknown) => void): VmsState | null {
	useEffect(() => {
		const api = vmsApi();
		if (!api) return;
		const stop = api.onChanged(state => useVms.setState({ state: parseVmsState(state) }));
		useVms
			.getState()
			.load()
			.catch((error: unknown) => onLoadError?.(error));
		return stop;
	}, [onLoadError]);
	return useVms(store => store.state);
}
