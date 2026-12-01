/**
 * Opt-in captures of the side panel's first frames (`OMP_GUI_PANEL_FIRST_SHOTS=<dir>`, optional
 * `OMP_GUI_PANEL_FIRST_LABEL=<prefix>`), on the dev harness (`vite.harness.config.ts`) painted as a macOS window,
 * headless: the panel is widened to 840 px in a 1600 px window, then the page is opened again at 800 px with the panel
 * views' chunk held back for 4 s. Writes `<label>-delayed.png` (the chunk still on its way) and `<label>-loaded.png`
 * (after it came), each with the measured columns as JSON. Behaviour is covered by the `PanelContainer` cases.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.OMP_GUI_PANEL_FIRST_SHOTS;
const LABEL = process.env.OMP_GUI_PANEL_FIRST_LABEL ?? "after";

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

async function freePort(): Promise<number> {
	const { promise, resolve, reject } = Promise.withResolvers<number>();
	const probe = createNetServer();
	probe.once("error", reject);
	probe.listen(0, "127.0.0.1", () => {
		const address = probe.address();
		const port = typeof address === "object" && address ? address.port : 0;
		probe.close(() => resolve(port));
	});
	return promise;
}

async function openPanel(page: Page): Promise<void> {
	await expect(page.locator("[data-titlebar-session-name]").first()).toBeVisible({ timeout: 30_000 });
	await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
	await page.evaluate(() => {
		const ui = window.__stores?.ui?.getState() as unknown as { setPanelTab: (tab: string) => void } | undefined;
		ui?.setPanelTab("diff");
	});
}

function measure(page: Page) {
	return page.evaluate(() => {
		const box = (selector: string) => {
			const rect = document.querySelector(selector)?.getBoundingClientRect();
			return rect ? { left: Math.round(rect.left), width: Math.round(rect.width) } : null;
		};
		return {
			window: innerWidth,
			rail: box("[data-app-rail]"),
			list: box("aside.omp-session-sidebar"),
			main: box("main.omp-workspace-main"),
			panel: box("aside.omp-inspector"),
			divider: document.querySelector('aside.omp-inspector [role="separator"]') !== null,
		};
	});
}

if (SHOTS) {
	test.beforeAll(async () => {
		const port = await freePort();
		server = await createServer({
			configFile: path.resolve("vite.harness.config.ts"),
			server: { host: "127.0.0.1", port, strictPort: true },
			logLevel: "error",
		});
		await server.listen();
		origin = `http://127.0.0.1:${port}`;
		browser = await chromium.launch();
	});

	test.afterAll(async () => {
		await browser?.close();
		await server?.close();
	});

	test("the panel's first frames at 800 px with an 840 px choice and a late views chunk", async () => {
		test.setTimeout(120_000);
		if (!browser) throw new Error("no browser");
		const context = await browser.newContext({ viewport: { width: 1600, height: 800 } });
		try {
			const page = await context.newPage();
			const url = `${origin}/harness.html?platform=darwin&theme=light&lang=en`;
			await page.goto(url);
			await openPanel(page);
			// The person widens the panel to its widest (840) in a wide window; the width is remembered (2 s write).
			const divider = page.locator('aside.omp-inspector [role="separator"]');
			await divider.focus();
			await divider.press("End");
			await expect(page.locator("aside.omp-inspector")).toHaveAttribute("style", /width: 840px/);
			await page.waitForTimeout(2_600);
			// The page opens again in an 800 px window, the views' chunk (and the docked panel's code in it) 4 s late.
			await page.route(/PanelViews|PanelDock/, async route => {
				await new Promise(resolve => setTimeout(resolve, 4_000));
				await route.continue();
			});
			await page.setViewportSize({ width: 800, height: 800 });
			await page.reload();
			await openPanel(page);
			await page.waitForTimeout(800);
			await fs.mkdir(SHOTS, { recursive: true });
			const write = async (name: string) => {
				await page.screenshot({ path: path.join(SHOTS, `${LABEL}-${name}.png`) });
				const measured = await measure(page);
				await fs.writeFile(path.join(SHOTS, `${LABEL}-${name}.json`), `${JSON.stringify(measured)}\n`);
				return measured;
			};
			/** Fitted at 800 px: the session keeps 320 and the panel, given way to 220, ends at the window's edge. */
			const fitted = (measured: Awaited<ReturnType<typeof measure>>) => {
				expect(measured.main?.width).toBe(320);
				expect(measured.panel?.width).toBe(220);
				expect((measured.panel?.left ?? 0) + (measured.panel?.width ?? 0)).toBe(800);
			};
			const delayed = await write("delayed");
			// The chunk is still on its way: no divider yet, and the column already fitted.
			expect(delayed.divider).toBe(false);
			fitted(delayed);
			// Loaded means the divider came (the views' chunk and its PanelDock module, each held 4 s).
			await expect(page.locator('aside.omp-inspector [role="separator"]')).toBeVisible({ timeout: 30_000 });
			const loaded = await write("loaded");
			expect(loaded.divider).toBe(true);
			fitted(loaded);
		} finally {
			await context.close();
		}
	});
}
