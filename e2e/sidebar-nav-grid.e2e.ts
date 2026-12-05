/**
 * Where the pages' entries live (settings-layout-look.md › Nav rows), on the dev harness (`vite.harness.config.ts`):
 * a window docks the list beside the rail (panels-sidebar.md › The left side: rail and list) and the pages are the
 * rail's icons, each named in its tooltip, the list holding no cells; a drawer (a phone, a narrow portrait tablet) has
 * no rail and keeps the two-column grid, where an odd count leaves its last cell at a column's width and a phone's
 * cells are 44 px. Under a finger each rail button takes the rail's whole width, and the keyboard focus in a list keeps
 * its item (or goes to the toggle) across the touch tablet's 860 px switch between the docked list and the drawer.
 * `OMP_GUI_SIDEBAR_NAV_SHOTS=<dir>` writes all captures there. The Korean before/after case otherwise writes to test-results.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, devices, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { RAIL_PX } from "../src/shared/boot-shell-geometry";
import { expectTouchInput, reassertTouch } from "./fixture/touch-emulation";
import { animationsDone, hitSizes } from "./harness";

const SHOTS = process.env.OMP_GUI_SIDEBAR_NAV_SHOTS;

// A cold Vite dev server can reload once while it optimizes dependencies; a second try is that, not a flake.
test.describe.configure({ retries: 1 });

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

async function openHarness(
	lang: "en" | "ko",
	options: { sidebarWidth?: number; phone?: boolean; drawer?: boolean; fresh?: boolean },
): Promise<Page> {
	if (!browser) throw new Error("no browser");
	const context = await browser.newContext(
		options.phone
			? { ...devices["iPhone 15"], viewport: { width: 390, height: 844 } }
			: options.drawer
				? { viewport: { width: 700, height: 860 } }
				: { viewport: { width: 1280, height: 860 }, deviceScaleFactor: 2 },
	);
	if (options.sidebarWidth)
		await context.addInitScript(
			width => localStorage.setItem("omp.sidebarWidth", String(width)),
			options.sidebarWidth,
		);
	const page = await context.newPage();
	const view = options.phone || options.drawer ? "host=1" : "platform=darwin";
	await page.goto(`${origin}/harness.html?theme=light&lang=${lang}&${view}${options.fresh ? "" : "&nav=all"}`);
	if (options.phone) await reassertTouch(page);
	await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 30_000 });
	if (options.phone || options.drawer) {
		await page.locator("button:visible:has(svg.lucide-menu)").first().click();
		await expect(page.locator("[data-drawer] [data-sidebar-nav]")).toBeVisible();
		// The drawer slides in: measure and capture where it comes to rest.
		await animationsDone(page.locator("[data-drawer] [data-sidebar-nav]"));
	}
	if (!options.fresh) await expect(page.locator('[data-sidebar-nav-row="agents"]:visible')).toBeVisible();
	return page;
}

interface Cell {
	row: string;
	left: number;
	top: number;
	width: number;
	height: number;
	/** The label is cut (its text is wider than its box). */
	cut: boolean;
}

function cells(page: Page): Promise<Cell[]> {
	return page.locator("[data-sidebar-nav-row]:visible").evaluateAll(rows =>
		rows.map(row => {
			const box = row.getBoundingClientRect();
			const label = row.querySelector("span");
			return {
				row: row.getAttribute("data-sidebar-nav-row") ?? "",
				left: Math.round(box.left),
				top: Math.round(box.top),
				width: Math.round(box.width),
				height: Math.round(box.height),
				cut: label ? label.scrollWidth > label.clientWidth : true,
			};
		}),
	);
}

async function shoot(page: Page, name: string): Promise<void> {
	if (!SHOTS) return;
	await fs.mkdir(SHOTS, { recursive: true });
	const nav = await page.locator("[data-sidebar-nav]:visible").first().boundingBox();
	const sidebar = await page.locator(".omp-session-sidebar:visible").first().boundingBox();
	if (!nav || !sidebar) throw new Error("no sidebar to capture");
	// The rail and the list, or the drawer's list with its grid.
	await page.screenshot({
		path: path.join(SHOTS, `${name}.png`),
		clip: { x: 0, y: 0, width: sidebar.x + sidebar.width, height: Math.max(nav.y + nav.height + 48, 480) },
	});
}

