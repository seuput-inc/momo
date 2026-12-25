import * as fs from "node:fs/promises";
import * as path from "node:path";
import {
	type Browser,
	type BrowserType,
	chromium,
	devices,
	expect,
	type Locator,
	type Page,
	test,
	webkit,
} from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { freePort } from "./fixture/test-ports";
import { expectTouchInput, reassertTouch } from "./fixture/touch-emulation";
import { closeBrowser, hitSizes, launchBrowser, variants } from "./harness";
import { composerGeometry, seedPaused, seedQueue, tapProbe } from "./queue-harness";

// The mobile shell (design §6) in Chromium and WebKit device emulation, on the dev harness: the renderer in a
// browser over a fixture transport (src/renderer/dev-harness), served by Vite from vite.harness.config.ts. Each
// device checks the layout its mode promises (drawer / sheet / dock), the sheet and dialog behaviours, long
// press, and the system back gesture; MOMO_MOBILE_SHELL=<dir> also writes the light/dark × en/ko captures.
// The Electron desktop's own layout is covered by the existing desktop specs, which this file does not touch.

const captures = process.env.MOMO_MOBILE_SHELL;

// A cold Vite dev server can reload once while it optimizes dependencies; a second try is that, not a flake of the shell.
test.describe.configure({ retries: 1 });

type Shell = "phone" | "tablet-portrait" | "tablet-landscape";

// `drawer`: the session list waits behind a menu button. A portrait tablet from 800 px (the iPad Pro 11's 834)
// docks it as a second pane beside the transcript, as the landscape one does. None of them opens the side panel by
// itself (under 1200 px), so each shows the session's work on the composer's work rail (#48).
const DEVICES: ReadonlyArray<{ name: string; shell: Shell; drawer: boolean }> = [
	{ name: "iPhone 15", shell: "phone", drawer: true },
	{ name: "Pixel 8", shell: "phone", drawer: true },
	// Upright, 834 px under a finger: under the 860 px both docked sides and the session's 320 need, so the list is a
	// drawer (hooks/shell-queries.ts `TABLET_DRAWER_QUERY`).
	{ name: "iPad Pro 11", shell: "tablet-portrait", drawer: true },
	{ name: "iPad Pro 11 landscape", shell: "tablet-landscape", drawer: false },
];

const ENGINES: ReadonlyArray<{ name: string; type: BrowserType }> = [
	{ name: "chromium", type: chromium },
	{ name: "webkit", type: webkit },
];

let server: ViteDevServer | undefined;
let origin = "";

test.beforeAll(async () => {
	const port = await freePort();
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port, strictPort: true },
		logLevel: "error",
	});
	await server.listen();
	origin = `http://127.0.0.1:${port}`;
});

test.afterAll(async () => {
	await server?.close();
});

interface Look {
	theme: "light" | "dark";
	lang: "en" | "ko";
}

async function openHarness(
	browser: Browser,
	device: string,
	look: Look,
	options: { landscape?: boolean; usage?: "blocked" } = {},
): Promise<Page> {
	const preset = devices[device];
	if (!preset) throw new Error(`unknown device ${device}`);
	const context = await browser.newContext(
		options.landscape
			? {
					...preset,
					viewport: { width: preset.viewport.height, height: preset.viewport.width },
				}
			: { ...preset },
	);
	const page = await context.newPage();
	page.on("pageerror", error => {
		throw error;
	});
	await page.goto(
		`${origin}/harness.html?theme=${look.theme}&lang=${look.lang}${options.usage ? "&usage=blocked" : ""}`,
	);
	await reassertTouch(page);
	await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 30_000 });
	if (preset.hasTouch) await expectTouchInput(page);
	return page;
}

interface Insets {
	top: number;
	right: number;
	bottom: number;
	left: number;
}

/**
 * Gives the page the system insets of a notched phone: Chromium through CDP (`env(safe-area-inset-*)` itself),
 * WebKit (which has no such override) and a Chromium without the CDP method through the `--safe-*` tokens
 * mobile.css derives from `env()`. Returns what the page's `--safe-b` resolves to, so a test can see it took.
 */
