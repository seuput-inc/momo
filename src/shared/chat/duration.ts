/**
 * A chat duration as the transcript writes it: `42s`, `3m 5s`, `1h 2m 3s`. Adapted from Orca's
 * `formatNativeChatDuration` (src/shared/native-chat/transcript/turns/native-chat-turn-status.ts, MIT, see
 * THIRD_PARTY_NOTICES.txt).
 */
export type DurationUnits = { s: string; m: string; h: string };

/** Momo's change: the unit words come from the page's language ("3분 5초"); Orca's own are the default. */
export function formatChatDuration(seconds: number, units: DurationUnits = { s: "s", m: "m", h: "h" }): string {
	const totalSeconds = Number.isFinite(seconds) ? Math.max(0, Math.floor(seconds)) : 0;
	if (totalSeconds < 60) return `${totalSeconds}${units.s}`;
	const minutes = Math.floor(totalSeconds / 60);
	const remainingSeconds = totalSeconds % 60;
	if (minutes < 60) return `${minutes}${units.m} ${remainingSeconds}${units.s}`;
	const hours = Math.floor(minutes / 60);
	return `${hours}${units.h} ${minutes % 60}${units.m} ${remainingSeconds}${units.s}`;
}
