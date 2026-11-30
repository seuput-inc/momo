/**
 * The docked side panel's column, drawn at its fitted width from the first frame (side-widths.ts): the width the person
 * chose, fitted beside the list and the sessions. While it stands it tells the list it is there (`panelDocked`), its
 * exit included. Its divider (PanelDock.tsx) comes with the views' chunk; the header and views never move to another
 * parent, so nothing in them remounts when it arrives. In the session list's chunk (Sidebar.tsx re-exports it), which
 * every layout docking the list has before its first frame; PanelContainer draws it everywhere but on a phone.
 */
import { type ReactNode, Suspense, useCallback, useLayoutEffect, useRef, useState } from "react";
import { useActiveTabRouteReady } from "../../hooks/use-active-tab-route";
import { lazyChunk } from "../../lib/chunk-load";
import { activeComposerInput } from "../../lib/composer-focus";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useUiStore } from "../../stores/ui";
import type { PanelDockControls as LoadedPanelDockControls } from "./PanelViews";
import { initialPanelWidth } from "./panel-dock-width";
import {
	expandedPanelWidth,
	PANEL_MIN_WIDTH,
	useChosenWidths,
	usePanelChoice,
	useSideFit,
	useWindowWidth,
} from "./side-widths";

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

/** The panel closed with the focus inside it (its own close, a shortcut): the focus goes back to what opens it. */
function returnFocus(aside: HTMLElement | null): void {
	if (!aside?.contains(document.activeElement)) return;
	const toggle = document.querySelector<HTMLElement>('[data-tour="panel"]');
	const target = toggle && toggle.getClientRects().length > 0 ? toggle : activeComposerInput();
	target?.focus({ preventScroll: true });
}

/**
 * The docked column, drawn at its fitted width from the first frame (side-widths.ts, on the first screen): the width
 * the person chose, fitted beside the list and the sessions, whatever chunk is still on its way. While it stands it
 * tells the list it is there (`panelDocked`), its exit included. Its divider (PanelDock.tsx) comes with the views'
 * chunk; the header and views never move to another parent, so nothing in them remounts when it arrives.
 */
export function DockedPanel({ closing, children }: { closing: boolean; children: ReactNode }) {
	const t = useT();
	const panelSide = useUiStore(s => s.panelSide);
	const routeReady = useActiveTabRouteReady();
	const viewerExpanded = useUiStore(
		s =>
			(s.filePreviewExpanded && s.filePreviewPath !== null && s.panelTab === "files") ||
			(s.terminalExpanded && s.panelTab === "terminal"),
	);
	const width = usePanelChoice();
	const setWidth = useCallback((panel: number) => useChosenWidths.setState({ panel }), []);
	const fit = useSideFit({ panel: width });
	const windowWidth = useWindowWidth();
	const fitted = fit.panel ?? PANEL_MIN_WIDTH;
	const shown = viewerExpanded
		? expandedPanelWidth(fitted, windowWidth, EXPANDED_VIEWPORT_SHARE, fit.expandMax)
		: fitted;
	const asideRef = useRef<HTMLElement>(null);
	useLayoutEffect(() => {
		const aside = asideRef.current;
		useChosenWidths.setState(state => ({ panelDocked: true, panel: state.panel ?? initialPanelWidth() }));
		return () => {
			// Reduced motion closes with no exit phase: the focus goes back on the way out instead.
			returnFocus(aside);
			useChosenWidths.setState({ panelDocked: false });
		};
	}, []);
	useLayoutEffect(() => {
		if (closing) returnFocus(asideRef.current);
	}, [closing]);
	const [Controls] = useState(() => loadedPanelDockControls ?? LazyPanelDockControls);
	return (
		<aside
			ref={asideRef}
			aria-busy={!routeReady}
			aria-hidden={closing || undefined}
			aria-label={t("panel.title")}
			inert={closing}
			className={cx(
				"omp-inspector relative flex h-full shrink-0 flex-col border-(--sc-border-subtle) bg-(--sc-surface-1)",
				panelSide === "left" ? "border-r" : "border-l",
				!routeReady && "pointer-events-none",
			)}
			data-closing={closing || undefined}
			data-docked="docked"
			data-side={panelSide}
			data-expanded={viewerExpanded || undefined}
			style={{ width: shown }}
		>
			{children}
			<Suspense fallback={null}>
				<Controls fit={fit} setWidth={setWidth} shown={shown} />
			</Suspense>
		</aside>
	);
}