/** The rail's items, top to bottom: their item ids (Help carries none), names and boxes. */
function railItems(page: Page) {
	return page.locator("[data-app-rail] .omp-app-rail-slot > button").evaluateAll(buttons =>
		buttons.map(button => {
			const box = button.getBoundingClientRect();
			return {
				id: button.getAttribute("data-app-rail-item") ?? "help",
				label: button.getAttribute("aria-label") ?? "",
				left: Math.round(box.left),
				width: Math.round(box.width),
				height: Math.round(box.height),
			};
		}),
	);
}

/** All sessions leads across the whole row; the other cells fill rows two at a time, in reading order, a column wide. */
function expectTwoPerRow(all: Cell[]): void {
	const board = all.find(cell => cell.row === "board");
	const list = all.filter(cell => cell.row !== "board");
	expect(list.length).toBeGreaterThanOrEqual(2);
	const column = list[0]?.width ?? 0;
	if (board) {
		expect(board.width, "All sessions spans the row").toBeGreaterThan(2 * column);
		expect(board.top, "All sessions leads").toBeLessThan(list[0]?.top ?? 0);
	}
	list.forEach((cell, index) => {
		expect(cell.width, `${cell.row} is one column wide`).toBe(column);
		const first = list[index - (index % 2)];
		expect(cell.top, `${cell.row} shares its row`).toBe(first?.top);
		if (index % 2 === 1)
			expect(cell.left, `${cell.row} sits right of ${first?.row}`).toBeGreaterThan(first?.left ?? 0);
		else expect(cell.left, `${cell.row} starts the row`).toBe(list[0]?.left);
		if (index >= 2)
			expect(cell.top, `${cell.row} sits under the row before`).toBeGreaterThan(list[index - 2]?.top ?? 0);
	});
}

test("Korean sidebar defaults before and after on desktop and at 390 px", async () => {
	const dir = SHOTS ?? test.info().outputDir;
	await fs.mkdir(dir, { recursive: true });
	for (const phone of [false, true]) {
		for (const fresh of [false, true]) {
			const page = await openHarness("ko", { phone, fresh });
			const labels = [/모든 세션/, /질문함/, ...(fresh ? [] : ["에이전트", "예약 실행"]), "통계"];
			if (!fresh && !phone) labels.push("휴대폰");
			if (phone) await expect(page.locator("[data-sidebar-nav-row]:visible")).toHaveText(labels);
			else {
				// A window: the rail's icons, named as the cells were.
				const named = (await railItems(page)).filter(
					item => !["sessions", "more", "settings", "help"].includes(item.id),
				);
				expect(named.map(item => item.label)).toEqual(labels.map(label => expect.stringMatching(label)));
				// The menu is ready before the board's session reads finish on a cold page.
				const board = page.locator("[data-work-board-panel]:visible");
				await expect(board.locator("[data-board-spend-cost]")).toBeVisible();
				for (const row of ["unlanded", "check", "branch"])
					await expect(board.locator(`[data-board-session="${row}"]`)).toBeVisible();
			}
			const name = `${phone ? "phone-390" : "desktop"}-ko-${fresh ? "after" : "before"}`;
			await page.screenshot({ path: path.join(dir, `${name}.png`), animations: "disabled" });
			await page.context().close();
		}
	}
});

for (const lang of ["en", "ko"] as const)
	test(`a window's rail holds Sessions, the pages, Settings and Help, each named; the list holds no cells (${lang})`, async () => {
		const page = await openHarness(lang, {});
		await shoot(page, `desktop-${lang}-rail`);
		const items = await railItems(page);
		expect(items.map(item => item.id)).toEqual([
			"sessions",
			"board",
			"questions",
			"agents",
			"schedules",
			"stats",
			"phone",
			"more",
			"settings",
			"help",
		]);
		const rail = await page.locator("[data-app-rail]").boundingBox();
		expect(Math.round(rail?.width ?? 0)).toBe(RAIL_PX);
		for (const item of items) {
			expect(item.label, `${item.id} is named`).not.toBe("");
			expect([item.width, item.height], `${item.id} is a 28 px button`).toEqual([28, 28]);
			expect(item.left + item.width, `${item.id} sits inside the rail`).toBeLessThanOrEqual(RAIL_PX);
		}
		await expect(page.locator(".omp-session-sidebar [data-sidebar-nav]")).toHaveCount(0);
		// The Agents shortcut lives in its tooltip and aria-keyshortcuts.
		const agents = page.locator('[data-app-rail] [data-sidebar-nav-row="agents"]');
		await expect(agents).toHaveAttribute("aria-keyshortcuts", /\+A$/);
		await agents.hover();
		await expect(page.getByRole("tooltip")).toContainText(/⌥A|Alt\+A/);
		const more = page.locator('[data-app-rail-item="more"]');
		await more.click();
		const menu = page.getByRole("menu", { name: lang === "en" ? "More" : "더보기" });
		await expect(menu.getByRole("menuitem")).toHaveText(lang === "en" ? "Customize sidebar…" : "사이드바 맞춤 설정…");
		const box = await menu.boundingBox();
		expect(box?.x).toBeGreaterThan((rail?.x ?? 0) + RAIL_PX);
		await page.context().close();
	});

