/**
 * The line over a bot's post that says whom it is for (#1050), on the dev harness (`?quiet=bot-group&groups=asks`): each
 * bot asked shows its face, up to three of many, the first by name and the rest as `+N`, which lists them. The line
 * stays one line and its time stays whole, whatever the names are, 360 and 390 px wide and on a desktop, in Chromium
 * and WebKit. MOMO_GROUP_TO_SHOTS=<dir> writes captures.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test, webkit } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { closeBrowser, launchBrowser } from "./harness";

const SHOTS = process.env.MOMO_GROUP_TO_SHOTS;
const ENGINES = { chromium, webkit } as const;
const SIZES = {
	desktop: { width: 1280, height: 860 },
	mobile: { width: 390, height: 844 },
	narrow: { width: 360, height: 740 },
} as const;

let server: ViteDevServer | undefined;
let origin = "";
const browsers: Partial<Record<keyof typeof ENGINES, Browser>> = {};

test.beforeAll(async () => {
	if (SHOTS) await fs.mkdir(SHOTS, { recursive: true });
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
});

test.afterAll(async () => {
	for (const browser of Object.values(browsers)) await closeBrowser(browser);
	await server?.close();
});

/** Each post of the fixture: how many it asks, the faces drawn and the count behind the first name. */
const POSTS = [
	{ seq: 2, asked: 1, faces: 1, rest: "" },
	{ seq: 3, asked: 2, faces: 2, rest: "+1" },
	{ seq: 4, asked: 4, faces: 3, rest: "+3" },
	{ seq: 5, asked: 1, faces: 1, rest: "" },
	{ seq: 6, asked: 1, faces: 1, rest: "" },
	{ seq: 7, asked: 5, faces: 3, rest: "+4" },
	{ seq: 8, asked: 1, faces: 1, rest: "" },
	{ seq: 9, asked: 5, faces: 3, rest: "" },
] as const;

