/**
 * The side panel's width and side, remembered where the first paint can read them (as `sidebar-width.ts` does for the
 * list): the prefs arrive over IPC after the first frame, and a wide window shows the panel from that frame on, so
 * without these localStorage mirrors the boot shell and the first React frame would draw it elsewhere and jump.
 */
import { PANEL_SIDE_STORAGE_KEY, PANEL_WIDTH_STORAGE_KEY } from "../../shared/boot-shell-geometry";

function read(key: string): string | null {
	try {
		return localStorage.getItem(key);
	} catch {
		return null;
	}
}

function write(key: string, value: string): void {
	try {
		localStorage.setItem(key, value);
	} catch {
		// No storage: the next start paints the default.
	}
}

/** The width last mirrored, as it was chosen (whoever draws it fits it); null when none was. */
export function readPanelWidth(): number | null {
	const value = Number.parseFloat(read(PANEL_WIDTH_STORAGE_KEY) ?? "");
	return Number.isFinite(value) ? Math.round(value) : null;
}

export function writePanelWidth(width: number): void {
	write(PANEL_WIDTH_STORAGE_KEY, String(Math.round(width)));
}

export function readPanelSide(): "left" | "right" {
	return read(PANEL_SIDE_STORAGE_KEY) === "left" ? "left" : "right";
}

export function writePanelSide(side: "left" | "right"): void {
	write(PANEL_SIDE_STORAGE_KEY, side);
}
