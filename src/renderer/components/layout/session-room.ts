/**
 * The room the sessions have between the left list and the side panel, as SplitWorkspace measures it, and what a split
 * needs of it. Side minima come from the same geometry used by the dock and its dividers.
 */
import { type CSSProperties, useSyncExternalStore } from "react";
import type { SplitAxis, SplitNode } from "../../../shared/split-layout";
import { SESSION_MIN_WIDTH } from "./side-widths";

/** What the sessions keep beside the sides (Orca's 320 px non-sidebar area), and what each pane of a split needs; the
 *  first paints read the same number (boot-shell-geometry.json `sessionMinPx`). */
export { SESSION_MIN_WIDTH } from "./side-widths";

/** The split's divider track between two panes (SplitWorkspace `splitGrid`). */
export const DIVIDER_SIZE = 5;

/**
 * A width as the browser lays it out: CSS grid tracks are sized in layout units of 1/64 px, so 1600 × 0.8 is 1280 and
 * 1600 × 0.2 is 320 whichever side the floating-point product lands on (0.2 × 1600 is 320.00000000000006 and
 * (1 − 0.8) × 1600 is 319.99999999999994).
 */
export const laidOut = (width: number) => Math.round(width * 64) / 64;

/** Leave room for the split header, the input (up to 40% of the pane), toolbar and bottom gutter. */
export const SESSION_MIN_HEIGHT = 220;
export interface SessionRoom {
	width: number;
	height: number;
}

/** Match both dimensions of the tracks in splitGrid, including nested rows and columns. */
export function paneRoom({ width, height }: SessionRoom, axis: SplitAxis, share: number): SessionRoom {
	return axis === "columns"
		? { width: (width - DIVIDER_SIZE) * share, height }
		: { width, height: (height - DIVIDER_SIZE) * share };
}

export function splitFits(node: SplitNode, room: SessionRoom): boolean {
	if ("tabId" in node) return laidOut(room.width) >= SESSION_MIN_WIDTH && laidOut(room.height) >= SESSION_MIN_HEIGHT;
	return (
		splitFits(node.first, paneRoom(room, node.axis, node.ratio)) &&
		splitFits(node.second, paneRoom(room, node.axis, 1 - node.ratio))
	);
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
const unmeasured = { width: Number.POSITIVE_INFINITY, height: Number.POSITIVE_INFINITY };
let room = unmeasured;
const listeners = new Set<() => void>();

/** The sessions' measured size (SplitWorkspace's ResizeObserver on its workspace). */
export function setSessionRoom(width: number, height = unmeasured.height): void {
	if (width === room.width && height === room.height) return;
	room = { width, height };
	for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	return () => listeners.delete(listener);
}

const current = () => room;

export function useSessionRoom(): SessionRoom {
	return useSyncExternalStore(subscribe, current, current);
}

/** Tests: forget the measurement. */
export function resetSessionRoomForTests(): void {
	room = unmeasured;
}
