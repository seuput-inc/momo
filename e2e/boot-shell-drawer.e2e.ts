/**
 * The web page's first frame (scripts/boot-shell.ts, the HTML `web.html` paints before any script) against the app's
 * own rule for where the session list is a drawer (hooks/shell-queries.ts `sessionListInDrawer`), in headless Chromium
 * at the looks the review named: an upright iPad under a finger, a phone, a landscape phone and two mouse windows. The
 * boot rail and list show exactly where the app docks them, and the list is fitted as the app fits it with the panel
 * closed (800 px with a saved 500: 440 beside the 40 px rail). The rail's stylesheet (`sidebar.css`) is on the page, so
 * its own `display` is in play as in the real page.
 */
import { readFileSync } from "node:fs";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { bootShell } from "../scripts/boot-shell";
import { LIST_DRAWER_QUERY } from "../src/renderer/hooks/shell-queries";

const LOOKS = [
	{ name: "ipad-upright-touch", width: 834, height: 1194, touch: true, drawer: true },
	{ name: "phone", width: 390, height: 844, touch: true, drawer: true },
	{ name: "landscape-phone", width: 1024, height: 480, touch: true, drawer: true },
	{ name: "mouse-834", width: 834, height: 1000, touch: false, drawer: false },
	{ name: "mouse-800", width: 800, height: 900, touch: false, drawer: false },
	{ name: "mouse-1280", width: 1280, height: 800, touch: false, drawer: false },
] as const;

let browser: Browser | undefined;
test.beforeAll(async () => {
	browser = await chromium.launch();
});
test.afterAll(async () => {
	await browser?.close();
});

const sidebarCss = readFileSync(path.resolve("src/renderer/styles/sidebar.css"), "utf8");

for (const look of LOOKS)
	test(`the boot shell's rail and list agree with the app's drawer rule: ${look.name}`, async () => {
		if (!browser) throw new Error("no browser");
		const context = await browser.newContext({
			viewport: { width: look.width, height: look.height },
			hasTouch: look.touch,
			isMobile: look.touch,
		});
		try {
			const page = await context.newPage();
			const { style, html } = bootShell("web");
			await page.setContent(
				`<!doctype html><html style="--boot-sidebar-w:500px"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${sidebarCss}</style>${style}</head><body>${html}</body></html>`,
			);
			const seen = await page.evaluate(query => {
				const shown = (selector: string) => {
					const element = document.querySelector(selector);
					return element ? getComputedStyle(element).display !== "none" : false;
				};
				return {
					drawer: matchMedia(query).matches,
					rail: shown(".boot-rail"),
					list: shown(".boot-sidebar"),
					listWidth: Math.round(document.querySelector(".boot-sidebar")?.getBoundingClientRect().width ?? 0),
				};
			}, LIST_DRAWER_QUERY);
			expect(seen.drawer, "the app's rule").toBe(look.drawer);
			expect(seen.rail, "the boot rail").toBe(!look.drawer);
			expect(seen.list, "the boot list").toBe(!look.drawer);
			// A saved 500 is fitted as the app fits it: no wider than leaves the session 320 beside the 40 px rail.
			if (!look.drawer) expect(seen.listWidth).toBe(Math.max(220, Math.min(500, look.width - 360)));
		} finally {
			await context.close();
		}
	});
