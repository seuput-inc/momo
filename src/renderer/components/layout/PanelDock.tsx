/**
 * The docked side panel's divider: dragging and keys on it, the pref it saves, and the focus it gives back when the
 * panel closes from inside. The column itself, and the width it is drawn at, are PanelContainer's (`DockedPanel`, on
 * the first screen, so the first frame is fitted whatever chunk is late); this rides in the panel views' chunk
 * (PanelViews.tsx re-exports it), which a phone, never docking the panel, does not load on its first screen.
 */
import type { PointerEvent as ReactPointerEvent } from "react";
import { useCallback, useEffect, useRef } from "react";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { rememberRead } from "../../lib/last-read";
import { useUiStore } from "../../stores/ui";
import { PANEL_WIDTH_PREF, PANEL_WIDTH_READ } from "./panel-dock-width";
import { PANEL_MIN_WIDTH, type SideFit } from "./side-widths";

/** A drag or key on the divider takes over from an expanded Files or terminal viewer: the dragged width rules again. */
function leaveExpand(): void {
	const ui = useUiStore.getState();
	if (ui.filePreviewExpanded || ui.terminalExpanded)
		useUiStore.setState({ filePreviewExpanded: false, terminalExpanded: false });
}

/**
 * The width a divider key asks for, from the width drawn (`shown`). A key that widens never narrows the panel, even
 * where an expanded viewer is drawn past what a chosen width may be: it then changes nothing. Null: nothing to do.
 */
export function keyedPanelWidth(key: string, shown: number, fit: SideFit, side: "left" | "right"): number | null {
	if (key === "Home") return PANEL_MIN_WIDTH;
	const widen = key === "End" || (key === "ArrowLeft") === (side === "right");
	const wanted = key === "End" ? fit.panelMax : shown + (widen ? 24 : -24);
	const next = Math.min(fit.panelMax, Math.max(PANEL_MIN_WIDTH, wanted));
	return widen && next <= shown ? null : next;
}

export function PanelDockControls({
	fit,
	shown,
	setWidth,
}: {
	/** The panel's fit beside the list and the sessions (side-widths.ts). */
	fit: SideFit;
	/** The width drawn now, an expanded viewer's included: what the divider names and where a drag or key starts. */
	shown: number;
	/** Sets the panel's chosen width (DockedPanel's). */
	setWidth: (width: number) => void;
}) {
	const t = useT();
	const panelSide = useUiStore(s => s.panelSide);
	const resized = useRef<number | null>(null);
	const dragging = useRef(false);
	const limits = useRef(fit.panelMax);
	limits.current = fit.panelMax;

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
	}, [setWidth]);

	const saveWidth = useCallback((value: number) => {
		rememberRead(undefined, PANEL_WIDTH_READ, value);
		void window.omp?.prefs?.set?.(PANEL_WIDTH_PREF, value).catch(() => {});
	}, []);

	const startDrag = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
		dragging.current = true;
		leaveExpand();
		e.currentTarget.setPointerCapture(e.pointerId);
	}, []);

	const onDrag = useCallback(
		(e: ReactPointerEvent<HTMLDivElement>) => {
			if (!dragging.current) return;
			// A right-docked panel grows as the edge moves left; a left-docked one as it moves right.
			const left = useUiStore.getState().panelSide === "left";
			const anchor = left ? (e.currentTarget.parentElement?.getBoundingClientRect().left ?? 0) : window.innerWidth;
			const wanted = left ? e.clientX - anchor : anchor - e.clientX;
			const next = Math.min(limits.current, Math.max(PANEL_MIN_WIDTH, wanted));
			resized.current = next;
			setWidth(next);
		},
		[setWidth],
	);

	const endDrag = useCallback(() => {
		if (dragging.current && resized.current !== null) saveWidth(resized.current);
		dragging.current = false;
	}, [saveWidth]);

	return (
		<div
			role="separator"
			aria-label={t("panel.resize")}
			aria-orientation="vertical"
			aria-valuemin={PANEL_MIN_WIDTH}
			aria-valuemax={Math.max(fit.panelMax, shown)}
			aria-valuenow={Math.round(shown)}
			tabIndex={0}
			onPointerDown={startDrag}
			onPointerMove={onDrag}
			onPointerUp={endDrag}
			onKeyDown={event => {
				if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
				event.preventDefault();
				const next = keyedPanelWidth(event.key, shown, fit, panelSide);
				if (next === null) return;
				// A key on the divider, as a drag, takes over from an expanded viewer and starts from what is drawn.
				leaveExpand();
				resized.current = next;
				setWidth(next);
				saveWidth(next);
			}}
			className={cx(
				"absolute inset-y-0 z-(--sc-z-raised) w-1 cursor-col-resize transition-colors duration-(--sc-duration-fast) ease-(--sc-ease-standard) hover:bg-(--sc-accent-border) focus-visible:bg-(--sc-accent) active:bg-(--sc-accent)",
				panelSide === "left" ? "right-0 translate-x-1/2" : "left-0 -translate-x-1/2",
			)}
		/>
	);
}
