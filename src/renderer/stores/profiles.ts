/**
 * This computer's local profiles as the page knows them (contract `src/shared/profiles.ts`, files and rules in the
 * core). Loaded by the screens that manage them (Settings › General, a project's Move to profile), which are not on
 * the first screen; every window follows the core's `profiles:changed`, so a list read before a switch, a transfer or
 * a delete in another window is replaced, and the core refuses a transfer made from such a list anyway.
 */
import {
	DEFAULT_PROFILE_ID,
	type LocalProfile,
	type ProfilesChange,
	type ProfilesRequest,
	type ProfilesState,
	parseProfilesState,
} from "../../shared/profiles";
import { createLocalSettingsList, localSettingsApi, useLocalSettingsState } from "./local-settings-list";

/** This computer's own windows only: a paired page has no profile channel (its policy and the core refuse it). */
function profilesApi() {
	return localSettingsApi("profiles");
}

export const useProfiles = createLocalSettingsList<
	ProfilesState,
	Exclude<ProfilesRequest, { action: "list" }>,
	ProfilesChange
>(profilesApi, parseProfilesState, "Profiles are managed on this computer only");

/** The profiles, read at mount and kept current by every change while mounted. */
export function useProfilesState(onLoadError?: (error: unknown) => void) {
	return useLocalSettingsState(useProfiles, profilesApi, parseProfilesState, onLoadError);
}

/** What a profile is called on screen: its name, or the page's word for the default one. */
export function profileLabel(profile: Pick<LocalProfile, "id" | "name">, defaultLabel: string): string {
	return profile.name || (profile.id === DEFAULT_PROFILE_ID ? defaultLabel : profile.id);
}
