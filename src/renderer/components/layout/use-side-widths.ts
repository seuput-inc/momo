import { useEffect, useState } from "react";
import { create } from "zustand";
import { RAIL_PX } from "../../../shared/boot-shell-geometry";
import { useDrawerMode, useShellInput } from "../../hooks/use-shell-mode";
import { readSidebarWidth } from "../../lib/sidebar-width";
import { showsStripTab, useUiStore } from "../../stores/ui";
import { initialPanelWidth } from "./panel-dock-width";
import { fitSides, PANEL_MIN_WIDTH, PANEL_MIN_WIDTH_TOUCH, type SideFit } from "./side-widths";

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
	const listShown = useUiStore(s => s.sidebarVisible && showsStripTab(s));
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
