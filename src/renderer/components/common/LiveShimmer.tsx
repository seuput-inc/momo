/**
 * The "work is going on" cue on a title: a soft light sweeping across words that are already on screen, never a new
 * word, a new element that takes space or a border light. A working session's own title shimmers (a sidebar session
 * row, a split pane's header: `LiveText`). The composer box says the same with its particle field
 * (`layout/composer/ComposerLive.tsx`), which reads the same states.
 *
 * States (the one rule is `layout/live-work.ts`):
 * - `turn`: the work in front runs. The full sweep.
 * - `background`: the turn is idle and work it started still runs. The same sweep at the same pace, fainter.
 * - `waiting`: it waits on the person. No sweep; the text holds a still warning colour.
 * - `null`: nothing works. Plain text, nothing drawn.
 *
 * Every sweep shares one phase: the animation's delay is set from the document's clock when the work starts, so a
 * row that starts later sweeps in step with the others and a turn ↔ background change never restarts it (same
 * animation, same duration, only the colours differ). Cost rules (components.css `.omp-live-text`): the light moves by
 * transform alone, so the compositor draws each frame and nothing repaints. It is a copy of the title's own words in a
 * masked window that slides across while the copy slides back (the letters stay put, the soft band passes over them).
 * It rests while the window is hidden (`data-paused`), and reduced motion draws still text; software compositing
 * (`html[data-gpu="software"]`) keeps the sweep, held to ten frames a second by lib/cue-clock.ts.
 */
import { type CSSProperties, type ReactElement, type ReactNode, useMemo, useSyncExternalStore } from "react";
import { cx } from "../../lib/format";

export type LiveState = "turn" | "background" | "waiting";

/** One sweep's period (components.css `--live-period`, both keyframes). */
export const LIVE_PERIOD_MS = 3000;

function subscribeVisibility(listener: () => void): () => void {
	document.addEventListener("visibilitychange", listener);
	return () => document.removeEventListener("visibilitychange", listener);
}
const documentVisible = () => document.visibilityState !== "hidden";

/** Whether the window is on screen; a hidden one has nothing to animate for. */
export function useWindowVisible(): boolean {
	return useSyncExternalStore(subscribeVisibility, documentVisible, () => true);
}

/**
 * The attributes a working element wears. The delay puts the sweep on the shared phase: an animation starts when the
 * attribute lands (now), so a delay of minus "now within the period" lines it up with every other sweep.
 */
function useLiveAttrs(state: LiveState | null): {
	"data-working"?: LiveState;
	"data-paused"?: "";
	style?: CSSProperties;
} {
	const visible = useWindowVisible();
	const sweeping = state === "turn" || state === "background";
	const style = useMemo(() => {
		if (!sweeping) return undefined;
		const now = Number(document.timeline?.currentTime ?? performance.now());
		return { "--live-delay": `${-Math.round(now % LIVE_PERIOD_MS)}ms` } as CSSProperties;
	}, [sweeping]);
	if (state === null) return {};
	return { "data-working": state, "data-paused": visible ? undefined : "", style };
}

/**
 * Text that shimmers while its session works: the existing words, no new ones. Inline, so it takes no space. `text`
 * is the words as plain text: while the light runs, the title's own glyphs are transparent and a copy of `text`
 * (a pseudo-element, so neither the DOM's text nor the accessible name doubles) draws them under the moving mask.
 */
export function LiveText({
	state,
	text,
	className,
	children,
}: {
	state: LiveState | null;
	text: string;
	className?: string;
	/** What the title renders when it is more than its words (an animated swap); `text` by default. */
	children?: ReactNode;
}): ReactElement {
	const attrs = useLiveAttrs(state);
	return (
		<span className={cx("omp-live-text", className)} {...attrs}>
			{children ?? text}
			{(state === "turn" || state === "background") && (
				<span aria-hidden className="omp-live-shine">
					<span className="omp-live-shine-window">
						<span className="omp-live-shine-words" data-text={text} />
					</span>
				</span>
			)}
		</span>
	);
}
