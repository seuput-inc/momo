/**
 * The rail's rules (`sidebar-rail.ts`, Orca's `app-rail-navigation.ts` and `app-rail-roving-focus.ts`): which item names
 * where the window is, what Sessions does from the sessions and from a page (the list's collapse and its remembered
 * state), and the toolbar's keys. The width rule that counts the rail is `side-widths.test.ts`'s.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import { RAIL_PX } from "../../../../shared/boot-shell-geometry";
import { useUiStore } from "../../../stores/ui";
import { fitSides } from "../side-widths";

import { activateSessions, nextRailFocusIndex, railActiveItem } from "./sidebar-rail";

afterEach(() => useUiStore.setState({ destination: "session", sidebarVisible: true }));

describe("railActiveItem", () => {
	it("names the item of where the window is", () => {
		expect(railActiveItem({ destination: "session", settingsTab: "general" })).toBe("sessions");
		expect(railActiveItem({ destination: "board", settingsTab: "general" })).toBe("board");
		expect(railActiveItem({ destination: "questions", settingsTab: "general" })).toBe("questions");
		expect(railActiveItem({ destination: "home", settingsTab: "general" })).toBe("home");
		expect(railActiveItem({ destination: "agents", settingsTab: "general" })).toBe("agents");
		expect(railActiveItem({ destination: "insights", settingsTab: "general" })).toBe("stats");
		expect(railActiveItem({ destination: "settings", settingsTab: "schedules:runs" })).toBe("schedules");
		expect(railActiveItem({ destination: "settings", settingsTab: "connections:mobile-web" })).toBe("phone");
		expect(railActiveItem({ destination: "settings", settingsTab: "keyboard" })).toBe("settings");
		// A page tab (a group's room, a bot's page) stands in the strip beside the sessions' list.
		expect(railActiveItem({ destination: "tab", settingsTab: "general" })).toBe("sessions");
	});
});

describe("activateSessions", () => {
	it("saves the list's shown state as the device's sidebarVisible pref and its first-paint mirror", () => {
		const stored = new Map<string, string>();
		const set = vi.fn(async () => {});
		const globals = globalThis as Record<string, unknown>;
		const before = { localStorage: globals.localStorage, window: globals.window };
		globals.localStorage = {
			setItem: (k: string, v: string) => stored.set(k, v),
			getItem: (k: string) => stored.get(k) ?? null,
		};
		globals.window = { omp: { prefs: { set } } };
		try {
			activateSessions();
			expect(stored.get("omp.sidebarVisible")).toBe("0");
			expect(set).toHaveBeenCalledWith("sidebarVisible", false);
			activateSessions();
			expect(stored.get("omp.sidebarVisible")).toBe("1");
			expect(set).toHaveBeenLastCalledWith("sidebarVisible", true);
		} finally {
			globals.localStorage = before.localStorage;
			globals.window = before.window;
		}
	});

	it("hides and shows the list from the sessions, and the choice is the remembered sidebarVisible", () => {
		activateSessions();
		expect(useUiStore.getState().sidebarVisible).toBe(false);
		activateSessions();
		expect(useUiStore.getState().sidebarVisible).toBe(true);
	});

	it("goes back to the sessions from a page with the list shown, never hiding it", () => {
		useUiStore.setState({ destination: "agents", sidebarVisible: false });
		activateSessions();
		expect(useUiStore.getState().destination).toBe("session");
		expect(useUiStore.getState().sidebarVisible).toBe(true);
		useUiStore.setState({ destination: "settings", sidebarVisible: true });
		activateSessions();
		expect(useUiStore.getState()).toMatchObject({ destination: "session", sidebarVisible: true });
	});
});

describe("nextRailFocusIndex", () => {
	it("moves down and up with wrap, Home and End to the ends, nothing for other keys", () => {
		expect(nextRailFocusIndex("ArrowDown", 0, 4)).toBe(1);
		expect(nextRailFocusIndex("ArrowDown", 3, 4)).toBe(0);
		expect(nextRailFocusIndex("ArrowUp", 0, 4)).toBe(3);
		expect(nextRailFocusIndex("Home", 2, 4)).toBe(0);
		expect(nextRailFocusIndex("End", 0, 4)).toBe(3);
		expect(nextRailFocusIndex("Enter", 0, 4)).toBeNull();
		expect(nextRailFocusIndex("ArrowDown", 0, 0)).toBeNull();
	});
});

describe("the rail in the width rule", () => {
	it("is counted before both sides at 1440, 1000 and 800 px, the list hidden or shown", () => {
		expect(RAIL_PX).toBe(40);
		for (const window of [1440, 1000, 800]) {
			const open = fitSides({ window, leftFixed: RAIL_PX, list: 280, panel: 280 });
			expect(RAIL_PX + (open.list ?? 0) + (open.panel ?? 0) + open.sessions).toBe(window);
			expect(open.sessions).toBeGreaterThanOrEqual(320);
			const hidden = fitSides({ window, leftFixed: RAIL_PX, list: null, panel: 280 });
			expect(RAIL_PX + (hidden.panel ?? 0) + hidden.sessions).toBe(window);
		}
		// At the 800 px floor with both sides open: rail 40, list 220, panel 220, sessions 320.
		const floor = fitSides({ window: 800, leftFixed: RAIL_PX, list: 280, panel: 280 });
		expect([floor.list, floor.panel, floor.sessions]).toEqual([220, 220, 320]);
	});
});
