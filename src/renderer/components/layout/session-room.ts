/**
 * The room the sessions have between the left list and the side panel, as SplitWorkspace measures it, and what a split
 * needs of it. A module of its own and no width rule's: the split view is on a phone's first screen, the width rule
 * (side-widths.ts) is not, nor is the divider and its limits (SplitDivider.tsx).
 */
import { type CSSProperties, useSyncExternalStore } from "react";
import { SESSION_MIN_PX } from "../../../shared/boot-shell-geometry";
import type { SplitAxis, SplitNode } from "../../../shared/split-layout";

/** What the sessions keep beside the sides (Orca's 320 px non-sidebar area), and what each pane of a split needs; the
 *  first paints read the same number (boot-shell-geometry.json `sessionMinPx`). */
export const SESSION_MIN_WIDTH = SESSION_MIN_PX;

/** The split's divider track between two panes (SplitWorkspace `splitGrid`). */
export const DIVIDER_SIZE = 5;

/**
 * A width as the browser lays it out: CSS grid tracks are sized in layout units of 1/64 px, so 1600 × 0.8 is 1280 and
 * 1600 × 0.2 is 320 whichever side the floating-point product lands on (0.2 × 1600 is 320.00000000000006 and
 * (1 − 0.8) × 1600 is 319.99999999999994).
 */
export const laidOut = (width: number) => Math.round(width * 64) / 64;

/**
 * Whether every pane of a split drawn `width` wide gets `SESSION_MIN_WIDTH`, by the tracks SplitWorkspace draws
 * (`splitGrid`: side by side, the width less the divider shared by the split's ratio; stacked, the whole width each).
 * Where one pane would have less, the window shows one pane and the switcher rather than a pane too narrow to read;
 * the split itself is kept for when the room comes back.
 */
export function splitFits(node: SplitNode, width: number): boolean {
	if ("tabId" in node) return laidOut(width) >= SESSION_MIN_WIDTH;
	if (node.axis === "rows") return splitFits(node.first, width) && splitFits(node.second, width);
	const shared = width - DIVIDER_SIZE;
	return splitFits(node.first, shared * node.ratio) && splitFits(node.second, shared * (1 - node.ratio));
}

/** The grid a split is drawn on: its two panes at its ratio around the divider's track. */
export function splitGrid(axis: SplitAxis, ratio: number): CSSProperties {
	return axis === "columns"
		? {
				gridTemplateColumns: `minmax(0, ${ratio}fr) ${DIVIDER_SIZE}px minmax(0, ${1 - ratio}fr)`,
				gridTemplateRows: "minmax(0, 1fr)",
			}
		: {
				gridTemplateColumns: "minmax(0, 1fr)",
				gridTemplateRows: `minmax(0, ${ratio}fr) ${DIVIDER_SIZE}px minmax(0, ${1 - ratio}fr)`,
			};
}

/** Unmeasured (no workspace laid out yet, a test): room for any split. */
let room = Number.POSITIVE_INFINITY;
const listeners = new Set<() => void>();

/** The sessions' measured width (SplitWorkspace's ResizeObserver on its workspace). */
export function setSessionRoom(width: number): void {
	if (width === room) return;
	room = width;
	for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

const current = () => room;

export function useSessionRoom(): number {
	return useSyncExternalStore(subscribe, current, current);
}

/** Tests: forget the measurement. */
export function resetSessionRoomForTests(): void {
	room = Number.POSITIVE_INFINITY;
}
