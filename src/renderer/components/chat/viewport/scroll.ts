/**
 * How the transcript's viewport follows its tail and holds the reader's place (rows 120, 121): the live edge, the gesture rule that alone may leave or rejoin it, the scroll writes the virtualizer must hear of, the compensation of rows measured above the view, and overscan mounted over frames. `.momo/rules/multi-viewer-web.md` › A fling through the transcript.
 */
import { elementScroll, type VirtualItem, type Virtualizer } from "@tanstack/react-virtual";

/** Slack still counted as "the live edge" when deciding whether to follow the tail.
 * A single CSS pixel was brittle: row re-measurement, font loading and fractional
 * scrollTop routinely leave a few pixels under the last row, which read as "the
 * user scrolled away" and stopped all tail following. */
export const LIVE_EDGE_SLACK_PX = 24;

/** True at the live edge, within the tail-following slack. */
export function isTranscriptAtLiveEdge(metrics: {
	scrollHeight: number;
	scrollTop: number;
	clientHeight: number;
}): boolean {
	return metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight < LIVE_EDGE_SLACK_PX;
}

/** Direction of the reader's last viewport gesture: `true` toward the tail, `false`
 * away from it, `null` when the movement was not attributed to a gesture at all (a
 * restored view, a scrollbar press, a touch flick). */
export type GestureTowardTail = boolean | null;

/** Re-engaging the tail is a claim about reader intent, so it takes a gesture toward
 * the tail rather than a viewport that merely happens to sit there. A tail-follow
 * write that slips into the same frame as an upward gesture lands at the live edge;
 * re-pinning from that position clears the gesture latch, every later append then
 * follows the tail again, and the view the reader just took is lost for the rest of
 * the run. Unattributed moves stay unpinned — releasing a drag or a flick at the edge
 * is the gesture that re-engages there. */
export function shouldRePinTranscript(gestureTowardTail: GestureTowardTail, atLiveEdge: boolean): boolean {
	return atLiveEdge && gestureTowardTail === true;
}

/** Puts the transcript at its live edge with one offset write — the only way the
 * follower may move the viewport. Never `scrollToEnd()`: TanStack runs it as an index
 * scroll whose reconcile loop re-targets the bottom on every frame the content grows,
 * for up to five seconds, and no reader gesture cancels it. Mid-stream the tail grows
 * every frame, so the loop is nearly always live, and a wheel-up landing inside it was
 * dragged straight back to the bottom by the next chunk. An offset scroll's reconcile
 * keeps its first target and only settles sub-pixel rounding, so after this write the
 * gesture-vetoed follow paths in ChatStream are the only thing that chases the tail. */
export function scrollTranscriptToTail(
	virtualizer: { scrollToOffset(offset: number): void },
	viewport: { scrollHeight: number; clientHeight: number },
): void {
	virtualizer.scrollToOffset(viewport.scrollHeight - viewport.clientHeight);
}

/** The last offset a transcript write aimed the view at, and that write's place in the sequence of writes. */
interface TranscriptWrite {
	seq: number;
	to: number;
}

let writeSeq = 0;
const lastWrites = new WeakMap<object, TranscriptWrite>();

/**
 * The transcript virtualizer's scroll writer: stock's, then its offset set to where the view now is. The virtualizer
 * learns a written offset only from the next scroll event, and a row measured before it (same frame: the page of
 * older history moving the view down by its height, a hold, a tail follow) was compensated from the old offset: on a
 * phone's fling that is still near the page's top, and the compensation wrote the view back up by the whole page.
 * Its own adjustments (`adjustments` set) already move the offset themselves; a smooth scroll arrives over frames.
 * Every write is remembered (`readerMoved` tells the reader's scrolling from them).
 */
