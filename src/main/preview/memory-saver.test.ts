import { describe, expect, it } from "vitest";
import { previewMemorySaverHours, previewMemorySaverPolicy } from "../../shared/preview-memory-saver";
import { PreviewMemorySaver } from "./memory-saver";

const HOUR = 60 * 60_000;

describe("Preview Memory Saver hours", () => {
	it("defaults to on and 4 hours and keeps whole hours within 1..168", () => {
		expect(previewMemorySaverPolicy(undefined, undefined)).toEqual({ enabled: true, idleMs: 4 * HOUR });
		expect(previewMemorySaverPolicy(false, 4).enabled).toBe(false);
		expect(previewMemorySaverHours(0)).toBe(1);
		expect(previewMemorySaverHours(-3)).toBe(1);
		expect(previewMemorySaverHours(500)).toBe(168);
		expect(previewMemorySaverHours(168)).toBe(168);
		expect(previewMemorySaverHours(2.6)).toBe(3);
		for (const bad of ["8", Number.NaN, null, undefined, Number.POSITIVE_INFINITY])
			expect(previewMemorySaverHours(bad)).toBe(4);
	});
});

describe("Preview Memory Saver inputs", () => {
	it("forwards the policy, sleep, wake and pressure to the shell's tab table", () => {
		const sent: Record<string, unknown>[] = [];
		const saver = new PreviewMemorySaver(params => sent.push(params));
		saver.configure(previewMemorySaverPolicy(true, 2));
		saver.suspend();
		saver.resume();
		saver.sample("critical");
		saver.sample(undefined);
		expect(sent).toEqual([
			{ op: "configure", enabled: true, idleMs: 2 * HOUR },
			{ op: "suspend" },
			{ op: "resume" },
			{ op: "sample", pressure: "critical" },
			{ op: "sample", pressure: null },
		]);
	});
});
