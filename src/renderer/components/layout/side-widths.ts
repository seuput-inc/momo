/**
 * The widths of what docks on either side of the sessions, as one rule, so the left list, the right side panel and
 * the sessions always fit in the window together (from Orca's right sidebar, stablyai/orca d75eb51,
 * `src/renderer/src/components/right-sidebar/layout/right-sidebar-width.ts`, adapted; THIRD_PARTY_NOTICES.txt).
 *
 * - Each side keeps the width the person chose (the `sidebarWidth` and `gui.panelWidth` prefs); a window resize never
 *   rewrites it, and the chosen width comes back when there is room again. What is drawn is fitted at render.
 * - The sessions keep `SESSION_MIN_WIDTH` (Orca's 320 px non-sidebar area). While both sides fit beside that, the
 *   sessions take every narrowing of the window. Past it the panel gives way first, down to its minimum (220 px, 280
 *   under a finger), then the list,
 *   down to its own. Only when both are at their minimums do the sessions get less than 320 (Momo's 800 px window
 *   floor still leaves them 320 beside the 40 px rail and both minimums).
 * - A divider's limit says the same: the list may widen until the panel would be at its minimum, the panel until the
 *   sessions would be at theirs beside the list as drawn. Drag, keys, `aria-valuemax` and the drawn width all read it.
 * - Columns that never give way (the left rail, `leftFixed`) are counted before either side.
 * - A split's panes each need `SESSION_MIN_WIDTH` too; where they cannot all have it, one pane shows with the switcher
 *   (`splitFits` in session-room.ts, hooks/use-shown-split.ts).
 * - It is on the first screen: the docked column (PanelContainer) and the list draw their fitted widths from the first
 *   frame, whatever chunk is still on its way. Only the dividers' handling waits for the panel views' chunk.
 * - The panel counts while its column is on screen (`panelDocked`, set by the column itself), its exit included, so
 *   the list never takes room the closing panel still holds.
 */
import { useEffect, useState } from "react";
import { create } from "zustand";
import { RAIL_PX, SIDEBAR_WIDTH } from "../../../shared/boot-shell-geometry";
import { useDrawerMode, useShellInput } from "../../hooks/use-shell-mode";
import { readSidebarWidth } from "../../lib/sidebar-width";
import { useUiStore } from "../../stores/ui";
import { initialPanelWidth, PANEL_MAX_WIDTH, PANEL_MIN_WIDTH, PANEL_MIN_WIDTH_TOUCH } from "./panel-dock-width";
import { SESSION_MIN_WIDTH } from "./session-room";

export { PANEL_MAX_WIDTH, PANEL_MIN_WIDTH, PANEL_MIN_WIDTH_TOUCH, SESSION_MIN_WIDTH };

export interface SideInput {
	/** The window's width: the shell spans it. */
	window: number;
	/** Columns that never give way, left of the list (the rail). */
	leftFixed?: number;
	/** The list's chosen width, or null while it is hidden or in a drawer. */
	list: number | null;
	/** The panel's chosen width, or null while it is closed or a sheet. */
	panel: number | null;
	/** The panel's minimum: `PANEL_MIN_WIDTH`, or `PANEL_MIN_WIDTH_TOUCH` under a finger. */
	panelMin?: number;
}

export interface SideFit {
	/** The list's drawn width, null where it is not docked. */
	list: number | null;
	/** The panel's drawn width, null where it is not docked. */
	panel: number | null;
	/** How wide the list's divider may take it now. */
	listMax: number;
	/** How wide the panel's divider may take it now. */
	panelMax: number;
	/** How wide an expanded viewer may take the panel (past `PANEL_MAX_WIDTH`, never past the sessions' room). */
	expandMax: number;
	/** The panel's minimum in this window (its divider's `aria-valuemin` and Home). */
	panelMin: number;
	/** What is left for the sessions between the sides as drawn (an expanded viewer aside). */
	sessions: number;
}

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

