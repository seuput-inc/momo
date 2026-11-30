/**
 * Preview Memory Saver: a Preview tab left hidden for the person's awake hours (`shared/preview-memory-saver.ts`,
 * default 4) gives its page back, and the tab loads its address again when it is shown, with a note that it was freed
 * to save memory (`host.ts` frees and wakes; this file decides when). Time asleep does not count. At most
 * `MEMORY_SAVER_MAX_PENDING` frees are in flight. Under critical memory pressure (the memory watch's sample) the page
 * hidden longest, at least `URGENT_HIDDEN_MS`, goes early, one per sample. A protected page (`pageProtection`) is
 * never freed: the host reads its facts at the moment of the free, and a page it refused stays for the rest of that
 * hidden time (an urgent refusal keeps its normal deadline).
 *
 * After Orca's Memory Saver, stablyai/orca `src/main/browser/guest-lifecycle/browser-page-idle-discard.ts`,
 * `browser-page-idle-episode.ts`, `browser-page-urgent-discard.ts`, `browser-page-memory.ts`,
 * `manager/registration/browser-guest-discard-protection.ts` and `browser-guest-idle-protection.ts` at d75eb51c, MIT;
 * re-implemented.
 */
import { type PreviewMemorySaverPolicy, previewMemorySaverPolicy } from "../../shared/preview-memory-saver";
import type { MemoryPressure } from "../memory-sampler";

/** Frees in flight at once (Orca's bound on pending discard requests). */
export const MEMORY_SAVER_MAX_PENDING = 4;
/** Under critical pressure a page hidden at least this long may go before its hours (Chromium's urgent discarding). */
export const URGENT_HIDDEN_MS = 10 * 60_000;
/** A page shown again more often than this is one the person keeps coming back to: it is never freed. */
export const MAX_REVISITS = 15;

/** Why a page stays; Orca's protection reasons. */
export type PageProtection =
	| "gone"
	| "loading"
	| "held"
	| "debugger"
	| "devtools"
	| "observer"
	| "frames"
	| "edits"
	| "post"
	| "picture-in-picture"
	| "pdf"
	| "audio"
	| "capture"
	| "url"
	| "notifications"
	| "background-activity";

/** What the host knows of a page when it is about to be freed. */
export interface PageFacts {
	/** Destroyed or crashed. */
	gone: boolean;
	loading: boolean;
	url: string;
	/** The agent's browser or a sign-in prompt holds it, or it shows the agent's visual. */
	held: boolean;
	debugger: boolean;
	devtools: boolean;
	/** The page's own read (page-scripts `memoryFacts`); null when it did not answer. */
	page: { edited: boolean; frames: boolean; pictureInPicture: boolean; pdf: boolean; audible: boolean } | null;
	/** The shown entry came from a form submission (a reload would send another request); null when unknown. */
	post: boolean | null;
	/** Camera, microphone or screen granted to it. */
	capturing: boolean;
	/** Notifications granted to it. */
	notifications: boolean;
	/** Its title changed while it was hidden and not loading, since its last commit. */
	backgroundActivity: boolean;
}

/**
 * Why `facts` keep the page, or null when it may go. `proactive` (a free when the hours are up, not an urgent one)
 * adds the protections that only hold off idle freeing: notifications and background activity.
 */
export function pageProtection(facts: PageFacts, proactive: boolean): PageProtection | null {
	if (facts.gone) return "gone";
	if (facts.held) return "held";
	if (facts.debugger) return "debugger";
	if (facts.devtools) return "devtools";
	if (facts.loading) return "loading";
	const page = facts.page;
	if (!page || facts.post === null) return "observer";
	// Input does not bubble out of a child frame, so a draft in one cannot be seen: such a page stays.
	if (page.frames) return "frames";
	if (page.edited) return "edits";
	// A restore loads the address again with GET: a form's result would come back as another page.
	if (facts.post) return "post";
	if (page.pictureInPicture) return "picture-in-picture";
	if (page.pdf) return "pdf";
	if (page.audible) return "audio";
	if (facts.capturing) return "capture";
	// Only web pages are freed; a visual's document and an empty tab stay.
	if (!/^https?:/i.test(facts.url)) return "url";
	if (proactive && facts.backgroundActivity) return "background-activity";
	if (proactive && facts.notifications) return "notifications";
	return null;
}

/** Wall time less the time the computer slept (powerMonitor `suspend`/`resume`). */
export class AwakeClock {
	#slept = 0;
	#since: number | null = null;
	readonly #wall: () => number;

	constructor(wall: () => number = Date.now) {
		this.#wall = wall;
	}

	get awake(): boolean {
		return this.#since === null;
	}

	now(): number {
		const wall = this.#wall();
		return wall - this.#slept - (this.#since === null ? 0 : wall - this.#since);
	}

	suspend(): void {
		this.#since ??= this.#wall();
	}

