import type { SplitNode } from "../../shared/split-layout";
import { splitFits, useSessionRoom } from "../components/layout/session-room";
import { useTabsStore } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import { isDrawerMode } from "./shell-queries";
import { useShellMode } from "./use-shell-mode";

/**
 * Whether the window shows one pane of its split with the switcher: a drawer shell (a phone, a portrait tablet), or a
 * window whose sessions have too little room between the sides for every pane's 320 px (`splitFits` against the tracks drawn in the room
 * SplitWorkspace measures).
 */
export function useSinglePane(): boolean {
	const split = useTabsStore(state => state.split);
	const drawer = isDrawerMode(useShellMode());
	const room = useSessionRoom();
	return drawer || (split !== null && !splitFits(split, room));
}

/**
 * The split the window shows: the tab list's split, except where the window shows one pane (`useSinglePane`), which
 * shows the focused tab alone and keeps the split for when it widens again. `SplitWorkspace` draws it and the
 * sidebar marks its panes selected (`row-selection.ts`), so a pane that is not on screen never reads as selected.
 */
export function useShownSplit(): SplitNode | null {
	const split = useTabsStore(state => state.split);
	const single = useSinglePane();
	const expanded = useUiStore(state => state.paneExpanded);
	return single || expanded ? null : split;
}
