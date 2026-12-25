/**
 * The panel's remembered width, readable before its dock's chunk loads: the pref's key and the `lib/last-read.ts` slot
 * the pref's last answer is kept in, so the first frame (and the placeholder PanelContainer draws while the dock's
 * chunk loads) has the width the panel last had.
 */
import { PANEL_WIDTH } from "../../../shared/boot-shell-geometry";
import { lastRead, rememberRead } from "../../lib/last-read";
import { readPanelWidth, writePanelWidth } from "../../lib/panel-memory";
import { PANEL_MAX_WIDTH, PANEL_MIN_WIDTH, SESSION_MIN_WIDTH } from "./side-widths";

export { PANEL_MAX_WIDTH, PANEL_MIN_WIDTH, PANEL_MIN_WIDTH_TOUCH } from "./side-widths";

export const PANEL_WIDTH_PREF = "gui.panelWidth";
/** `lib/last-read.ts` key of the width the pref last gave: the next mount paints it at its first frame. */
export const PANEL_WIDTH_READ = "panel-width";

/** The width the pref now holds: the next mount and the next start's first frame (the boot shell's too) paint it. */
export function rememberPanelWidth(width: number): void {
	rememberRead(undefined, PANEL_WIDTH_READ, width);
	writePanelWidth(width);
}

/** The panel opens at the width it last had, not at the default for a moment until the pref's read answers. */
export function initialPanelWidth(): number {
	const known = lastRead<number>(undefined, PANEL_WIDTH_READ);
	return typeof known === "number" && Number.isFinite(known)
		? Math.round(known)
		: (readPanelWidth() ?? PANEL_WIDTH.default);
}

/**
 * The panel's width where no list docks beside it, before the width rule's chunk is here, as CSS that follows the
 * window as it is resized: its last width in its range, fitted beside the session's 320 px and the fixed column on the
 * left (`leftFixed`: the rail's 40 px AppShell holds for it once the window leaves the drawer's layout, 0 in a drawer
 * layout), never under `min` (`PANEL_MIN_WIDTH_TOUCH` under a finger); as side-widths.ts `fitSides` draws it with no
 * list. PanelContainer draws the column at it in the frame of the tap that opens it; the rule takes over at the same
 * width when it comes.
 */
export function panelWidthBesideSession(min = PANEL_MIN_WIDTH, leftFixed = 0): string {
	const chosen = Math.min(PANEL_MAX_WIDTH, Math.max(min, initialPanelWidth()));
	return `max(${min}px, min(${chosen}px, calc(100vw - ${SESSION_MIN_WIDTH + leftFixed}px)))`;
}
