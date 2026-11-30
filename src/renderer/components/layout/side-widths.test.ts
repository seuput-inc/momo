/**
 * The sides' one width rule (`side-widths.ts`): the left list, the right panel and the sessions fit the window together.
 * The sessions take a narrowing window first, down to 320 px; then the panel gives way, then the list; each keeps the
 * width the person chose for when the room comes back. A split's panes each need 320 px or the window shows one.
 */

import { describe, expect, it } from "vitest";
import { SIDEBAR_WIDTH } from "../../../shared/boot-shell-geometry";
import { splitForPlacement } from "../../../shared/split-layout";
import { ratioLimits, splitMinWidth } from "./SplitDivider";
import { splitFits } from "./session-room";
import { expandedPanelWidth, fitSides, PANEL_MAX_WIDTH, PANEL_MIN_WIDTH, SESSION_MIN_WIDTH } from "./side-widths";

/** Everything drawn across the window: the sides and the sessions. */
const total = (fit: ReturnType<typeof fitSides>, leftFixed = 0) =>
	leftFixed + (fit.list ?? 0) + (fit.panel ?? 0) + fit.sessions;

describe("fitSides", () => {
	it("lets the sessions take a narrowing window first, at the chosen widths (280 and 280)", () => {
		const wide = fitSides({ window: 1440, list: 280, panel: 280 });
		expect([wide.list, wide.panel, wide.sessions]).toEqual([280, 280, 880]);
		// 880 = 280 + 280 + 320: the last width where both sides keep their choice.
		expect(fitSides({ window: 880, list: 280, panel: 280 })).toMatchObject({ list: 280, panel: 280, sessions: 320 });
		// One pixel less: the panel gives way, the sessions keep 320.
		expect(fitSides({ window: 879, list: 280, panel: 280 })).toMatchObject({ list: 280, panel: 279, sessions: 320 });
	});

	it("fits both sides pressed to the end at 800, 999 and 1000 px inside the window (the review's case)", () => {
		for (const window of [800, 999, 1000]) {
			// The list's End and the panel's End: each chose its own widest.
			const fit = fitSides({ window, list: SIDEBAR_WIDTH.max, panel: PANEL_MAX_WIDTH });
			expect(total(fit)).toBe(window);
			expect(fit.sessions).toBe(SESSION_MIN_WIDTH);
			expect(fit.list).not.toBeNull();
			expect(fit.panel).not.toBeNull();
			// The panel gave way first: at 800 it is at its minimum and the list took the rest.
			if (window === 800) expect([fit.list, fit.panel]).toEqual([260, PANEL_MIN_WIDTH]);
		}
		// 1000 − 320 − 500 leaves the panel 180, under its minimum: the list gives the rest.
		expect(fitSides({ window: 1000, list: 500, panel: 840 })).toMatchObject({ list: 460, panel: 220, sessions: 320 });
		expect(fitSides({ window: 999, list: 500, panel: 840 })).toMatchObject({ list: 459, panel: 220, sessions: 320 });
	});

	it("says how far each divider may go, the same limits the drawn widths keep", () => {
		const fit = fitSides({ window: 1000, list: 280, panel: 280 });
		// The list may widen until the panel is at its minimum; the panel until the sessions are at theirs.
		expect(fit.listMax).toBe(1000 - 320 - PANEL_MIN_WIDTH);
		expect(fit.panelMax).toBe(1000 - 320 - 280);
		// With no panel, the list stops at its own ceiling or the sessions' room.
		expect(fitSides({ window: 1440, list: 280, panel: null }).listMax).toBe(SIDEBAR_WIDTH.max);
		expect(fitSides({ window: 700, list: 280, panel: null }).listMax).toBe(380);
		// With no list, the panel takes the room up to its ceiling.
		expect(fitSides({ window: 1440, list: null, panel: 280 }).panelMax).toBe(PANEL_MAX_WIDTH);
	});

	it("counts a column that never gives way (the rail) before either side", () => {
		const fit = fitSides({ window: 800, leftFixed: 40, list: 280, panel: 280 });
		expect(total(fit, 40)).toBe(800);
		expect([fit.list, fit.panel, fit.sessions]).toEqual([SIDEBAR_WIDTH.min, PANEL_MIN_WIDTH, 320]);
	});

	it("keeps the minimums and gives the sessions what is left only when both sides are at theirs", () => {
		const fit = fitSides({ window: 600, list: 400, panel: 400 });
		expect([fit.list, fit.panel]).toEqual([SIDEBAR_WIDTH.min, PANEL_MIN_WIDTH]);
		expect(fit.sessions).toBe(160);
	});

	it("draws an expanded viewer at its share, never past the room beside the list", () => {
		const wide = fitSides({ window: 1440, list: 280, panel: 280 });
		expect(expandedPanelWidth(280, 1440, 0.55, wide.expandMax)).toBe(792);
		// At 800 beside a 280 list the room is 200: the viewer stays at the panel's minimum.
		const narrow = fitSides({ window: 800, list: 280, panel: 280 });
		expect(expandedPanelWidth(narrow.panel ?? 0, 800, 0.55, narrow.expandMax)).toBe(PANEL_MIN_WIDTH);
		// Past the panel's 840 ceiling on a large screen with no list, as the expand always did.
		const large = fitSides({ window: 2400, list: null, panel: 280 });
		expect(expandedPanelWidth(280, 2400, 0.55, large.expandMax)).toBe(1320);
	});
});