test("a drawer has no rail: an odd count leaves the last cell a column wide", async () => {
	const page = await openHarness("en", { drawer: true });
	await expect(page.locator("[data-app-rail]")).toHaveCount(0);
	const besideBoard = (list: Cell[]) => list.filter(cell => cell.row !== "board").length;
	// Hide a cell, and one more when that leaves an even count.
	let list = await cells(page);
	expectTwoPerRow(list);
	do {
		const hide = list[list.length - 2]?.row ?? "";
		await page.locator(`[data-drawer] [data-sidebar-nav-row="${hide}"]`).click({ button: "right" });
		await page.getByRole("menuitem", { name: "Hide from sidebar" }).click();
		await expect(page.getByRole("menu")).toHaveCount(0);
		list = await cells(page);
	} while (besideBoard(list) % 2 === 0 && besideBoard(list) > 1);
	expect(besideBoard(list) % 2).toBe(1);
	await shoot(page, "drawer-en-odd");
	expectTwoPerRow(list);
	await page.context().close();
});

for (const lang of ["en", "ko"] as const)
	test(`a phone's drawer: no rail, two per row, 44 px cells (${lang})`, async () => {
		const page = await openHarness(lang, { phone: true });
		await expect(page.locator("[data-app-rail]")).toHaveCount(0);
		await shoot(page, `phone-${lang}`);
		const list = await cells(page);
		expectTwoPerRow(list);
		for (const cell of list) {
			expect(cell.height, `${cell.row} is a 44 px target`).toBeGreaterThanOrEqual(44);
			expect(cell.cut, `${cell.row}'s label is cut`).toBe(false);
		}
		const actions = page.locator('.omp-session-sidebar [data-icon-button]:not([data-icon-size="inline"]):visible');
		const sizes = await hitSizes(actions);
		expect(sizes.length).toBeGreaterThan(0);
		for (const { label, visual, hit } of sizes) {
			expect(Math.min(visual.width, visual.height), label).toBeGreaterThanOrEqual(32);
			expect(Math.min(hit.width, hit.height), label).toBeGreaterThanOrEqual(44);
		}
		await page.context().close();
	});

/** A portrait touch tablet `width` wide: from 860 px it docks the list beside the rail (shell-queries.ts). */
async function openTouchTablet(width: number): Promise<Page> {
	if (!browser) throw new Error("no browser");
	const context = await browser.newContext({ ...devices["iPad Pro 11"], viewport: { width, height: 1180 } });
	const page = await context.newPage();
	await page.goto(`${origin}/harness.html?theme=light&lang=en&host=1&nav=all`);
	await reassertTouch(page);
	await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 30_000 });
	await expectTouchInput(page);
	return page;
}

test("under a finger each rail button takes the rail's whole 40 px across (an 860 px touch tablet)", async () => {
	const page = await openTouchTablet(860);
	await expect(page.locator("[data-app-rail]")).toBeVisible();
	// Every point across the rail at each button's middle row is that button (its touch reach), none the toolbar's
	// gap, the rail's edge or the list beside it: each CSS pixel's start and centre, and the rail's last quarter pixel.
	// Past the rail (40, 40.25) is the list's.
	const misses = await page.locator("[data-app-rail] .omp-app-rail-slot > button").evaluateAll((buttons, railPx) => {
		const left = document.querySelector("[data-app-rail]")?.getBoundingClientRect().left ?? 0;
		const points = [
			...Array.from({ length: railPx }, (_, x) => [x, x + 0.5]).flat(),
			railPx - 0.25,
			railPx,
			railPx + 0.25,
		];
		return buttons.flatMap(button => {
			const box = button.getBoundingClientRect();
			const y = box.top + box.height / 2;
			const missed = points.filter(x => {
				const hit = document.elementFromPoint(left + x, y);
				return (hit !== null && button.contains(hit)) !== x < railPx;
			});
			return missed.length > 0 ? [{ id: button.getAttribute("data-app-rail-item") ?? "help", missed }] : [];
		});
	}, RAIL_PX);
	expect(misses).toEqual([]);
	await page.context().close();
});