	resume(): void {
		if (this.#since === null) return;
		this.#slept += this.#wall() - this.#since;
		this.#since = null;
	}
}

/** Frees one page: true when it was freed, false when a protection (or anything else) kept it. */
export type FreeAttempt = (urgent: boolean) => Promise<boolean>;

export interface MemorySaverTimers {
	set(fn: () => void, ms: number): unknown;
	clear(handle: unknown): void;
}

const REAL_TIMERS: MemorySaverTimers = {
	set: (fn, ms) => setTimeout(fn, ms).unref(),
	clear: handle => clearTimeout(handle as NodeJS.Timeout),
};

/** One page's current shown or hidden stretch. */
interface Episode {
	visible: boolean;
	/** Awake-clock time it was hidden; null while shown. */
	hiddenAt: number | null;
	revisits: number;
	/** A free was asked this hidden stretch (in flight, done or refused). */
	consumed: boolean;
	/** Refused an urgent free; it still gets its normal one. */
	urgentRefused: boolean;
	free: FreeAttempt;
}

export class PreviewMemorySaver {
	readonly #clock: AwakeClock;
	readonly #timers: MemorySaverTimers;
	readonly #pages = new Map<string, Episode>();
	readonly #pending = new Set<Episode>();
	#policy: PreviewMemorySaverPolicy = previewMemorySaverPolicy(undefined, undefined);
	#timer: unknown;

	constructor(clock: AwakeClock = new AwakeClock(), timers: MemorySaverTimers = REAL_TIMERS) {
		this.#clock = clock;
		this.#timers = timers;
	}

	/** A change of the setting moves every waiting deadline at once; freed pages stay freed. */
	configure(policy: PreviewMemorySaverPolicy): void {
		this.#policy = policy;
		this.#schedule();
	}

	suspend(): void {
		this.#clock.suspend();
		this.#schedule();
	}

	resume(): void {
		this.#clock.resume();
		this.#schedule();
	}

	/** The page `pageId` is shown or hidden now; `free` frees it. A report that changes nothing costs nothing. */
	shown(pageId: string, visible: boolean, free: FreeAttempt): void {
		const previous = this.#pages.get(pageId);
		if (previous?.visible === visible) {
			previous.free = free;
			return;
		}
		this.#pages.set(pageId, {
			visible,
			hiddenAt: visible ? null : this.#clock.now(),
			revisits: (previous?.revisits ?? 0) + (previous && !previous.visible && visible ? 1 : 0),
			consumed: false,
			urgentRefused: false,
			free,
		});
		this.#schedule();
	}

	/** The tab closed. A free in flight still counts until it settles. */
	closed(pageId: string): void {
		if (this.#pages.delete(pageId)) this.#schedule();
	}

	/** One memory sample: under critical pressure the page hidden longest (at least `URGENT_HIDDEN_MS`) goes now. */
	sample(pressure: MemoryPressure | null | undefined): void {
		if (pressure !== "critical" || !this.#policy.enabled || !this.#clock.awake || this.#pending.size > 0) return;
		const next = this.#oldest(episode => !episode.urgentRefused);
		if (!next || next[1].hiddenAt + URGENT_HIDDEN_MS > this.#clock.now()) return;
		this.#dispatch(next[0], next[1], true);
		this.#schedule();
	}

	#waiting(episode: Episode): episode is Episode & { hiddenAt: number } {
		return !episode.visible && !episode.consumed && episode.revisits <= MAX_REVISITS && episode.hiddenAt !== null;
	}

	#oldest(
		also: (episode: Episode) => boolean = () => true,
	): [pageId: string, episode: Episode & { hiddenAt: number }] | null {
		let found: [string, Episode & { hiddenAt: number }] | null = null;
		for (const [pageId, episode] of this.#pages)
			if (this.#waiting(episode) && also(episode) && (!found || episode.hiddenAt < found[1].hiddenAt))
				found = [pageId, episode];
		return found;
	}

	#schedule(): void {
		if (this.#timer !== undefined) this.#timers.clear(this.#timer);
		this.#timer = undefined;
		if (!this.#policy.enabled || !this.#clock.awake || this.#pending.size >= MEMORY_SAVER_MAX_PENDING) return;
		const next = this.#oldest();
		if (!next) return;
		this.#timer = this.#timers.set(
			() => this.#pump(),
			Math.max(0, next[1].hiddenAt + this.#policy.idleMs - this.#clock.now()),
		);
	}

	#pump(): void {
		this.#timer = undefined;
		if (this.#policy.enabled && this.#clock.awake) {
			while (this.#pending.size < MEMORY_SAVER_MAX_PENDING) {
				const next = this.#oldest();
				if (!next || next[1].hiddenAt + this.#policy.idleMs > this.#clock.now()) break;
				this.#dispatch(next[0], next[1], false);
			}
		}
		this.#schedule();
	}

	#dispatch(pageId: string, episode: Episode, urgent: boolean): void {
		episode.consumed = true;
		this.#pending.add(episode);
		const settle = (freed: boolean) => {
			this.#pending.delete(episode);
			// A protection that refused an urgent free may lift: the page keeps its normal deadline.
			if (!freed && urgent && this.#pages.get(pageId) === episode) {
				episode.consumed = false;
				episode.urgentRefused = true;
			}
			this.#schedule();
		};
		let attempt: Promise<boolean>;
		try {
			attempt = episode.free(urgent);
		} catch {
			attempt = Promise.resolve(false);
		}
		attempt.then(settle, () => settle(false));
	}
}

let installed: PreviewMemorySaver | null = null;

/** The app's one Memory Saver: main configures it (index.ts), every preview host reports to it (host.ts). */
export function previewMemorySaver(): PreviewMemorySaver {
	installed ??= new PreviewMemorySaver();
	return installed;
}

/** Tests: a saver on their own clock. */
export function setPreviewMemorySaver(saver: PreviewMemorySaver | null): void {
	installed = saver;
}
