/**
 * Live surfaces mark the region a reader must see with `data-live-focus`:
 * `start` (an edit's newest hunk, a read's first line) is shown from its top,
 * `end` (a streaming write) keeps its tail in view.
 */
const FOCUS_SELECTOR = "[data-live-focus]";
/** Scrollers a renderer nests inside its surface (code blocks, diff boxes). */
const INNER_SCROLLERS = "pre, .overflow-y-auto, .overflow-auto";
/** Context left above a `start` focus, capped at a quarter of the scroller. */
const FOCUS_MARGIN_PX = 32;

/** Keys that scroll the focused stage; pressing one hands scrolling to the reader. */
export const STAGE_SCROLL_KEYS: Record<string, true> = {
	ArrowUp: true,
	ArrowDown: true,
	PageUp: true,
	PageDown: true,
	Home: true,
	End: true,
	" ": true,
};

/** The newest focus mark under `root` — later files and entries are the newer change. */
export function liveFocusTarget(root: Element): HTMLElement | null {
	const marks = root.querySelectorAll<HTMLElement>(FOCUS_SELECTOR);
	return marks[marks.length - 1] ?? null;
}

/**
 * Scrolls every scroller from `target` up to and including `root` so the
 * focus is in view. Nothing above `root` moves: the transcript stays where
 * the reader left it. Each scroller's shift is applied to the target's
 * position before the next one is measured against it, so nested scrollers
 * agree even while a smooth scroll is still under way.
 */
export function revealLiveFocus(root: HTMLElement, target: HTMLElement, behavior: ScrollBehavior): void {
	const end = target.dataset.liveFocus === "end";
	if (end) {
		for (const inner of target.querySelectorAll<HTMLElement>(INNER_SCROLLERS)) {
			const max = inner.scrollHeight - inner.clientHeight;
			if (max > 1 && inner.scrollTop < max) inner.scrollTo({ top: max, behavior });
		}
	}
	const box = target.getBoundingClientRect();
	let top = box.top;
	let bottom = box.bottom;
	for (let element = target.parentElement; element; element = element.parentElement) {
		const max = element.scrollHeight - element.clientHeight;
		if (max > 1) {
			const view = element.getBoundingClientRect();
			const wanted = end
				? element.scrollTop + bottom - (view.top + element.clientHeight)
				: element.scrollTop + top - view.top - Math.min(FOCUS_MARGIN_PX, element.clientHeight / 4);
			const next = Math.round(Math.max(0, Math.min(max, wanted)));
			const shift = next - element.scrollTop;
			if (Math.abs(shift) >= 1) {
				element.scrollTo({ top: next, behavior });
				top -= shift;
				bottom -= shift;
			}
		}
		if (element === root) break;
	}
}

/** What following does with a stage's scroll: keep its newest output in view, hold its top, or leave it to a focus mark. */
export type StageFollowMode = "newest" | "top" | "focus";

/** What makes a stage's DOM change shape for following: a nested scroller or a focus mark coming or going. */
const SHAPE_SELECTOR = `${INNER_SCROLLERS}, ${FOCUS_SELECTOR}`;

/**
 * Keeps a live stage on its newest output at most once a frame, and never by forcing layout in the middle of a
 * commit: a size change of the stage or its content is followed from the ResizeObserver callback, after the frame's
 * own layout, and any other update at the next animation frame; every extent is read before any position is set.
 * The stage's nested scrollers and newest focus mark are found once and again only when its DOM changes shape
 * (a MutationObserver's records), not by a query over every streamed line on each update. Without the observers
 * (a test document) it scans and follows as the frames come.
 */
export class StageFollower {
	#root: HTMLElement | null = null;
	#shape: MutationObserver | null = null;
	#sizes: ResizeObserver | null = null;
	#stale = true;
	#focus: HTMLElement | null = null;
	#scrollers: HTMLElement[] = [];
	#frame = 0;
	#mode: StageFollowMode = "focus";
	#anchorOff = false;
	/** The stage position this follower last set; its scroll event arrives a frame later (`ownScroll`). */
	#written: number | null = null;
	readonly #following: () => boolean;

	/** `following`: whether the stage may be moved now (the reader has not scrolled it away). */
	constructor(following: () => boolean) {
		this.#following = following;
	}

