import { afterEach, describe, expect, it, vi } from "vitest";
import {
	CALM_MAX_MS,
	CALM_MS,
	CUE_STEP_MS,
	installCueClock,
	JANK_FRAMES,
	JANK_WINDOW_MS,
	LONG_FRAME_MS,
	PROBE_EVERY_MS,
	PROBE_FRAMES,
	RELAPSE_MS,
} from "./cue-clock";

/** An animation as the clock reads and writes it. */
class FakeAnimation {
	playState: AnimationPlayState = "running";
	playbackRate = 1;
	currentTime: number | null = 0;
	constructor(
		public startTime: number | null,
		readonly iterations: number,
	) {}
	readonly effect = { getComputedTiming: () => ({ iterations: this.iterations }) };
}

interface FakeEntry {
	startTime: number;
	duration: number;
}

/**
 * A window as the clock sees it. `frames` gives it frame callbacks the test paints one by one; `entryTypes` gives it a
 * PerformanceObserver that reports those kinds (Chromium: long animation frames and long tasks), fed by `report`.
 */
function fakeView(animations: FakeAnimation[], options: { frames?: boolean; entryTypes?: string[] } = {}) {
	const now = { at: 1000 };
	const attributeWatchers: Array<() => void> = [];
	const doc = Object.assign(new EventTarget(), {
		visibilityState: "visible" as DocumentVisibilityState,
		focused: true,
		hasFocus() {
			return this.focused;
		},
		getAnimations: () => animations,
		documentElement: { dataset: {} as Record<string, string | undefined> },
		timeline: {
			get currentTime() {
				return now.at;
			},
		},
	});
	/** Main marks `html[data-gpu]`; the clock watches the attribute. */
	const markGpu = (value: string | undefined) => {
		doc.documentElement.dataset.gpu = value;
		for (const watcher of attributeWatchers) watcher();
	};
	const frameRequests = new Map<number, (at: number) => void>();
	let nextFrame = 1;
	const observers = new Map<object, { type: string; callback: (list: { getEntries(): FakeEntry[] }) => void }>();
	const view = Object.assign(new EventTarget(), {
		document: doc,
		setTimeout: (fn: () => void, ms: number) => setTimeout(fn, ms),
		clearTimeout: (id: number | undefined) => clearTimeout(id),
		setInterval: (fn: () => void, ms: number) => setInterval(fn, ms),
		clearInterval: (id: number | undefined) => clearInterval(id),
		performance: { now: () => now.at },
		MutationObserver: class {
			constructor(readonly callback: () => void) {}
			observe() {
				attributeWatchers.push(this.callback);
			}
			disconnect() {
				attributeWatchers.splice(attributeWatchers.indexOf(this.callback), 1);
			}
		},
		...(options.frames && {
			requestAnimationFrame: (callback: (at: number) => void) => {
				frameRequests.set(nextFrame, callback);
				return nextFrame++;
			},
			cancelAnimationFrame: (id: number) => frameRequests.delete(id),
		}),
		...(options.entryTypes && {
			PerformanceObserver: class {
				static supportedEntryTypes = options.entryTypes;
				constructor(readonly callback: (list: { getEntries(): FakeEntry[] }) => void) {}
				observe({ type }: { type: string }) {
					observers.set(this, { type, callback: this.callback });
				}
				disconnect() {
					observers.delete(this);
				}
			},
		}),
	});
	/** The display paints its next frame `interval` ms after the last: every waiting frame callback runs. */
	const paint = (interval: number) => {
		now.at += interval;
		const waiting = [...frameRequests.values()];
		frameRequests.clear();
		for (const callback of waiting) callback(now.at);
	};
	/** The engine reports frames, each `[start, duration]` on the page's clock. */
	const report = (...frames: Array<[number, number]>) => {
		const entries = frames.map(([startTime, duration]) => ({ startTime, duration }));
		for (const { callback } of [...observers.values()]) callback({ getEntries: () => entries });
	};
	/** Time passes for the page's clock and its timers alike. */
	const elapse = async (ms: number) => {
		now.at += ms;
		await vi.advanceTimersByTimeAsync(ms);
	};
	return {
		view: view as unknown as Window,
		doc,
		now,
		markGpu,
		paint,
		report,
		elapse,
		frameRequests: () => frameRequests.size,
		observing: () => [...observers.values()].map(({ type }) => type),
	};
}

afterEach(() => vi.useRealTimers());

