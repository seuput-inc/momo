/**
 * The docked side panel's width rule and divider (`DockedPanel`), in the session list's chunk (Sidebar.tsx re-exports
 * it), which every layout docking the list has before its first frame; PanelContainer's `DockSlot` draws the column
 * everywhere but on a phone and holds this inside it.
 */
import { Suspense, useCallback, useLayoutEffect, useState } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import { useUiStore } from "../../stores/ui";
import type { PanelDockControls as LoadedPanelDockControls } from "./PanelViews";
import { initialPanelWidth } from "./panel-dock-width";
import { expandedPanelWidth } from "./side-widths";
import { useChosenWidths, usePanelChoice, useSideFit, useWindowWidth } from "./use-side-widths";

/** The views' chunk, which carries the divider (the same module PanelContainer loads its views from). */
const loadPanelViews = () => import("./PanelViews");
const LazyPanelDockControls = lazyChunk(() => loadPanelViews().then(module => ({ default: module.PanelDockControls })));
let loadedPanelDockControls: typeof LoadedPanelDockControls | undefined;
// A desktop window reads its chunks from disk: have the divider at once, so a panel open at launch has it.
if (typeof document === "undefined" || document.documentElement.dataset.platform !== "web")
	void loadPanelViews().then(module => {
		loadedPanelDockControls = module.PanelDockControls;
	});

/** Tests: as if the views' chunk had not come yet (the divider then waits, the column draws fitted anyway). */
export function resetPanelDockForTests(): void {
	loadedPanelDockControls = undefined;
}

/** Share of the window an expanded file viewer takes (never narrower than the dragged width). */
const EXPANDED_VIEWPORT_SHARE = 0.55;

/** What the docked column is drawn at once its rule is here: the width and whether a viewer is expanded. */
export interface DockedPanelShown {
	width: number;
	expanded: boolean;
}

/**
 * The docked column's rule, inside the column PanelContainer draws (`DockSlot`, on the first screen): the width the
 * person chose, fitted beside the list and the sessions (side-widths.ts), given to the column before its frame is
 * painted, and the divider, which comes with the views' chunk. The column itself and the header and views in it are
 * DockSlot's and stay mounted when this arrives, so nothing in them (a focused button, an unsaved edit) is drawn anew.
 * While it stands it tells the list the panel is there (`panelDocked`), its exit included.
 */
export function DockedPanel({ show }: { show: (shown: DockedPanelShown) => void }) {
	const viewerExpanded = useUiStore(
		s =>
			(s.filePreviewExpanded && s.filePreviewPath !== null && s.panelTab === "files") ||
			(s.terminalExpanded && s.panelTab === "terminal"),
	);
	const width = usePanelChoice();
	const setWidth = useCallback((panel: number) => useChosenWidths.setState({ panel }), []);
	const fit = useSideFit({ panel: width });
	const windowWidth = useWindowWidth();
	const fitted = fit.panel ?? fit.panelMin;
	const shown = viewerExpanded
		? expandedPanelWidth(fitted, windowWidth, EXPANDED_VIEWPORT_SHARE, fit.expandMax)
		: fitted;
	useLayoutEffect(() => {
		useChosenWidths.setState(state => ({ panelDocked: true, panel: state.panel ?? initialPanelWidth() }));
		return () => useChosenWidths.setState({ panelDocked: false });
	}, []);
	useLayoutEffect(() => show({ width: shown, expanded: viewerExpanded }), [show, shown, viewerExpanded]);
	const [Controls] = useState(() => loadedPanelDockControls ?? LazyPanelDockControls);
	if (fit.panelSolo) return null;
	return (
		<Suspense fallback={null}>
			<Controls fit={fit} setWidth={setWidth} shown={shown} />
		</Suspense>
	);
}
