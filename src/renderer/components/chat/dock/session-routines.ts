import type { SchedulesState } from "../../../../shared/schedules";

/** The routines that land in one session: how many, whether one runs now, and the soonest next start. */
export interface SessionRoutines {
	count: number;
	running: boolean;
	/** ISO of the soonest next start among them; null when none is due (paused, or event-only). */
	next: string | null;
}

export const NO_SESSION_ROUTINES: SessionRoutines = { count: 0, running: false, next: null };

/**
 * The enabled schedules that wake this session (`momo_schedule` `target: "self"`, a bot's Look around into its chat)
 * or send their answers into it (`results_to: "self"`). A paused schedule list still counts them, with no next start.
 */
export function sessionRoutines(state: SchedulesState, sessionFile: string | null | undefined): SessionRoutines {
	if (!sessionFile) return NO_SESSION_ROUTINES;
	const ids = new Set<string>();
	for (const schedule of state.schedules) {
		if (!schedule.enabled) continue;
		const into =
			schedule.wakeSession === sessionFile ||
			(schedule.resultsTo?.kind === "session" && schedule.resultsTo.session === sessionFile);
		if (into) ids.add(schedule.id);
	}
	if (ids.size === 0) return NO_SESSION_ROUTINES;
	const running = state.runs.some(run => run.status === "running" && ids.has(run.scheduleId));
	let next: string | null = null;
	let nextAt = Number.POSITIVE_INFINITY;
	if (!state.paused)
		for (const id of ids) {
			const at = state.nextRuns[id];
			const ms = at ? Date.parse(at) : Number.NaN;
			if (!Number.isNaN(ms) && ms < nextAt) {
				nextAt = ms;
				next = at ?? null;
			}
		}
	return { count: ids.size, running, next };
}

export function sameSessionRoutines(a: SessionRoutines, b: SessionRoutines): boolean {
	return a.count === b.count && a.running === b.running && a.next === b.next;
}
