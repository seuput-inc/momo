/**
 * Opt-in captures of a bot group (`MOMO_BOT_GROUP_SHOTS=<dir>`, #1013), on the dev harness (`vite.harness.config.ts`,
 * `?quiet=bot-group`, `fixture-bot-group.ts`): the sidebar's groups, New group and Edit group, the room with two members
 * answering at once beside its side panel (the group's items and its members; a phone's sheet), its `@` list, and the
 * group's and a bot's tabs in the strip (#1019); and, among six groups (`&groups=many`, #1028), their faces, work and
 * order, a long post between bots folded and whole, the group's model, one member's items; 1440×900 and 390×844, light and dark. Writes `bot-group-<view>-<size>-<theme>.png`.
 * `MOMO_BOT_GROUP_SHOTS` also gets the busy group's one line of counts and its tab beside a session's and an idle
 * group's (#1034, `busy-*`), and what bots write to each other (`&groups=talk`, #1037, `talk-*`): one line while it is
 * written, two once posted, and opened.
 * A phone's group at rest, at work, with a draft and with its work sheet open (#1049, `phone-*`) shows its header, its
 * rail and its one action button.
 * Behaviour is covered by `BotRoom.test.tsx` and `service/work/tests/rooms.rs`.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { BUSY_GROUP_WORK, expectBusyGroupCounts, openBotTab } from "./bot-tab";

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
				const items = page.locator("[data-room-items]");
				const checkout = items.locator('[data-inspector-open-item="group-item-12"]');
				// The docked row keeps the project's picture and title beside the model and rate.
				// The wider phone sheet and the planned row have room for the name too.
				await expect(checkout.getByTitle("쇼핑몰").locator("[data-item-project-mark]")).toBeVisible();
				const named = mobile ? checkout : items.locator('[data-inspector-open-item="group-item-32"]');
				await expect(named.locator("[data-inspector-item-project]")).toBeVisible();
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

for (const theme of ["light", "dark"] as const)
	for (const size of ["desktop", "mobile"] as const)
		test(`bot groups at work ${size} ${theme}`, async () => {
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
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `groups-${view}-${size}-${theme}.png`) });
			};
			const open = async () => {
				await page.goto(
					`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=many&accounts=claude${mobile ? "&web=1" : "&platform=darwin"}`,
				);
				await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
				await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
				if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
				await expect(rows).toHaveCount(6);
			};
			const rows = page.locator("[data-bot-group-row]");
			const names = () => rows.evaluateAll(list => list.map(row => row.getAttribute("data-bot-group-row")));
			try {
				await open();
				// A group's face is as large as a bot's, whatever its members, so every name starts at one place.
				const faces = await page
					.locator("[data-bot-groups] [data-bot-group-faces], [data-bot-entry] [data-bot-avatar]")
					.evaluateAll(list => list.map(face => face.getBoundingClientRect()).map(box => [box.width, box.height]));
				expect(new Set(faces.map(([width, height]) => `${width}×${height}`)).size).toBe(1);
				const before = await names();
				await rows.nth(1).focus();
				await page.keyboard.press("Alt+ArrowUp");
				await expect.poll(names).toEqual([before[1], before[0], ...before.slice(2)]);
				if (!mobile) {
					const [from, to] = await Promise.all([rows.nth(1).boundingBox(), rows.nth(0).boundingBox()]);
					if (!from || !to) throw new Error("no rows");
					await page.mouse.move(from.x + 60, from.y + from.height / 2);
					await page.mouse.down();
					await page.mouse.move(from.x + 60, from.y - 10, { steps: 4 });
					await page.mouse.move(to.x + 60, to.y + 4, { steps: 8 });
					await page.mouse.up();
					await expect.poll(names).toEqual(before);
					await page.keyboard.press("Escape");
					await rows.nth(1).focus();
					await page.keyboard.press("Alt+ArrowDown");
				} else await rows.nth(0).press("Alt+ArrowDown");
				const kept = await names();
				await open();
				expect(await names()).toEqual(kept);
				await shot("sidebar");

				await page.locator('[data-bot-group-row="room-release"]').click();
				const room = page.locator("[data-bot-room]");
				await expect(room.locator("[data-bot-room-to]")).toHaveText(/미나$/);
				const fold = room.locator("[data-bot-room-fold]");
				await expect(fold).toHaveText("더 보기");
				await fold.scrollIntoViewIfNeeded();
				await shot("room-folded");
				await fold.click();
				await expect(fold).toHaveText("접기");
				await shot("room-whole");
				await fold.click();
				// The code's `@` stays code.
				await expect(room.locator("code [data-room-mention]")).toHaveCount(0);
				await room.locator('[data-room-mention="렉스"]').first().click();
				await room.locator("[data-bot-room-to] button").click();
				await expect(room.locator("textarea")).toHaveValue("@렉스 @미나 ");

				await room.locator("[data-model-chip]").click();
				const picker = page.locator("[data-bot-room-model-picker]");
				await expect(picker.locator("[data-model-option]").first()).toBeVisible();
				await shot("model");
				await picker.locator('[data-model-option][data-model-id="claude-sonnet-5-5"]').first().click();
				await picker.waitFor({ state: "detached" });
				await expect(room.locator("[data-model-chip]")).toContainText("Sonnet 5.5");
				await shot("model-set");

				if (mobile) await page.locator("[data-page-tab-bar] [data-panel-toggle] button").click();
				const views = page.locator(mobile ? "[data-panel-tabbar]" : "[data-room-views]");
				const list = page.locator("[data-room-item-list]");
				await expect(list.locator("[data-inspector-item-rate]")).toHaveCount(2);
				await expect(list.locator("[data-inspector-done-item]")).toHaveCount(3);
				await shot("items");
				await views.getByText("멤버", { exact: true }).click();
				await expect(page.locator("[data-room-member-model]")).toHaveCount(3);
				await shot("panel-members");
				await page.locator('[data-room-member="rex"] [data-room-member-items]').click();
				await expect(list.locator("[data-inspector-open-item]")).toHaveCount(1);
				await shot("member-items");
			} finally {
				await context.close();
			}
		});

for (const theme of ["light", "dark"] as const)
	for (const size of ["desktop", "mobile"] as const)
		test(`a busy group's row and tab ${size} ${theme}`, async () => {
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
			const shot = async (view: string, clip?: { x: number; y: number; width: number; height: number }) => {
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `busy-${view}-${size}-${theme}.png`), clip });
			};
			const drawer = async () => {
				if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
			};
			try {
				await page.goto(
					`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=many${BUSY_GROUP_WORK}${mobile ? "&web=1" : "&platform=darwin"}`,
				);
				await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
				await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
				await drawer();
				const row = page.locator('[data-bot-group="room-release"]');
				await expectBusyGroupCounts(row.locator("[data-bot-count]"));
				const box = await page.locator("[data-bot-groups]").boundingBox();
				if (!box) throw new Error("no groups");
				await shot("sidebar", box);
				await page.locator('[data-bot-group-row="room-1"]').click();
				await drawer();
				await page.locator('[data-bot-group-row="room-release"]').click();
				await expect(page.locator("[data-bot-room]")).toBeVisible();
				await shot("window");
				await shot("tabs", { x: 0, y: 0, width: mobile ? 390 : 1200, height: mobile ? 56 : 38 });
				if (!mobile) {
					// The session's own chip at work, for the same spinner beside the group's.
					await page.locator('[role="tab"][data-session-tab]').first().click();
					await page.evaluate(() => {
						const id = document
							.querySelector('[role="tab"][data-session-tab][aria-selected="true"]')
							?.getAttribute("data-session-tab");
						if (id) window.__harness?.summaries.tab(id, { status: "running" });
					});
					await shot("tabs-session", { x: 0, y: 0, width: 1200, height: 38 });
				}
			} finally {
				await context.close();
			}
		});

for (const theme of ["light", "dark"] as const)
	for (const size of ["desktop", "mobile"] as const)
		test(`bots writing to each other ${size} ${theme}`, async () => {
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
			const room = page.locator("[data-bot-room]");
			const writing = room.locator('[data-bot-room-live="ada"]');
			const line = writing.locator("[data-bot-room-line]");
			const shot = async (view: string) => {
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `talk-${view}-${size}-${theme}.png`) });
			};
			/** The rows of text the folded words of `post` show. */
			const rows = (post: number) =>
				room.locator(`[data-bot-room-post="${post}"] [data-folded]`).evaluate(box => {
					const range = document.createRange();
					range.selectNodeContents(box);
					const { bottom } = box.getBoundingClientRect();
					const middles = [...range.getClientRects()]
						.filter(rect => rect.height > 0 && rect.height < 30)
						.map(rect => rect.top + rect.height / 2)
						.filter(middle => middle < bottom)
						.sort((a, b) => a - b);
					return middles.filter((middle, index) => index === 0 || middle - middles[index - 1] > 8).length;
				});
			const open = async () => {
				await page.goto(
					`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=talk${mobile ? "&web=1" : "&platform=darwin"}`,
				);
				await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
				await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
				if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
				await page.locator("[data-bot-group-row]").click();
				await expect(line).toContainText("휴대폰 화면을 한 번 더");
			};
			const post = async () => {
				await room.locator("textarea").fill("좋아요, 이어서 해 주세요");
				await room.locator("textarea").press(mobile ? "ControlOrMeta+Enter" : "Enter");
				await expect(room.locator('[data-bot-room-post="4"]')).toBeVisible();
				await expect(writing).toHaveCount(0);
			};
			try {
				await open();
				await expect(writing.locator("[data-bot-room-to]")).toHaveText(/렉스$/);
				const height = (await line.boundingBox())?.height ?? 0;
				expect(height).toBeGreaterThan(12);
				expect(height).toBeLessThan(26);
				// What Rex tells the owner is whole; a short post has nothing to open.
				await expect(room.locator('[data-bot-room-live="rex"] [data-bot-room-aside]')).toHaveCount(0);
				await expect(room.locator('[data-bot-room-post="3"] [data-bot-room-fold]')).toHaveCount(0);
				expect(await rows(2)).toBe(2);
				await shot("writing");
				await post();
				expect(await rows(4)).toBe(2);
				await shot("posted");

				// A press anywhere on the line opens it, the keyboard stays on its button, and its post stays open.
				await open();
				const at = await line.boundingBox();
				if (!at) throw new Error("no line");
				await page.mouse.click(at.x + 20, at.y + at.height / 2);
				await expect(line).toHaveCount(0);
				const fold = writing.locator("[data-bot-room-fold]");
				await expect(fold).toHaveText("접기");
				await expect(fold).toBeFocused();
				await shot("writing-open");
				await post();
				await expect(room.locator('[data-bot-room-post="4"] [data-bot-room-fold]')).toHaveText("접기");
				await shot("posted-open");
			} finally {
				await context.close();
			}
		});

