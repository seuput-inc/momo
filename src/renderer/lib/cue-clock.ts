/**
 * The working cues loop for as long as work runs (a title's light, `common/LiveShimmer.tsx`, the composer's particles,
 * the sidebar's arcs, `common/WorkingArc.tsx`; the work card's sweep and rings, the board's pulse, spinners). A running
 * compositor animation has the compositor, Viz and the GPU draw a frame at every vsync, up to 120 a second on a
 * ProMotion display, whether or not its value changed (a `steps()` easing measured no saving): with five sessions
 * working that is about a third of a GPU core (e2e/load-performance.e2e.ts, 30 Oct 2026: GPU 34 % with every loop
 * running, 4 % with none).
 *
 * While the window is on screen but not focused (the person works in another app, often the very tools the agents
 * run), every looping animation is held (playback rate 0, so its play state stays `running`) and one clock moves them
 * all together every `CUE_STEP_MS` to where they would be: they keep moving (the owner reads a still cue as stalled)
 * at ten frames a second, all on the same frame. Focus gives them back their own pace on the same phase. A hidden window
 * draws nothing anyway, so the clock stops there (the cues also rest, `data-paused`).
 *
 * Under software compositing (`html[data-gpu="software"]`, set by main once Chromium reports: no GPU, a crash
 * fallback, a CI runner) every frame is painted on the CPU, so the same clock holds the loops at ten frames a second
 * focused or not. Until 4 Nov 2026 the CSS rested every loop there (a still 270° arc, a still spinner): the owner's
 * Windows PC falls back to software after a GPU process crash, and read the still cues as the app having stopped.
 *
 * The same clock holds them while the page keeps dropping frames, whatever main knows: a weak GPU, WebView2 compositing
 * in software without a crash main could see (the shell reports only what the app asked of the GPU, tauri-shell
 * `gpu.rs`), a heavy stream on a slow PC. `JANK_FRAMES` long frames (`LONG_FRAME_MS` or more) within `JANK_WINDOW_MS`
 * hold them, never one hitch; `CALM_MS` without a long frame gives their pace back, and a page that drops frames again
 * soon after (`RELAPSE_MS`) waits twice the last calm (up to `CALM_MAX_MS`), so one that janks only at full pace
 * settles at ten frames a second instead of flipping. Long frames come from Chromium's long animation frames (else its
 * long tasks), which cost nothing, and from a short sample of the page's own frames while the loops run at their own
 * pace on screen, which also sees a compositor that falls behind (the main thread never reports that) and is all WebKit
 * has.
 */

/** How often the shared clock moves the held loops: ten frames a second. */
export const CUE_STEP_MS = 100;

/** A frame of this many milliseconds or more (under 20 a second) is long: Chromium's own bar for long animation frames. */
export const LONG_FRAME_MS = 50;
/** This many long frames within `JANK_WINDOW_MS` hold the loops: sustained jank, never one collection or one commit. */
export const JANK_FRAMES = 6;
export const JANK_WINDOW_MS = 3_000;
/** The loops get their own pace back once no long frame came for this long. */
export const CALM_MS = 10_000;
/** Held again within this long of getting their pace back, they wait twice the last calm, up to `CALM_MAX_MS`. */
export const RELAPSE_MS = 60_000;
export const CALM_MAX_MS = 160_000;
/**
 * While the loops run at their own pace on screen, `PROBE_FRAMES` of the page's frames are timed every
 * `PROBE_EVERY_MS`, never continuously: a frame callback at every vsync would wake the page's thread as often as the
 * loops it watches.
 */
export const PROBE_EVERY_MS = 2_000;
export const PROBE_FRAMES = 8;

/** A CSS animation can outlive its element, even before its play state turns idle. */
function attachedEffect(animation: Animation): AnimationEffect | null {
	const effect = animation.effect as KeyframeEffect | null;
	return effect && "target" in effect && !effect.target?.isConnected ? null : effect;
}

/** An endless animation on its own clock: what the cue clock holds. */
function isLoop(animation: Animation): boolean {
	return (
		animation.playState === "running" &&
		animation.playbackRate !== 0 &&
		attachedEffect(animation)?.getComputedTiming().iterations === Number.POSITIVE_INFINITY
	);
}

/**
 * Whether the page keeps dropping frames, with the hysteresis above. `changed` hears each turn of `janky`; `loops` says
 * whether anything loops, since a page with nothing looping has nothing to sample.
 */
