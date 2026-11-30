/**
 * The room the sessions have between the left list and the side panel, as SplitWorkspace measures it, and what a split
 * needs of it. A module of its own and no width rule's: the split view is on a phone's first screen, the width rule
 * (side-widths.ts) is not.
 */
import { useSyncExternalStore } from "react";
import type { SplitNode } from "../../../shared/split-layout";

/** What the sessions keep beside the sides (Orca's 320 px non-sidebar area), and what each pane of a split needs. */
export const SESSION_MIN_WIDTH = 320;

/** The split's divider track between two panes (SplitWorkspace `splitGrid`). */
export const DIVIDER_SIZE = 5;

/**
 * Whether every pane of a split drawn `width` wide gets `SESSION_MIN_WIDTH`, by the tracks SplitWorkspace draws
 * (`splitGrid`: side by side, the width less the divider shared by the split's ratio; stacked, the whole width each).
 * Where one pane would have less, the window shows one pane and the switcher rather than a pane too narrow to read;
 * the split itself is kept for when the room comes back.
 */
export function splitFits(node: SplitNode, width: number): boolean {
	if ("tabId" in node) return width >= SESSION_MIN_WIDTH;
	if (node.axis === "rows") return splitFits(node.first, width) && splitFits(node.second, width);
	const shared = width - DIVIDER_SIZE;
	return splitFits(node.first, shared * node.ratio) && splitFits(node.second, shared * (1 - node.ratio));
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
