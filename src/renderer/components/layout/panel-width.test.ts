/**
 * The side panel's width rules (`panel-width.ts`), Orca's right sidebar rules: the panel yields its own width as the
 * window narrows, keeping the sessions 320 px, down to its minimum, and the chosen width comes back as it widens.
 */

import { describe, expect, it } from "vitest";
import {
	expandedPanelWidth,
	fitPanelWidth,
	maxPanelWidth,
	PANEL_MAX_WIDTH,
	PANEL_MIN_CHAT_WIDTH,
	PANEL_MIN_WIDTH,
} from "./panel-width";

describe("panel width", () => {
	it("keeps the sessions 320 px while the panel can still yield", () => {
		expect(PANEL_MIN_CHAT_WIDTH).toBe(320);
		expect(maxPanelWidth(1000)).toBe(680);
		expect(maxPanelWidth(800)).toBe(480);
		// Never under its minimum, however narrow; never over Momo's ceiling, however wide.
		expect(maxPanelWidth(400)).toBe(PANEL_MIN_WIDTH);
		expect(maxPanelWidth(3000)).toBe(PANEL_MAX_WIDTH);
		expect(maxPanelWidth(Number.NaN)).toBe(PANEL_MAX_WIDTH);
	});

	it("draws a chosen width narrower as the window crosses its room, and whole again on the way back", () => {
		const chosen = 600;
		// Wide: drawn as chosen.
		expect(fitPanelWidth(chosen, 1440)).toBe(600);
		// The threshold is the chosen width plus the sessions' 320 px.
		expect(fitPanelWidth(chosen, 920)).toBe(600);
		expect(fitPanelWidth(chosen, 919)).toBe(599);
		expect(fitPanelWidth(chosen, 800)).toBe(480);
		// Back past the threshold the same width returns: the choice was never rewritten.
		expect(fitPanelWidth(chosen, 921)).toBe(600);
		expect(fitPanelWidth(chosen, 1440)).toBe(600);
	});

	it("clamps a saved width under the minimum or over the ceiling", () => {
		expect(fitPanelWidth(100, 1440)).toBe(PANEL_MIN_WIDTH);
		expect(fitPanelWidth(5000, 3000)).toBe(PANEL_MAX_WIDTH);
	});

	it("lets an expanded viewer take its share without passing the sessions' room", () => {
		expect(expandedPanelWidth(280, 1440, 0.55)).toBe(792);
		// 55 % of 800 is 440, inside the 480 the sessions leave.
		expect(expandedPanelWidth(280, 800, 0.55)).toBe(440);
		// A dragged width wider than the share stays.
		expect(expandedPanelWidth(900, 1440, 0.55)).toBe(900);
		// Past Momo's 840 ceiling on a large screen, as the expand always did.
		expect(expandedPanelWidth(280, 2400, 0.55)).toBe(1320);
	});
});
