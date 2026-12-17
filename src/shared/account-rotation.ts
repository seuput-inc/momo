/**
 * How Momo rotates across multiple accounts of the same provider
 * (Settings › Accounts & Models; prefs `accountRotation`, per machine).
 *
 * - `quota` (default): drains accounts whose reset window is approaching with
 *   more remaining headroom first, demoting an account with any 5h, daily,
 *   weekly or monthly window at 85% or more (Rust `usage::rotation`; within one
 *   OMP profile stock's own ranking picks the sign-in).
 * - `drain` (legacy stored `"even"` maps here): stays on the current account
 *   until exhausted or cooled down, then switches to the next available
 *   account ranked by imminent reset and remaining headroom.
 *
 * Main passes the mode to omp as `MOMO_ACCOUNT_ROTATION` at spawn and
 * through the bridge's `account_rotation_set` on change and on connect; the
 * gui-bridge (resources/gui-bridge/account-rotation.ts) applies drain mode. A
 * paired host's tabs follow the host's own pref.
 */

/** prefs key (electron-store `prefs`). */
export const ACCOUNT_ROTATION_PREF = "accountRotation";

export const ACCOUNT_ROTATION_MODES = ["quota", "drain"] as const;

export type AccountRotationMode = (typeof ACCOUNT_ROTATION_MODES)[number];

export function isAccountRotationMode(value: unknown): value is AccountRotationMode {
	return value === "quota" || value === "drain";
}

/** A stored pref; legacy `"even"` maps to `"drain"`, missing or unknown reads as `"quota"`. */
export function parseAccountRotationPref(value: unknown): AccountRotationMode {
	if (value === "drain" || value === "even") return "drain";
	return "quota";
}

/** One machine's setting as Settings shows it. */
export interface AccountRotationState {
	mode: AccountRotationMode;
	/**
	 * Whether that machine's omp supports the gui-bridge `accountRotation`
	 * feature; null until one of its sessions has connected.
	 */
	evenSupported: boolean | null;
}

/** File (in userData) where every local omp's bridge records rotation state. */
export const ACCOUNT_ROTATION_LEDGER_FILE = "account-rotation.json";
