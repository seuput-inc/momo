/**
 * Settings › Agent behavior › Stop idle agents after (prefs `idleStopMinutes`): how long a quiet hidden session keeps its
 * omp before it sleeps (the core's proactive idle window, `memory.hibernateConfigure` `proactiveQuietMs`). Never turns
 * that window off; the soft cap of resident sessions and the release under memory pressure stay either way.
 *
 * After Orca's idle stop setting, stablyai/orca `src/shared/native-chat/settings/native-chat-idle-stop.ts` at d75eb51c,
 * MIT; re-implemented.
 */

export const IDLE_STOP_PREF = "idleStopMinutes";

/** The stored value that never stops an idle agent. */
export const IDLE_STOP_NEVER = 0;
export const DEFAULT_IDLE_STOP_MINUTES = 30;
export const IDLE_STOP_MINUTE_CHOICES: readonly number[] = [15, 30, 60, 120, 240, 480, 1440, IDLE_STOP_NEVER];

/** The stored minutes as given, or the default when absent or unusable (a stored pref is untrusted). */
export function idleStopMinutes(stored: unknown): number {
	return typeof stored === "number" && Number.isFinite(stored) && stored >= 0 ? stored : DEFAULT_IDLE_STOP_MINUTES;
}

/** The core's proactive idle window for the stored minutes; null never stops an idle agent. */
export function idleStopQuietMs(stored: unknown): number | null {
	const minutes = idleStopMinutes(stored);
	return minutes === IDLE_STOP_NEVER ? null : minutes * 60_000;
}
