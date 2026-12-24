import { describe, expect, it } from "vitest";
import SECTION from "../../resources/gui-bridge/modes/default-browser-section.json" with { type: "json" };
import { CHROMIUM_BROWSER_IDS, chromiumBrowserOf, parseDefaultBrowser } from "./default-browser";

describe("default browser pref", () => {
	it("reads a missing or invalid pref as auto", () => {
		for (const value of [undefined, null, "", "chrome", "chromium:safari", "chromium:", 1, {}]) {
			expect(parseDefaultBrowser(value)).toBe("auto");
		}
		for (const value of ["auto", "ego", "builtin", "chromium:chrome", "chromium:arc"] as const) {
			expect(parseDefaultBrowser(value)).toBe(value);
		}
	});

	it("names the Chromium browser of a pick", () => {
		expect(chromiumBrowserOf("chromium:edge")).toBe("edge");
		expect(chromiumBrowserOf("auto")).toBeUndefined();
	});
});

describe("the words shared with the core (default-browser-section.json, sidecar/browser_rules.rs)", () => {
	it("names every Chromium browser the setting offers, and only those", () => {
		expect(Object.keys(SECTION.chromiumNames).sort()).toEqual([...CHROMIUM_BROWSER_IDS].sort());
	});

	it("keeps the placeholders both renderers fill", () => {
		for (const text of [SECTION.ego, SECTION.egoOtherBackend]) {
			expect(text.match(/\{ego\}/g)).toHaveLength(2);
			expect(text.startsWith("<browser>") && text.endsWith("</browser>")).toBe(true);
		}
		expect(SECTION.unavailable).toContain("{name}");
		expect(SECTION.builtinOtherBackend.startsWith("<browser>")).toBe(true);
	});
});