test("the focus keeps its item across the 860 px switch between the docked list and the drawer, both ways", async () => {
	const page = await openTouchTablet(860);
	const focused = (selector: string) => page.evaluate(sel => document.activeElement?.matches(sel) ?? false, selector);
	const resize = (width: number) => page.setViewportSize({ width, height: 1180 });
	// The docked list's search button, then 859 px: the list goes into the closed drawer, the focus to its ☰.
	await page.locator(".omp-session-sidebar [data-command-center-entry]").focus();
	await resize(859);
	await expect(page.locator("[data-app-rail]")).toHaveCount(0);
	await expect.poll(() => focused('button[aria-label="Open menu"]')).toBe(true);
	// Open the drawer, the same button in it, back to 860: the docked list's button has it.
	await page.keyboard.press("Enter");
	const inDrawer = page.locator("[data-drawer] [data-command-center-entry]");
	await expect(inDrawer).toBeVisible();
	await inDrawer.focus();
	await resize(860);
	await expect(page.locator("[data-drawer]")).toHaveCount(0);
	await expect.poll(() => focused(".omp-session-sidebar [data-command-center-entry]")).toBe(true);
	// A session row the same way: its own row in the list that takes the place of the other.
	const row = page.locator(".omp-session-sidebar [data-roving-item]").first();
	const key = await row.getAttribute("data-roving-item");
	await row.focus();
	await resize(859);
	await expect.poll(() => focused('button[aria-label="Open menu"]')).toBe(true);
	await page.keyboard.press("Enter");
	const drawerRow = page.locator(`[data-drawer] [data-roving-item="${key}"]`);
	await expect(drawerRow).toBeVisible();
	await drawerRow.focus();
	await resize(860);
	await expect.poll(() => focused(`.omp-session-sidebar [data-roving-item="${key}"]`)).toBe(true);
	await page.context().close();
});

test("the rail's edge stays drawn under the OS's forced colours", async () => {
	if (!browser) throw new Error("no browser");
	const context = await browser.newContext({ viewport: { width: 1280, height: 860 }, forcedColors: "active" });
	const page = await context.newPage();
	await page.goto(`${origin}/harness.html?theme=light&lang=en&platform=darwin&nav=all`);
	await expect(page.locator("[data-app-rail]")).toBeVisible({ timeout: 30_000 });
	expect(await page.evaluate(() => matchMedia("(forced-colors: active)").matches)).toBe(true);
	// A shadow is dropped under forced colours; the edge is a border, which they keep (in a system colour).
	const edge = await page.locator("[data-app-rail]").evaluate(rail => {
		const style = getComputedStyle(rail, "::after");
		return { width: Number.parseFloat(style.borderRightWidth), line: style.borderRightStyle };
	});
	expect(edge.line).toBe("solid");
	expect(edge.width).toBeGreaterThan(0);
	await context.close();
});

test("an open Customize sidebar stays open with its focus across the 860 px switch, both ways", async () => {
	const page = await openTouchTablet(860);
	const resize = (width: number) => page.setViewportSize({ width, height: 1180 });
	const sheet = page.locator("[data-sidebar-pins]");
	await page.locator('[data-app-rail] [aria-label="More"]').click();
	await page.getByRole("menuitem", { name: "Customize sidebar…" }).click();
	await expect(sheet).toBeVisible();
	const focusInSheet = () =>
		page.evaluate(
			() =>
				document
					.querySelector("[data-sidebar-pins]")
					?.closest('[role="dialog"]')
					?.contains(document.activeElement) ?? false,
		);
	await expect.poll(focusInSheet).toBe(true);
	// Into the drawer's layout: the rail goes, the sheet and its focus stay.
	await resize(859);
	await expect(page.locator("[data-app-rail]")).toHaveCount(0);
	await expect(sheet).toHaveCount(1);
	await expect(sheet).toBeVisible();
	expect(await focusInSheet()).toBe(true);
	// And back: the same sheet, still the one open, the focus still in it.
	await resize(860);
	await expect(page.locator("[data-app-rail]")).toBeVisible();
	await expect(sheet).toHaveCount(1);
	expect(await focusInSheet()).toBe(true);
	await page.context().close();
});
