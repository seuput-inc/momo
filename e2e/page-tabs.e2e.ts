/**
 * A bot group's and a bot's tab in the real app shell (#1019), on the dev harness (`?quiet=bot-group`): the bot's settings
 * scroll to their last row on a desktop window and a phone, the tab shortcuts work there as on a session, and an unsaved
 * SOUL.md edit outlives another tab and Close other tabs, and is asked about before its tab closes. The rules themselves
 * are covered by `page-tabs.test.ts` and `keymap.test.ts`; layout and key events need a browser. A busy group's sidebar
 * counts keep to one line at every width of the list, and its tab is as wide as a session's (#1034). A phone's group has
 * a bot chat's bar, work rail and one action button (#1049).
 */
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { openBotTab } from "./bot-tab";
import { freePort } from "./fixture/test-ports";

// A cold Vite dev server can reload once while it optimizes dependencies; a second try is that, not a flake.
test.describe.configure({ retries: 1 });

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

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

async function open(phone = false, query = ""): Promise<Page> {
	if (!browser) throw new Error("no browser");
	const context = await browser.newContext({
		viewport: phone ? { width: 390, height: 844 } : { width: 1440, height: 900 },
		hasTouch: phone,
		reducedMotion: "reduce",
	});
	// The keymap reads the browser's own platform (lib/keymap.ts), not the harness's `platform` mark: without this a
	// Windows runner binds ⌃ where the painted Mac window and this spec's keys say ⌘.
	if (!phone)
		await context.addInitScript(() => Object.defineProperty(navigator, "platform", { get: () => "MacIntel" }));
	const page = await context.newPage();
	await page.goto(
		`${origin}/harness.html?theme=light&lang=en&quiet=bot-group${phone ? "&web=1" : "&platform=darwin"}${query}`,
	);
	await page.locator("#root > *").first().waitFor({ timeout: 60_000 });
	if (phone) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
	await expect(page.locator("[data-bot-group-row]")).toBeVisible({ timeout: 30_000 });
	return page;
}

for (const phone of [false, true])
	test(`a bot's settings scroll to their last row (${phone ? "phone" : "desktop"})`, async () => {
		const page = await open(phone);
		const bot = await openBotTab(page, "doc", "settings");
		const last = bot.locator("[data-bot-settings] > button").last();
		await expect(last).toHaveText("Delete bot…");
		await expect(last).not.toBeInViewport();
		await bot.locator("[data-bot-pane-scroll]").hover();
		await page.mouse.wheel(0, 10_000);
		await expect(last).toBeInViewport({ ratio: 1 });
		// The header and its tabs stay.
		await expect(bot.locator("[data-bot-pane-tabs]")).toBeInViewport();
		await page.context().close();
	});

for (const phone of [false, true])
	test(`a busy group's counts stand on one line and its tab has only the spinner, faces and name (${phone ? "phone" : "desktop"})`, async () => {
		// The sidebar lists working, needs you, waiting and planned, including the fixture's own work.
		const page = await open(phone, "&work=1,7,2,2");
		const row = page.locator("[data-bot-group-row]");
		const counts = page.locator("[data-bot-groups] [data-bot-count]");
		const oneLine = async () => {
			await expect(counts).toHaveText(["9", "1", "3", "4"]);
			await expect(counts.nth(1)).toHaveAttribute("data-bot-count", "needs_you");
			const boxes = await counts.evaluateAll(all => all.map(count => Math.round(count.getBoundingClientRect().top)));
			expect(new Set(boxes).size).toBe(1);
		};
		await oneLine();
		await expect(page.locator("[data-bot-groups]")).not.toContainText(/answering/i);
		if (!phone) {
			await page.getByRole("separator", { name: "Resize sidebar" }).focus();
			await page.keyboard.press("Home");
			await expect.poll(async () => (await row.boundingBox())?.width ?? 999).toBeLessThan(221);
			await oneLine();
		}
		await row.click();
		const mark = page.locator(phone ? "[data-page-tab-bar]" : '[data-page-tab-chip="room"]');
		// A phone's bar ends with the side panel's button and its count of what waits on the owner.
		await expect(mark).toHaveText(phone ? "Release crewWorking1" : "Release crewWorking");
		await expect(mark.locator('[role="status"] svg')).toBeVisible();
		await expect(mark.locator("[data-bot-group-faces]")).toBeVisible();
		await expect(mark.locator("[data-bot-count]")).toHaveCount(0);
		if (!phone) expect((await mark.boundingBox())?.width).toBeLessThanOrEqual(224);
		await page.context().close();
	});

