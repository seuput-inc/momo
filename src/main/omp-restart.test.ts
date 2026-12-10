import { describe, expect, it } from "vitest";
import { ompRestartDecision } from "./omp-restart";

/** The core's rule (`pool/rules.rs` has the cases), asked over the hub as LocalHostServices asks it. */
describe("ompRestartDecision", () => {
	it("restarts every started, idle tab now, however it ended up idle", () => {
		for (const status of ["starting", "ready", "exited", "error", "restarting"] as const) {
			expect(ompRestartDecision({ status, busy: false })).toBe("restart");
		}
	});

	it("never touches a tab in a turn or under its relaunch continuation: it waits for that to end", () => {
		expect(ompRestartDecision({ status: "ready", busy: true })).toBe("wait");
		expect(ompRestartDecision({ status: "ready", busy: false, resuming: true })).toBe("wait");
	});

	it("leaves a tab that never started: its first spawn resolves the new omp", () => {
		expect(ompRestartDecision({ status: "asleep", busy: false })).toBe("skip");
	});
});
