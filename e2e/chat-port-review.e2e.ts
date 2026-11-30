import * as path from "node:path";
import { type Browser, type BrowserContext, chromium, devices, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

// Regressions found in the review of the Orca chat port (#69, 823b07c), on the dev harness in headless Chromium:
// the phone's repeated-minute prompt clock, ...

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser;

test.beforeAll(async () => {
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
	browser = await chromium.launch();
});

test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});

function phone(): Promise<BrowserContext> {
	return browser.newContext({
		...devices["iPhone 15"],
		viewport: { width: 390, height: 844 },
		isMobile: true,
		hasTouch: true,
		reducedMotion: "reduce",
	});
}

async function openHarness(page: Page, query = ""): Promise<void> {
	await page.goto(`${origin}/harness.html?theme=light&lang=en${query}`);
	await page.waitForFunction(() => window.__stores?.messages !== undefined, undefined, { timeout: 90_000 });
	await page.locator(".omp-transcript-editorial").first().waitFor({ timeout: 90_000 });
	await page.evaluate(() => window.__stores?.session.setState({ status: "ready", isStreaming: false }));
}

test("a phone keeps every prompt's clock in view, a repeated minute's too", async () => {
	test.setTimeout(180_000);
	const context = await phone();
	const page = await context.newPage();
	try {
		await openHarness(page);
		await page.evaluate(() => {
			const at = new Date(2026, 10, 30, 9, 15, 5).getTime();
			const reply = (text: string, timestamp: number) => ({
				role: "assistant",
				content: [{ type: "text", text }],
				stopReason: "stop",
				model: "claude-sonnet-5-5",
				provider: "anthropic",
				timestamp,
			});
			const prompt = (text: string, timestamp: number) => ({
				role: "user",
				content: [{ type: "text", text }],
				timestamp,
			});
			window.__stores?.messages.setState({
				messages: [
					prompt("First prompt", at),
					reply("First reply", at + 5_000),
					prompt("Second prompt, same minute", at + 20_000),
					reply("Second reply, next minute", at + 70_000),
				],
			});
		});
		const clocks = page.locator(".omp-user-actions > time");
		await expect(clocks).toHaveCount(2);
		await expect(clocks.nth(1)).toHaveAttribute("data-clock-repeats", /.*/);
		for (const clock of await clocks.all()) await expect(clock).toHaveCSS("opacity", "1");
	} finally {
		await context.close();
	}
});