/** The sides as drawn in this window, and how far each divider may go (the rule above). */
export function fitSides({ window, leftFixed = 0, list, panel, panelMin = PANEL_MIN_WIDTH }: SideInput): SideFit {
	const width = Number.isFinite(window) ? window : Number.POSITIVE_INFINITY;
	const room = width - leftFixed - SESSION_MIN_WIDTH;
	let shownList = list === null ? null : clamp(list, SIDEBAR_WIDTH.min, SIDEBAR_WIDTH.max);
	let shownPanel = panel === null ? null : clamp(panel, panelMin, PANEL_MAX_WIDTH);
	let overflow = (shownList ?? 0) + (shownPanel ?? 0) - room;
	if (overflow > 0 && shownPanel !== null) {
		const give = Math.min(overflow, shownPanel - panelMin);
		shownPanel -= give;
		overflow -= give;
	}
	if (overflow > 0 && shownList !== null) shownList -= Math.min(overflow, shownList - SIDEBAR_WIDTH.min);
	const besideList = room - (shownList ?? 0);
	return {
		list: shownList,
		panel: shownPanel,
		listMax: clamp(room - (shownPanel === null ? 0 : panelMin), SIDEBAR_WIDTH.min, SIDEBAR_WIDTH.max),
		panelMax: clamp(besideList, panelMin, PANEL_MAX_WIDTH),
		expandMax: Math.max(panelMin, besideList),
		panelMin,
		sessions: width - leftFixed - (shownList ?? 0) - (shownPanel ?? 0),
	};
}

/**
 * An expanded viewer (Files' or the terminal's Expand) takes a share of the window, never less than the panel's drawn
 * width and never past `expandMax`.
 */
export function expandedPanelWidth(shown: number, windowWidth: number, share: number, expandMax: number): number {
	return Math.min(expandMax, Math.max(shown, Math.round(windowWidth * share)));
}

interface ChosenWidths {
	/** The list's chosen width (Sidebar.tsx reads and saves it). */
	list: number;
	/** The panel's chosen width (PanelContainer.tsx reads and saves it); null until its column first stands. */
	panel: number | null;
	/** The docked panel's column is on screen (mounted, its exit included): PanelContainer sets it. */
	panelDocked: boolean;
}

/**
 * The chosen widths and whether the panel's column stands, shared so each side's fit counts the other. The list starts
 * at its localStorage mirror; the panel at its last read once its column first draws (`usePanelChoice`), so the first
 * frame is already fitted.
 */
export const useChosenWidths = create<ChosenWidths>(() => ({
	list: readSidebarWidth(),
	panel: null,
	panelDocked: false,
}));

/** The panel's chosen width: the store's, else the width it last had (its last read) on its column's first frame. */
export function usePanelChoice(): number {
	return useChosenWidths(s => s.panel) ?? initialPanelWidth();
}

/** The window's width, live: the sides' limits follow it while the chosen widths stay as they are. */
export function useWindowWidth(): number {
	const [width, setWidth] = useState(() => window.innerWidth);
	useEffect(() => {
		const update = () => setWidth(window.innerWidth);
		window.addEventListener("resize", update);
		return () => window.removeEventListener("resize", update);
	}, []);
	return width;
}

/**
 * The sides as drawn now: the chosen widths fitted to this window, each side counted only while it docks. A side passes
 * its own live width (`own`, a drag in progress included), which it mirrors into `useChosenWidths` for the other.
 */
export function useSideFit(own: { list?: number; panel?: number } = {}): SideFit {
	const windowWidth = useWindowWidth();
	const chosen = useChosenWidths();
	const listShown = useUiStore(s => s.sidebarVisible);
	const drawer = useDrawerMode();
	const touch = useShellInput() === "touch";
	const listDocked = listShown && !drawer;
	return fitSides({
		window: windowWidth,
		// The rail (layout/sidebar/SidebarRail.tsx) stands wherever the list docks, shown or hidden; a drawer has none.
		leftFixed: drawer ? 0 : RAIL_PX,
		list: listDocked ? (own.list ?? chosen.list) : null,
		// The panel passing its own width is its column; the list counts the column while it stands, exit included.
		panel: own.panel ?? (chosen.panelDocked ? (chosen.panel ?? initialPanelWidth()) : null),
		panelMin: touch ? PANEL_MIN_WIDTH_TOUCH : PANEL_MIN_WIDTH,
	});
}