async function emulateInsets(page: Page, engine: string, insets: Insets): Promise<void> {
	const probe = () =>
		page.evaluate(() => {
			const el = document.createElement("div");
			el.style.cssText =
				"position:fixed;visibility:hidden;padding:var(--safe-t) var(--safe-r) var(--safe-b) var(--safe-l)";
			document.body.append(el);
			const style = getComputedStyle(el);
			const read = {
				top: Number.parseFloat(style.paddingTop),
				right: Number.parseFloat(style.paddingRight),
				bottom: Number.parseFloat(style.paddingBottom),
				left: Number.parseFloat(style.paddingLeft),
			};
			el.remove();
			return read;
		});
	if (engine === "chromium") {
		try {
			const cdp = await page.context().newCDPSession(page);
			await cdp.send("Emulation.setSafeAreaInsetsOverride" as never, { insets } as never);
		} catch {
			// An older Chromium: the token override below takes over.
		}
	}
	if ((await probe()).bottom !== insets.bottom) {
		await page.addStyleTag({
			content: `:root { --safe-t: ${insets.top}px; --safe-r: ${insets.right}px; --safe-b: ${insets.bottom}px; --safe-l: ${insets.left}px; }`,
		});
	}
	expect(await probe()).toEqual(insets);
}

const menuButton = (page: Page): Locator => page.locator("header button:has(svg.lucide-menu)");
const panelButton = (page: Page): Locator => page.locator('[data-tour="panel"]');
const drawer = (page: Page): Locator => page.locator("[data-drawer]");

/** A finger on `target` that stays down, as the browser's pointer events report it. */
async function touchDown(target: Locator): Promise<void> {
	await target.evaluate(element => {
		const box = element.getBoundingClientRect();
		element.dispatchEvent(
			new PointerEvent("pointerdown", {
				bubbles: true,
				clientX: box.left + box.width / 2,
				clientY: box.top + box.height / 2,
				isPrimary: true,
				pointerId: 11,
				pointerType: "touch",
			}),
		);
	});
}

async function touchUp(target: Locator): Promise<void> {
	await target.evaluate(element => {
		element.dispatchEvent(
			new PointerEvent("pointerup", { bubbles: true, isPrimary: true, pointerId: 11, pointerType: "touch" }),
		);
	});
}

/** A box once its entrance animation is over: two reads 60 ms apart agree. */
async function settledBox(target: Locator): Promise<{ x: number; y: number; width: number; height: number }> {
	let previous = await target.boundingBox();
	for (let attempt = 0; attempt < 30; attempt++) {
		await target.page().waitForTimeout(60);
		const next = await target.boundingBox();
		if (
			next &&
			previous &&
			next.x === previous.x &&
			next.y === previous.y &&
			next.width === previous.width &&
			next.height === previous.height
		)
			return next;
		previous = next;
	}
	throw new Error("the element never settled");
}

async function capture(page: Page, name: string, tag: string): Promise<void> {
	if (!captures) return;
	await fs.mkdir(captures, { recursive: true });
	await page.waitForTimeout(450);
	await page.screenshot({ path: path.join(captures, `${tag}-${name}.png`), animations: "disabled" });
}

test("a tablet usage deep link scrolls settings without displacing the shell", async () => {
	const browser = await chromium.launch();
	try {
		const page = await openHarness(
			browser,
			"iPad Pro 11",
			{ theme: "light", lang: "en" },
			{ landscape: true, usage: "blocked" },
		);
		// The usage block's "Manage accounts…" opens Settings › Accounts at its list of registered accounts.
		await page.locator("[data-sidebar-usage-toggle]").click();
		await page.locator("[data-usage-panel] [data-usage-manage] button").click();
		await expect(page.locator("#settings-accounts-list")).toBeVisible();
		await page.evaluate(
			() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))),
		);
		const geometry = await page.evaluate(() => {
			const root = document.querySelector<HTMLElement>(".omp-app-root");
			const shell = document.querySelector<HTMLElement>(".omp-shell");
			const rail = document.querySelector<HTMLElement>("[data-app-rail]");
			const content = document.querySelector<HTMLElement>(".settings-content");
			const target = document.getElementById("settings-accounts-list");
			if (!root || !shell || !rail || !content || !target) throw new Error("settings did not mount");
			return {
				rootScroll: root.scrollTop,
				rootTop: root.getBoundingClientRect().top,
				rootBottom: root.getBoundingClientRect().bottom,
				shellTop: shell.getBoundingClientRect().top,
				shellBottom: shell.getBoundingClientRect().bottom,
				railBottom: rail.getBoundingClientRect().bottom,
				targetTop: target.getBoundingClientRect().top,
				contentTop: content.getBoundingClientRect().top,
				contentBottom: content.getBoundingClientRect().bottom,
			};
		});
		expect(geometry.rootScroll).toBe(0);
		expect(geometry.shellTop).toBeCloseTo(geometry.rootTop, 0);
		expect(geometry.shellBottom).toBeCloseTo(geometry.rootBottom, 0);
		expect(geometry.railBottom).toBeCloseTo(geometry.rootBottom, 0);
		expect(geometry.targetTop).toBeGreaterThanOrEqual(geometry.contentTop);
		expect(geometry.targetTop).toBeLessThan(geometry.contentBottom);
	} finally {
		await closeBrowser(browser);
	}
});

