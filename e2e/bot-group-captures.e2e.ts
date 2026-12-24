/**
 * Opt-in captures of a bot group (`MOMO_BOT_GROUP_SHOTS=<dir>`, #1013), on the dev harness (`vite.harness.config.ts`,
 * `?quiet=bot-group`, `fixture-bot-group.ts`): the sidebar's groups (and a phone drawer's rail), New group and Edit group, the room with two members
 * answering at once beside its side panel (the group's items and its members; a phone's sheet), its `@` list, and the
 * group's and a bot's tabs in the strip (#1019); 1440×900 and 390×844, light and dark. Writes `bot-group-<view>-<size>-<theme>.png`.
 * Behaviour is covered by `BotRoom.test.tsx` and `service/work/tests/rooms.rs`.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { openBotTab } from "./bot-tab";

const SHOTS = process.env.MOMO_BOT_GROUP_SHOTS;

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

test.skip(!SHOTS, "captures only: set MOMO_BOT_GROUP_SHOTS=<dir>");

test.beforeAll(async () => {
	if (!SHOTS) return;
	await fs.mkdir(SHOTS, { recursive: true });
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
	browser = await chromium.launch();
});

test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});

const SIZES = { desktop: { width: 1440, height: 900 }, mobile: { width: 390, height: 844 } } as const;

for (const theme of ["light", "dark"] as const)
	for (const size of ["desktop", "mobile"] as const)
		test(`bot group ${size} ${theme}`, async () => {
			test.setTimeout(180_000);
			if (!browser || !SHOTS) return;
			const mobile = size === "mobile";
			const context = await browser.newContext({
				viewport: SIZES[size],
				reducedMotion: "reduce",
				deviceScaleFactor: 2,
				hasTouch: mobile,
			});
			const page = await context.newPage();
			const shot = async (view: string) => {
				await page.evaluate(() => window.__stores?.toast?.setState({ toasts: [] }));
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-group-${view}-${size}-${theme}.png`) });
			};
			const drawer = async () => {
				if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
				await page.locator("[data-bot-groups]").scrollIntoViewIfNeeded();
			};
			try {
				await page.goto(
					`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group${mobile ? "&web=1" : "&platform=darwin"}`,
				);
				await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
				// Headless Chromium draws no backdrop blur: the app's own look for a computer without a GPU.
				await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
				await drawer();
				await expect(page.locator("[data-bot-group-row]")).toContainText("릴리스 팀");
				await shot("list");
				// The members under their group; Bots keeps only those in no group.
				await page.locator("[data-bot-group-fold]").click();
				await expect(page.locator("[data-bot-group-members] [data-bot-row]")).toHaveCount(3);
				await expect(page.locator("[data-sidebar-bots] [data-bot-row]")).toHaveCount(3);
				await shot("members");
				await page.locator("[data-bot-group-fold]").click();
				// The drawer's rail follows the list: the group, then the bots in none; the group narrows the list to itself.
				if (mobile) {
					const rail = page.locator("[data-app-rail]");
					await expect(rail.locator('[data-app-rail-item^="bot:"]')).toHaveCount(3);
					await rail.locator('[data-app-rail-item^="room:"]').click();
					await expect(page.locator("[data-bot-group-members] [data-bot-row]")).toHaveCount(3);
					await expect(page.locator("[data-sidebar-bots]")).toHaveCount(0);
					await shot("rail-group");
					await rail.locator('[data-app-rail-item="sessions"]').click();
					await page.locator("[data-bot-group-fold]").click();
				}

				await page.locator("[data-bot-group-new]").click();
				const dialog = page.locator("[data-bot-group-dialog]");
				await dialog.waitFor();
				await dialog.locator('input:not([type="checkbox"])').fill("배포 팀");
				await expect(dialog.locator("[data-bot-group-member]")).toHaveCount(3);
				for (const bot of ["doc", "sora"]) await dialog.locator(`[data-bot-group-member="${bot}"]`).click();
				await shot("new");
				await page.keyboard.press("Escape");
				await dialog.waitFor({ state: "detached" });

				await drawer();
				await page.locator("[data-bot-group-row]").click();
				const room = page.locator("[data-bot-room]");
				await expect(room.locator('[data-bot-room-live="ada"]')).toContainText("남은 일은 두 가지예요");
				await expect(room.locator('[data-bot-room-live="rex"]')).toContainText("bash");
				await shot("room");

				await room.locator("textarea").pressSequentially("@");
				await expect(room.getByRole("option")).toHaveCount(4);
				await page.keyboard.press("ArrowDown");
				await shot("mention");
				await page.keyboard.press("Enter");
				await expect(room.locator("textarea")).toHaveValue("@렉스 ");

				// The panel beside the room: open on a wide window, a sheet from the bar's toggle on a phone.
				if (mobile) await page.locator("[data-page-tab-bar] [data-panel-toggle] button").click();
				const views = page.locator(mobile ? "[data-panel-tabbar]" : "[data-room-views]");
				await expect(page.locator("[data-room-items] [data-bot-item-project]").first()).toBeVisible();
				await shot("items");
				await views.getByText("멤버", { exact: true }).click();
				const members = page.locator("[data-room-members]");
				await expect(members.locator("[data-room-member]")).toHaveCount(3);
				await shot("panel-members");
				await members.getByRole("button", { name: "그룹 편집" }).click();
				await dialog.waitFor();
				await shot("edit");
				await page.keyboard.press("Escape");
				await dialog.waitFor({ state: "detached" });

				// A member's settings open as a tab beside the group's (#1019); the strip keeps both, the list stays docked.
				await members.getByRole("button", { name: "렉스 설정" }).click();
				await expect(page.locator('[data-bot-settings="rex"]')).toBeVisible();
				if (!mobile) await expect(page.locator("[data-page-tab-chip]")).toHaveCount(2);
				await expect(page.locator("[data-bot-pane-tabs] [data-tab-id]")).toHaveCount(2);
				await shot("tab-settings");
				await drawer();
				const bot = await openBotTab(page, "doc");
				await expect(bot.locator("[data-bot-items]")).toBeVisible();
				await shot("tab-items");
				await drawer();
				await shot("tab-list");
				await page.locator("[data-bot-group-row]").click();
				await expect(room.locator("[data-bot-room-box]")).toBeVisible();
				await shot("tab-room");
				// A restart brings the tabs back in their places, with the one that was on screen.
				const chips = () =>
					page.locator('[role="tab"][data-session-tab]').evaluateAll(tabs => tabs.map(tab => tab.textContent));
				const before = await chips();
				await page.reload();
				await expect(room.locator("[data-bot-room-box]")).toBeVisible({ timeout: 90_000 });
				if (!mobile) await expect.poll(chips).toEqual(before);
				if (!mobile) {
					await page.locator('[data-page-tab-chip="room"]').click({ button: "right" });
					await page.getByRole("menu").waitFor();
					await shot("tab-menu");
				}
			} finally {
				await context.close();
			}
		});