class FramePace {
	/** The page keeps dropping frames: the loops are held while it does. */
	janky = false;
	readonly #view: Window;
	readonly #loops: () => boolean;
	readonly #changed: () => void;
	readonly #observer: PerformanceObserver | undefined;
	/** The long frames of the last `JANK_WINDOW_MS`, each as [start, end] on the performance clock. */
	#recent: Array<readonly [number, number]> = [];
	/** Engine reports arrive in batches. Don't mistake time spent stepping held loops for fresh jank. */
	readonly #clockWork: Array<readonly [number, number]> = [];
	#calm = CALM_MS;
	#calmTimer: number | undefined;
	#freedAt = Number.NEGATIVE_INFINITY;
	/** Frames are sampled (the loops run at their own pace on screen), and what the sample has pending. */
	#sampling = false;
	/** Sampling found nothing looping and waits for a loop to start, asking for no timer and no frame meanwhile. */
	#idle = false;
	#probeTimer: number | undefined;
	#frame: number | undefined;

	constructor(view: Window, loops: () => boolean, changed: () => void) {
		this.#view = view;
		this.#loops = loops;
		this.#changed = changed;
		// A real window brings its observer where the engine reports long frames (Chromium, so WebView2); WebKit reports
		// neither kind, a test's fake view brings none.
		const Observer =
			"PerformanceObserver" in view
				? (view.PerformanceObserver as typeof PerformanceObserver | undefined)
				: undefined;
		const kinds = Observer?.supportedEntryTypes ?? [];
		const type = ["long-animation-frame", "longtask"].find(kind => kinds.includes(kind));
		if (Observer && type) {
			this.#observer = new Observer(list => {
				for (const { startTime, duration } of list.getEntries()) {
					if (duration < LONG_FRAME_MS) continue;
					const end = startTime + duration;
					let outside = duration;
					for (const [from, until] of this.#clockWork)
						outside -= Math.max(0, Math.min(end, until) - Math.max(startTime, from));
					if (outside >= LONG_FRAME_MS) this.#long(startTime, end);
				}
			});
			this.#observer.observe({ type });
		}
	}

	clockWorkedSince(start: number) {
		if (!this.#observer) return;
		const end = this.#view.performance.now();
		if (end <= start) return;
		while (this.#clockWork.length && this.#clockWork[0][1] < end - JANK_WINDOW_MS) this.#clockWork.shift();
		this.#clockWork.push([start, end]);
	}

	/** A frame that ran from `start` to `end`. One the sample and Chromium both saw counts once. */
	#long(start: number, end: number) {
		if (this.janky) {
			// Still dropping frames: the calm starts over.
			this.#waitCalm();
			return;
		}
		const recent = this.#recent.filter(([, until]) => until > end - JANK_WINDOW_MS);
		if (!recent.some(([from, until]) => from < end && start < until)) recent.push([start, end]);
		this.#recent = recent;
		if (recent.length < JANK_FRAMES) return;
		const now = this.#view.performance.now();
		this.#calm = now - this.#freedAt < RELAPSE_MS ? Math.min(this.#calm * 2, CALM_MAX_MS) : CALM_MS;
		this.#recent = [];
		this.janky = true;
		this.#waitCalm();
		this.#changed();
	}

	#waitCalm() {
		this.#view.clearTimeout(this.#calmTimer);
		this.#calmTimer = this.#view.setTimeout(() => {
			this.#calmTimer = undefined;
			this.janky = false;
			this.#freedAt = this.#view.performance.now();
			this.#changed();
		}, this.#calm);
	}

	/** Sample the page's frames while `on` (the loops run at their own pace on screen); stop otherwise. */
	sample(on: boolean) {
		if (on === this.#sampling || typeof this.#view.requestAnimationFrame !== "function") return;
		this.#sampling = on;
		if (on) this.#next();
		else this.#stop();
	}

	/** A loop started: sampling that had nothing to watch resumes. */
	loopStarted() {
		if (!this.#idle) return;
		this.#idle = false;
		this.#next();
	}

	#next() {
		this.#probeTimer = this.#view.setTimeout(() => {
			this.#probeTimer = undefined;
			if (!this.#loops()) {
				this.#idle = true;
				return;
			}
			let last: number | undefined;
			let left = PROBE_FRAMES;
			const frame = (at: number) => {
				this.#frame = undefined;
				if (last !== undefined) {
					if (at - last >= LONG_FRAME_MS) this.#long(last, at);
					left -= 1;
				}
				last = at;
				if (!this.#sampling) return;
				if (left > 0) this.#frame = this.#view.requestAnimationFrame(frame);
				else this.#next();
			};
			this.#frame = this.#view.requestAnimationFrame(frame);
		}, PROBE_EVERY_MS);
	}

	#stop() {
		this.#view.clearTimeout(this.#probeTimer);
		if (this.#frame !== undefined) this.#view.cancelAnimationFrame(this.#frame);
		this.#probeTimer = undefined;
		this.#frame = undefined;
		this.#idle = false;
	}

	dispose() {
		this.#observer?.disconnect();
		this.#view.clearTimeout(this.#calmTimer);
		this.#calmTimer = undefined;
		this.#sampling = false;
		this.#stop();
	}
}

