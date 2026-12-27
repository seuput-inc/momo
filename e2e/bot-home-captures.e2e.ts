/**
 * MOMO_BOT_HOME_SHOTS=<dir> captures the single bot row and its menu in the dev harness (#1096).
 * SidebarBots.test.tsx checks the click. bots-remote.e2e.ts and bot-delete.e2e.ts follow it to the actual Home.
 */
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { en } from "../src/renderer/locales/en";
import { ko } from "../src/renderer/locales/ko";
import { expectFlatBotRows, openBotMenu } from "./bot-tab";
import { freePort } from "./fixture/test-ports";
import { captureTo } from "./harness";

const shots = process.env.MOMO_BOT_HOME_SHOTS;

if (shots) {
	let server: ViteDevServer;
	let origin: string;
	test.beforeAll(async () => {
		const port = await freePort();
		server = await createServer({
			configFile: path.resolve("vite.harness.config.ts"),
			server: { host: "127.0.0.1", port, strictPort: true, hmr: false },
			logLevel: "error",
		});
		await server.listen();
		origin = `http://127.0.0.1:${port}`;
	});
	test.afterAll(() => server?.close());

	for (const size of ["desktop", "mobile"] as const) {
		const mobile = size === "mobile";
		test.describe(size, () => {
			test.use({
				viewport: mobile ? { width: 390, height: 844 } : { width: 1440, height: 900 },
				hasTouch: mobile,
				reducedMotion: "reduce",
			});
			for (const theme of ["dark", "light"])
				for (const lang of ["ko", "en"])
					for (const host of ["local", "paired"])
						test(`bot Home ${host} ${theme} ${lang}`, async ({ page }) => {
							test.setTimeout(120_000);
							const words = lang === "ko" ? ko : en;
							const fixture = host === "paired" ? "bot-items-remote" : "bot-items";
							const shell = mobile ? "web=1" : "platform=darwin";
							await page.goto(`${origin}/harness.html?theme=${theme}&lang=${lang}&quiet=${fixture}&${shell}`);
							if (mobile)
								await page
									.getByRole("button", { name: words["shell.openMenu"], exact: true })
									.click({ timeout: 60_000 });
							const row = page.locator('[data-bot-row="fixture-quiet"]:visible');
							await expect(row).toBeVisible({ timeout: 60_000 });
							await expectFlatBotRows(page);
							if (host === "paired") await expect(row.locator("[data-bot-owner]")).toBeVisible();
							await page.evaluate(() => document.fonts.ready.then(() => true));
							const look = `${size}-${host}-${theme}-${lang}`;
							await captureTo(shots, page, look);

							await openBotMenu(page, "fixture-quiet");
							const items = page.getByRole("menuitem", { name: words["bots.menu.page"], exact: true });
							await expect(items).toBeVisible();
							await expect(
								page.getByRole("menuitem", { name: words["bots.menu.settings"], exact: true }),
							).toBeVisible();
							await captureTo(shots, page, `${look}-menu`);
							await items.click();
							await expect(page.locator("[data-bot-pane-tabs] [data-tab-id]")).toHaveCount(2);
						});
		});
	}
}