describe("splitFits", () => {
	it("checks every pane against the tracks drawn: the 5 px divider and the split's own ratio", () => {
		expect(splitFits({ tabId: "a" }, 320)).toBe(true);
		expect(splitFits({ tabId: "a" }, 319)).toBe(false);
		const half = splitForPlacement("a", "b", "right");
		// 640 − 5 shared 50:50 is 317.5 a pane: too narrow; 645 gives each its 320.
		expect(splitFits(half, 640)).toBe(false);
		expect(splitFits(half, 645)).toBe(true);
		// A 20:80 split at 800 px draws 159 and 636: the narrow pane decides.
		expect(splitFits({ ...half, ratio: 0.2 }, 800)).toBe(false);
		// Stacked panes share the whole width.
		expect(splitFits(splitForPlacement("a", "b", "bottom"), 320)).toBe(true);
		const three = { axis: "columns" as const, ratio: 0.5, first: half, second: { tabId: "c" } };
		expect(splitFits(three, 1294)).toBe(false);
		expect(splitFits(three, 1295)).toBe(true);
	});

	it("decides an exact boundary as the grid lays it out, whichever side the narrow pane is on (1605 px)", () => {
		const half = splitForPlacement("a", "b", "right");
		// 1600 × 0.2 is 320.00000000000006 and (1 − 0.8) × 1600 is 319.99999999999994: both are 320 px laid out.
		expect(splitFits({ ...half, ratio: 0.2 }, 1605)).toBe(true);
		expect(splitFits({ ...half, ratio: 0.8 }, 1605)).toBe(true);
		expect(splitFits({ ...half, ratio: 0.8 }, 1604)).toBe(false);
	});
});

describe("ratioLimits", () => {
	it("keeps each side its 320 px while a divider is dragged or keyed, inside the store's 20–80 range", () => {
		const half = splitForPlacement("a", "b", "right");
		// 800 px: 795 shared, so a side may take 320/795 to 475/795 of it.
		const [low, high] = ratioLimits(half, 800) ?? [0, 0];
		expect(low).toBeCloseTo(320 / 795, 10);
		expect(high).toBeCloseTo(475 / 795, 10);
		expect(splitFits({ ...half, ratio: low }, 800)).toBe(true);
		expect(splitFits({ ...half, ratio: high }, 800)).toBe(true);
		// Wide: the store's own range.
		expect(ratioLimits(half, 4000)).toEqual([0.2, 0.8]);
		// No ratio leaves both their room: nothing to drag to.
		expect(ratioLimits(half, 644)).toBeNull();
		// Stacked: heights, no width minimum.
		expect(ratioLimits(splitForPlacement("a", "b", "bottom"), 400)).toEqual([0.2, 0.8]);
		// A nested side split needs its own panes' room: 645 for its two, at its 50:50.
		const nested = { axis: "columns" as const, ratio: 0.5, first: half, second: { tabId: "c" } };
		expect(splitMinWidth(half)).toBe(645);
		const [nestedLow] = ratioLimits(nested, 1400) ?? [0, 0];
		expect(nestedLow).toBeCloseTo(645 / 1395, 10);
	});
});

describe("fitSides under a finger", () => {
	it("docks the panel no narrower than Orca's touch dock (280 px), the list giving way first", () => {
		// A portrait iPad Pro 11 (834 px) beside the rail with the list docked: the panel keeps 280, the list its 220.
		const fit = fitSides({ window: 834, leftFixed: 40, list: 280, panel: 280, panelMin: 280 });
		expect([fit.list, fit.panel, fit.panelMin]).toEqual([220, 280, 280]);
		expect(fit.sessions).toBe(294);
		expect(fit.panelMax).toBeGreaterThanOrEqual(280);
	});
});
