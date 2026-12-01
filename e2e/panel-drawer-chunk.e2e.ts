/**
 * A drawer page whose session list's chunk is late (a later visit the service worker controls renders without it,
 * sidebar-chunk.ts), on the dev harness (`vite.harness.config.ts`) as the web client, headless: the side panel opened
 * before the chunk is here follows the window as it narrows, and the chunk landing under it keeps the same column and
 * its focus (PanelContainer `DockSlot`); a saved split shown before the chunk waits for its divider as one pane, and
 * the divider it then draws is the real one (`useSinglePane`); for a page widened out of the drawer before it,
 * the rail's 40 px are held until the chunk lands, so the sessions never move over for it (AppShell).
 */
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, type Route, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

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

async function ready(page: Page): Promise<void> {
	await expect(page.locator("[data-titlebar-session-name]").first()).toBeVisible({ timeout: 30_000 });
	await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
}

/**
 * A drawer page (`width`, a mouse) a worker controls, its session list's module held until `release()`. With
 * `widePanel`, the person first widened the panel to its widest (840) on a wide page of the same browser.
 */
async function openHeld(width: number, widePanel = false): Promise<{ page: Page; release: () => Promise<void> }> {
	if (!browser) throw new Error("no browser");
	const context = await browser.newContext({ viewport: { width, height: 800 } });
	if (widePanel) {
		const wide = await context.newPage();
		await wide.setViewportSize({ width: 1600, height: 800 });
		await wide.goto(`${origin}/harness.html?theme=light&lang=en&host=1`);
		await ready(wide);
		await wide.evaluate(() => {
			const ui = window.__stores?.ui?.getState() as unknown as { setPanelTab: (tab: string) => void };
			ui.setPanelTab("diff");
		});
		const divider = wide.locator('aside.omp-inspector [role="separator"]');
		await divider.focus();
		await divider.press("End");
		await expect(wide.locator("aside.omp-inspector")).toHaveAttribute("style", /width: 840px/);
		// The width is remembered for the next page's first frame (a 2 s write).
		await wide.waitForTimeout(2_600);
		await wide.close();
	}
	// A later visit: a service worker controls the page, so its first render does not wait for the list.
	await context.addInitScript(() => {
		if (navigator.serviceWorker)
			Object.defineProperty(navigator.serviceWorker, "controller", { configurable: true, get: () => ({}) });
	});
	const page = await context.newPage();
	const held: Route[] = [];
	let released = false;
	await page.route(/\/layout\/sidebar\/Sidebar\.tsx/, route => {
		if (released) return route.continue();
		held.push(route);
	});
	await page.goto(`${origin}/harness.html?theme=light&lang=en&host=1`);
	await ready(page);
	return {
		page,
		release: async () => {
			released = true;
			for (const route of held.splice(0)) await route.continue();
		},
	};
}

const widths = (page: Page) =>
	page.evaluate(() => ({
		panel: Math.round(document.querySelector("aside.omp-inspector")?.getBoundingClientRect().width ?? 0),
		main: Math.round(document.querySelector("main.omp-workspace-main")?.getBoundingClientRect().width ?? 0),
	}));

test("a panel opened before the list's chunk follows the window and keeps its column and focus when it lands", async () => {
	const { page, release } = await openHeld(750, true);
	try {
		await page.evaluate(() => {
			const ui = window.__stores?.ui?.getState() as unknown as { setPanelTab: (tab: string) => void };
			ui.setPanelTab("diff");
		});
		const column = page.locator("aside.omp-inspector[data-dock-pending]");
		await expect(column).toBeVisible();
		// Its 840 fitted beside the session's 320 at 750 (430), then at 660 (340): the session keeps its 320 as the
		// window narrows, with the chunk still on its way (the review's 660 px case: 430 and a 230 px chat before).
		expect(await widths(page)).toEqual({ panel: 430, main: 320 });
		await page.setViewportSize({ width: 660, height: 800 });
		await expect.poll(() => widths(page)).toEqual({ panel: 340, main: 320 });
		// The focus on its close, then the chunk lands: the same column and button, the focus still there.
		await page.evaluate(() => {
			const close = document.querySelector<HTMLElement>("aside.omp-inspector [data-panel-close]");
			close?.setAttribute("data-before-chunk", "");
			close?.focus();
		});
		await release();
		await expect(page.locator("aside.omp-inspector[data-dock-pending]")).toHaveCount(0, { timeout: 30_000 });
		expect(
			await page.evaluate(() => document.activeElement?.matches("[data-panel-close][data-before-chunk]") ?? false),
		).toBe(true);
	} finally {
		await page.context().close();
	}
});

