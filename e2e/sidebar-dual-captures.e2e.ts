/**
 * Opt-in captures of the left side as rail and list (`OMP_GUI_SIDEBAR_DUAL_SHOTS=<dir>`, optional
 * `OMP_GUI_SIDEBAR_DUAL_LABEL=<prefix>`), on the dev harness (`vite.harness.config.ts`) painted as a macOS window
 * (`?platform=darwin`), headless: at 1440, 1000 and 800 px, the list open, the list collapsed (the rail alone) and the
 * list open beside the side panel. Writes `<label>-<open|collapsed|panel>-<width>.png` and the measured boxes as JSON.
 * Behaviour is covered by `SidebarRail.test.tsx` and `sidebar-rail.test.ts`.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.OMP_GUI_SIDEBAR_DUAL_SHOTS;
const LABEL = process.env.OMP_GUI_SIDEBAR_DUAL_LABEL ?? "after";
const WIDTHS = [1440, 1000, 800] as const;
const STATES = ["open", "collapsed", "panel"] as const;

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

	for (const state of STATES)
		for (const width of WIDTHS)
			test(`left side ${state} at ${width}`, async () => {
				test.setTimeout(120_000);
				if (!browser) throw new Error("no browser");
				const context = await browser.newContext({ viewport: { width, height: 800 } });
				try {
					const page = await context.newPage();
					await page.goto(`${origin}/harness.html?platform=darwin&theme=light&lang=en`);
					await expect(page.locator("[data-titlebar-session-name]").first()).toBeVisible({ timeout: 30_000 });
					await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
					await page.evaluate(next => {
						const ui = window.__stores?.ui;
						ui?.setState({ sidebarVisible: next !== "collapsed" });
						if (next === "panel") {
							const state = ui?.getState() as unknown as { setPanelTab: (tab: string) => void } | undefined;
							state?.setPanelTab("diff");
						}
					}, state);
					await page.waitForTimeout(900);
					await fs.mkdir(SHOTS, { recursive: true });
					await page.screenshot({ path: path.join(SHOTS, `${LABEL}-${state}-${width}.png`) });
					const measured = await page.evaluate(() => {
						const box = (selector: string) => {
							const rect = document.querySelector(selector)?.getBoundingClientRect();
							return rect ? { left: Math.round(rect.left), width: Math.round(rect.width) } : null;
						};
						return {
							rail: box("[data-app-rail]"),
							list: box("aside.omp-session-sidebar"),
							main: box("main.omp-workspace-main"),
							panel: box("aside.omp-inspector"),
						};
					});
					await fs.writeFile(path.join(SHOTS, `${LABEL}-${state}-${width}.json`), `${JSON.stringify(measured)}\n`);
				} finally {
					await context.close();
				}
			});
}