test("a phone's group has no ✕, one line of work that opens a sheet, and one button that sends or stops", async () => {
	const page = await open(true, "&workers=1&work=1,0,0,0");
	await page.locator("[data-bot-group-row]").click();
	const room = page.locator("[data-bot-room]");
	const bar = page.locator("[data-page-tab-bar]");
	await expect(room.locator("textarea")).toBeVisible();
	await expect(bar.locator("[data-page-tab-close]")).toHaveCount(0);
	await expect(bar.locator("[data-titlebar-actions] button")).toHaveCount(2);

	// One full-width line at the top of the box, a finger tall.
	const line = room.locator("[data-rail-open-sheet]");
	await expect(line.locator("[data-rail-part]")).toHaveText(["2", "1", "3", "1", /tok\/s$/]);
	const lineBox = await line.boundingBox();
	const box = await room.locator(".omp-composer-box").boundingBox();
	if (!lineBox || !box) throw new Error("no rail");
	expect(lineBox.height).toBeGreaterThanOrEqual(35);
	expect(box.width - lineBox.width).toBeLessThanOrEqual(3);
	expect(lineBox.y - box.y).toBeLessThanOrEqual(2);
	await line.tap();
	const sheet = page.locator('[data-sheet-kind="work-rail"]');
	await expect(sheet.locator("[data-inspector-items] [data-inspector-open-item]")).toHaveCount(6);
	await sheet.locator('[data-inspector-open-item="group-item-31"] button').first().tap();
	await expect(sheet.locator("[data-room-item-list]")).toBeHidden();
	await sheet.getByRole("button", { name: "Close", exact: true }).tap();
	await expect(sheet).toHaveCount(0);

	const action = room.locator(".omp-composer-actions button");
	await expect(action).toHaveCount(1);
	await expect(action).toHaveAccessibleName("Stop all");
	const before = await action.boundingBox();
	expect(before?.width).toBeGreaterThanOrEqual(44);
	await room.locator("textarea").fill("And the notes");
	await expect(action).toHaveAccessibleName("Send");
	expect((await action.boundingBox())?.x).toBe(before?.x);
	// A long press still reaches Stop, and the draft stays.
	await action.dispatchEvent("contextmenu", { clientX: before?.x, clientY: before?.y });
	await page.getByRole("menuitem", { name: /Stop all/ }).tap();
	await expect(page.getByRole("menuitem")).toHaveCount(0);
	await expect(room.locator("textarea")).toHaveValue("And the notes");
	await page.context().close();
});

test("the tab shortcuts work on a group's and a bot's tab", async () => {
	const page = await open();
	const chosen = page.locator('[role="tab"][data-session-tab][aria-selected="true"]');
	const tabs = page.locator('[role="tab"][data-session-tab]');
	await page.locator("[data-bot-group-row]").click();
	await expect(page.locator("[data-bot-room]")).toBeVisible();
	await openBotTab(page, "doc", "settings");
	const ids = await tabs.evaluateAll(all => all.map(tab => tab.getAttribute("data-session-tab") ?? ""));
	const [first] = ids;
	const [room, bot] = ids.slice(-2);
	const expectChosen = (id: string) => expect(chosen).toHaveAttribute("data-session-tab", id);
	await expectChosen(bot);
	await page.keyboard.press("Meta+Shift+BracketLeft");
	await expectChosen(room);
	await page.keyboard.press("Meta+Shift+BracketRight");
	await expectChosen(bot);
	await page.keyboard.press("Meta+1");
	await expectChosen(first);
	await page.keyboard.press("Meta+9");
	await expectChosen(bot);
	// The switcher opens on the tab before this one, and ⌃ let go takes it.
	await page.keyboard.down("Control");
	await page.keyboard.press("Tab");
	await expect(page.getByRole("listbox", { name: "Open tabs, most recent first" })).toBeVisible();
	await page.keyboard.up("Control");
	await expectChosen(first);
	await page.keyboard.press("Meta+BracketLeft");
	await expectChosen(bot);
	await page.context().close();
});

test("an unsaved SOUL.md edit outlives other tabs and Close other tabs, and its tab's close asks", async () => {
	const page = await open();
	const chip = page.locator('[data-page-tab-chip="bot"]');
	const bot = await openBotTab(page, "doc", "settings");
	await bot.getByRole("button", { name: "Soul", exact: true }).click();
	await bot.locator('[data-bot-file-mode="edit"]').click();
	await bot.locator(".cm-content, textarea").first().click();
	await page.keyboard.type("Kind and brief.");
	await expect(bot.locator("[data-bot-file]")).toContainText("Unsaved");
	await page.keyboard.press("Meta+1");
	await expect(bot).toBeHidden();
	await page.locator('[role="tab"][data-session-tab]').first().click({ button: "right" });
	await page.getByRole("menuitem", { name: "Close other tabs" }).click();
	await expect(page.getByText("Tabs with unfinished work stay open")).toBeVisible();
	await expect(chip).toHaveCount(1);
	await chip.click();
	await expect(bot.locator("[data-bot-file]")).toContainText("Kind and brief.");
	await page.keyboard.press("Meta+w");
	const ask = page.getByRole("dialog", { name: "Discard unsaved changes?" });
	await ask.getByRole("button", { name: "Cancel" }).click();
	await expect(bot.locator("[data-bot-file]")).toContainText("Kind and brief.");
	await page.keyboard.press("Meta+w");
	await ask.getByRole("button", { name: "Discard" }).click();
	await expect(chip).toHaveCount(0);
	await page.context().close();
});
