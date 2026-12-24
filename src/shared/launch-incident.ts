/**
 * What the last launch left for a report (Orca FG62): the shell builds it at launch from the hang watchdog's report or
 * the launch guard's safe mode (`incident`, `tauri-shell/src/launch_protection.rs`) and leaves it in prefs; the first window offers it (dialogs/LaunchIncidentNotice). Its own
 * module, apart from shared/feedback.ts, so the phone's first screen (which never offers it) does not carry it.
 */

/** A main-thread hang, or launches that kept failing (safe mode). */
export interface LaunchIncident {
	kind: "hang" | "unstable";
	/** Epoch ms of the hang, or of this launch. */
	at: number;
	/** The record, in English, for the issue's error details. */
	detail: string;
}

/** Prefs key the shell writes at a launch that has an incident to offer; the first window to read it takes it. */
export const LAUNCH_INCIDENT_PREF = "launchIncident";

export function parseLaunchIncident(value: unknown): LaunchIncident | null {
	if (typeof value !== "object" || value === null) return null;
	const { kind, at, detail } = value as Record<string, unknown>;
	if ((kind !== "hang" && kind !== "unstable") || typeof at !== "number" || typeof detail !== "string") return null;
	return { kind, at, detail };
}
