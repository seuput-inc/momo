/**
 * An omp that opens a session another live omp still owns moves it to a new file (stock `SessionManager`,
 * `"open-elsewhere"`): a relaunch right after an update, while the last launch's omp still journals and exits, split
 * the run it continued into two files. A start on a stored session waits for the owner to let go first, polled
 * through stock's own ownership lease (`sessions.owned` in the stock helper). Still owned after
 * one minute (an omp the person runs in a terminal), the start opens nothing and says why
 * (SidecarManager: `error`, Restart waits again): opening it anyway is the split. A lease is an OS lock, so a dead
 * owner never holds it; when the helper cannot tell, the start goes on.
 */
export type LeasePoll = "free" | "owned" | number;

export interface SessionFreeDeps {
	poll: (sessionPath: string, started: number) => Promise<LeasePoll>;
	/** The ownership check failed (no stock helper answer): the start goes on, and this says so. */
	unknown?: (error: unknown) => void;
	sleep?: (ms: number) => Promise<void>;
	now?: () => number;
}

/** Resolves once no other live omp owns `sessionPath` (`free`), or with `owned` once the wait is over. */
export async function whenSessionFree(sessionPath: string, deps: SessionFreeDeps): Promise<"free" | "owned"> {
	const now = deps.now ?? Date.now;
	const sleep = deps.sleep ?? (ms => new Promise<void>(resolve => setTimeout(resolve, ms)));
	const started = now();
	for (;;) {
		const next = await deps.poll(sessionPath, started).catch((error: unknown) => {
			deps.unknown?.(error);
			return "free" as const;
		});
		if (typeof next !== "number") return next;
		await sleep(next);
	}
}
