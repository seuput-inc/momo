/**
 * Keeps the usage overview (`stores/usage-overview.ts`) current while any surface shows it: one read loop however
 * many surfaces mount. When the first surface mounts and every minute while the window is shown it asks the core to
 * read the accounts it has not read lately (`usage:refresh`; the core paces each account, so most of these read
 * nothing and answer the overview at once); it reads the overview when the window comes back, when the registered
 * accounts change, and after each read of the focused tab's own usage (which the main process hands to the core's
 * book first, so the overview read after it has it).
 *
 * It reads the focused tab's computer: a tab running on a paired computer has that computer's core read and answer
 * (the store's `device`). It follows the usage pref another window changed (`PREFS_CHANGED`), and while the focused
 * tab's OMP account has its usage off it does not poll that tab's omp for it.
 */
import { useEffect } from "react";
import { onWindowReturn } from "../lib/visible-poll";
import { useAccountsStore } from "../stores/accounts";
import { useFocusedTabDevice } from "../stores/remote";
import { ompUsageOff, USAGE_POPOVER_PREF, useUsageOverviewStore } from "../stores/usage-overview";
import { useUsageReports } from "./use-usage-reports";

const OVERVIEW_EVERY_MS = 60_000;

let holders = 0;
let stopLoop: (() => void) | null = null;
let hydrated = false;

function startLoop(): () => void {
	const store = useUsageOverviewStore.getState;
	if (!hydrated) {
		hydrated = true;
		void store().hydrate();
	}
	void store().autoRefresh();
	const timer = setInterval(() => {
		if (typeof document === "undefined" || document.visibilityState === "visible") void store().autoRefresh();
	}, OVERVIEW_EVERY_MS);
	const unback = onWindowReturn(() => void store().load());
	let revision = useAccountsStore.getState().revision;
	const unaccounts = useAccountsStore.subscribe(state => {
		if (state.revision === revision) return;
		revision = state.revision;
		void store().load();
	});
	// Another window turned an account's usage off or on, or changed the order: follow it now.
	const unprefs =
		typeof window === "undefined"
			? undefined
			: window.omp?.prefs?.onChanged?.(event => {
					if (event.key === USAGE_POPOVER_PREF) void store().hydrate();
				});
	return () => {
		clearInterval(timer);
		unback();
		unaccounts();
		unprefs?.();
	};
}

/** Mounts the read loop for as long as the calling surface is shown (`active`). */
export function useUsageOverviewFeed(active = true): void {
	const device = useFocusedTabDevice();
	// The focused tab's stock usage poll: each of its reads feeds the core's book through main. Not while its OMP
	// account's usage is off.
	const tabOff = useUsageOverviewStore(ompUsageOff);
	const reports = useUsageReports(active && !tabOff);
	useEffect(() => {
		if (active) useUsageOverviewStore.getState().setDevice(device);
	}, [active, device]);
	useEffect(() => {
		if (!active) return;
		holders++;
		if (holders === 1) stopLoop = startLoop();
		return () => {
			holders--;
			if (holders === 0) {
				stopLoop?.();
				stopLoop = null;
			}
		};
	}, [active]);
	useEffect(() => {
		if (active && reports) void useUsageOverviewStore.getState().load();
	}, [active, reports]);
}

/** Tests: forget the loop's state. */
export function resetUsageOverviewFeedForTest(): void {
	stopLoop?.();
	stopLoop = null;
	holders = 0;
	hydrated = false;
}
