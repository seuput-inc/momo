import { describe, expect, it } from "vitest";
import {
	createPollTracker,
	GH_BURST_HINT,
	POLL_HINT,
	pollLooks,
	READY_LOG_REASON,
	sentToBackground,
} from "../../resources/gui-bridge/waste-guards-core";

describe("a bash sent to the background is no poll", () => {
	it("reads a command that ends with `&` as sent to the background (omp 19.4.10 took bash `async` away)", () => {
		expect(sentToBackground("while ! gh run view 1 --json status; do sleep 30; done &")).toBe(true);
		expect(sentToBackground("bun test > out.log 2>&1 &  ")).toBe(true);
		expect(sentToBackground("sleep 5 &\n")).toBe(true);
	});

	it("never reads `&&`, a redirection, an escaped or quoted `&` as the background", () => {
		expect(sentToBackground("gh run view 1 && sleep 5")).toBe(false);
		expect(sentToBackground("make &&")).toBe(false);
		expect(sentToBackground("cmd >&")).toBe(false);
		expect(sentToBackground("echo a \\&")).toBe(false);
		expect(sentToBackground("echo 'a &")).toBe(false);
		expect(sentToBackground("sleep 5 & gh run view 1")).toBe(false);
	});

	it("takes no look from a background command, as from an `async: true` one", () => {
		const loop = "while true; do gh run view 7; sleep 30; done";
		expect(pollLooks("bash", { command: loop }).map(look => look.kind)).toEqual(["sleep", "gh-run"]);
		expect(pollLooks("bash", { command: `${loop} &` })).toEqual([]);
		expect(pollLooks("bash", { command: loop, async: true })).toEqual([]);
		const tracker = createPollTracker();
		expect(tracker.observe("bash", { command: "gh run view 7 &" })).toEqual([]);
		expect(tracker.observe("bash", { command: "gh run view 7 &" })).toEqual([]);
	});
});

describe("waste guard texts", () => {
	it("never point an agent at bash `async: true` as the way out (the tested omp has no such parameter)", () => {
		for (const text of [READY_LOG_REASON, POLL_HINT, GH_BURST_HINT]) {
			expect(text).not.toMatch(/(?:under|with) async/);
			expect(text).not.toContain("async: true and");
		}
		expect(POLL_HINT).toContain("60 s");
		expect(READY_LOG_REASON).toContain("`wait`");
	});
});
