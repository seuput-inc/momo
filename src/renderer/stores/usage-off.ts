/**
 * The accounts whose usage the person turned off (pref `usagePopover.hidden`) as each tab's usage reader checks them
 * (`hooks/use-usage-reports.ts`): a tab whose own account is listed never has its omp asked. The usage overview store
 * (`usage-overview.ts`) owns the pref and keeps this in step; on its own so the first screen's usage poll does not load
 * that store. Until it loads, the pref's localStorage mirror answers.
 */
import { create } from "zustand";

/** The localStorage mirror of pref `usagePopover` (`usage-overview.ts` writes it). */
export const USAGE_PREFS_MIRROR_KEY = "omp.usagePopover";

function mirrored(): string[] {
	try {
		const hidden: unknown = JSON.parse(localStorage.getItem(USAGE_PREFS_MIRROR_KEY) ?? "null")?.hidden;
		return Array.isArray(hidden) ? hidden.filter((id): id is string => typeof id === "string") : [];
	} catch {
		return [];
	}
}

export const useUsageOff = create<{ hidden: readonly string[] }>(() => ({ hidden: mirrored() }));

/** Whether the usage of the account `accountId` (a tab's own) is off. */
export function usageOff(accountId: string | undefined, hidden: readonly string[]): boolean {
	return accountId !== undefined && hidden.includes(accountId);
}
