/**
 * Opt-in captures of unit 12 on the dev harness (`vite.harness.config.ts`): Settings › Appearance › Terminal (its
 * sample screen, a Ghostty import's preview and result), Settings › Keyboard's file actions, and a terminal split
 * right and then down. `OMP_GUI_TERMINAL_SHOTS=<dir>` writes `<view>-<theme>-<lang>.png` at 1280×800;
 * `OMP_GUI_TERMINAL_BEFORE=1` takes the same views on a checkout without them. Behaviour is covered by the unit tests
 * `settings-layout-look.md` and `panels-sidebar.md` name.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.OMP_GUI_TERMINAL_SHOTS;
const BEFORE = process.env.OMP_GUI_TERMINAL_BEFORE === "1";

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

const TEXT = {
	en: { import: "Import", fromGhostty: "From Ghostty", splitRight: "Split right", splitDown: "Split down" },
	ko: {
		import: "가져오기",
		fromGhostty: "Ghostty 설정에서",
		splitRight: "오른쪽으로 나누기",
		splitDown: "아래로 나누기",
	},
} as const;

async function openSettings(page: Page, section: string): Promise<void> {
	await page.evaluate(target => {
		const ui = window.__stores?.ui?.getState();
		if (ui && typeof ui === "object" && "openSettings" in ui && typeof ui.openSettings === "function")
			ui.openSettings(target);
	}, section);
}

async function closeSettings(page: Page): Promise<void> {
	await page.evaluate(() => {
		const ui = window.__stores?.ui?.getState();
		if (ui && typeof ui === "object" && "closeDestination" in ui && typeof ui.closeDestination === "function")
			ui.closeDestination();
	});
}

async function panel(page: Page, tab: string): Promise<void> {
	await page.evaluate(view => {
		const ui = window.__stores?.ui as unknown as
			| { getState: () => { setPanelTab: (tab: string) => void } }
			| undefined;
		ui?.getState().setPanelTab(view);
	}, tab);
}

if (SHOTS) {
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

	for (const theme of ["light", "dark"] as const)
		for (const lang of ["en", "ko"] as const)
			test(`terminal settings ${theme} ${lang}`, async () => {
				test.setTimeout(180_000);
				if (!browser) throw new Error("no browser");
				const context = await browser.newContext({
					viewport: { width: 1280, height: 800 },
					reducedMotion: "reduce",
				});
				try {
					const page = await context.newPage();
					await page.goto(`${origin}/harness.html?theme=${theme}&lang=${lang}`);
					await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 30_000 });
					await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
					await fs.mkdir(SHOTS, { recursive: true });
					const file = (view: string) => path.join(SHOTS, `${view}-${theme}-${lang}.png`);
					const text = TEXT[lang];

					// The terminal section's sample screen, a Ghostty import's preview, and the colors it gave.
					await openSettings(page, "appearance");
					const colors = page.locator("#setting-gui-terminalColors");
					if (!BEFORE) {
						await colors.scrollIntoViewIfNeeded();
						await expect(colors.locator("[data-terminal-preview]")).toBeVisible();
						await page.screenshot({ path: file("terminal-settings") });
						await colors.getByRole("button", { name: text.import }).click();
						await page.getByRole("menuitem", { name: text.fromGhostty }).click();
						await expect(page.locator("[data-terminal-import-preview]")).toBeVisible();
						await page.screenshot({ path: file("terminal-import-preview") });
						await page.getByRole("dialog").getByRole("button", { name: text.import, exact: true }).click();
						await expect(page.getByRole("dialog")).toHaveCount(0);
						await colors.scrollIntoViewIfNeeded();
						await page.screenshot({ path: file("terminal-colors") });
					} else await page.screenshot({ path: file("terminal-settings") });
					await openSettings(page, "keyboard");
					await expect(page.locator("[data-hotkeys-toolbar], [data-hotkey-keys]").first()).toBeVisible();
					await page.screenshot({ path: file("keyboard-file") });
					await closeSettings(page);

					// A terminal split right, then that pane split down.
					await panel(page, "terminal");
					const tabs = page.locator("[data-terminal-tab]");
					await expect(tabs.first()).toBeVisible({ timeout: 15_000 });
					await tabs.first().click({ button: "right" });
					await page.getByRole("menuitem", { name: text.splitRight }).click();
					await expect(tabs).toHaveCount(2, { timeout: 15_000 });
					await tabs.nth(1).click({ button: "right" });
					const down = page.getByRole("menuitem", { name: text.splitDown });
					if (BEFORE && (await down.count()) === 0) await page.keyboard.press("Escape");
					else await down.click();
					await page.waitForTimeout(500);
					await page.screenshot({ path: file("terminal-split") });
				} finally {
					await context.close();
				}
			});
}
