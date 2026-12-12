/**
 * The core stores page edits directly. For paired host calls LocalMachine
 * stores the mode and asks the same core pool to apply it. Both paths keep
 * AccountsCoreBridge's mirror and the orchestration's rotationStrategy in sync.
 * Main pushes only to its own tabs the core did not reach and to the ones it
 * hosts for paired devices. Tabs on a paired host follow the host's own pref.
 */
import { ACCOUNT_ROTATION_PREF, type AccountRotationMode } from "../shared/account-rotation";
import { core, isCoreShutdown } from "./core/process";
import type { AccountRotationDeps } from "./machine-services";
import type { SidecarLike } from "./sidecar-types";

/** The core's answer to `pool.accountRotation`: the lanes it sent the mode to. */
export interface CoreAccountRotation {
	lanes: string[];
}

export interface AccountRotationWiring {
	prefs: { get(key: string): unknown; set(key: string, value: unknown): void };
	/** Every tab of this computer's windows, local and remote (SidecarPool.allSidecars). */
	tabs: () => Iterable<Pick<SidecarLike, "device" | "laneId" | "syncAccountRotation">>;
	/** The tabs this computer runs for paired devices (RemoteDevices.hostAccountRotationChanged). */
	hostedTabsChanged: () => void;
	/** The core applies the mode (`coreAccountRotation`). */
	applyInCore: (mode: AccountRotationMode) => Promise<CoreAccountRotation>;
	/** The gui-bridge probe verdict for this computer's omp; null before one answered. */
	evenSupported: () => Promise<boolean | null>;
	/** Keep AccountsCoreBridge's rotation mirror on the stored mode. */
	onModeChange?: (mode: AccountRotationMode) => void;
}

/** `pool.accountRotation` on this computer's core, which keeps the orchestration in `userData`. */
export function coreAccountRotation(userData: string): AccountRotationWiring["applyInCore"] {
	return async mode => (await core().call<CoreAccountRotation>("pool.accountRotation", { mode, userData })).result;
}

/**
 * Apply `mode` in the core, then push it to the local tabs the core's pool did not reach and to the hosted tabs,
 * never to a paired host's. A core that did not answer reached no lane.
 */
export async function pushAccountRotation(
	wiring: Pick<AccountRotationWiring, "tabs" | "hostedTabsChanged" | "applyInCore">,
	mode: AccountRotationMode,
): Promise<void> {
	let reached = new Set<string>();
	try {
		reached = new Set((await wiring.applyInCore(mode)).lanes);
	} catch (error) {
		if (!isCoreShutdown(error)) console.warn("[account-rotation] the core did not apply the mode", error);
	}
	pushRemaining(wiring, reached);
}

function pushRemaining(wiring: Pick<AccountRotationWiring, "tabs" | "hostedTabsChanged">, reached: Set<string>): void {
	for (const tab of wiring.tabs())
		if (!tab.device && !(tab.laneId && reached.has(tab.laneId))) tab.syncAccountRotation();
	wiring.hostedTabsChanged();
}

export function accountRotationDeps(wiring: AccountRotationWiring): AccountRotationDeps {
	return {
		read: () => wiring.prefs.get(ACCOUNT_ROTATION_PREF),
		write: mode => {
			wiring.prefs.set(ACCOUNT_ROTATION_PREF, mode);
			wiring.onModeChange?.(mode);
			return pushAccountRotation(wiring, mode);
		},
		applied: (mode, lanes) => {
			wiring.onModeChange?.(mode);
			pushRemaining(wiring, new Set(lanes));
		},
		evenSupported: wiring.evenSupported,
	};
}
