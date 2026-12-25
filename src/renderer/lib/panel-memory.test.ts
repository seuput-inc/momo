import { readFileSync } from "node:fs";
import { join } from "node:path";
import { parseHTML } from "linkedom";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PANEL_SIDE_STORAGE_KEY, PANEL_WIDTH_STORAGE_KEY } from "../../shared/boot-shell-geometry";
import { pageTabId, writePageTabs } from "./page-tab-memory";
import { readPanelSide, readPanelWidth, writePanelSide, writePanelWidth } from "./panel-memory";

const PRE_PAINT = readFileSync(join(import.meta.dirname, "../public/pre-paint.js"), "utf8");

function storage(initial: Record<string, string> = {}) {
	const map = new Map(Object.entries(initial));
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => void map.set(key, value),
	});
	return map;
}

/** What pre-paint.js tells the boot shell of the side panel, from what this window's storage holds. */
function prePaint(search = "") {
	const { document } = parseHTML("<html><head></head><body></body></html>");
	const fakeWindow = { matchMedia: () => ({ matches: false }), location: { search } };
	new Function("document", "localStorage", "window", PRE_PAINT)(document, localStorage, fakeWindow);
	const root = document.documentElement;
	return { width: root.style.getPropertyValue("--boot-panel-w") || null, panel: root.dataset.bootPanel ?? null };
}

afterEach(() => vi.unstubAllGlobals());

describe("side panel memory", () => {
	it("keeps the width and the side the panel was left at", () => {
		const map = storage();
		expect(readPanelWidth()).toBeNull();
		expect(readPanelSide()).toBe("right");
		writePanelWidth(412.4);
		writePanelSide("left");
		expect(map.get(PANEL_WIDTH_STORAGE_KEY)).toBe("412");
		expect(map.get(PANEL_SIDE_STORAGE_KEY)).toBe("left");
		expect(readPanelWidth()).toBe(412);
		expect(readPanelSide()).toBe("left");
	});

	it("falls back to the defaults on malformed values and without a storage", () => {
		storage({ [PANEL_WIDTH_STORAGE_KEY]: "wide", [PANEL_SIDE_STORAGE_KEY]: "top" });
		expect(readPanelWidth()).toBeNull();
		expect(readPanelSide()).toBe("right");
		vi.stubGlobal("localStorage", undefined);
		expect(readPanelWidth()).toBeNull();
		expect(readPanelSide()).toBe("right");
		expect(() => writePanelWidth(300)).not.toThrow();
		expect(() => writePanelSide("left")).not.toThrow();
	});
});

describe("the boot shell's side panel", () => {
	it("stands at the width and on the side the app remembered", () => {
		storage();
		expect(prePaint()).toEqual({ width: null, panel: null });
		writePanelWidth(412);
		writePanelSide("left");
		expect(prePaint()).toEqual({ width: "412px", panel: "left" });
		writePanelSide("right");
		expect(prePaint()).toEqual({ width: "412px", panel: null });
	});

	it("is left out of the window that comes back on a bot's own page, and of no other", () => {
		storage();
		vi.stubGlobal("window", { location: { search: "?slot=2" } });
		const bot = pageTabId("bot", "courier");
		writePageTabs({ tabs: [{ id: bot, kind: "bot", key: "courier", view: "items" }], active: bot, order: [] });
		expect(prePaint("?slot=2").panel).toBe("none");
		expect(prePaint("?slot=1").panel).toBeNull();
	});
});