// The default run keeps each shell mode once in Chromium plus WebKit on a phone; the other engine × device
// pairs repeat a mode and run with MOMO_VARIANTS=1.
for (const { engine, device } of variants(
	ENGINES.flatMap(engine => DEVICES.map(device => ({ engine, device }))),
	({ engine, device }) => (engine.name === "chromium" ? device.name !== "Pixel 8" : device.name === "iPhone 15"),
)) {
	test.describe(`${engine.name} · ${device.name}`, () => {
		let browser: Browser;
		const drawerMode = device.drawer;

		test.beforeAll(async () => {
			browser = await launchBrowser(engine.type);
		});
		test.afterAll(async () => {
			await closeBrowser(browser);
		});

		test("the page is in the shell mode its size gives, with touch input", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			const root = page.locator("html");
			await expect(root).toHaveAttribute("data-platform", "web");
			await expect(root).toHaveAttribute("data-shell", device.shell);
			await expect(root).toHaveAttribute("data-input", "touch");
			// Touch targets: the title bar's buttons are dense to look at (the icon ones 36 px or less across) and
			// reach 36 px (the bar's height) through their invisible hit area, which stops at the midpoint to
			// the next button so no control covers a neighbour (the icons sit 14 px apart).
			const bar = await hitSizes(page.locator("header button"));
			expect(Math.min(...bar.map(({ hit }) => Math.min(hit.width, hit.height)))).toBeGreaterThanOrEqual(36);
			expect(Math.min(...bar.map(({ visual }) => Math.min(visual.width, visual.height)))).toBeLessThanOrEqual(36);
			// The composer's field never zooms iOS: 16 px or more.
			const fontSize = await page
				.locator("textarea")
				.first()
				.evaluate(field => Number.parseFloat(getComputedStyle(field).fontSize));
			expect(fontSize).toBeGreaterThanOrEqual(16);
			expect(
				await page.evaluate(() => window.__harness?.unhandled.filter(key => key.startsWith("runtime:"))),
			).toEqual([]);
			await page.context().close();
		});

		test("the sidebar is a drawer on a phone, docked beside the transcript on a tablet", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			if (!drawerMode) {
				await expect(page.locator(".omp-session-sidebar")).toBeVisible();
				await expect(menuButton(page)).toHaveCount(0);
				await expect(drawer(page)).toHaveCount(0);
				await page.context().close();
				return;
			}
			await expect(drawer(page)).toHaveCount(0);
			await menuButton(page).click();
			await expect(drawer(page).locator(".omp-session-sidebar")).toBeVisible();
			// The system back gesture closes it instead of leaving the page.
			const url = page.url();
			await page.goBack();
			await expect(drawer(page)).toHaveCount(0);
			expect(page.url()).toBe(url);
			// The scrim closes it too, and choosing another session does.
			await menuButton(page).click();
			await expect(drawer(page)).toBeVisible();
			await drawer(page).click({ position: { x: device.shell === "phone" ? 380 : 800, y: 300 } });
			await expect(drawer(page)).toHaveCount(0);
			await menuButton(page).click();
			await drawer(page).getByText("Add dark mode to the settings page").first().click();
			await expect(drawer(page)).toHaveCount(0);
			await expect(page.locator("[data-titlebar-session-name]")).toContainText("Add dark mode");
			await page.context().close();
		});

		test("the side panel is a full-screen sheet with a tab bar on a phone, else docked beside the session", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			await panelButton(page).click();
			if (device.shell === "phone") {
				const sheet = page.locator('[data-sheet-placement="full"] [data-sheet-panel]');
				await expect(sheet).toBeVisible();
				// A phone keeps its list in a drawer: no rail beside the session.
				await expect(page.locator("[data-app-rail]")).toHaveCount(0);
				await expect(page.locator("[data-panel-tabbar] button")).toHaveText([
					"Work",
					"Terminal",
					"Changes",
					"Preview",
					"Files",
				]);
				const box = await settledBox(sheet);
				const viewport = page.viewportSize();
				expect(box.width).toBeCloseTo(viewport?.width ?? 0, 0);
				expect(box.height).toBeCloseTo(viewport?.height ?? 0, 0);
				// The handle pulls it away.
				const handle = sheet.locator("[data-sheet-handle]");
				const grip = await settledBox(handle);
				if (!grip) throw new Error("no sheet handle");
				await page.mouse.move(grip.x + grip.width / 2, grip.y + grip.height / 2);
				await page.mouse.down();
				await page.mouse.move(grip.x + grip.width / 2, grip.y + 220, { steps: 6 });
				await page.mouse.up();
				await expect(page.locator("[data-sheet-placement]")).toHaveCount(0);
			} else {
				// A portrait tablet too (Orca's right sidebar never covers the chat): the session keeps 320 px beside it.
				const aside = page.locator('aside[data-docked="docked"]');
				await expect(aside).toBeVisible();
				// The rail stands where the list docks (a sideways or wide portrait tablet), and not beside a drawer.
				await expect(page.locator("[data-app-rail]")).toHaveCount(device.drawer ? 0 : 1);
				await expect(page.locator("[data-sheet-placement]")).toHaveCount(0);
				const box = await settledBox(aside);
				const viewport = page.viewportSize();
				expect(box?.width).toBeLessThanOrEqual((viewport?.width ?? 0) - 320);
			}
			await page.context().close();
		});

		test("the work rail is the composer's first line; its chevron expands the board above the composer, a phone's line opens the one work sheet", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			const rail = page.locator("[data-work-rail-line]");
			const chip = page.locator('[data-work-chip=""]');
			// The rail sits inside the composer's border, on its first line: a whole 36 px target under a finger, the
			// plan's share on it, and the dock's todo card hidden beside it; the composer rests right above the bottom
			// safe area.
			await expect(rail).toBeVisible();
			const railBox = await settledBox(rail);
			const composerBox = await page.locator(".omp-composer-box").boundingBox();
			if (!composerBox) throw new Error("no composer");
			expect(railBox.height).toBeCloseTo(36, 0);
			expect(railBox.y).toBeGreaterThanOrEqual(composerBox.y);
			expect(railBox.y + railBox.height).toBeLessThanOrEqual(composerBox.y + composerBox.height);
			await expect(rail.locator('[data-rail-part="todos"]')).toContainText("1/3");
			await expect(page.locator('[data-dock-card="todo"]:visible')).toHaveCount(0);
			await expect(page.locator("[data-workspace-island]:visible")).toHaveCount(0);
			const viewport = page.viewportSize();
			expect((viewport?.height ?? 0) - (composerBox.y + composerBox.height)).toBeLessThan(24);
			// A phone's rail is one tap target with one way in (#121): no chevron of its own opens a second card over the
			// line. It pulls up the one bottom sheet: the usage meters, the board's zones the Work view does not list (each
			// one line until tapped) and the Work view, every control 40 px.
			if (device.shell === "phone") {
				await expect(chip).toHaveCount(0);
				const opener = page.locator("[data-rail-open-sheet]");
				await expect(opener).toHaveAttribute("aria-expanded", "false");
				await opener.click();
				const sheet = page.locator('[data-sheet-kind="work-rail"]');
				await expect(sheet).toBeVisible();
				await expect(page.locator("[data-work-strip-panel]")).toHaveCount(0);
				await expect(sheet.locator("[data-work-summary-panel], [data-inspector-bot]").first()).toBeVisible();
				// Each fact once: the todos are the Work view's list, never a zone of the board beside it.
				await expect(sheet.locator('[data-panel-section="todos"]')).toContainText("1/3");
				await expect(sheet.locator('[data-work-sheet-board] [data-board-section="plan"]')).toHaveCount(0);
				await expect(sheet.locator('[data-work-sheet-board] [data-board-section="current"]')).toHaveCount(0);
				// The meters lead the sheet, over everything else in it.
				const order = await sheet.evaluate(element => {
					const top = (selector: string) => element.querySelector(selector)?.getBoundingClientRect().top ?? null;
					return { meters: top("[data-work-sheet-meters]"), view: top("[data-work-summary-panel]") };
				});
				if (order.meters !== null && order.view !== null) expect(order.meters).toBeLessThan(order.view);
				// A list row's own button is no box to measure: its hit area is the whole row (`data-row-hit`), so the row is.
				const small = await sheet.evaluate(element =>
					[...element.querySelectorAll("button")]
						.filter(button => button.getClientRects().length > 0)
						.map(
							button => (button.hasAttribute("data-row-hit") ? button.closest(".omp-list-row") : null) ?? button,
						)
						// A 40 px box at a fractional offset reads 39.99998: float rounding, no smaller target.
						.filter(target => target.getBoundingClientRect().height < 39.99)
						.map(target => `${target.getBoundingClientRect().height} px: ${target.outerHTML.slice(0, 200)}`),
				);
				expect(small).toEqual([]);
				// A standalone icon keeps its full reach, even when a compact title bar bounds nearby groups.
				const close = await hitSizes(sheet.locator("[data-dialog-close]"));
				expect(close).toHaveLength(1);
				expect(close[0]?.hit).toEqual({ width: 44, height: 44 });
				await page.goBack();
				await expect(sheet).toHaveCount(0);
				await expect(opener).toHaveAttribute("aria-expanded", "false");
				await page.context().close();
				return;
			}
			// The chevron expands the board above the composer: no sheet, no scrim, and nothing beside the columns moves.
			const panel = page.locator("[data-work-strip-panel]");
			await expect(panel).toHaveCount(0);
			const columns = async () => ({
				row: (await page.locator("[data-transcript-kind]").first().boundingBox())?.width ?? 0,
				composer: (await page.locator(".omp-composer-box").boundingBox())?.width ?? 0,
			});
			const closedColumns = await columns();
			await chip.click();
			await expect(chip).toHaveAttribute("aria-expanded", "true");
			await expect(panel).toBeVisible();
			// Current work's line (a lazy chunk) lands last and moves nothing above it once in: tap the plan's line then.
			await expect(panel.locator("[data-board-section='current']")).toBeVisible();
			await settledBox(panel);
			await panel.locator('[data-board-summary="plan"]').click();
			await expect(panel.locator("[data-board-section='plan'] .omp-work-board-fold")).toHaveAttribute(
				"aria-expanded",
				"true",
			);
			await expect(panel.locator("[data-todo-status]").first()).toBeVisible();
			await expect(panel.locator('[data-board-summary="current"]')).toHaveCount(1);
			// The plan's bar opens across its header's width: it once fell into a grid's first `auto` column and shrank to
			// its 24 px floor.
			const plan = await panel.locator("[data-board-section='plan'] .omp-work-board-title").evaluate(head => ({
				head: head.getBoundingClientRect().width,
				bar: head.querySelector("[data-progress-segments]")?.getBoundingClientRect().width ?? 0,
			}));
			expect(plan.bar).toBeGreaterThan(plan.head * 0.5);
			await expect(page.locator("[data-sheet-placement]")).toHaveCount(0);
			const panelBox = await settledBox(panel);
			const openColumns = await columns();
			expect(Math.abs(openColumns.row - closedColumns.row)).toBeLessThanOrEqual(2);
			expect(Math.abs(openColumns.composer - closedColumns.composer)).toBeLessThanOrEqual(2);
			// Above the composer, never over it: the composer's field still takes its taps.
			expect(panelBox.y + panelBox.height).toBeLessThanOrEqual(composerBox.y + 1);
			expect(panelBox.height).toBeLessThanOrEqual((viewport?.height ?? 0) * 0.5 + 1);
			const field = await page.evaluate(
				y => {
					const hit = document.elementFromPoint(window.innerWidth / 2, y);
					return !!hit?.closest(".omp-composer-box") && !hit?.closest("[data-work-strip-panel]");
				},
				composerBox.y + composerBox.height - 12,
			);
			expect(field).toBe(true);
			// The chevron again collapses it; a tap outside (the composer's field) too; and the back gesture.
			await chip.click();
			await expect(panel).toHaveCount(0);
			await expect(chip).toHaveAttribute("aria-expanded", "false");
			await chip.click();
			await expect(panel).toBeVisible();
			await page.locator(".omp-composer-box textarea").first().click();
			await expect(panel).toHaveCount(0);
			await chip.click();
			await expect(panel).toBeVisible();
			await page.goBack();
			await expect(panel).toHaveCount(0);
			await page.context().close();
		});

		test("dialogs are bottom sheets on a phone and centered elsewhere", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			if (drawerMode) await menuButton(page).click();
			await page.locator("[data-command-center-entry]").click();
			const dialog = page.locator('[role="dialog"]').first();
			await expect(dialog).toBeVisible();
			const box = await settledBox(dialog);
			const viewport = page.viewportSize();
			if (!box || !viewport) throw new Error("no geometry");
			if (device.shell === "phone") {
				await expect(dialog).toHaveAttribute("data-presentation", "sheet");
				expect(box.width).toBe(viewport.width);
				// The sheet slides up from below the screen. Two equal boxes 60 ms apart can be its held first frame
				// (nightly 7 Nov 2026: bottom edge 1306 for 659), so wait for it to arrive.
				await expect
					.poll(async () => {
						const current = await dialog.boundingBox();
						return current ? Math.round(current.y + current.height) : null;
					})
					.toBe(viewport.height);
				await expect(dialog.locator("[data-sheet-handle]")).toBeVisible();
			} else {
				await expect(dialog).not.toHaveAttribute("data-presentation", "sheet");
				expect(box.width).toBeLessThan(viewport.width);
				expect(box.y + box.height).toBeLessThan(viewport.height);
			}
			// Back closes the dialog on the web shell.
			await page.goBack();
			await expect(page.locator('[role="dialog"]')).toHaveCount(0);
			await page.context().close();
		});

		test("a session row's rename and delete collapse into one ⋯ button that opens the action sheet", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			if (drawerMode) await menuButton(page).click();
			const sidebar = page.locator(".omp-session-sidebar");
			const current = sidebar.locator('[data-session-path][data-active="true"]').first();
			await expect(current).toBeVisible();
			// The open row would otherwise show rename and delete for good (touch has no hover to hide them).
			await expect(current.locator("[data-sidebar-row-menu]")).toHaveCount(1);
			await expect(
				sidebar.locator(
					'button[aria-label="Rename session"], button[aria-label="Delete session"], button[aria-label="Close session"]',
				),
			).toHaveCount(0);
			// Every row carries one (a finger has no hover): this computer's indexed rows and a paired host's rows alike.
			// A small glyph with a 44 px hit area that leaves the title its width.
			const menus = sidebar.locator("[data-sidebar-row-menu]");
			expect(await menus.count()).toBe(
				(await sidebar.locator("[data-session-path]:not([data-session-path^='tab:'])").count()) +
					(await sidebar.locator("[data-device-session]").count()),
			);
			for (const { visual, hit } of await hitSizes(menus)) {
				// A row's ⋯ sits on its second line: a 44 px wide slot whose hit area reaches past the line's height.
				expect(hit.width).toBeGreaterThanOrEqual(43.5);
				expect(hit.height).toBeGreaterThanOrEqual(35.5);
				expect(Math.max(visual.width, visual.height)).toBeLessThanOrEqual(44);
			}
			await capture(page, "row-menu", `${engine.name}-${device.name.replace(/ /g, "-")}-light-en`);
			await current.locator("[data-sidebar-row-menu]").click();
			const menu = page.locator("[data-action-sheet] [role='menu']");
			await expect(menu).toBeVisible({ timeout: 3000 });
			await expect(menu.getByRole("menuitem", { name: "Rename session" })).toBeVisible();
			await page.keyboard.press("Escape");
			await expect(page.locator("[data-action-sheet]")).toHaveCount(0);
			await page.context().close();
		});

		test("a long press opens an action sheet, and a long press on a button shows its tooltip without a click", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			if (drawerMode) await menuButton(page).click();
			const row = page.locator(".omp-session-sidebar").getByText("Add dark mode to the settings").first();
			await touchDown(row);
			await expect(page.locator("[data-action-sheet] [role='menu']")).toBeVisible({ timeout: 3000 });
			await touchUp(row);
			await page.keyboard.press("Escape");
			await expect(page.locator("[data-action-sheet]")).toHaveCount(0);
			if (drawerMode) await page.goBack().catch(() => {});

			if (drawerMode) await expect(drawer(page)).toHaveCount(0);
			const button = panelButton(page);
			await touchDown(button);
			await expect(page.getByRole("tooltip").filter({ hasText: /Side panel|사이드 패널/ })).toBeVisible({
				timeout: 3000,
			});
			await touchUp(button);
			// The click that ends the long press is swallowed: the panel stays shut.
			await button.dispatchEvent("click");
			await page.waitForTimeout(400);
			await expect(
				page.locator('[data-sheet-placement="full"], [data-sheet-placement="right"], aside[data-docked]'),
			).toHaveCount(0);
			await page.context().close();
		});

		test("queued messages appear above the phone input with 44 px rows, independent tap targets and a compact paused row", async () => {
			const page = await openHarness(browser, device.name, { theme: "light", lang: "en" });
			// Measure the input box before the inline queue appears.
			await seedQueue(page, { steering: [], followUp: [] });
			const idle = await composerGeometry(page);
			await seedQueue(page, { steering: ["s1", "s2"], followUp: ["f1", "f2", "f3"] });
			const header = page.locator("[data-queue-toggle]");
			await expect(header).toBeVisible();
			// The count and rows are visible on both form factors.
			await expect(header).toContainText(/5 queued/);
			await expect(page.locator("[data-queue-row]")).toHaveCount(5);
			expect((await composerGeometry(page)).box).toBe(idle.box);
			await seedQueue(page, {
				steering: ["s1", "s2"],
				followUp: ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8"],
			});
			await expect(header).toContainText(/10 queued/);
			expect((await composerGeometry(page)).box).toBe(idle.box);

			const list = page.locator("[data-queue-list]");
			await expect(list).toBeVisible();
			const box = await settledBox(list);
			const viewport = page.viewportSize();
			expect(box.x).toBeGreaterThanOrEqual(0);
			expect(box.x + box.width).toBeLessThanOrEqual(viewport?.width ?? 0);
			// The queue scrolls independently above the input.
			expect((await composerGeometry(page)).box).toBe(idle.box);
			await expect(list.locator("[data-lane-head]")).toHaveCount(0);
			await expect(list.locator("[data-queue-policy]")).toHaveCount(0);

			// Rows are named by their text and never narrower than a finger's row.
			const row = list.locator("[data-queue-row]").first();
			await expect(row.getByRole("button", { name: /^Edit: Also cover the 429 case/ })).toBeVisible();
			for (const { visual } of await hitSizes(list.locator("[data-queue-row]"))) {
				expect(visual.height).toBeGreaterThanOrEqual(44 - 0.5);
			}
			// No row action steals a neighbour's tap, and each keeps a bounded reach.
			const actions = list.locator("[data-queue-row] button:not([data-queue-row-text])");
			for (const probe of await tapProbe(actions)) expect(probe, probe.label).toMatchObject({ stolen: 0 });
			for (const { hit, label } of await hitSizes(actions)) {
				expect(hit.width, label).toBeGreaterThanOrEqual(28);
				expect(hit.height, label).toBeGreaterThanOrEqual(28);
			}
			await capture(page, "queue-list", `${engine.name}-${device.name.replace(/ /g, "-")}-light-en`);
			await header.click();
			await expect(list).toHaveCount(0);

			// Stop with a queue: the held messages are chips in ONE row of 36 px on every shell, and nothing overflows.
			await seedQueue(page, { steering: [], followUp: [], running: false });
			await seedPaused(page, [
				{ id: "s1", lane: "steering" },
				{ id: "f1", lane: "followUp" },
				{ id: "f2", lane: "followUp" },
			]);
			const paused = page.locator("[data-restored-queue]");
			await expect(paused).toBeVisible();
			expect(Math.round((await paused.boundingBox())?.height ?? 0)).toBe(36);
			expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
			await expect(paused.getByRole("button", { name: "Resume" })).toBeVisible();
			await expect(paused.getByRole("button", { name: "Discard all restored messages" })).toBeVisible();
			const pausedControls = paused.locator("button");
			for (const probe of await tapProbe(pausedControls)) expect(probe, probe.label).toMatchObject({ stolen: 0 });
			await capture(page, "queue-paused", `${engine.name}-${device.name.replace(/ /g, "-")}-light-en`);
			await page.context().close();
		});

		// Bottom-anchored UI sits above the system UI: a gesture bar / home indicator (portrait) and the notch
		// and gesture insets on the sides (landscape), with the keyboard closed and open. The insets are emulated
		// (CDP `Emulation.setSafeAreaInsetsOverride`, else the `--safe-*` tokens), and the page is resized the way
		// a retracting browser toolbar resizes the dynamic viewport.
		for (const theme of ["light", "dark"] as const) {
			for (const landscape of device.shell === "phone" ? [false, true] : []) {
				test(`the composer clears the system insets: ${theme}, ${landscape ? "landscape" : "portrait"}`, async () => {
					const page = await openHarness(browser, device.name, { theme, lang: "en" }, { landscape });
					const insets: Insets = landscape
						? { top: 0, right: 47, bottom: 21, left: 47 }
						: { top: 47, right: 0, bottom: 34, left: 0 };
					await emulateInsets(page, engine.name, insets);
					const shell = page.locator(".omp-composer-region .omp-composer-shell").first();
					await expect(shell).toBeVisible();
					const tag = `${engine.name}-${device.name.replace(/ /g, "-")}-${theme}-${landscape ? "landscape" : "portrait"}`;

					const measure = () =>
						page.evaluate(() => {
							const box = document
								.querySelector(".omp-composer-region .omp-composer-shell")
								?.getBoundingClientRect();
							const root = document.querySelector(".omp-app-root")?.getBoundingClientRect();
							const body = document.body.getBoundingClientRect();
							return {
								width: window.innerWidth,
								height: window.innerHeight,
								shell: box && { left: box.left, right: box.right, bottom: box.bottom },
								root: root && { width: root.width, height: root.height },
								body: { width: body.width, height: body.height },
							};
						});

					// Keyboard closed: the app fills the body (never the large viewport), the composer ends above the inset.
					let seen = await measure();
					expect(seen.root?.height).toBeCloseTo(seen.body.height, 0);
					expect(seen.root?.width).toBeCloseTo(seen.body.width - insets.left - insets.right, 0);
					expect(seen.shell?.bottom ?? Number.POSITIVE_INFINITY).toBeLessThanOrEqual(seen.height - insets.bottom);
					expect(seen.shell?.left ?? 0).toBeGreaterThanOrEqual(insets.left);
					expect(seen.shell?.right ?? Number.POSITIVE_INFINITY).toBeLessThanOrEqual(seen.width - insets.right);
					await capture(page, "safe-area", tag);

					// A dynamic viewport: the browser toolbar returns and the window gets shorter; the composer follows it.
					const full = page.viewportSize();
					if (!full) throw new Error("no viewport");
					await page.setViewportSize({ width: full.width, height: full.height - 56 });
					await expect.poll(async () => (await measure()).height).toBe(full.height - 56);
					seen = await measure();
					expect(seen.root?.height).toBeCloseTo(seen.body.height, 0);
					expect(seen.shell?.bottom ?? Number.POSITIVE_INFINITY).toBeLessThanOrEqual(seen.height - insets.bottom);
					await page.setViewportSize(full);
					// The resize events (window and visualViewport) that follow run keyboard-inset.ts's update, which writes
					// `--kb-inset: 0` and clears `data-kb`; a keyboard faked before they ran was erased by them (the flake).
					await expect.poll(() => page.evaluate(() => window.innerHeight)).toBe(full.height);
					await page.evaluate(
						() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))),
					);

					// Keyboard open (what lib/keyboard-inset.ts writes): the composer rides on top of the keyboard.
					const keyboard = landscape ? 120 : 300;
					await page.evaluate(px => {
						document.documentElement.style.setProperty("--kb-inset", `${px}px`);
						document.documentElement.dataset.kb = "open";
					}, keyboard);
					await expect
						.poll(async () => Math.round((await measure()).root?.height ?? 0))
						.toBe(full.height - keyboard);
					seen = await measure();
					expect(seen.root?.height).toBeCloseTo(full.height - keyboard, 0);
					expect(seen.shell?.bottom ?? Number.POSITIVE_INFINITY).toBeLessThanOrEqual(seen.height - keyboard);
					await capture(page, "safe-area-keyboard", tag);
					await page.context().close();
				});
			}
		}

		// Registered only with MOMO_MOBILE_SHELL=<dir>: a capture asserts nothing the tests above do not.
		for (const theme of captures ? (["light", "dark"] as const) : []) {
			for (const lang of ["en", "ko"] as const) {
				test(`captures: ${theme} ${lang}`, async () => {
					const page = await openHarness(browser, device.name, { theme, lang });
					const tag = `${engine.name}-${device.name.replace(/ /g, "-")}-${theme}-${lang}`;
					await capture(page, "session", tag);
					if (drawerMode) {
						await menuButton(page).click();
						await capture(page, "drawer", tag);
						await page.goBack();
						await expect(drawer(page)).toHaveCount(0);
					}
					// The board: over the rail's chevron, or on a phone in the rail's one work sheet (#121).
					const board = page.locator('[data-work-strip-panel], [data-sheet-kind="work-rail"]');
					await page.locator('[data-work-chip=""], [data-rail-open-sheet]').first().click();
					await expect(board).toBeVisible();
					await capture(page, "board", tag);
					await page.goBack();
					await expect(board).toHaveCount(0);
					await panelButton(page).click();
					await capture(page, "panel", tag);
					await page.context().close();
				});
			}
		}
	});
}
