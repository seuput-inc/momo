/**
 * The side panel follows the window's width (#47, the 5.2 work surface: "넓으면 우측 패널, 좁으면 컴포저의 첫 줄"):
 *
 * - A wide window (`PANEL_OPEN_MIN_PX` and up, a desktop window or a tablet held sideways) shows the panel from its
 *   first frame on: the session's work lives there, not in a column beside the transcript.
 * - Narrowing the window below that hides the panel; widening it again brings it back, but only when the narrowing hid
 *   it. A panel the person closed stays closed, one they opened in a narrow window stays open.
 * - A panel whose Files editor holds unsaved edits is never hidden by a resize (the edits would wait on a discard).
 *
 * The phone's layout keeps its own rule (`usePanelClosedEnteringSheet`): the panel there is a full-screen sheet.
 */
import { useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { PANEL_OPEN_MIN_PX } from "../../shared/boot-shell-geometry";
import { panelEditorDirty, useUiStore } from "../stores/ui";
import type { ShellMode } from "./shell-queries";

/** The narrowest window that shows the panel by itself (the boot shell draws it there too, scripts/boot-shell.ts). */
export { PANEL_OPEN_MIN_PX };

const WIDE_QUERY = `(min-width: ${PANEL_OPEN_MIN_PX}px)`;

function wideNow(): boolean {
	return typeof window !== "undefined" && typeof window.matchMedia === "function"
		? window.matchMedia(WIDE_QUERY).matches
		: false;
}

function subscribe(change: () => void): () => void {
	if (typeof window === "undefined" || typeof window.matchMedia !== "function") return () => {};
	const list = window.matchMedia(WIDE_QUERY);
	list.addEventListener?.("change", change);
	return () => list.removeEventListener?.("change", change);
}

/** Whether the window is wide enough to show the panel beside the session (`PANEL_OPEN_MIN_PX`), live. */
export function usePanelRoom(shellMode: ShellMode | null): boolean {
	const wide = useSyncExternalStore(subscribe, wideNow, () => false);
	return wide && (shellMode === null || shellMode === "tablet-landscape");
}

/**
 * Open the panel in a wide window's first frame (a layout effect: no frame is painted without it), hide it when the
 * window narrows, bring it back when it widens. Answers whether the panel on screen (`shown`) has stood since that
 * first frame: it takes the place of the boot shell's column, so it has no entrance to play (its slide started 24 px
 * off the column and see-through). Once it leaves the screen, it comes back with one like any panel opened later.
 */
export function usePanelFollowsWidth(wide: boolean, shown: boolean): boolean {
	const first = useRef(true);
	const hidden = useRef(false);
	const [sinceLaunch, setSinceLaunch] = useState(false);
	if (sinceLaunch && !shown) setSinceLaunch(false);
	useLayoutEffect(() => {
		const ui = useUiStore.getState();
		if (first.current) {
			first.current = false;
			if (!wide) return;
			setSinceLaunch(true);
			if (!ui.panelVisible) useUiStore.setState({ panelVisible: true });
			return;
		}
		if (!wide) {
			if (ui.panelVisible && !panelEditorDirty(ui)) {
				hidden.current = true;
				useUiStore.setState({ panelVisible: false });
			}
			return;
		}
		if (!hidden.current) return;
		hidden.current = false;
		if (!ui.panelVisible) useUiStore.setState({ panelVisible: true });
	}, [wide]);
	return sinceLaunch && shown;
}