for (const engine of ["chromium", "webkit"] as const)
	for (const size of ["desktop", "mobile", "narrow"] as const)
		for (const theme of ["light", "dark"] as const)
			test(`whom a post is for stays on one line (${engine}, ${size}, ${theme})`, async () => {
				test.setTimeout(180_000);
				browsers[engine] ??= await launchBrowser(ENGINES[engine]);
				const mobile = size !== "desktop";
				const context = await browsers[engine].newContext({
					viewport: SIZES[size],
					reducedMotion: "reduce",
					deviceScaleFactor: 2,
					hasTouch: mobile,
				});
				const page = await context.newPage();
				try {
					await page.goto(
						`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=asks${mobile ? "&web=1" : "&platform=darwin"}`,
					);
					await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
					await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
					if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
					await page.locator("[data-bot-group-row]").click();
					const room = page.locator("[data-bot-room]");
					await expect(room.locator("[data-bot-room-live] [data-bot-room-to]")).toBeVisible();
					if (SHOTS) {
						await page.waitForTimeout(400);
						for (const [part, seq] of [
							["top", 2],
							["end", 9],
						] as const) {
							await room.locator(`[data-bot-room-post="${seq}"]`).evaluate((post, start) => {
								post.scrollIntoView({ block: start ? "start" : "end" });
							}, part === "top");
							await page.waitForTimeout(200);
							await page.screenshot({ path: path.join(SHOTS, `${size}-${theme}-${part}-${engine}.png`) });
						}
					}

					/** The head `at` lies in: its height, and whether each part of it is inside it and on its middle. */
					const lineOf = (at: string) =>
						room.locator(`${at} [data-bot-room-to]`).evaluate(to => {
							const head = to.parentElement;
							if (!head) throw new Error("no head");
							const box = head.getBoundingClientRect();
							const middle = box.top + box.height / 2;
							const time = to.nextElementSibling;
							/** The words' own width and foot, whatever cuts them. */
							const wordsOf = (part: Element) => {
								const range = document.createRange();
								range.selectNodeContents(part);
								return range.getBoundingClientRect();
							};
							return {
								height: box.height,
								out: [...head.querySelectorAll("*")]
									// What a cut name holds goes on under the cut.
									.filter(
										part => !part.closest("[data-bot-face]") && !part.parentElement?.closest(".truncate"),
									)
									.map(part => ({ part, rect: part.getBoundingClientRect() }))
									.filter(
										({ rect }) =>
											rect.right > box.right + 1 || Math.abs(rect.top + rect.height / 2 - middle) > 5,
									)
									.map(({ part }) => part.outerHTML.slice(0, 120)),
								timeCut:
									!time || time.scrollWidth > time.clientWidth + 1 || time.getBoundingClientRect().width < 8,
								names: [...head.querySelectorAll(".truncate")].map(name => ({
									text: name.textContent,
									width: name.getBoundingClientRect().width,
									cut: wordsOf(name).width > name.getBoundingClientRect().width + 1,
									foot: wordsOf(name).bottom,
								})),
							};
						});
					for (const { seq, asked, faces, rest } of POSTS) {
						const at = `[data-bot-room-post="${seq}"]`;
						const to = room.locator(`${at} [data-bot-room-to]`);
						const line = await lineOf(at);
						expect(line.height, `post ${seq}`).toBeLessThan(26);
						expect(line.out, `post ${seq}`).toEqual([]);
						expect(line.timeCut, `post ${seq}`).toBe(false);
						// The names stand on one baseline.
						expect(Math.abs(line.names[0].foot - line.names[1].foot), `post ${seq}`).toBeLessThan(1);
						// Both names keep room to be told by.
						for (const name of line.names)
							if (name.cut) expect(name.width, `${seq} ${name.text}`).toBeGreaterThan(48);
						await expect(to.locator("[data-bot-avatar]")).toHaveCount(faces);
						await expect(to.locator("[data-bot-room-to-rest]")).toHaveText(rest ? [rest] : []);
						const label = (await to.getAttribute("aria-label")) ?? "";
						expect(label.split(", "), label).toHaveLength(asked);
						expect(await to.getAttribute("title")).toBeTruthy();
					}
					// A short name is whole beside a long one.
					for (const [seq, name] of [
						[2, "렉스"],
						[5, "에이다"],
						[8, "에이다"],
					] as const) {
						const { names } = await lineOf(`[data-bot-room-post="${seq}"]`);
						expect(names.find(({ text }) => text === name)?.cut, `${seq} ${name}`).toBe(false);
					}
					// While it is written too, beside a long tool's name and its Stop.
					const live = await lineOf('[data-bot-room-live="rex"]');
					expect(live.out).toEqual([]);
					expect(live.names[0]).toMatchObject({ text: "렉스", cut: false });
					const messages = room.locator("[data-bot-room-messages]");
					expect(await messages.evaluate(box => box.scrollWidth - box.clientWidth)).toBeLessThanOrEqual(0);

					// `+3` lists everyone asked, also under a finger; a press on one puts it in the box.
					const rest = room.locator('[data-bot-room-post="4"] [data-bot-room-to-rest]');
					await rest.scrollIntoViewIfNeeded();
					if (mobile) await rest.tap();
					else await rest.click();
					const menu = page.getByRole("menu");
					await expect(menu.getByRole("menuitem")).toHaveCount(4);
					if (SHOTS) {
						await page.waitForTimeout(300);
						await page.screenshot({ path: path.join(SHOTS, `${size}-${theme}-list-${engine}.png`) });
					}
					await menu.getByRole("menuitem", { name: "소라" }).click();
					await expect(room.locator("textarea")).toHaveValue("@소라 ");
					await expect(menu).toHaveCount(0);
					await room.locator('[data-bot-room-post="4"] [data-bot-room-to]').getByText("렉스").click();
					await expect(room.locator("textarea")).toHaveValue("@소라 @렉스 ");
				} finally {
					await context.close();
				}
			});
