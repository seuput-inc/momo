/**
 * The sides' one width rule (`side-widths.ts`): the left list, the right panel and the sessions fit the window together.
 * The sessions take a narrowing window first, down to 320 px; then the panel gives way, then the list; each keeps the
 * width the person chose for when the room comes back. A split's panes each need 320 px or the window shows one.
 */

import { describe, expect, it } from "vitest";
import { SIDEBAR_WIDTH } from "../../../shared/boot-shell-geometry";
import { splitForPlacement } from "../../../shared/split-layout";
import { ratioLimits, splitMinimum } from "./SplitDivider";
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

	it("switches the list to a drawer before letting the panel take the session slot", () => {
		const atWidth = (window: number) => fitSides({ window, leftFixed: 40, list: 500, panel: 400 });
		expect(atWidth(800)).toMatchObject({ listDrawer: false, panelSolo: false, list: 220, panel: 220, sessions: 320 });
		expect(atWidth(799)).toMatchObject({ listDrawer: true, list: null, panel: 400, sessions: 359 });
		expect(atWidth(580)).toMatchObject({ list: null, panel: 220, sessions: 320 });
		expect(atWidth(579)).toMatchObject({ list: null, panel: null, panelSolo: true, sessions: 539 });
		for (let width = 360; width <= 1000; width++) {
			const result = atWidth(width);
			expect(total(result, 40)).toBe(width);
			expect(result.sessions).toBeGreaterThanOrEqual(320);
		}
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
		expect(splitFits({ tabId: "a" }, { width: 320, height: 1200 })).toBe(true);
		expect(splitFits({ tabId: "a" }, { width: 319, height: 1200 })).toBe(false);
		const half = splitForPlacement("a", "b", "right");
		// 640 − 5 shared 50:50 is 317.5 a pane: too narrow; 645 gives each its 320.
		expect(splitFits(half, { width: 640, height: 1200 })).toBe(false);
		expect(splitFits(half, { width: 645, height: 1200 })).toBe(true);
		// A 20:80 split at 800 px draws 159 and 636: the narrow pane decides.
		expect(splitFits({ ...half, ratio: 0.2 }, { width: 800, height: 1200 })).toBe(false);
		// Stacked panes share the whole width.
		expect(splitFits(splitForPlacement("a", "b", "bottom"), { width: 320, height: 1200 })).toBe(true);
		const three = { axis: "columns" as const, ratio: 0.5, first: half, second: { tabId: "c" } };
		expect(splitFits(three, { width: 1294, height: 1200 })).toBe(false);
		expect(splitFits(three, { width: 1295, height: 1200 })).toBe(true);
	});

	it("decides an exact boundary as the grid lays it out, whichever side the narrow pane is on (1605 px)", () => {
		const half = splitForPlacement("a", "b", "right");
		// 1600 × 0.2 is 320.00000000000006 and (1 − 0.8) × 1600 is 319.99999999999994: both are 320 px laid out.
		expect(splitFits({ ...half, ratio: 0.2 }, { width: 1605, height: 1200 })).toBe(true);
		expect(splitFits({ ...half, ratio: 0.8 }, { width: 1605, height: 1200 })).toBe(true);
		expect(splitFits({ ...half, ratio: 0.8 }, { width: 1604, height: 1200 })).toBe(false);
	});
});

describe("ratioLimits", () => {
	it("folds a saved 20% row in a 1000×600 window and accounts for nested row and column tracks", () => {
		const half = splitForPlacement("a", "b", "bottom");
		const room = { width: 1000, height: 540 };
		expect(splitFits({ ...half, ratio: 0.2 }, room)).toBe(false);
		expect(splitFits(half, room)).toBe(true);
		expect(ratioLimits(half, room)).toEqual([220 / 535, 1 - 220 / 535]);
		expect(ratioLimits(half, { ...room, height: 444 })).toBeNull();
		const nested = { ...half, first: { ...half, axis: "columns" as const, first: half } };
		expect(splitFits(nested, { width: 1000, height: 894 })).toBe(false);
		expect(splitFits(nested, { width: 1000, height: 895 })).toBe(true);
	});

	it("keeps each side its 320 px while a divider is dragged or keyed, inside the store's 20–80 range", () => {
		const half = splitForPlacement("a", "b", "right");
		// 800 px: 795 shared, so a side may take 320/795 to 475/795 of it.
		const [low, high] = ratioLimits(half, { width: 800, height: 1200 }) ?? [0, 0];
		expect(low).toBeCloseTo(320 / 795, 10);
		expect(high).toBeCloseTo(475 / 795, 10);
		expect(splitFits({ ...half, ratio: low }, { width: 800, height: 1200 })).toBe(true);
		expect(splitFits({ ...half, ratio: high }, { width: 800, height: 1200 })).toBe(true);
		// Wide: the store's own range.
		expect(ratioLimits(half, { width: 4000, height: 1200 })).toEqual([0.2, 0.8]);
		// No ratio leaves both their room: nothing to drag to.
		expect(ratioLimits(half, { width: 644, height: 1200 })).toBeNull();
		// Stacked: the height alone sets the range.
		expect(ratioLimits(splitForPlacement("a", "b", "bottom"), { width: 400, height: 1200 })).toEqual([0.2, 0.8]);
		// A nested side split needs its own panes' room: 645 for its two, at its 50:50.
		const nested = { axis: "columns" as const, ratio: 0.5, first: half, second: { tabId: "c" } };
		expect(splitMinimum(half, "columns")).toBe(645);
		const [nestedLow] = ratioLimits(nested, { width: 1400, height: 1200 }) ?? [0, 0];
		expect(nestedLow).toBeCloseTo(645 / 1395, 10);
	});
});

describe("fitSides under a finger", () => {
	it("docks the panel no narrower than Orca's touch dock (280 px), the list giving way first", () => {
		// A portrait iPad Pro 11 (834 px) beside the rail with the list docked: the panel keeps 280, the list moves to the drawer.
		const fit = fitSides({ window: 834, leftFixed: 40, list: 280, panel: 280, panelMin: 280 });
		expect([fit.list, fit.panel, fit.panelMin]).toEqual([null, 280, 280]);
		expect(fit.sessions).toBe(514);
		expect(fit.panelMax).toBeGreaterThanOrEqual(280);
	});
});