test("a saved split waits for its divider as one pane, and the divider it then draws drags", async () => {
	const { page, release } = await openHeld(750);
	try {
		await page.evaluate(async () => {
			const tabs = window.__stores?.tabs?.getState() as unknown as {
				activeTabId: string | null;
				tabs: { id: string }[];
				splitTab: (id: string, placement: "right", target?: string) => Promise<void>;
			};
			const other = tabs.tabs.find(tab => tab.id !== tabs.activeTabId);
			if (tabs.activeTabId && other) await tabs.splitTab(other.id, "right", tabs.activeTabId);
		});
		// Widened to a landscape tablet before the chunk is here: one pane and the switcher, no divider to press.
		await page.setViewportSize({ width: 1400, height: 800 });
		await page.waitForTimeout(400);
		await expect(page.locator(".omp-split-divider")).toHaveCount(0);
		await expect(page.locator(".omp-session-pane")).toHaveCount(1);
		await release();
		const divider = page.locator(".omp-split-divider");
		await expect(divider).toHaveCount(1, { timeout: 30_000 });
		const panes = () =>
			page
				.locator(".omp-session-pane")
				.evaluateAll(els => els.map(e => Math.round(e.getBoundingClientRect().width)));
		const before = await panes();
		const box = await divider.boundingBox();
		if (!box) throw new Error("no divider");
		await page.mouse.move(box.x + 2, box.y + 200);
		await page.mouse.down();
		await page.mouse.move(box.x + 82, box.y + 200, { steps: 6 });
		await page.mouse.up();
		const after = await panes();
		expect(after[0] ?? 0).toBeGreaterThan((before[0] ?? 0) + 60);
	} finally {
		await page.context().close();
	}
});

test("a page widened out of the drawer before the list's chunk holds the rail's 40 px for it", async () => {
	const { page, release } = await openHeld(750);
	try {
		const measure = () =>
			page.evaluate(() => ({
				rail: Math.round(document.querySelector(".omp-app-rail")?.getBoundingClientRect().width ?? 0),
				real: document.querySelector("[data-app-rail]") !== null,
				main: Math.round(document.querySelector("main.omp-workspace-main")?.getBoundingClientRect().left ?? -1),
				list: Math.round(document.querySelector("aside.omp-session-sidebar")?.getBoundingClientRect().width ?? 0),
			}));
		await page.setViewportSize({ width: 1400, height: 800 });
		await expect.poll(measure).toEqual({ rail: 40, real: false, main: 40, list: 0 });
		await release();
		await expect(page.locator("[data-app-rail]")).toBeVisible({ timeout: 30_000 });
		// The real rail took the held room (the review saw the sessions go 1400 → 1360 there); the list, docked as the
		// person left it, comes beside it with its chunk.
		const docked = await measure();
		expect([docked.rail, docked.real]).toEqual([40, true]);
		expect(docked.main).toBe(40 + docked.list);
	} finally {
		await page.context().close();
	}
});

test("a panel opened before the list's chunk leaves the session its 320 px beside the held rail when the page widens out of the drawer", async () => {
	const { page, release } = await openHeld(750, true);
	try {
		await page.evaluate(() => {
			const ui = window.__stores?.ui?.getState() as unknown as { setPanelTab: (tab: string) => void };
			ui.setPanelTab("diff");
		});
		await expect(page.locator("aside.omp-inspector[data-dock-pending]")).toBeVisible();
		const held = () =>
			page.evaluate(() => ({
				rail: Math.round(
					document.querySelector(".omp-app-rail[data-rail-pending]")?.getBoundingClientRect().width ?? 0,
				),
				panel: Math.round(document.querySelector("aside.omp-inspector")?.getBoundingClientRect().width ?? 0),
				main: Math.round(document.querySelector("main.omp-workspace-main")?.getBoundingClientRect().width ?? 0),
			}));
		// Out of the drawer the rail's 40 px are held left of the sessions: the panel's 840 fits beside them and the
		// session's 320 (the review saw 480, 514 and 680 at 800, 834 and 1000, the chat at 280 each time).
		for (const width of [800, 834, 1000]) {
			await page.setViewportSize({ width, height: 800 });
			await expect.poll(held).toEqual({ rail: 40, panel: width - 40 - 320, main: 320 });
		}
		await release();
		await expect(page.locator("aside.omp-inspector[data-dock-pending]")).toHaveCount(0, { timeout: 30_000 });
		expect((await held()).main).toBeGreaterThanOrEqual(320);
	} finally {
		await page.context().close();
	}
});