export function transcriptScrollTo<T extends Element>(
	offset: number,
	options: { adjustments?: number; behavior?: ScrollBehavior },
	instance: Virtualizer<T, Element>,
): void {
	elementScroll(offset, options, instance);
	lastWrites.set(instance, { seq: ++writeSeq, to: Math.max(0, offset + (options.adjustments ?? 0)) });
	if (!options.adjustments && options.behavior !== "smooth") instance.scrollOffset = Math.max(0, offset);
}

/** Where a hold left the view: its offset then and the last write it had seen. */
export interface ViewMark {
	seq: number;
	offset: number;
}

export function viewMark<T extends Element>(instance: Virtualizer<T, Element>): ViewMark {
	return { seq: lastWrites.get(instance)?.seq ?? 0, offset: instance.scrollOffset ?? 0 };
}

/**
 * The reader scrolled since `mark`: the view is neither where the hold left it nor where a write since put it. A hold
 * that keeps a row in place (a page of older history, a row that changed under the reader) aims at where that row sat
 * when it began, so past this point it would undo the reader's own scrolling: a phone's fling, which goes on after
 * the finger lifts and so after the gesture that lets go of a hold, was pulled back every frame (296 px a step).
 */
export function readerMoved<T extends Element>(instance: Virtualizer<T, Element>, mark: ViewMark): boolean {
	const write = lastWrites.get(instance);
	const expected = write && write.seq > mark.seq ? write.to : mark.offset;
	return Math.abs((instance.scrollOffset ?? 0) - expected) > 1;
}

/**
 * Which measured rows the transcript compensates (the virtualizer's `shouldAdjustScrollPositionOnItemSizeChange`):
 * stock's rule, a first measurement of a row that starts above the view and a new measurement of a row wholly above
 * it, without stock's exception for a view moving up. That exception left a row above the view that measured again
 * (it mounted again at another height, its card or picture settled) moving the reader's text by its change while
 * they scrolled up: 431 px in one frame of a fling from the tail of a streaming reply. A row the view's top cuts
 * through still grows below the fold untouched, as a streaming reply does.
 */
export function compensateRowsAbove<T extends Element>(
	item: VirtualItem,
	_delta: number,
	instance: Virtualizer<T, Element>,
): boolean {
	const top = (instance.scrollOffset ?? 0) + instance.scrollAdjustments;
	// The size it measured last, as stock reads it: the item's own `size` can still be the estimate.
	const size = instance.itemSizeCache.get(item.key);
	return size === undefined ? item.start < top : item.start + size <= top;
}

/**
 * The rows to render for a virtual range: every row on screen, the overscan rows
 * already mounted, and at most `budget` overscan rows not mounted yet, nearest to
 * the viewport first (above before below at the same distance). `deferred` says
 * overscan rows were held back for a later frame.
 *
 * A history page prepend or one long wheel step brings a whole overscan's worth of
 * finished work cards into range at once, and mounting them all in one commit
 * made a frame of their script, style and layout. On-screen rows never wait.
 */
export function progressiveRange(
	range: { startIndex: number; endIndex: number; overscan: number; count: number },
	keyAt: (index: number) => string,
	mounted: ReadonlySet<string>,
	budget: number,
): { indexes: number[]; deferred: boolean } {
	let admitted = 0;
	let deferred = false;
	const chosen = new Set<number>();
	const consider = (index: number) => {
		if (index < 0 || index >= range.count) return;
		if (mounted.has(keyAt(index))) chosen.add(index);
		else if (admitted < budget) {
			admitted++;
			chosen.add(index);
		} else deferred = true;
	};
	for (let distance = 1; distance <= range.overscan; distance++) {
		consider(range.startIndex - distance);
		consider(range.endIndex + distance);
	}
	const indexes: number[] = [];
	const first = Math.max(0, range.startIndex - range.overscan);
	const last = Math.min(range.count - 1, range.endIndex + range.overscan);
	for (let index = first; index <= last; index++)
		if ((index >= range.startIndex && index <= range.endIndex) || chosen.has(index)) indexes.push(index);
	return { indexes, deferred };
}
