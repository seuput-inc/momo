/**
 * The work rail's helpers (`work-rail.ts`) on the dev harness (the renderer in a browser over a fixture transport,
 * `vite.harness.config.ts`): `closeSidePanel` right after the window narrowed, when the panel still shows for a moment
 * and then closes by itself, so its close button can be gone before the click reaches it.
 */
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { freePort } from "./fixture/test-ports";
import { closeSidePanel, dockedPanel, openSidePanel } from "./work-rail";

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

test("closing the side panel holds while a narrowed window closes it by itself, and closes one that stays", async ({
	page,
}) => {
	await page.setViewportSize({ width: 1280, height: 900 });
	await page.goto(`${origin}/harness.html?theme=light&lang=en`);
	await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 30_000 });
	await openSidePanel(page);
	await closeSidePanel(page);
	await expect(dockedPanel(page)).toHaveCount(0);

	await openSidePanel(page);
	await page.setViewportSize({ width: 1000, height: 900 });
	await closeSidePanel(page);
	await expect(dockedPanel(page)).toHaveCount(0);
});