/**
 * Follow the window's focus, compositing and frame pace for every looping animation of `view`'s document: held and
 * moved by one clock while visible and unfocused, while the document composites in software or while it keeps dropping
 * frames; their own pace otherwise. A loop that starts meanwhile (a session starts working) joins at its
 * `animationstart`. Returns the uninstall, which gives every held loop its pace back and leaves no observer, timer or
 * frame request behind.
 */
export function installCueClock(view: Window = window): () => void {
	const doc = view.document;
	if (typeof doc.getAnimations !== "function") return () => undefined;
	/** Each held loop and its start time on the document clock: where it would be is `now - start`. */
	const held = new Map<Animation, number>();
	const pace = new FramePace(
		view,
		() => doc.getAnimations().some(isLoop),
		() => later(),
	);
	let holding = false;
	let timer: number | undefined;
	const tick = () => update("tick");
	const update = (mode: "hold" | "tick" | "release") => {
		if (mode !== "hold" && !held.size) return;
		const began = view.performance.now();
		const now = Number(doc.timeline.currentTime ?? began);
		const paused: Animation[] = [];
		const joining: Animation[] = [];

		// Read the whole batch first. Even playState can flush WebKit's pending styles and compositing
		// changes. A seek between two reads would force that work once per animation, every 100 ms.
		for (const animation of held.keys()) {
			const state = animation.playState;
			if (state !== "idle" && state !== "finished" && attachedEffect(animation)) {
				if (state === "running") continue;
				if (animation.playbackRate === 0) paused.push(animation);
			}
			held.delete(animation);
		}
		if (mode === "hold") {
			for (const animation of doc.getAnimations()) {
				if (held.has(animation) || !isLoop(animation)) continue;
				let start = animation.startTime;
				// A CSS resume can still be pending until the next paint. Its held time already gives the phase.
				if (start === null) {
					const elapsed = animation.currentTime;
					if (!animation.pending || elapsed === null) continue;
					start = now - Number(elapsed);
				}
				held.set(animation, Number(start));
				joining.push(animation);
			}
		}

		// Writes only. Give an externally paused loop its rate back without seeking or restarting it.
		for (const animation of paused) animation.playbackRate = 1;
		for (const animation of joining) animation.playbackRate = 0;
		if (mode === "release") {
			for (const [animation, start] of held) {
				animation.playbackRate = 1;
				animation.startTime = start;
			}
			held.clear();
		} else {
			for (const [animation, start] of held) animation.currentTime = now - start;
		}
		if (held.size) timer ??= view.setInterval(tick, CUE_STEP_MS);
		else if (timer !== undefined) {
			view.clearInterval(timer);
			timer = undefined;
		}
		pace.clockWorkedSince(began);
	};
	let queued: number | undefined;
	const sync = () => {
		queued = undefined;
		const visible = doc.visibilityState === "visible";
		// hasFocus() also holds while focus sits in a child frame (a preview), where window blur fires.
		const away = visible && !doc.hasFocus();
		const software = visible && doc.documentElement.dataset.gpu === "software";
		holding = away || software || (visible && pace.janky);
		// The frames are timed only while the loops run at their own pace on screen.
		pace.sample(visible && !holding);
		update(holding ? "hold" : "release");
	};
	const later = () => {
		queued ??= view.setTimeout(sync, 0);
	};
	const onStart = () => {
		// With no active loops a hold owns no timer.
		if (holding) later();
		else pace.loopStarted();
	};
	view.addEventListener("focus", later);
	view.addEventListener("blur", later);
	doc.addEventListener("visibilitychange", later);
	doc.addEventListener("animationstart", onStart, true);
	// The shell can mark software compositing after first paint. CSS resuming a paused loop (a title,
	// an arc or a particle field) fires no animationstart, so also watch for its pause marker going away.
	const Observer = "MutationObserver" in view ? (view.MutationObserver as typeof MutationObserver) : MutationObserver;
	const changes = new Observer(records => {
		if (records.some(record => record.attributeName === "data-gpu")) later();
		else if (records.some(({ target }) => target.isConnected && !(target as Element).hasAttribute("data-paused")))
			onStart();
	});
	changes.observe(doc.documentElement, {
		attributes: true,
		subtree: true,
		attributeFilter: ["data-gpu", "data-paused"],
	});
	later();
	return () => {
		view.removeEventListener("focus", later);
		view.removeEventListener("blur", later);
		doc.removeEventListener("visibilitychange", later);
		doc.removeEventListener("animationstart", onStart, true);
		changes.disconnect();
		// A sync still queued would hold the loops again after the uninstall, with a clock nobody stops.
		view.clearTimeout(queued);
		queued = undefined;
		pace.dispose();
		update("release");
	};
}
