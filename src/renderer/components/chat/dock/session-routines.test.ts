import { describe, expect, it } from "vitest";
import type { Schedule, SchedulesState } from "../../../../shared/schedules";
import { NO_SESSION_ROUTINES, sessionRoutines } from "./session-routines";

const FILE = "/s/a.jsonl";

function schedule(id: string, extra: Partial<Schedule> = {}): Schedule {
	return {
		id,
		createdAt: "2026-12-01T00:00:00Z",
		name: id,
		prompt: "check",
		cwd: "/p",
		frequency: { kind: "interval", minutes: 10 },
		model: null,
		autoApprove: false,
		enabled: true,
		...extra,
	} as Schedule;
}

function state(extra: Partial<SchedulesState>): SchedulesState {
	return { paused: false, schedules: [], runs: [], nextRuns: {}, ...extra };
}

describe("sessionRoutines", () => {
	it("counts the enabled schedules waking or answering into this session, with the soonest next start", () => {
		const result = sessionRoutines(
			state({
				schedules: [
					schedule("wake", { wakeSession: FILE }),
					schedule("results", { resultsTo: { kind: "session", session: FILE } }),
					schedule("other", { wakeSession: "/s/b.jsonl" }),
					schedule("off", { wakeSession: FILE, enabled: false }),
					schedule("other-results", { resultsTo: { kind: "session", session: "/s/b.jsonl" } }),
				],
				nextRuns: { wake: "2026-12-06T10:30:00Z", results: "2026-12-06T10:05:00Z", other: "2026-12-06T10:00:00Z" },
			}),
			FILE,
		);
		expect(result).toEqual({ count: 2, running: false, next: "2026-12-06T10:05:00Z" });
	});

	it("says a run of one of them is going now", () => {
		const result = sessionRoutines(
			state({
				schedules: [schedule("wake", { wakeSession: FILE })],
				runs: [
					{
						id: "r1",
						scheduleId: "wake",
						trigger: "schedule",
						startedAt: "2026-12-06T10:00:00Z",
						endedAt: null,
						status: "running",
						exitCode: null,
						error: null,
					},
				],
			}),
			FILE,
		);
		expect(result).toEqual({ count: 1, running: true, next: null });
	});

	it("has no next start while every schedule is held, and nothing without a session file", () => {
		const held = state({
			paused: true,
			schedules: [schedule("wake", { wakeSession: FILE })],
			nextRuns: { wake: "2026-12-06T10:30:00Z" },
		});
		expect(sessionRoutines(held, FILE)).toEqual({ count: 1, running: false, next: null });
		expect(sessionRoutines(held, null)).toBe(NO_SESSION_ROUTINES);
		expect(sessionRoutines(state({}), FILE)).toBe(NO_SESSION_ROUTINES);
	});
});
