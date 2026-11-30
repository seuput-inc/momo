/**
 * Preview Memory Saver's core on an injected clock and timers: a page hidden for the person's awake hours is freed,
 * sleep does not count, a protected page stays, at most four frees are in flight, off frees nothing, and under critical
 * memory pressure the oldest page hidden ten minutes goes first, one per sample.
 */
import { describe, expect, it, vi } from "vitest";
import {
	DEFAULT_PREVIEW_MEMORY_SAVER_HOURS,
	previewMemorySaverHours,
	previewMemorySaverPolicy,
} from "../../shared/preview-memory-saver";
import {
	AwakeClock,
	MEMORY_SAVER_MAX_PENDING,
	type PageFacts,
	type PageProtection,
	PreviewMemorySaver,
	pageProtection,
	URGENT_HIDDEN_MS,
} from "./memory-saver";

const HOUR = 60 * 60_000;

/** A wall clock and timers the test moves by hand. */
function rig(hours = DEFAULT_PREVIEW_MEMORY_SAVER_HOURS, enabled = true) {
	let wall = 1_000_000;
	let timer: { at: number; fn: () => void } | null = null;
	const clock = new AwakeClock(() => wall);
	const saver = new PreviewMemorySaver(clock, {
		set: (fn, ms) => {
			const entry = { at: wall + ms, fn };
			timer = entry;
			return entry;
		},
		clear: handle => {
			if (timer === handle) timer = null;
		},
	});
	saver.configure(previewMemorySaverPolicy(enabled, hours));
	/** Move the wall clock, firing the timer when it is due (as many times as it re-arms within the move). */
	const advance = async (ms: number) => {
		const end = wall + ms;
		while (timer && timer.at <= end) {
			const due = timer;
			timer = null;
			wall = Math.max(wall, due.at);
			due.fn();
			await Promise.resolve();
			await Promise.resolve();
		}
		wall = end;
		await Promise.resolve();
	};
	return { saver, clock, advance, pending: () => timer };
}

function freer(result: boolean | Promise<boolean> = true) {
	return vi.fn(async (_urgent: boolean) => result);
}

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

