/**
 * This computer's local VM recipes and the VMs they own, as the page knows them (contract
 * `src/shared/ephemeral-vms.ts`; recipes, ledger, trust and runner in the core). Loaded only by Settings › Projects &
 * launch › Ephemeral VMs, which is not on the first screen; every window follows the core's `vms:changed`, so a step
 * finishing in the background or a change in another window replaces what was read before.
 */
import { parseVmsState, type VmsChange, type VmsRequest, type VmsState } from "../../shared/ephemeral-vms";
import { createLocalSettingsList, localSettingsApi, useLocalSettingsState } from "./local-settings-list";

/** This computer's own windows only: a paired page has no VM channel (its policy and the core refuse it). */
export function vmsApi() {
	return localSettingsApi("vms");
}

export const useVms = createLocalSettingsList<VmsState, Exclude<VmsRequest, { action: "list" }>, VmsChange>(
	vmsApi,
	parseVmsState,
	"Local VMs are managed on this computer only",
);

/** The VMs, read at mount and kept current by every change while mounted. */
export function useVmsState(onLoadError?: (error: unknown) => void) {
	return useLocalSettingsState(useVms, vmsApi, parseVmsState, onLoadError);
}
