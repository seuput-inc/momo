/**
 * A bot's Home keeps its face, work mark and place in the desktop tab strip (#1133).
 * MOMO_BOT_HOME_SHOTS=<dir> also captures the single bot row and its menu in the dev harness (#1096).
 * SidebarBots.test.tsx checks the click. bots-remote.e2e.ts and bot-delete.e2e.ts follow it to the actual Home.
 */
import * as path from "node:path";
import { expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { en } from "../src/renderer/locales/en";
import { ko } from "../src/renderer/locales/ko";
import { expectFlatBotRows, openBotMenu } from "./bot-tab";
import { freePort } from "./fixture/test-ports";
import { captureTo } from "./harness";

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

test.describe("desktop Home tab", () => {
	test.use({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" });

	async function open(page: Page, fixture: "bot" | "bot-items" | "bot-items-remote") {
		await page.goto(`${origin}/harness.html?theme=light&lang=en&platform=darwin&quiet=${fixture}`);
		const row = page.locator('[data-bot-row="fixture-quiet"]');
		await expect(row).toBeVisible({ timeout: 60_000 });
		await expect(row.locator("[data-bot-owner]")).toHaveCount(fixture === "bot-items-remote" ? 1 : 0);
		const tabs = page.locator('[role="tab"][data-session-tab]');
		const home = tabs.first();
		await expect(home).toHaveAttribute("data-session-tab", "tab-1");
		await expect(home.locator('[data-bot-face="fixture-quiet"]')).toBeInViewport({ ratio: 1 });
		return { home, chat: tabs.nth(1), spinner: home.locator('[role="status"] svg') };
	}

	for (const host of ["local", "paired"])
		test(`a working bot keeps its face and spinner in the background (${host})`, async ({ page }) => {
			const { home, chat, spinner } = await open(page, host === "paired" ? "bot-items-remote" : "bot-items");
			await expect(home).toHaveAttribute("aria-selected", "true");
			await expect(spinner).toBeInViewport({ ratio: 1 });
			await chat.click();
			await expect(chat).toHaveAttribute("aria-selected", "true");
			await expect(chat.locator("[data-bot-avatar]")).toHaveCount(0);
			await expect(home.locator('[data-bot-face="fixture-quiet"]')).toBeInViewport({ ratio: 1 });
			await expect(spinner).toBeInViewport({ ratio: 1 });
		});

	test("a bot starting or finishing work keeps its neighbor in place", async ({ page }) => {
		const positions = new Set<number>();
		for (const fixture of ["bot", "bot-items"] as const) {
			const { home, chat, spinner } = await open(page, fixture);
			await home.click();
			await expect(home).toHaveAttribute("aria-selected", "true");
			await expect(spinner).toHaveCount(fixture === "bot" ? 0 : 1);
			await page.evaluate(() => document.fonts.ready.then(() => true));
			const left = () => chat.evaluate(tab => tab.getBoundingClientRect().left);
			positions.add(await left());
			await chat.click();
			await expect(chat).toHaveAttribute("aria-selected", "true");
			positions.add(await left());
		}
		expect(positions.size).toBe(1);
	});
});

const shots = process.env.MOMO_BOT_HOME_SHOTS;
if (shots) {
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