for (const theme of ["light", "dark"] as const)
	test(`a phone's group header, rail and action button ${theme}`, async () => {
		test.setTimeout(180_000);
		if (!browser || !SHOTS) return;
		const context = await browser.newContext({
			viewport: SIZES.mobile,
			reducedMotion: "reduce",
			deviceScaleFactor: 2,
			hasTouch: true,
		});
		const page = await context.newPage();
		const room = page.locator("[data-bot-room]");
		const shot = async (view: string) => {
			await page.waitForTimeout(600);
			await page.screenshot({ path: path.join(SHOTS, `phone-${view}-${theme}.png`) });
		};
		const open = async (query: string) => {
			await page.goto(`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&web=1${query}`);
			await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
			await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
			await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
			await page.locator("[data-bot-group-row]").click();
			await expect(room.locator("textarea")).toBeVisible();
		};
		try {
			await open("&groups=idle");
			await shot("group-idle");
			await open("&workers=1&work=1,0,0,0");
			await expect(room.locator('[data-bot-room-live="ada"]')).toBeVisible();
			await shot("group-working");
			await room.locator("textarea").fill("릴리스 노트도 확인해 줘");
			await shot("group-working-draft");
			await room.locator("textarea").fill("");
			// Before #1049 a group had no rail.
			const rail = room.locator("[data-rail-open-sheet]");
			if (await rail.count()) {
				await rail.tap();
				await expect(page.locator('[data-sheet-kind="work-rail"] [data-room-item-list]')).toBeVisible();
				await shot("group-sheet");
			}
		} finally {
			await context.close();
		}
	});
