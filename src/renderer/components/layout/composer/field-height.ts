/** The browser sizes a textarea to its text itself (`field-sizing: content`, Chromium 123+): no measuring pass per key. */
export const FIELD_SIZING_SUPPORTED =
	typeof CSS !== "undefined" && typeof CSS.supports === "function" && CSS.supports("field-sizing", "content");

/** Share of the session pane the field may grow to before it scrolls inside. */
const MAX_PANE_SHARE = 0.4;
/** Room the rest of the screen keeps while the field grows (header, one transcript line, the row of controls). */
const KEEP_VISIBLE_PX = 120;

/**
 * The tallest the field grows before it scrolls inside: 40 % of the pane, and never so tall that less than
 * {@link KEEP_VISIBLE_PX} of the visible screen stays for the rest (a phone with its keyboard up shows ~500 px).
 */
export function fieldCeiling(paneHeight: number, visibleHeight: number): number {
	return Math.max(0, Math.min(paneHeight * MAX_PANE_SHARE, visibleHeight - KEEP_VISIBLE_PX));
}

/** What the screen shows right now: the visual viewport (keyboard, zoom) where there is one. */
export function visibleScreenHeight(): number {
	if (typeof window === "undefined") return Number.POSITIVE_INFINITY;
	return window.visualViewport?.height || window.innerHeight;
}

/**
 * Where `field-sizing: content` is supported the field's height is CSS's (`.omp-composer-input[data-sizing]`), and
 * only its ceiling follows the pane and the visible height: `--sc-field-max` is set from the pane's own resize and
 * the visual viewport's, never read per keystroke (the 0px measure of {@link fitFieldHeight} forced a layout of the
 * whole draft on every key: 16 ms at 30k characters). Returns the observer's cleanup; a browser without the property
 * keeps {@link fitFieldHeight}.
 */
export function observeFieldCeiling(el: HTMLTextAreaElement): () => void {
	const pane = el.closest<HTMLElement>(".omp-session-pane");
	if (!pane || typeof ResizeObserver === "undefined") return () => {};
	const apply = () =>
		el.style.setProperty("--sc-field-max", `${Math.round(fieldCeiling(pane.clientHeight, visibleScreenHeight()))}px`);
	apply();
	const observer = new ResizeObserver(apply);
	observer.observe(pane);
	window.visualViewport?.addEventListener("resize", apply);
	return () => {
		observer.disconnect();
		window.visualViewport?.removeEventListener("resize", apply);
		el.style.removeProperty("--sc-field-max");
	};
}

/** The empty composer is one line high even when its placeholder would wrap. */
const EMPTY_HEIGHT = 24;

/**
 * scrollHeight includes the current height, so it tells us about growth and overflow, but can hide
 * a shrink. Only that case needs a second measurement. Keep the live field and its row untouched:
 * collapsing either for a layout can clamp the transcript's scroll position (DI-2) and disturb an IME.
 */
function textHeight(el: HTMLTextAreaElement): number {
	const height = el.scrollHeight;
	const box = el.parentElement;
	if (height <= EMPTY_HEIGHT || height > el.clientHeight || !box) return height;
	const probe = el.ownerDocument.createElement("textarea");
	probe.className = el.className;
	probe.toggleAttribute("data-long", el.hasAttribute("data-long"));
	probe.style.cssText = "position:fixed;visibility:hidden;contain:strict;overflow:hidden;height:0;min-height:0";
	probe.style.width = el.ownerDocument.defaultView?.getComputedStyle?.(el).width ?? `${el.clientWidth}px`;
	probe.value = el.value;
	box.append(probe);
	try {
		return probe.scrollHeight;
	} finally {
		probe.remove();
	}
}

/** Grow up to 40% of the pane. CSS owns expanded fields and browsers with field-sizing. */
export function fitFieldHeight(el: HTMLTextAreaElement, expanded: boolean): void {
	if (expanded || FIELD_SIZING_SUPPORTED) {
		el.style.height = "";
		return;
	}
	let height = EMPTY_HEIGHT;
	if (el.value) {
		const paneHeight = el.closest<HTMLElement>(".omp-session-pane")?.clientHeight ?? window.innerHeight;
		height = Math.min(textHeight(el), fieldCeiling(paneHeight, visibleScreenHeight()));
	}
	const next = `${height}px`;
	if (el.style.height !== next) el.style.height = next;
}
