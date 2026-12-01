/**
 * This computer's local profiles as the page knows them (contract `src/shared/profiles.ts`, files and rules in the
 * core). Loaded by the screens that manage them (Settings › General, a project's Move to profile), which are not on
 * the first screen; every window follows the core's `profiles:changed`, so a list read before a switch, a transfer or
 * a delete in another window is replaced, and the core refuses a transfer made from such a list anyway.
 */
import { useEffect } from "react";
import { create } from "zustand";
import {
	DEFAULT_PROFILE_ID,
	type LocalProfile,
	type ProfilesChange,
	type ProfilesRequest,
	type ProfilesState,
	parseProfilesState,
} from "../../shared/profiles";
import { webRuntime } from "../web/runtime";

/** This computer's own windows only: a paired page has no profile channel (its policy and the core refuse it). */
function profilesApi() {
	return typeof window === "undefined" || webRuntime() ? undefined : window.omp?.profiles;
}

interface ProfilesStore {
	state: ProfilesState | null;
	load: () => Promise<ProfilesState | null>;
	/** A change made here; the answer's state replaces the known one at once (other windows hear the push). */
	change: (request: Exclude<ProfilesRequest, { action: "list" }>) => Promise<ProfilesChange>;
	reset: () => void;
}

export const useProfiles = create<ProfilesStore>(set => ({
	state: null,
	load: async () => {
		const api = profilesApi();
		if (!api) return null;
		const state = parseProfilesState(await api.command({ action: "list" }));
		set({ state });
		return state;
	},
	change: async request => {
		const api = profilesApi();
		if (!api) throw new Error("Profiles are managed on this computer only");
		const answer = await api.command(request);
		const state = parseProfilesState(answer?.state);
		set({ state });
		return { ...answer, state };
	},
	reset: () => set({ state: null }),
}));

/** The profiles, read at mount and kept current by every window's change while mounted. */
export function useProfilesState(onLoadError?: (error: unknown) => void): ProfilesState | null {
	useEffect(() => {
		const api = profilesApi();
		if (!api) return;
		const stop = api.onChanged(state => useProfiles.setState({ state: parseProfilesState(state) }));
		useProfiles
			.getState()
			.load()
			.catch((error: unknown) => onLoadError?.(error));
		return stop;
	}, [onLoadError]);
	return useProfiles(store => store.state);
}

/** What a profile is called on screen: its name, or the page's word for the default one. */
export function profileLabel(profile: Pick<LocalProfile, "id" | "name">, defaultLabel: string): string {
	return profile.name || (profile.id === DEFAULT_PROFILE_ID ? defaultLabel : profile.id);
}
