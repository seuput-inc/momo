/**
 * Preview Memory Saver's setting (Settings › Agent behavior › Advanced › Smart automation): a Preview tab nobody has looked at for this
 * many awake hours gives its page back and loads again when it is shown (`src/main/preview/memory-saver.ts`). On by
 * default (only a stored `false` turns it off), 4 hours, whole hours from 1 to 168.
 *
 * After Orca's Memory Saver setting, stablyai/orca `src/shared/browser/guest-lifecycle/browser-memory-saver.ts` at
 * d75eb51c, MIT; re-implemented.
 */

export const PREVIEW_MEMORY_SAVER_PREF = "previewMemorySaver";
export const PREVIEW_MEMORY_SAVER_HOURS_PREF = "previewMemorySaverHours";

export const DEFAULT_PREVIEW_MEMORY_SAVER_HOURS = 4;
export const MIN_PREVIEW_MEMORY_SAVER_HOURS = 1;
export const MAX_PREVIEW_MEMORY_SAVER_HOURS = 168;

export interface PreviewMemorySaverPolicy {
	enabled: boolean;
	/** Awake time a hidden page waits before it is freed. */
	idleMs: number;
}

/** Whole hours within 1..168; a stored value that is no finite number reads as the default. */
export function previewMemorySaverHours(stored: unknown): number {
	if (typeof stored !== "number" || !Number.isFinite(stored)) return DEFAULT_PREVIEW_MEMORY_SAVER_HOURS;
	return Math.min(MAX_PREVIEW_MEMORY_SAVER_HOURS, Math.max(MIN_PREVIEW_MEMORY_SAVER_HOURS, Math.round(stored)));
}

export function previewMemorySaverPolicy(enabled: unknown, hours: unknown): PreviewMemorySaverPolicy {
	return { enabled: enabled !== false, idleMs: previewMemorySaverHours(hours) * 60 * 60_000 };
}
