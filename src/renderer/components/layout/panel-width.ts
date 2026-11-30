/**
 * The side panel's width rules, as Orca keeps its right sidebar (stablyai/orca d75eb51,
 * `src/renderer/src/components/right-sidebar/layout/right-sidebar-width.ts`, adapted; THIRD_PARTY_NOTICES.txt):
 * the panel stays docked beside the sessions at every window width and never covers them. As the window narrows it gives up its own width
 * first, down to its minimum, so the sessions keep `PANEL_MIN_CHAT_WIDTH` while the panel can still yield; the width
 * the person dragged is kept as it is and comes back when the window widens again.
 */

export const PANEL_MIN_WIDTH = 220;
/** Momo's own ceiling, beside Orca's room rule: a wider panel reads no better on a large screen. */
export const PANEL_MAX_WIDTH = 840;
/** What the panel leaves the sessions (Orca's `RIGHT_SIDEBAR_MIN_NON_SIDEBAR_AREA`). */
export const PANEL_MIN_CHAT_WIDTH = 320;

/** The widest the panel may be in a window this wide; never under its minimum, however narrow the window. */
export function maxPanelWidth(windowWidth: number): number {
	if (!Number.isFinite(windowWidth)) return PANEL_MAX_WIDTH;
	return Math.max(PANEL_MIN_WIDTH, Math.min(PANEL_MAX_WIDTH, windowWidth - PANEL_MIN_CHAT_WIDTH));
}

/** The width a chosen width is drawn at in this window: clamped at render, never written back to the choice. */
export function fitPanelWidth(chosen: number, windowWidth: number): number {
	return Math.min(maxPanelWidth(windowWidth), Math.max(PANEL_MIN_WIDTH, chosen));
}

/**
 * An expanded viewer (Files' or the terminal's Expand) takes a share of the window, never less than the panel's own
 * width and never past what the sessions keep (`PANEL_MIN_CHAT_WIDTH`, not the panel's ceiling).
 */
export function expandedPanelWidth(width: number, windowWidth: number, share: number): number {
	return Math.max(width, Math.min(windowWidth - PANEL_MIN_CHAT_WIDTH, Math.round(windowWidth * share)));
}