describe("installCueClock", () => {
	it("holds every loop while the window is visible and unfocused and moves them together, ten times a second", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(400, Number.POSITIVE_INFINITY);
		const other = new FakeAnimation(700, Number.POSITIVE_INFINITY);
		const once = new FakeAnimation(900, 1);
		const { view, doc, now } = fakeView([loop, other, once]);
		const uninstall = installCueClock(view);
		await vi.advanceTimersByTimeAsync(0);
		// Focused: nothing is touched.
		expect(loop.playbackRate).toBe(1);

		doc.focused = false;
		view.dispatchEvent(new Event("blur"));
		await vi.advanceTimersByTimeAsync(0);
		expect([loop.playbackRate, other.playbackRate, once.playbackRate]).toEqual([0, 0, 1]);
		// Still "running": only its pace is held.
		expect(loop.playState).toBe("running");
		expect(loop.currentTime).toBe(600);

		now.at = 1250;
		await vi.advanceTimersByTimeAsync(CUE_STEP_MS);
		expect([loop.currentTime, other.currentTime]).toEqual([850, 550]);

		doc.focused = true;
		view.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		// Its own pace again, on the phase it had all along.
		expect([loop.playbackRate, loop.startTime]).toEqual([1, 400]);
		now.at = 2000;
		await vi.advanceTimersByTimeAsync(CUE_STEP_MS * 3);
		expect(loop.currentTime).toBe(850);
		uninstall();
	});

	it("lets every loop go when the window is hidden, and on uninstall", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(0, Number.POSITIVE_INFINITY);
		const { view, doc } = fakeView([loop]);
		const uninstall = installCueClock(view);
		doc.focused = false;
		view.dispatchEvent(new Event("blur"));
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(0);
		doc.visibilityState = "hidden";
		doc.dispatchEvent(new Event("visibilitychange"));
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);
		doc.visibilityState = "visible";
		doc.dispatchEvent(new Event("visibilitychange"));
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(0);
		uninstall();
		expect(loop.playbackRate).toBe(1);
	});

	it("holds the loops while the document composites in software, focused or not, from the moment main marks it", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(400, Number.POSITIVE_INFINITY);
		const once = new FakeAnimation(900, 1);
		const { view, doc, now, markGpu } = fakeView([loop, once]);
		const uninstall = installCueClock(view);
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);

		markGpu("software");
		await vi.advanceTimersByTimeAsync(0);
		expect([loop.playbackRate, once.playbackRate, loop.playState]).toEqual([0, 1, "running"]);
		now.at = 1250;
		await vi.advanceTimersByTimeAsync(CUE_STEP_MS);
		expect(loop.currentTime).toBe(850);
		// Focus changes nothing there: the CPU paints every frame whoever has the keyboard.
		doc.focused = false;
		view.dispatchEvent(new Event("blur"));
		doc.focused = true;
		view.dispatchEvent(new Event("focus"));
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(0);
		// Hidden, the loops rest on their own (data-paused) and the clock stops.
		doc.visibilityState = "hidden";
		doc.dispatchEvent(new Event("visibilitychange"));
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);

		doc.visibilityState = "visible";
		markGpu(undefined);
		await vi.advanceTimersByTimeAsync(0);
		expect([loop.playbackRate, loop.startTime]).toEqual([1, 400]);
		uninstall();
	});

	it("holds every loop at ten frames a second while the page keeps dropping frames, keeps it moving, and gives its pace back after a calm", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(400, Number.POSITIVE_INFINITY);
		const page = fakeView([loop], { frames: true });
		const uninstall = installCueClock(page.view);
		await vi.advanceTimersByTimeAsync(0);
		// The frames are timed a few at a time, never at every vsync.
		expect(page.frameRequests()).toBe(0);
		await page.elapse(PROBE_EVERY_MS);
		expect(page.frameRequests()).toBe(1);
		// A smooth display holds nothing.
		for (let frame = 0; frame <= PROBE_FRAMES; frame++) page.paint(16);
		await vi.advanceTimersByTimeAsync(0);
		expect([loop.playbackRate, page.frameRequests()]).toEqual([1, 0]);

		await page.elapse(PROBE_EVERY_MS);
		// The sample's first frame, which the next is timed from; then long frames, one short of the bar.
		page.paint(16);
		for (let frame = 1; frame < JANK_FRAMES; frame++) page.paint(LONG_FRAME_MS + 30);
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);
		page.paint(LONG_FRAME_MS + 30);
		await vi.advanceTimersByTimeAsync(0);
		// Held, still running, and no frame is timed meanwhile.
		expect([loop.playbackRate, loop.playState, page.frameRequests()]).toEqual([0, "running", 0]);
		// The working cue never stops: each step of the clock moves it to where it would be.
		const seen: Array<number | null> = [];
		for (let step = 0; step < 3; step++) {
			await page.elapse(CUE_STEP_MS);
			seen.push(loop.currentTime);
		}
		const at = page.now.at - 400;
		expect(seen).toEqual([at - 2 * CUE_STEP_MS, at - CUE_STEP_MS, at]);
		await page.elapse(PROBE_EVERY_MS);
		expect(page.frameRequests()).toBe(0);

		// The calm gives it back its own pace on its own phase, and the frames are timed again.
		await page.elapse(CALM_MS - 3 * CUE_STEP_MS - PROBE_EVERY_MS - 1);
		expect(loop.playbackRate).toBe(0);
		// (A change a timer queues applies a task later: fake timers run it a millisecond on.)
		await page.elapse(2);
		expect([loop.playbackRate, loop.startTime]).toEqual([1, 400]);
		await page.elapse(PROBE_EVERY_MS);
		expect(page.frameRequests()).toBe(1);
		uninstall();
	});

	it("never holds the loops for a hitch: one long stall, frames just under the bar, or long frames spread wider than the window", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(0, Number.POSITIVE_INFINITY);
		const page = fakeView([loop], { entryTypes: ["long-animation-frame"] });
		const uninstall = installCueClock(page.view);
		await vi.advanceTimersByTimeAsync(0);
		// One stall (a collection, a big commit) is one long frame however long it is.
		page.report([page.now.at, 900]);
		const short = page.now.at + 1000;
		page.report(
			...Array.from({ length: JANK_FRAMES * 2 }, (_, frame): [number, number] => [
				short + frame * 60,
				LONG_FRAME_MS - 1,
			]),
		);
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);

		await page.elapse(JANK_WINDOW_MS * 2);
		const spacing = JANK_WINDOW_MS / (JANK_FRAMES - 1) + 1;
		for (let frame = 0; frame < JANK_FRAMES * 3; frame++) {
			page.report([page.now.at, LONG_FRAME_MS]);
			await page.elapse(spacing);
		}
		expect(loop.playbackRate).toBe(1);
		uninstall();
	});

	it("counts the engine's long frames, a frame the sample also timed once, and stays held while they keep coming", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(0, Number.POSITIVE_INFINITY);
		const page = fakeView([loop], { frames: true, entryTypes: ["longtask", "long-animation-frame"] });
		const uninstall = installCueClock(page.view);
		await vi.advanceTimersByTimeAsync(0);
		// Long animation frames are the better report where the engine has both.
		expect(page.observing()).toEqual(["long-animation-frame"]);
		await page.elapse(PROBE_EVERY_MS);
		page.paint(16);
		const from = page.now.at;
		for (let frame = 0; frame < 3; frame++) page.paint(80);
		// The engine reports the same three frames, a little later.
		page.report([from + 10, 60], [from + 90, 60], [from + 170, 60]);
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);
		// Two frames only the engine saw make five; the sixth holds the loops.
		const after = page.now.at;
		page.report([after + 10, 60], [after + 80, 60]);
		await vi.advanceTimersByTimeAsync(0);
		expect(loop.playbackRate).toBe(1);
		page.report([after + 150, 60]);
		await vi.advanceTimersByTimeAsync(0);
		expect([loop.playbackRate, page.frameRequests()]).toEqual([0, 0]);

		// A long frame while held starts the calm over.
		await page.elapse(CALM_MS - 1);
		page.report([page.now.at, 80]);
		await page.elapse(CALM_MS - 1);
		expect(loop.playbackRate).toBe(0);
		await page.elapse(2);
		expect(loop.playbackRate).toBe(1);
		uninstall();
	});

	it("waits twice the last calm when the page drops frames again soon after, up to the ceiling, and the first calm after a long free spell", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(0, Number.POSITIVE_INFINITY);
		const page = fakeView([loop], { entryTypes: ["long-animation-frame"] });
		const uninstall = installCueClock(page.view);
		await vi.advanceTimersByTimeAsync(0);
		const jank = async () => {
			const at = page.now.at;
			page.report(...Array.from({ length: JANK_FRAMES }, (_, frame): [number, number] => [at + frame * 100, 80]));
			await vi.advanceTimersByTimeAsync(0);
			expect(loop.playbackRate).toBe(0);
		};
		/** The loops stay held for `calm` after the last long frame, then get their pace back. */
		const heldFor = async (calm: number) => {
			await page.elapse(calm - 1);
			expect(loop.playbackRate).toBe(0);
			await page.elapse(2);
			expect(loop.playbackRate).toBe(1);
		};
		for (const times of [1, 2, 4, 8, 16, 32]) {
			await jank();
			await heldFor(Math.min(CALM_MS * times, CALM_MAX_MS));
			await page.elapse(RELAPSE_MS / 2);
		}
		await page.elapse(RELAPSE_MS);
		await jank();
		await heldFor(CALM_MS);
		uninstall();
	});

	it("times no frame while nothing loops or the loops are held anyway, and starts again when a loop starts", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(0, Number.POSITIVE_INFINITY);
		const animations = [new FakeAnimation(0, 1)];
		const page = fakeView(animations, { frames: true });
		const uninstall = installCueClock(page.view);
		await vi.advanceTimersByTimeAsync(0);
		await page.elapse(PROBE_EVERY_MS);
		// Nothing loops: no frame asked for, and nothing scheduled to look again.
		expect([page.frameRequests(), vi.getTimerCount()]).toEqual([0, 0]);
		animations.push(loop);
		page.doc.dispatchEvent(new Event("animationstart"));
		await page.elapse(PROBE_EVERY_MS);
		expect(page.frameRequests()).toBe(1);

		// Unfocused, focus holds the loops: the sample stops.
		page.doc.focused = false;
		page.view.dispatchEvent(new Event("blur"));
		await vi.advanceTimersByTimeAsync(0);
		expect([loop.playbackRate, page.frameRequests()]).toEqual([0, 0]);
		await page.elapse(PROBE_EVERY_MS * 2);
		expect(page.frameRequests()).toBe(0);
		// Under software compositing too, focused or not.
		page.markGpu("software");
		page.doc.focused = true;
		page.view.dispatchEvent(new Event("focus"));
		await page.elapse(PROBE_EVERY_MS * 2);
		expect(page.frameRequests()).toBe(0);
		page.markGpu(undefined);
		await page.elapse(PROBE_EVERY_MS);
		expect(page.frameRequests()).toBe(1);
		// Hidden, nothing is drawn to time.
		page.doc.visibilityState = "hidden";
		page.doc.dispatchEvent(new Event("visibilitychange"));
		await page.elapse(PROBE_EVERY_MS * 2);
		expect(page.frameRequests()).toBe(0);
		uninstall();
	});

	it("leaves no observer, timer or frame request behind on uninstall, even with a change still queued", async () => {
		vi.useFakeTimers();
		const loop = new FakeAnimation(0, Number.POSITIVE_INFINITY);
		const page = fakeView([loop], { frames: true, entryTypes: ["longtask"] });
		let uninstall = installCueClock(page.view);
		// An engine with long tasks only reports those.
		expect(page.observing()).toEqual(["longtask"]);
		await vi.advanceTimersByTimeAsync(0);
		await page.elapse(PROBE_EVERY_MS);
		expect(page.frameRequests()).toBe(1);
		uninstall();
		expect([page.observing(), page.frameRequests(), vi.getTimerCount(), loop.playbackRate]).toEqual([[], 0, 0, 1]);

		// Dropping frames, its calm pending and the hold not yet applied.
		uninstall = installCueClock(page.view);
		await vi.advanceTimersByTimeAsync(0);
		const at = page.now.at;
		page.report(...Array.from({ length: JANK_FRAMES }, (_, frame): [number, number] => [at + frame * 100, 80]));
		uninstall();
		await page.elapse(CALM_MS);
		expect([page.observing(), page.frameRequests(), vi.getTimerCount(), loop.playbackRate]).toEqual([[], 0, 0, 1]);

		// A window with neither frame callbacks nor an observer (a test's DOM, an old engine), unfocused from the start
		// and uninstalled before its first look ran: nothing is held after.
		const bare = fakeView([loop]);
		bare.doc.focused = false;
		uninstall = installCueClock(bare.view);
		uninstall();
		await vi.advanceTimersByTimeAsync(CUE_STEP_MS);
		expect([vi.getTimerCount(), loop.playbackRate]).toEqual([0, 1]);
	});
});
