/**
 * A selection made in a streaming reply stays selected when a redraw replaces the nodes it holds, adapted from Orca's
 * `use-kept-math-selection.ts` (MIT, see THIRD_PARTY_NOTICES.txt): the paragraph being written moves from the
 * streaming tail into a finished block once it ends, and its words and equations are drawn again there.
 *
 * Momo's change: any selection, not only an equation's, kept by its place in the reply's text (the characters
 * before its start and its end), which the redraw leaves as they were; Orca re-selects the whole equation by its source.
 */
import { type RefObject, useEffect, useLayoutEffect, useRef } from "react";

type KeptSelection = { start: number; end: number; startNode: Node; endNode: Node };

/** How many characters of `root`'s text come before `(node, offset)`. */
function textOffset(root: HTMLElement, node: Node, offset: number): number {
	const range = document.createRange();
	range.setStart(root, 0);
	range.setEnd(node, offset);
	return range.toString().length;
}

/** The text node and offset `at` characters into `root`'s text, or null past its end. */
function pointAt(root: HTMLElement, at: number): [Node, number] | null {
	const walker = document.createTreeWalker(root, 0x4);
	let left = at;
	for (let node = walker.nextNode(); node; node = walker.nextNode()) {
		const length = node.textContent?.length ?? 0;
		if (left <= length) return [node, left];
		left -= length;
	}
	return null;
}

function selectionIn(root: HTMLElement): KeptSelection | null {
	const selection = document.getSelection?.();
	if (!selection || selection.isCollapsed || selection.rangeCount === 0) return null;
	const range = selection.getRangeAt(0);
	if (!root.contains(range.startContainer) || !root.contains(range.endContainer)) return null;
	return {
		start: textOffset(root, range.startContainer, range.startOffset),
		end: textOffset(root, range.endContainer, range.endOffset),
		startNode: range.startContainer,
		endNode: range.endContainer,
	};
}

/** While `active`, a selection under `root` keeps its characters selected across a redraw that replaces their nodes. */
export function useKeptSelection(root: RefObject<HTMLElement | null>, active: boolean): void {
	const kept = useRef<KeptSelection | null>(null);
	useEffect(() => {
		if (!active) {
			kept.current = null;
			return;
		}
		const note = () => {
			const element = root.current;
			const selection = element ? selectionIn(element) : null;
			// A selection that left the reply, or was cleared, is the reader's to keep that way.
			kept.current = selection;
		};
		const forget = () => {
			kept.current = null;
		};
		note();
		document.addEventListener("selectionchange", note);
		document.addEventListener("pointerdown", forget, true);
		document.addEventListener("keydown", forget, true);
		return () => {
			document.removeEventListener("selectionchange", note);
			document.removeEventListener("pointerdown", forget, true);
			document.removeEventListener("keydown", forget, true);
		};
	}, [active, root]);
	// Runs in the commit that replaced the nodes, before the browser reports the lost selection.
	useLayoutEffect(() => {
		const was = kept.current;
		const element = root.current;
		const selection = document.getSelection?.();
		if (!was || !element || !selection || (was.startNode.isConnected && was.endNode.isConnected)) return;
		const start = pointAt(element, was.start);
		const end = pointAt(element, was.end);
		if (!start || !end) return;
		const next = document.createRange();
		next.setStart(start[0], start[1]);
		next.setEnd(end[0], end[1]);
		selection.removeAllRanges();
		selection.addRange(next);
		kept.current = { start: was.start, end: was.end, startNode: start[0], endNode: end[0] };
	});
}
