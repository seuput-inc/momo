/**
 * The panel's remembered width, readable before its dock's chunk loads: the pref's key and the `lib/last-read.ts` slot
 * the pref's last answer is kept in, so the first frame (and the placeholder PanelContainer draws while the dock's
 * chunk loads) has the width the panel last had.
 */
import { lastRead } from "../../lib/last-read";

export const PANEL_WIDTH_PREF = "gui.panelWidth";
/** `lib/last-read.ts` key of the width the pref last gave: the next mount paints it at its first frame. */
export const PANEL_WIDTH_READ = "panel-width";
const DEFAULT_WIDTH = 280;

/** The panel opens at the width it last had, not at the default for a moment until the pref's read answers. */
export function initialPanelWidth(): number {
	const known = lastRead<number>(undefined, PANEL_WIDTH_READ);
	return typeof known === "number" && Number.isFinite(known) ? Math.round(known) : DEFAULT_WIDTH;
}
