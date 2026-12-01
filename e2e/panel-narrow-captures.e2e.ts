/**
 * Opt-in captures of the side panel as the window narrows (`OMP_GUI_PANEL_NARROW_SHOTS=<dir>`, optional
 * `OMP_GUI_PANEL_NARROW_LABEL=<prefix>`), on the dev harness (`vite.harness.config.ts`) painted as a macOS window
 * (`?platform=darwin`), headless: one session and a two-pane split, each at 1440, 1000, 999 and 800 px (the window's
 * floor), with the panel open on Changes. Writes `<label>-<single|split>-<width>.png`. Behaviour is covered by the
 * `PanelContainer` and `side-widths` cases.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.OMP_GUI_PANEL_NARROW_SHOTS;
const LABEL = process.env.OMP_GUI_PANEL_NARROW_LABEL ?? "after";
const WIDTHS = [1440, 1000, 999, 800] as const;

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

	for (const layout of ["single", "split"] as const)
		for (const width of WIDTHS)
			test(`side panel ${layout} at ${width}`, async () => {
				test.setTimeout(120_000);
				if (!browser) throw new Error("no browser");
				const context = await browser.newContext({ viewport: { width, height: 800 } });
				try {
					const page = await context.newPage();
					await page.goto(`${origin}/harness.html?platform=darwin&theme=light&lang=en`);
					await expect(page.locator("[data-titlebar-session-name]").first()).toBeVisible({ timeout: 30_000 });
					await page.waitForFunction(() => window.__stores?.ui !== undefined, undefined, { timeout: 45_000 });
					if (layout === "split") {
						await page.evaluate(async () => {
							const tabs = window.__stores?.tabs?.getState() as unknown as {
								activeTabId: string | null;
								tabs: { id: string }[];
								splitTab: (id: string, placement: "right", target?: string) => Promise<void>;
							};
							// The harness window holds several sessions: the next one joins the shown one on its right.
							const other = tabs.tabs.find(tab => tab.id !== tabs.activeTabId);
							if (tabs.activeTabId && other) await tabs.splitTab(other.id, "right", tabs.activeTabId);
						});
						// The split is made; a window too narrow for two 320 px panes shows one and the switcher.
						await page.waitForFunction(
							() => {
								const tabs = window.__stores?.tabs?.getState() as unknown as { split: unknown } | undefined;
								return tabs !== undefined && tabs.split !== null;
							},
							undefined,
							{ timeout: 15_000 },
						);
					}
					await page.evaluate(() => {
						const ui = window.__stores?.ui?.getState() as unknown as
							| { setPanelTab: (tab: string) => void }
							| undefined;
						ui?.setPanelTab("diff");
					});
					await page.waitForTimeout(900);
					await fs.mkdir(SHOTS, { recursive: true });
					await page.screenshot({ path: path.join(SHOTS, `${LABEL}-${layout}-${width}.png`) });
					// What the picture shows, measured: how the panel is drawn and what it leaves the sessions.
					const measured = await page.evaluate(() => {
						const box = (element: Element | null) => {
							const rect = element?.getBoundingClientRect();
							return rect ? { left: Math.round(rect.left), width: Math.round(rect.width) } : null;
						};
						const aside = document.querySelector("aside.omp-inspector");
						return {
							panel: aside
								? (aside as HTMLElement).dataset.docked
								: document.querySelector('[data-sheet-kind="panel"]')
									? "sheet"
									: null,
							panelBox: box(aside ?? document.querySelector('[data-sheet-kind="panel"]')),
							main: box(document.querySelector("main.omp-workspace-main")),
							panes: [...document.querySelectorAll(".omp-session-pane")].map(box),
						};
					});
					await fs.writeFile(
						path.join(SHOTS, `${LABEL}-${layout}-${width}.json`),
						`${JSON.stringify(measured)}\n`,
					);
				} finally {
					await context.close();
				}
			});
}
