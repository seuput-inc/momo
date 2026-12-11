/**
 * Whether omp can run on this computer, as machine setup last detected it
 * (src/main/setup/). While it is `missing` (not installed, too old, broken, or
 * being installed) nothing starts a stock-helper worker or resolves omp for a
 * tab: the setup screen is the one place that speaks about it, and every other
 * surface stays calm (`waiting` tabs, an empty session list). `unknown` until
 * setup's first detection: callers then resolve omp themselves, so a normal
 * launch never waits for detection.
 */
import { parseIpcAgentBackendId } from "../shared/agent-backend-channels";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import type { SetupState } from "../shared/setup";
import { core } from "./core/process";

export type OmpAvailability = "unknown" | "missing" | "usable";

let availability: OmpAvailability = "unknown";
// A replacement core cannot see a refusal delivered by its predecessor. Keep its generation
// until the next usable edge so those session-list readers receive their relist too.
let unavailableGeneration: number | undefined;
/** Effective default backend resolved by machine setup's unified resolver (CLI-only first run). */
let detectedDefaultBackend: IpcAgentBackendId | undefined;
let backendDetectionSettledFlag = false;
let backendDetectionDeferred = Promise.withResolvers<IpcAgentBackendId | undefined>();

/** A stock-helper request refused because omp is not usable yet; callers show nothing for it, never a failure. */
export class OmpUnavailableError extends Error {
	readonly code = "omp_unavailable";
}

/** The error for a synchronous reader of the latest machine setup snapshot. */
export function refuseWithoutOmp(message: string): OmpUnavailableError {
	unavailableGeneration = core().generation;
	return new OmpUnavailableError(message);
}

export function ompAvailability(): OmpAvailability {
	return availability;
}

/** Effective default agent backend resolved by machine setup when no explicit user preference overrides it. */
export function detectedDefaultAgentBackend(): IpcAgentBackendId | undefined {
	return detectedDefaultBackend;
}

/**
 * Awaits the first machine-setup backend detection snapshot (bounded by `timeoutMs`) so an
 * unspecified first tab on a CLI-only machine picks the detected CLI backend instead of locking to OMP.
 */
export function awaitInitialBackendDetection(timeoutMs = 2_000): Promise<IpcAgentBackendId | undefined> {
	if (backendDetectionSettledFlag) return Promise.resolve(detectedDefaultBackend);
	return new Promise<IpcAgentBackendId | undefined>(resolve => {
		let done = false;
		const finish = (value: IpcAgentBackendId | undefined): void => {
			if (done) return;
			done = true;
			clearTimeout(timer);
			resolve(value);
		};
		const timer = setTimeout(() => finish(detectedDefaultBackend), timeoutMs);
		timer.unref?.();
		void backendDetectionDeferred.promise.then(finish);
	});
}

/** What waited for omp, now that it is usable. */
export interface OmpUsableNow {
	/** Something was refused meanwhile (a session-list read): its readers should read again. */
	refused: boolean;
}

/** Follows machine setup's state; non-null once, when omp has just become usable (from `unknown` or `missing`). */
export function followSetupState(state: SetupState & { ompUsableNow?: OmpUsableNow }): OmpUsableNow | null {
	detectedDefaultBackend = parseIpcAgentBackendId(state.defaultBackend);
	const settled = state.items.some(item => item.presence !== null) || detectedDefaultBackend !== undefined;
	if (settled && !backendDetectionSettledFlag) {
		backendDetectionSettledFlag = true;
		backendDetectionDeferred.resolve(detectedDefaultBackend);
	}
	const presence = state.items.find(item => item.id === "omp")?.presence ?? null;
	availability = presence === null ? "unknown" : state.ompReady ? "usable" : "missing";
	if (availability === "missing") unavailableGeneration = core().generation;
	if (!state.ompUsableNow) return null;
	const lost = unavailableGeneration !== undefined && unavailableGeneration !== core().generation;
	unavailableGeneration = undefined;
	return lost ? { refused: true } : state.ompUsableNow;
}

/** Test seam: back to the launch state. */
export function resetOmpAvailability(): void {
	availability = "unknown";
	unavailableGeneration = undefined;
	detectedDefaultBackend = undefined;
	backendDetectionSettledFlag = false;
	backendDetectionDeferred = Promise.withResolvers<IpcAgentBackendId | undefined>();
}
