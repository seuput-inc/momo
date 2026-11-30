/**
 * The room the sessions have between the left list and the side panel, as SplitWorkspace measures it, and what a split
 * needs of it. A module of its own and no width rule's: the split view is on a phone's first screen, the width rule
 * (side-widths.ts) is not.
 */
import { useSyncExternalStore } from "react";
import type { SplitNode } from "../../../shared/split-layout";

/** What the sessions keep beside the sides (Orca's 320 px non-sidebar area), and what each pane of a split needs. */
export const SESSION_MIN_WIDTH = 320;

/**
 * The narrowest a split can be drawn with every pane at `SESSION_MIN_WIDTH`: panes side by side add up, panes stacked
 * share a width. Where the sessions have less, the window shows one pane and the switcher (SplitWorkspace) rather than
 * panes too narrow to read; the split itself is kept for when the room comes back.
 */
export function splitMinWidth(node: SplitNode): number {
	if ("tabId" in node) return SESSION_MIN_WIDTH;
	const first = splitMinWidth(node.first);
	const second = splitMinWidth(node.second);
	return node.axis === "columns" ? first + second : Math.max(first, second);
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
