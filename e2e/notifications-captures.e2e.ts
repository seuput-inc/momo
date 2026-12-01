/**
 * Opt-in captures of unit 13 on the dev harness (`vite.harness.config.ts`): Settings › General's notification rows
 * (the sound's own file) and Settings › Appearance with Reduce visual effects on. `OMP_GUI_NOTIFY_SHOTS=<dir>` writes
 * `<view>-<theme>-<lang>.png` at 1280×800; `OMP_GUI_NOTIFY_BEFORE=1` takes the same views on a checkout without them.
 * Behaviour is covered by the unit tests `settings-layout-look.md` names.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.OMP_GUI_NOTIFY_SHOTS;
const BEFORE = process.env.OMP_GUI_NOTIFY_BEFORE === "1";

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

async function openSettings(page: Page, section: string): Promise<void> {
	await page.evaluate(target => {
		const ui = window.__stores?.ui?.getState();
		if (ui && typeof ui === "object" && "openSettings" in ui && typeof ui.openSettings === "function")
			ui.openSettings(target);
	}, section);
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

	for (const theme of ["light", "dark"] as const)
		for (const lang of ["en", "ko"] as const)
			test(`notifications ${theme} ${lang}`, async () => {
				test.setTimeout(120_000);
				if (!browser) throw new Error("no browser");
				const context = await browser.newContext({
					viewport: { width: 1280, height: 800 },
					reducedMotion: "reduce",
				});
				try {
					const page = await context.newPage();
					await page.goto(`${origin}/harness.html?theme=${theme}&lang=${lang}`);
					await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 30_000 });
					await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
					await fs.mkdir(SHOTS, { recursive: true });
					const file = (view: string) => path.join(SHOTS, `${view}-${theme}-${lang}.png`);

					await openSettings(page, "general");
					const sound = page.locator("#setting-gui-notificationSound");
					await sound.scrollIntoViewIfNeeded().catch(() => {});
					await page.screenshot({ path: file("notifications") });
					await openSettings(page, "appearance");
					const effects = page.locator("#setting-gui-reduceVisualEffects");
					if (!BEFORE) {
						await effects.getByRole("switch").click();
						await expect(page.locator("html")).toHaveAttribute("data-effects", "reduced");
					}
					await page.screenshot({ path: file("appearance-effects") });
				} finally {
					await context.close();
				}
			});
}
