import type { SplitNode } from "../../shared/split-layout";
import { splitFits, useSessionRoom } from "../components/layout/session-room";
import { useSplitDivider } from "../components/layout/sidebar-chunk";
import { useTabsStore } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import { isDrawerMode } from "./shell-queries";
import { useShellMode } from "./use-shell-mode";

/**
 * Whether the window shows one pane of its split with the switcher: a drawer shell (a phone, a portrait tablet), or a
 * window whose sessions have too little room between the sides for every pane's 320 px (`splitFits` against the tracks drawn in the room
 * SplitWorkspace measures), or a window whose divider (the session list's chunk) is not here yet.
 */
export function useSinglePane(): boolean {
	const split = useTabsStore(state => state.split);
	const drawer = isDrawerMode(useShellMode());
	const room = useSessionRoom();
	// The divider rides in the session list's chunk: a split waits for it, one pane and the switcher until then, so a
	// press on the divider is always a press on the real one.
	const divider = useSplitDivider() !== null;
	return drawer || (split !== null && (!divider || !splitFits(split, room)));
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
