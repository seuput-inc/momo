/**
 * Opt-in captures of unit 5 on the dev harness (`vite.harness.config.ts`): the notebook in Edit after Run all (a value
 * and an HTML table in its sandboxed frame). `OMP_GUI_NOTEBOOK_SHOTS=<dir>` writes `notebook-<theme>-<lang>.png` at
 * 1280×800; `OMP_GUI_NOTEBOOK_BEFORE=1` takes the same view on a checkout without it. Behaviour is covered by the unit
 * tests `panels-sidebar.md` names.
 */
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.OMP_GUI_NOTEBOOK_SHOTS;
const BEFORE = process.env.OMP_GUI_NOTEBOOK_BEFORE === "1";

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
	en: { search: "Search files", edit: "Edit", runAll: "Run all" },
	ko: { search: "파일 검색", edit: "편집", runAll: "모두 실행" },
} as const;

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
			test(`notebook ${theme} ${lang}`, async () => {
				test.setTimeout(120_000);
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
					const text = TEXT[lang];

					await panel(page, "files");
					await page.getByLabel(text.search, { exact: true }).first().fill("analysis");
					await page
						.getByRole("treeitem", { name: /analysis\.ipynb/ })
						.first()
						.click();
					await expect(page.locator("[data-file-viewer-head]").first()).toBeVisible();
					const edit = page.getByRole("button", { name: text.edit, exact: true });
					if (!BEFORE) {
						await edit.click();
						await expect(page.locator("[data-notebook-editor]")).toBeVisible();
						await page.getByRole("button", { name: text.runAll }).click();
						await expect(page.locator('[data-cell-output="html"]')).toBeVisible({ timeout: 15_000 });
					} else await expect(edit).toHaveCount(0);
					await page.screenshot({ path: path.join(SHOTS, `notebook-${theme}-${lang}.png`) });
				} finally {
					await context.close();
				}
			});
}
