/**
 * What the quit confirmation is built from, as the core's rules answer it (`pool/rules.rs` has the cases): the guard
 * must count live runs, the tabs they sit on, and the distinct windows to name in the message, and it must stay silent
 * when nothing would stop: nothing in flight (otherwise ⌘Q becomes a two-step quit for every idle window), or running
 * work that the next launch continues (Continue interrupted work on; ⌘Q and the update restart alike).
 */

import { describe, expect, it } from "vitest";
import { quitCheck, type WindowTabFact } from "./quit-guard";

function fact(windowId: number, tabId: string, inFlight: boolean): WindowTabFact {
	return { windowId, tabId, inFlight };
}

describe("quit guard risk assessment", () => {
	it("counts only the in-flight tabs and the windows that hold them", () => {
		expect(
			quitCheck([fact(1, "a", true), fact(1, "b", false), fact(2, "c", true), fact(3, "d", false)], false).risk,
		).toEqual({ workingTabs: 2, totalTabs: 4, workingWindows: 2 });
		expect(quitCheck([fact(7, "a", true), fact(7, "b", true)], false).risk.workingWindows).toBe(1);
	});

	it("asks only while work is in flight and quitting would stop it", () => {
		expect(quitCheck([], false).confirm).toBeNull();
		expect(quitCheck([fact(1, "a", false)], false).confirm).toBeNull();
		expect(quitCheck([fact(1, "a", true)], false).confirm).toBe("running work");
		expect(quitCheck([fact(1, "a", true)], true).confirm).toBeNull();
	});
});

describe("an update restart a person starts", () => {
	const working = [fact(1, "a", true)];

	it("with Continue interrupted work on asks only when background subagents or jobs would start over", () => {
		expect(quitCheck(working, true, false).confirm).toBeNull();
		expect(quitCheck([], true, false).confirm).toBeNull();
		expect(quitCheck(working, true, true).confirm).toBe("background work");
	});

	it("with it off keeps the quit confirm for running turns, background work included", () => {
		expect(quitCheck(working, false, true).confirm).toBe("running work");
		expect(quitCheck([], false, false).confirm).toBeNull();
	});
});