	/** Binds to the stage's scroller; true when it is a new one (another surface took the stage). */
	attach(root: HTMLElement | null): boolean {
		if (root === this.#root) return false;
		this.#disconnect();
		this.#root = root;
		if (!root) return false;
		if (typeof MutationObserver !== "undefined") {
			this.#shape = new MutationObserver(records => this.#reshaped(records));
			this.#shape.observe(root, {
				childList: true,
				subtree: true,
				attributes: true,
				attributeFilter: ["class", "data-live-focus"],
			});
		}
		if (typeof ResizeObserver !== "undefined") {
			this.#sizes = new ResizeObserver(() => {
				if (this.#mode === "newest") this.settle();
			});
			this.#sizes.observe(root);
			const content = root.firstElementChild;
			if (content) this.#sizes.observe(content);
		}
		return true;
	}

	/** The stage's newest focus mark (`liveFocusTarget`), scanned again only when its DOM changed shape. */
	focus(): HTMLElement | null {
		this.#scan();
		return this.#focus;
	}

	/** Follows in `mode` at the next frame: any number of updates in one frame scroll the stage once. */
	request(mode: StageFollowMode): void {
		this.#mode = mode;
		this.anchor();
		if (mode === "focus") {
			// A focus mark is revealed by the caller now: a follow still waiting for its frame would move the stage after it.
			this.#cancelFrame();
			return;
		}
		if (this.#frame || !this.#root) return;
		this.#frame = window.requestAnimationFrame(() => {
			this.#frame = 0;
			this.settle();
		});
	}

	/** Follows now: a surface that took the stage in this commit is placed before its first paint. */
	settle(mode: StageFollowMode = this.#mode): void {
		this.#mode = mode;
		this.#cancelFrame();
		this.anchor();
		const root = this.#root;
		if (!root) return;
		if (mode === "top") {
			if (root.scrollTop !== 0) this.#write(root, 0);
			return;
		}
		if (mode !== "newest" || !this.#following()) return;
		this.#scan();
		const scrollers = [root, ...this.#scrollers];
		// Every extent first, then every position: one layout for the frame, never one per scroller.
		const ends = scrollers.map(scroller => scroller.scrollHeight - scroller.clientHeight);
		const tops = scrollers.map(scroller => scroller.scrollTop);
		scrollers.forEach((scroller, index) => {
			const end = ends[index] ?? 0;
			if ((tops[index] ?? 0) < end) this.#write(scroller, end);
		});
	}

	/**
	 * Whether the stage sits where this follower last put it: the scroll event of its own write, which the browser
	 * fires a frame later. Output that grew in between leaves the stage short of its new end, and that event must not
	 * read as the reader leaving the end (the transcript's `readerMoved`, chat/viewport/scroll.ts, tells them apart
	 * the same way).
	 */
	ownScroll(element: HTMLElement): boolean {
		return element === this.#root && this.#written !== null && Math.abs(element.scrollTop - this.#written) <= 1;
	}

	/**
	 * Scroll anchoring is off while the stage follows its newest output and on while the reader holds it elsewhere.
	 * Following, a long log's oldest lines leaving its top moved the view by their height, which read as the reader's
	 * own scroll and stopped the follow; held, the same anchoring keeps the lines being read in place.
	 */
	anchor(): void {
		const off = this.#mode === "newest" && this.#following();
		if (!this.#root || off === this.#anchorOff) return;
		this.#anchorOff = off;
		this.#root.style.overflowAnchor = off ? "none" : "";
	}

	dispose(): void {
		this.#disconnect();
		this.#root = null;
	}

	/** Lets go of the stage it followed: observers, a waiting frame and every element it kept, so none outlives it. */
	#disconnect(): void {
		this.#shape?.disconnect();
		this.#shape = null;
		this.#sizes?.disconnect();
		this.#sizes = null;
		this.#cancelFrame();
		if (this.#anchorOff && this.#root) this.#root.style.overflowAnchor = "";
		this.#anchorOff = false;
		this.#focus = null;
		this.#scrollers = [];
		this.#stale = true;
		this.#written = null;
	}

	#cancelFrame(): void {
		if (this.#frame) window.cancelAnimationFrame(this.#frame);
		this.#frame = 0;
	}

	#write(scroller: HTMLElement, top: number): void {
		scroller.scrollTop = top;
		if (scroller === this.#root) this.#written = top;
	}

	#reshaped(records: readonly MutationRecord[]): void {
		if (this.#stale) return;
		for (const record of records) {
			if (record.type === "attributes") {
				const target = record.target as HTMLElement;
				if (
					record.attributeName === "data-live-focus" ||
					target.matches(INNER_SCROLLERS) !== this.#scrollers.includes(target)
				) {
					this.#stale = true;
					return;
				}
				continue;
			}
			// A scroller or mark that left needs no record: it is no longer in the document (`#scan`).
			for (const node of record.addedNodes) {
				if (node.nodeType !== 1) continue;
				const element = node as Element;
				if (element.matches(SHAPE_SELECTOR) || element.querySelector(SHAPE_SELECTOR)) {
					this.#stale = true;
					return;
				}
			}
		}
	}

	#scan(): void {
		const root = this.#root;
		if (!root) return;
		if (this.#shape) this.#reshaped(this.#shape.takeRecords());
		if (
			!this.#stale &&
			(this.#focus === null || this.#focus.isConnected) &&
			this.#scrollers.every(scroller => scroller.isConnected)
		) {
			return;
		}
		this.#focus = liveFocusTarget(root);
		this.#scrollers = [...root.querySelectorAll<HTMLElement>(INNER_SCROLLERS)];
		// Without a MutationObserver nothing reports a change of shape: every follow scans.
		this.#stale = this.#shape === null;
	}
}
