import { create } from "zustand";
import type { ProjectOrigin } from "../../shared/project-origin";
import { withChanged } from "../lib/same-value";

/** A folder git could not place is asked again after this long (a worktree being made, a repository being cloned). */
const RETRY_UNKNOWN_MS = 10_000;
/** A lookup that failed (the computer restarting, a link that dropped) is asked again after this. */
export const RETRY_FAILED_MS = 2_000;
/** Main answers at most this many folders a call. */
const BATCH = 200;
/**
 * A known linked worktree is asked again at most once this long. The sidebar rechecks on every `sessions:changed`
 * (every 300 ms while agents work), and asking main about every worktree each time kept git busy and the page
 * rendering while idle (Windows, 70 worktrees). A recheck inside the wait is asked when it ends, never dropped.
 */
export const RECHECK_MS = 30_000;

interface ProjectOriginsState {
	/** Answered folders: the project a linked worktree comes from (or a main checkout), null when git cannot say. */
	origins: Record<string, ProjectOrigin | null>;
	/** Ask main about the folders that have no answer yet, in one call. */
	request: (cwds: readonly string[]) => void;
	/**
	 * Ask again about the linked worktrees among `cwds`: one removed since the last answer now reads null. A folder asked
	 * about less than `RECHECK_MS` ago is asked when that wait ends.
	 */
	recheck: (cwds: readonly string[]) => void;
	reset: () => void;
}

/** When each folder was last asked about, and the ones on their way. */
const asked = new Map<string, { at: number }>();
const retries = new Set<ReturnType<typeof setTimeout>>();
/** Rechecks that came inside their folder's wait, asked by one timer when the soonest wait ends (`waitDue`). */
const waiting = new Set<string>();
let waitTimer: ReturnType<typeof setTimeout> | undefined;
let waitDue = 0;

/**
 * The clock every wait here is measured on: `Date.now()` that never runs backwards. A clock set back (a time zone or an
 * NTP correction) counts as no time passing, so no wait stretches by the difference (an hour back held every recheck
 * for an hour). Not `performance.now()`: tests drive these waits with fake timers, which fake `Date` only.
 */
let lastNow = 0;
let setBack = 0;
function now(): number {
	const time = Date.now() + setBack;
	if (time >= lastNow) lastNow = time;
	else setBack += lastNow - time;
	return lastNow;
}

export const useProjectOrigins = create<ProjectOriginsState>((set, get) => {
	function load(cwds: readonly string[]): void {
		const api = window.omp?.projectOrigins;
		if (!api || cwds.length === 0) return;
		// Concurrent rechecks can start in the same tick. Only the latest one may write or retry.
		const request = { at: now() };
		for (const cwd of cwds) asked.set(cwd, request);
		const current = (cwd: string) => asked.get(cwd) === request;
		for (let from = 0; from < cwds.length; from += BATCH) {
			const batch = cwds.slice(from, from + BATCH);
			api.get(batch)
				.then(answers => {
					const active = batch.filter(current);
					if (!active.length) return;
					const received = answers && typeof answers === "object" ? answers : {};
					// An answer that says what is known keeps the store as it is: no view re-renders for it.
					set(state => {
						const origins = withChanged(
							state.origins,
							active.map(cwd => [cwd, received[cwd] ?? null] as const),
						);
						return origins === state.origins ? state : { origins };
					});
				})
				.catch(() => {
					// No answer is not "git cannot place it": a null would read a worktree as a removed folder (the sidebar
					// hides those rows) until the folder list changed. Keep what was known and ask again by itself
					// (nightly 39536816829: a phone whose host restarted showed its Autopilot children as bare folders).
					if (!batch.some(current)) return;
					const timer = setTimeout(() => {
						retries.delete(timer);
						load(batch.filter(current));
					}, RETRY_FAILED_MS);
					retries.add(timer);
				});
		}
	}
	function recheckWaiting(): void {
		waitTimer = undefined;
		const next = [...waiting];
		waiting.clear();
		get().recheck(next);
	}
	return {
		origins: {},
		request: cwds => {
			const time = now();
			load(
				[...new Set(cwds)].filter(cwd => {
					if (cwd === "") return false;
					const at = asked.get(cwd)?.at;
					if (at === undefined) return true;
					return get().origins[cwd] === null && time - at >= RETRY_UNKNOWN_MS;
				}),
			);
		},
		recheck: cwds => {
			const time = now();
			const due: string[] = [];
			let soonest = Number.POSITIVE_INFINITY;
			for (const cwd of new Set(cwds)) {
				if (!get().origins[cwd]?.worktree) continue;
				const ends = (asked.get(cwd)?.at ?? 0) + RECHECK_MS;
				if (ends <= time) {
					waiting.delete(cwd);
					due.push(cwd);
				} else {
					waiting.add(cwd);
					soonest = Math.min(soonest, ends);
				}
			}
			load(due);
			// One timer for every waiting folder, set to the soonest end: a folder whose wait ends before it moves it.
			if (soonest === Number.POSITIVE_INFINITY || (waitTimer !== undefined && waitDue <= soonest)) return;
			clearTimeout(waitTimer);
			waitDue = soonest;
			waitTimer = setTimeout(recheckWaiting, soonest - time);
		},
		reset: () => {
			asked.clear();
			for (const timer of retries) clearTimeout(timer);
			retries.clear();
			clearTimeout(waitTimer);
			waitTimer = undefined;
			waiting.clear();
			set({ origins: {} });
		},
	};
});
