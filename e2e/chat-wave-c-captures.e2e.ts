import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

// Opt-in Retina 2x Before/After captures for Wave C (viewport jump rail + unread new-rows pill,
// rich link preview cards, centered turn dividers, floating message action bar & error notice).
// Usage:
//   OMP_GUI_WAVEC_SHOTS=/Users/seuput/.orca/bots/bot-2/memory/chat-ui-wave-c \
//   OMP_GUI_WAVEC_PHASE=before \
//   bunx playwright test e2e/chat-wave-c-captures.e2e.ts

const captureDir = process.env.OMP_GUI_WAVEC_SHOTS;
const phase = process.env.OMP_GUI_WAVEC_PHASE === "after" ? "after" : "before";

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser;

async function shot(page: Page, name: string): Promise<void> {
	if (!captureDir) return;
	await fs.mkdir(captureDir, { recursive: true });
	await page.screenshot({ path: path.join(captureDir, `${name}.png`), animations: "allow" });
}

test.beforeAll(async () => {
	if (!captureDir) return;
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
	browser = await chromium.launch().catch(() => chromium.launch({ channel: "chrome" }));
});

test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});

if (captureDir) {
	for (const theme of ["dark", "light"] as const) {
		test(`Wave C1 viewport rail + unread jump pill (${phase}, ${theme})`, async () => {
			test.setTimeout(90_000);
			const context = await browser.newContext({
				viewport: { width: 1520, height: 900 },
				deviceScaleFactor: 2,
			});
			const page = await context.newPage();
			page.on("pageerror", error => {
				throw error;
			});

			await page.goto(`${origin}/harness.html?theme=${theme}&lang=en&chatwave=wavec-rail`);
			await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 45_000 });
			await page.waitForFunction(() => window.__stores?.messages !== undefined, undefined, { timeout: 45_000 });
			await page.evaluate(() => window.__stores?.session.setState({ status: "ready", isStreaming: false }));

			const scroller = page.locator(".omp-transcript-scroll");
			await expect(scroller).toBeVisible();
			await expect(page.locator(".omp-conversation-nav-marker").first()).toBeVisible({ timeout: 15_000 });
			await page.waitForTimeout(400);

			// Scroll up via upward wheel gesture so the viewport unpins cleanly without breaking tail-anchor rules.
			const box = await scroller.boundingBox();
			if (!box) throw new Error("transcript scroller has no bounding box");
			await page.mouse.move(box.x + box.width * 0.5, box.y + box.height * 0.5);
			for (let i = 0; i < 6; i++) {
				await page.mouse.wheel(0, -280);
				await page.waitForTimeout(80);
			}

			// Append two new finalized rows while scrolled up so the unread new-rows floating pill lights up.
			await page.evaluate(() => {
				const store = window.__stores?.messages;
				if (!store) return;
				const current = (store.getState() as { messages?: Array<{ timestamp?: number | string }> }).messages ?? [];
				const lastTs = Number(current.at(-1)?.timestamp ?? Date.now());
				const added = [
					{
						role: "user",
						content: [{ type: "text", text: "Verify unread pill badge count while scrolled up." }],
						timestamp: lastTs + 60_000,
					},
					{
						role: "assistant",
						content: [
							{
								type: "text",
								text: "Confirmed: new rows arriving while unpinned surface in the floating unread jump pill.",
							},
						],
						stopReason: "stop",
						model: "claude-sonnet-5-5",
						provider: "anthropic",
						timestamp: lastTs + 80_000,
					},
				];
				store.setState({
					messages: [...current, ...added],
					lastAppended: added,
				});
			});
			await page.waitForTimeout(350);

			// Hover a rail tick so the awakened rail + turn preview card are both captured alongside the jump pill.
			const targetTick = page.locator(".omp-conversation-nav-marker").nth(2);
			await targetTick.hover();
			await page.waitForTimeout(300);

			await expect(page.locator("[data-jump-to-latest]")).toBeVisible();
			await shot(page, `viewport-rail-pill-${phase}-${theme}`);
			await context.close();
		});

		test(`Wave C2 dividers, message actions, error notice & rich link peeks (${phase}, ${theme})`, async () => {
			test.setTimeout(90_000);
			const context = await browser.newContext({
				viewport: { width: 1520, height: 900 },
				deviceScaleFactor: 2,
			});
			const page = await context.newPage();
			page.on("pageerror", error => {
				throw error;
			});

			await page.goto(`${origin}/harness.html?theme=${theme}&lang=en&chatwave=wavec-polish`);
			await expect(page.locator("[data-titlebar-session-name]")).toBeVisible({ timeout: 45_000 });
			await page.waitForFunction(() => window.__stores?.messages !== undefined, undefined, { timeout: 45_000 });
			await page.evaluate(() => window.__stores?.session.setState({ status: "ready", isStreaming: false }));
			await page.waitForTimeout(450);

			// Expand raw error details on the error notice so both banner + details framing are visible.
			const detailToggle = page.locator(".omp-message-error-detail button[aria-expanded]");
			if ((await detailToggle.count()) > 0) {
				await detailToggle.first().click();
				await page.waitForTimeout(250);
			}

			// Hover the assistant turn containing the links so the floating message action bar is revealed.
			const assistantTurn = page.locator(".omp-assistant-turn").first();
			await expect(assistantTurn).toBeVisible({ timeout: 15_000 });
			await assistantTurn.hover({ position: { x: 180, y: 20 } });
			await page.waitForTimeout(300);
			await shot(page, `dividers-actions-error-${phase}-${theme}`);

			// Hover the GitHub PR link to capture the rich GitHub LinkPeekCard.
			const ghLink = page.locator('a[href="https://github.com/seuput-inc/momo/pull/412"]').first();
			await expect(ghLink).toBeVisible();
			await ghLink.hover();
			await expect(page.locator("[data-hover-card] [data-link-peek='github']")).toBeVisible({ timeout: 10_000 });
			await page.waitForTimeout(250);
			await shot(page, `link-peek-github-${phase}-${theme}`);

			// Move off, then hover the Web docs link to capture the rich Web LinkPeekCard.
			await page.mouse.move(10, 10);
			await page.waitForTimeout(200);
			const webLink = page.locator('a[href="https://docs.orca.dev/native-chat/viewport"]').first();
			await expect(webLink).toBeVisible();
			await webLink.hover();
			await expect(page.locator("[data-hover-card] [data-link-peek='web']")).toBeVisible({ timeout: 10_000 });
			await page.waitForTimeout(250);
			await shot(page, `link-peek-web-${phase}-${theme}`);

			await context.close();
		});
	}
}