describe("Preview Memory Saver", () => {
	it("frees a page hidden for 4 awake hours, not before, and never a shown page", async () => {
		const { saver, advance } = rig();
		const hidden = freer();
		const shown = freer();
		saver.shown("hidden", false, hidden);
		saver.shown("shown", true, shown);
		await advance(4 * HOUR - 1);
		expect(hidden).not.toHaveBeenCalled();
		await advance(1);
		expect(hidden).toHaveBeenCalledWith(false);
		await advance(100 * HOUR);
		expect(hidden).toHaveBeenCalledTimes(1);
		expect(shown).not.toHaveBeenCalled();
	});

	it("starts the hidden time again when the page is shown, and frees it after it is hidden again", async () => {
		const { saver, advance } = rig();
		const free = freer();
		saver.shown("page", false, free);
		await advance(3 * HOUR);
		saver.shown("page", true, free);
		saver.shown("page", false, free);
		await advance(3 * HOUR);
		expect(free).not.toHaveBeenCalled();
		await advance(HOUR);
		expect(free).toHaveBeenCalledTimes(1);
	});

	it("does not count the time the computer slept", async () => {
		const { saver, clock, advance } = rig();
		const free = freer();
		saver.shown("page", false, free);
		await advance(2 * HOUR);
		saver.suspend();
		expect(clock.awake).toBe(false);
		await advance(10 * HOUR);
		expect(free).not.toHaveBeenCalled();
		saver.resume();
		await advance(2 * HOUR - 1);
		expect(free).not.toHaveBeenCalled();
		await advance(1);
		expect(free).toHaveBeenCalledTimes(1);
	});

	it("keeps a page its protection refused for the rest of that hidden time", async () => {
		const { saver, advance } = rig();
		const free = freer(false);
		saver.shown("page", false, free);
		await advance(4 * HOUR);
		expect(free).toHaveBeenCalledTimes(1);
		await advance(20 * HOUR);
		expect(free).toHaveBeenCalledTimes(1);
	});

	it("has at most four frees in flight", async () => {
		const { saver, advance } = rig();
		const settles: ((freed: boolean) => void)[] = [];
		const frees = Array.from({ length: 6 }, () =>
			vi.fn((_urgent: boolean) => {
				const { promise, resolve } = Promise.withResolvers<boolean>();
				settles.push(resolve);
				return promise;
			}),
		);
		for (const [index, free] of frees.entries()) saver.shown(`page-${index}`, false, free);
		await advance(4 * HOUR);
		expect(MEMORY_SAVER_MAX_PENDING).toBe(4);
		expect(frees.filter(free => free.mock.calls.length > 0)).toHaveLength(4);
		settles[0]?.(true);
		// The settle runs a tick later; then the fifth goes.
		await Promise.resolve();
		await advance(0);
		expect(frees.filter(free => free.mock.calls.length > 0)).toHaveLength(5);
	});

	it("frees nothing while it is off, and follows a change of hours at once", async () => {
		const { saver, advance } = rig(4, false);
		const free = freer();
		saver.shown("page", false, free);
		await advance(200 * HOUR);
		expect(free).not.toHaveBeenCalled();
		const again = rig(4);
		again.saver.shown("page", false, free);
		await again.advance(HOUR);
		again.saver.configure(previewMemorySaverPolicy(true, 1));
		await again.advance(0);
		expect(free).toHaveBeenCalledTimes(1);
	});

	it("forgets a closed page", async () => {
		const { saver, advance } = rig();
		const free = freer();
		saver.shown("page", false, free);
		saver.closed("page");
		await advance(5 * HOUR);
		expect(free).not.toHaveBeenCalled();
	});

	it("never frees a page shown again and again (more than 15 returns)", async () => {
		const { saver, advance } = rig();
		const free = freer();
		for (let visit = 0; visit < 16; visit++) {
			saver.shown("page", false, free);
			saver.shown("page", true, free);
		}
		saver.shown("page", false, free);
		await advance(10 * HOUR);
		expect(free).not.toHaveBeenCalled();
	});

	it("under critical pressure frees the oldest page hidden 10 minutes, one per sample", async () => {
		const { saver, advance } = rig();
		const older = freer();
		const newer = freer();
		const fresh = freer();
		saver.shown("older", false, older);
		await advance(60_000);
		saver.shown("newer", false, newer);
		await advance(URGENT_HIDDEN_MS);
		saver.shown("fresh", false, fresh);
		saver.sample("warn");
		expect(older).not.toHaveBeenCalled();
		saver.sample("critical");
		expect(older).toHaveBeenCalledWith(true);
		expect(newer).not.toHaveBeenCalled();
		await advance(0);
		saver.sample("critical");
		expect(newer).toHaveBeenCalledWith(true);
		await advance(0);
		saver.sample("critical");
		expect(fresh).not.toHaveBeenCalled();
	});

	it("keeps the normal deadline of a page that refused an urgent free", async () => {
		const { saver, advance } = rig();
		const free = vi.fn(async (urgent: boolean) => !urgent);
		saver.shown("page", false, free);
		await advance(URGENT_HIDDEN_MS);
		saver.sample("critical");
		await advance(0);
		expect(free.mock.calls).toEqual([[true]]);
		saver.sample("critical");
		expect(free).toHaveBeenCalledTimes(1);
		await advance(4 * HOUR);
		expect(free.mock.calls).toEqual([[true], [false]]);
	});

	it("frees nothing urgently while it is off", () => {
		const { saver } = rig(4, false);
		const free = freer();
		saver.shown("page", false, free);
		saver.sample("critical");
		expect(free).not.toHaveBeenCalled();
	});
});

describe("page protections", () => {
	const quiet = { edited: false, frames: false, pictureInPicture: false, pdf: false, audible: false };
	const clean: PageFacts = {
		gone: false,
		loading: false,
		url: "https://example.test/",
		held: false,
		debugger: false,
		devtools: false,
		page: quiet,
		post: false,
		capturing: false,
		notifications: false,
		backgroundActivity: false,
	};

	it("lets a clean web page go", () => {
		expect(pageProtection(clean, true)).toBeNull();
		expect(pageProtection({ ...clean, url: "http://localhost:5173/" }, true)).toBeNull();
	});

	const cases: [PageProtection, Partial<PageFacts>][] = [
		["gone", { gone: true }],
		["loading", { loading: true }],
		["held", { held: true }],
		["debugger", { debugger: true }],
		["devtools", { devtools: true }],
		["observer", { page: null }],
		["observer", { post: null }],
		["frames", { page: { ...quiet, frames: true } }],
		["edits", { page: { ...quiet, edited: true } }],
		["post", { post: true }],
		["picture-in-picture", { page: { ...quiet, pictureInPicture: true } }],
		["pdf", { page: { ...quiet, pdf: true } }],
		["audio", { page: { ...quiet, audible: true } }],
		["capture", { capturing: true }],
		["url", { url: "omp-visual://v1-abc/index.html" }],
		["url", { url: "" }],
		["notifications", { notifications: true }],
		["background-activity", { backgroundActivity: true }],
	];
	it.each(cases)("keeps a page for %s", (reason, facts) => {
		expect(pageProtection({ ...clean, ...facts }, true)).toBe(reason);
	});

	it("lets an urgent free past the idle-only protections, never past the others", () => {
		expect(pageProtection({ ...clean, notifications: true }, false)).toBeNull();
		expect(pageProtection({ ...clean, backgroundActivity: true }, false)).toBeNull();
		expect(pageProtection({ ...clean, capturing: true }, false)).toBe("capture");
		expect(pageProtection({ ...clean, page: { ...quiet, audible: true } }, false)).toBe("audio");
	});
});
