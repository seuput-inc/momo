import { describe, expect, it } from "vitest";
import { DEFAULT_IDLE_STOP_MINUTES, IDLE_STOP_MINUTE_CHOICES, IDLE_STOP_NEVER, idleStopMinutes } from "./idle-stop";

describe("idle stop setting", () => {
	it("offers Orca's choices and defaults to 30 minutes", () => {
		expect(IDLE_STOP_MINUTE_CHOICES).toEqual([15, 30, 60, 120, 240, 480, 1440, IDLE_STOP_NEVER]);
		expect(DEFAULT_IDLE_STOP_MINUTES).toBe(30);
		expect(idleStopMinutes(undefined)).toBe(30);
	});

	it("reads a stored choice, Never included, and anything unusable as the default", () => {
		expect(idleStopMinutes(120)).toBe(120);
		expect(idleStopMinutes(IDLE_STOP_NEVER)).toBe(IDLE_STOP_NEVER);
		for (const bad of [-5, Number.NaN, Number.POSITIVE_INFINITY, "60", null, true])
			expect(idleStopMinutes(bad)).toBe(30);
	});
});
