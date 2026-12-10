import { describe, expect, it, vi } from "vitest";
import { previewMemorySaverHours, previewMemorySaverPolicy } from "../../shared/preview-memory-saver";
import { hub } from "../core/hub";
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

it("replays a lost visibility report and invalidates an in-flight read when a page is shown then hidden", async () => {
	vi.useFakeTimers();
	try {
		const saver = new PreviewMemorySaver();
		const reading = Promise.withResolvers<void>();
		const free = vi.fn(async (_urgent: boolean, current: () => boolean) => {
			await reading.promise;
			return current();
		});
		vi.spyOn(hub(), "callOnce").mockImplementationOnce(() => {
			throw new Error("reply lost");
		});
		saver.shown("page", false, free);
		await vi.advanceTimersByTimeAsync(4 * HOUR);
		expect(free).toHaveBeenCalledTimes(1);
		saver.shown("page", true, free);
		saver.shown("page", false, free);
		reading.resolve();
		await expect(free.mock.results[0]?.value).resolves.toBe(false);
		await vi.advanceTimersByTimeAsync(4 * HOUR);
		await expect(free.mock.results[1]?.value).resolves.toBe(true);
	} finally {
		vi.restoreAllMocks();
		vi.useRealTimers();
	}
});
