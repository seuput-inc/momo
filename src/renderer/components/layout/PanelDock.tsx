/**
 * The docked side panel's column (PanelContainer draws it everywhere but on a phone): the aside, its width and its
 * divider. A chunk of its own, loaded with the views (PanelViews.tsx re-exports it), so a phone's first screen, which
 * never docks the panel, carries none of it. Its width, the list's and the sessions' room are one rule
 * (`side-widths.ts`): the sessions take a narrowing window first, down to 320 px, then the panel gives way, then the
 * list; the width the person chose (pref `gui.panelWidth`) is kept and fitted at render.
 */
import type { ReactNode, PointerEvent as ReactPointerEvent } from "react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useActiveTabRouteReady } from "../../hooks/use-active-tab-route";
import { activeComposerInput } from "../../lib/composer-focus";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { rememberRead } from "../../lib/last-read";
import { useUiStore } from "../../stores/ui";
import { initialPanelWidth, PANEL_WIDTH_PREF, PANEL_WIDTH_READ } from "./panel-dock-width";
import { expandedPanelWidth, PANEL_MIN_WIDTH, useChosenWidths, useSideFit, useWindowWidth } from "./side-widths";

/** Share of the window an expanded file viewer takes (never narrower than the dragged width). */
const EXPANDED_VIEWPORT_SHARE = 0.55;

/** A drag or key on the divider takes over from an expanded Files or terminal viewer: the dragged width rules again. */
function leaveExpand(): void {
	const ui = useUiStore.getState();
	if (ui.filePreviewExpanded || ui.terminalExpanded)
		useUiStore.setState({ filePreviewExpanded: false, terminalExpanded: false });
}

/** `closing`: the panel was closed and only plays its exit (AppShell keeps it mounted); it slides out inert. */
export function PanelDock({ closing, children }: { closing: boolean; children: ReactNode }) {
	const t = useT();
	const panelSide = useUiStore(s => s.panelSide);
	const routeReady = useActiveTabRouteReady();
	const windowWidth = useWindowWidth();
	// The width the person chose (the pref, a drag, a key); what is drawn is that width fitted beside the list and the
	// sessions (side-widths.ts), and the list reads the choice from `useChosenWidths`.
	const [width, setWidth] = useState(initialPanelWidth);
	useLayoutEffect(() => useChosenWidths.getState().setPanel(width), [width]);
	const fit = useSideFit({ panel: width });
	const viewerExpanded = useUiStore(
		s =>
			(s.filePreviewExpanded && s.filePreviewPath !== null && s.panelTab === "files") ||
			(s.terminalExpanded && s.panelTab === "terminal"),
	);
	const fitted = fit.panel ?? PANEL_MIN_WIDTH;
	// One width for everything: what is drawn, what the divider says and where a drag or key starts.
	const shownWidth = viewerExpanded
		? expandedPanelWidth(fitted, windowWidth, EXPANDED_VIEWPORT_SHARE, fit.expandMax)
		: fitted;
	const maxWidth = viewerExpanded ? Math.max(fit.panelMax, shownWidth) : fit.panelMax;
	const limits = useRef({ max: fit.panelMax });
	limits.current.max = fit.panelMax;
	const asideRef = useRef<HTMLElement>(null);
	// Closed while the focus was inside it (its own close, a shortcut from inside): the focus goes back to what opens it,
	// else to the composer, never to the page's body.
	useLayoutEffect(() => {
		if (!closing) return;
		const aside = asideRef.current;
		if (!aside?.contains(document.activeElement)) return;
		const toggle = document.querySelector<HTMLElement>('[data-tour="panel"]');
		const target = toggle && toggle.getClientRects().length > 0 ? toggle : activeComposerInput();
		target?.focus({ preventScroll: true });
	}, [closing]);
	const resized = useRef<number | null>(null);
	const dragging = useRef(false);

	useEffect(() => {
		let cancelled = false;
		const prefs = window.omp?.prefs;
		if (typeof prefs?.get !== "function") return;
		void prefs
			.get(PANEL_WIDTH_PREF)
			.then(value => {
				if (cancelled || resized.current !== null) return;
				const saved = typeof value === "number" && Number.isFinite(value) ? Math.round(value) : null;
				if (saved !== null) {
					rememberRead(undefined, PANEL_WIDTH_READ, saved);
					setWidth(saved);
				}
			})
			.catch(() => {});
		return () => {
			cancelled = true;
		};
	}, []);

	const saveWidth = useCallback((value: number) => {
		rememberRead(undefined, PANEL_WIDTH_READ, value);
		void window.omp?.prefs?.set?.(PANEL_WIDTH_PREF, value).catch(() => {});
	}, []);

	const startDrag = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
		dragging.current = true;
		leaveExpand();
		e.currentTarget.setPointerCapture(e.pointerId);
	}, []);

	const onDrag = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
		if (!dragging.current) return;
		// A right-docked panel grows as the edge moves left; a left-docked one as it moves right.
		const left = useUiStore.getState().panelSide === "left";
		const anchor = left ? (e.currentTarget.parentElement?.getBoundingClientRect().left ?? 0) : window.innerWidth;
		const wanted = left ? e.clientX - anchor : anchor - e.clientX;
		const next = Math.min(limits.current.max, Math.max(PANEL_MIN_WIDTH, wanted));
		resized.current = next;
		setWidth(next);
	}, []);

	const endDrag = useCallback(() => {
		if (dragging.current && resized.current !== null) saveWidth(resized.current);
		dragging.current = false;
	}, [saveWidth]);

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
			style={{ width: shownWidth }}
		>
			{children}
			<div
				role="separator"
				aria-label={t("panel.resize")}
				aria-orientation="vertical"
				aria-valuemin={PANEL_MIN_WIDTH}
				aria-valuemax={maxWidth}
				aria-valuenow={Math.round(shownWidth)}
				tabIndex={0}
				onPointerDown={startDrag}
				onPointerMove={onDrag}
				onPointerUp={endDrag}
				onKeyDown={event => {
					if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
					event.preventDefault();
					// A key on the divider, as a drag, takes over from an expanded viewer and starts from what is drawn.
					leaveExpand();
					const step = (event.key === "ArrowLeft") === (panelSide === "right") ? 24 : -24;
					const next =
						event.key === "Home"
							? PANEL_MIN_WIDTH
							: event.key === "End"
								? fit.panelMax
								: Math.min(fit.panelMax, Math.max(PANEL_MIN_WIDTH, shownWidth + step));
					resized.current = next;
					setWidth(next);
					saveWidth(next);
				}}
				className={cx(
					"absolute inset-y-0 z-(--sc-z-raised) w-1 cursor-col-resize transition-colors duration-(--sc-duration-fast) ease-(--sc-ease-standard) hover:bg-(--sc-accent-border) focus-visible:bg-(--sc-accent) active:bg-(--sc-accent)",
					panelSide === "left" ? "right-0 translate-x-1/2" : "left-0 -translate-x-1/2",
				)}
			/>
		</aside>
	);
}
