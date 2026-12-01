/**
 * Opt-in captures of a touch tablet's left side (`OMP_GUI_TABLET_DRAWER_SHOTS=<dir>`, optional
 * `OMP_GUI_TABLET_DRAWER_LABEL=<prefix>`), on the dev harness (`vite.harness.config.ts`) as the web client, headless:
 * an iPad Pro 11 held upright (834 px, touch) and a 1024 px window under a mouse, each with the side panel open on
 * Changes. Writes `<label>-<ipad|mouse-1024>.png` with the measured columns as JSON. Behaviour is covered by
 * `shell-queries.test.ts` and `e2e/mobile-shell.e2e.ts`.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, devices, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { reassertTouch } from "./fixture/touch-emulation";

const SHOTS = process.env.OMP_GUI_TABLET_DRAWER_SHOTS;
const LABEL = process.env.OMP_GUI_TABLET_DRAWER_LABEL ?? "after";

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

const LOOKS = {
	ipad: { ...devices["iPad Pro 11"] },
	"mouse-1024": { viewport: { width: 1024, height: 800 } },
} as const;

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

	for (const [name, look] of Object.entries(LOOKS))
		test(`the left side with the panel open: ${name}`, async () => {
			test.setTimeout(120_000);
			if (!browser) throw new Error("no browser");
			const context = await browser.newContext(look);
			try {
				const page = await context.newPage();
				await page.goto(`${origin}/harness.html?theme=light&lang=en&host=1`);
				if (name === "ipad") await reassertTouch(page);
				await expect(page.locator("[data-titlebar-session-name]").first()).toBeVisible({ timeout: 30_000 });
				await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
				await page.evaluate(() => {
					const ui = window.__stores?.ui?.getState() as unknown as
						| { setPanelTab: (tab: string) => void }
						| undefined;
					ui?.setPanelTab("diff");
				});
				await page.waitForTimeout(1_200);
				await fs.mkdir(SHOTS, { recursive: true });
				await page.screenshot({ path: path.join(SHOTS, `${LABEL}-${name}.png`) });
				const measured = await page.evaluate(() => {
					const box = (selector: string) => {
						const rect = document.querySelector(selector)?.getBoundingClientRect();
						return rect ? { left: Math.round(rect.left), width: Math.round(rect.width) } : null;
					};
					return {
						window: innerWidth,
						drawer: document.querySelector("[data-app-rail]") === null,
						rail: box("[data-app-rail]"),
						list: box("aside.omp-session-sidebar"),
						main: box("main.omp-workspace-main"),
						panel: box("aside.omp-inspector"),
					};
				});
				await fs.writeFile(path.join(SHOTS, `${LABEL}-${name}.json`), `${JSON.stringify(measured)}\n`);
			} finally {
				await context.close();
			}
		});
}
