/**
 * An unfolded bot group's members, two on a line (#1161), on the dev harness (`?quiet=bot-group&groups=many`): six of
 * them, two with long names and three with work at hand, stand in three lines at the sidebar's default width and in a
 * phone's drawer, and in one column at its narrowest. No name lies under a count, the arrows walk the lines as drawn,
 * and a row keeps its menu and its selection. Chromium and WebKit.
 * MOMO_GROUP_MEMBERS_SHOTS=<dir> writes captures and the measured heights.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test, webkit } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { closeBrowser, launchBrowser } from "./harness";

const SHOTS = process.env.MOMO_GROUP_MEMBERS_SHOTS;
const ENGINES = { chromium, webkit } as const;
const GROUP = '[data-bot-group="room-4"]';
const VIEWS = {
	default: { sidebar: 280, columns: 2 },
	narrow: { sidebar: 220, columns: 1 },
	phone: { sidebar: 0, columns: 2 },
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

const open = async (page: Page, theme: string, phone: boolean) => {
	await page.goto(
		`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=many&names=long&work=2,3,1,4${phone ? "&web=1" : "&platform=darwin"}`,
	);
	await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
	await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
	if (phone) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
	const group = page.locator(GROUP);
	await group.locator("[data-bot-group-fold]").click();
	await expect(group.locator("[data-bot-group-members] [data-bot-row]")).toHaveCount(6);
	return group;
};

/** Every member as drawn: its row, and what its name and counts take of it. */
const measure = (page: Page) =>
	page.locator(GROUP).evaluate(group => {
		const box = (element: Element | null) => {
			if (!element) return null;
			const { left, right, top, bottom, width, height } = element.getBoundingClientRect();
			return { left, right, top, bottom, width, height };
		};
		const members = group.querySelector("[data-bot-group-members]");
		return {
			group: group.getBoundingClientRect().height,
			members: members?.getBoundingClientRect().height ?? 0,
			rows: [...group.querySelectorAll("[data-bot-group-members] .omp-sidebar-bot-row")].map(row => ({
				bot: row.querySelector("[data-bot-row]")?.getAttribute("data-bot-row") ?? "",
				row: box(row),
				name: box(row.querySelector("[data-bot-row]")),
				counts: box(row.querySelector(".omp-sidebar-bot-counts")),
			})),
		};
	});

for (const engine of ["chromium", "webkit"] as const)
	for (const view of ["default", "narrow", "phone"] as const)
		for (const theme of ["light", "dark"] as const)
			test(`members stand two on a line (${engine}, ${view}, ${theme})`, async () => {
				test.setTimeout(180_000);
				browsers[engine] ??= await launchBrowser(ENGINES[engine]);
				const { sidebar, columns } = VIEWS[view];
				const phone = view === "phone";
				const context = await browsers[engine].newContext({
					viewport: phone ? { width: 390, height: 844 } : { width: 1280, height: 860 },
					reducedMotion: "reduce",
					deviceScaleFactor: 2,
					hasTouch: phone,
				});
				if (sidebar)
					await context.addInitScript(
						width => localStorage.setItem("omp.sidebarWidth", String(width)),
						String(sidebar),
					);
				const page = await context.newPage();
				try {
					const group = await open(page, theme, phone);
					await page.mouse.move(700, 10);
					const drawn = await measure(page);
					if (SHOTS) {
						const name = `${view}-${theme}-${engine}`;
						await group.scrollIntoViewIfNeeded();
						await group.screenshot({ path: path.join(SHOTS, `group-${name}.png`) });
						await page.screenshot({ path: path.join(SHOTS, `window-${name}.png`) });
						await fs.writeFile(path.join(SHOTS, `measure-${name}.json`), JSON.stringify(drawn, null, "\t"));
					}

					expect(drawn.rows.map(({ bot }) => bot)).toEqual(["ada", "rex", "mina", "doc", "sora", "haru"]);
					expect(new Set(drawn.rows.map(({ row }) => Math.round(row?.top ?? 0))).size).toBe(6 / columns);
					for (const { bot, row, name, counts } of drawn.rows) {
						if (!row || !name) throw new Error("not drawn");
						expect(name.width, bot).toBeGreaterThan(36);
						if (!counts) continue;
						expect(counts.left, bot).toBeGreaterThanOrEqual(name.right);
						expect(counts.right, bot).toBeLessThanOrEqual(row.right);
					}
				} finally {
					await context.close();
				}
			});

for (const engine of ["chromium", "webkit"] as const)
	test(`members keep their keys, menu, selection and group drag (${engine})`, async () => {
		test.setTimeout(180_000);
		browsers[engine] ??= await launchBrowser(ENGINES[engine]);
		const context = await browsers[engine].newContext({
			viewport: { width: 1280, height: 860 },
			reducedMotion: "reduce",
		});
		const page = await context.newPage();
		try {
			const group = await open(page, "light", false);
			const row = (bot: string) => group.locator(`[data-bot-row="${bot}"]`);
			await group.locator("[data-bot-group-row]").focus();
			for (const [key, bot] of [
				["ArrowDown", "ada"],
				["ArrowRight", "rex"],
				["ArrowRight", "rex"],
				["ArrowDown", "doc"],
				["ArrowLeft", "mina"],
				["ArrowDown", "sora"],
				["ArrowUp", "mina"],
				["ArrowUp", "ada"],
			] as const) {
				await page.keyboard.press(key);
				await expect(row(bot), key).toBeFocused();
			}
			await page.keyboard.press("ArrowUp");
			await expect(group.locator("[data-bot-group-row]")).toBeFocused();

			await expect(row("doc")).toHaveAttribute("title", /^릴리스 노트와 배포 문서를 함께 챙기는 도도/);
			await row("mina").focus();
			await page.keyboard.press("Shift+F10");
			await expect(page.getByRole("menu")).toBeVisible();
			await page.keyboard.press("Escape");
			await row("doc").click({ button: "right" });
			await page.getByRole("menuitem", { name: "설정", exact: false }).first().click();
			await expect(row("doc")).toHaveAttribute("aria-current", "true");
			await expect(group.locator('[data-current="true"]')).toHaveCount(1);

			// The group drags by its own row, its members with it.
			const order = () =>
				page
					.locator("[data-bot-group]")
					.evaluateAll(groups => groups.map(group => group.getAttribute("data-bot-group")));
			expect((await order()).at(-1)).toBe("room-4");
			const from = await group.locator("[data-bot-group-row]").boundingBox();
			const to = await page.locator('[data-bot-group-row="room-0"]').boundingBox();
			if (!from || !to) throw new Error("not drawn");
			await page.mouse.move(from.x + 20, from.y + 8);
			await page.mouse.down();
			await page.mouse.move(from.x + 20, from.y - 20, { steps: 5 });
			await page.mouse.move(to.x + 20, to.y + 4, { steps: 15 });
			await page.mouse.up();
			await expect.poll(async () => (await order()).indexOf("room-4")).toBeLessThan(5);
			await expect(group.locator("[data-bot-group-members] [data-bot-row]")).toHaveCount(6);
		} finally {
			await context.close();
		}
	});
