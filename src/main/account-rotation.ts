/**
 * The core stores account rotation and applies it to the local pool. Mirror the
 * value for AccountsCoreBridge, other local tabs and tabs hosted for paired devices.
 */
import type { AccountRotationMode } from "../shared/account-rotation";
import { core, isCoreShutdown } from "./core/process";
import type { AccountRotationDeps } from "./machine-services";
import type { SidecarLike } from "./sidecar-types";

/** The core's answer to `pool.accountRotation`: the lanes it sent the mode to. */
export interface CoreAccountRotation {
	lanes: string[];
}

export interface AccountRotationWiring {
	/** Every tab of this computer's windows, local and remote (SidecarPool.allSidecars). */
	tabs: () => Iterable<Pick<SidecarLike, "device" | "laneId" | "syncAccountRotation">>;
	/** The tabs this computer runs for paired devices (RemoteDevices.hostAccountRotationChanged). */
	hostedTabsChanged: () => void;
	/** The core applies the mode (`coreAccountRotation`). */
	applyInCore: (mode: AccountRotationMode) => Promise<CoreAccountRotation>;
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

export function accountRotationDeps(wiring: Omit<AccountRotationWiring, "applyInCore">): AccountRotationDeps {
	return {
		applied: (mode, lanes) => {
			wiring.onModeChange?.(mode);
			pushRemaining(wiring, new Set(lanes));
		},
	};
}
