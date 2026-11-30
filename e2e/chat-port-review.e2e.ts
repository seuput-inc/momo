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

test("a finished write row keeps its place while its renderer's chunk loads", async () => {
	test.setTimeout(180_000);
	const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, reducedMotion: "reduce" });
	const page = await context.newPage();
	// Hold the write renderer's module until the row's place has been measured with the placeholder in it.
	const { promise: released, resolve: release } = Promise.withResolvers<void>();
	await page.route(/renderers\/WriteRenderer\.tsx/, async route => {
		await released;
		await route.continue();
	});
	try {
		await openHarness(page);
		await page.evaluate(() => {
			const at = Date.now() - 60_000;
			const content = Array.from({ length: 4000 }, (_, i) => `export const line${i} = ${i};`).join("\n");
			const messages = [
				{ role: "user", content: [{ type: "text", text: "Write the table" }], timestamp: at },
				{
					role: "assistant",
					content: [{ type: "toolCall", id: "w1", name: "write", arguments: { path: "src/table.ts", content } }],
					stopReason: "toolUse",
					timestamp: at + 1_000,
				},
				{
					role: "toolResult",
					toolCallId: "w1",
					toolName: "write",
					content: [{ type: "text", text: "Wrote 4000 lines to src/table.ts" }],
					details: { resolvedPath: "/repo/src/table.ts" },
					isError: false,
					timestamp: at + 2_000,
				},
				{
					role: "assistant",
					content: [{ type: "text", text: "The table is written." }],
					stopReason: "stop",
					model: "claude-sonnet-5-5",
					provider: "anthropic",
					timestamp: at + 3_000,
				},
			];
			const stores = window.__stores as unknown as Record<
				string,
				{ getState(): Record<string, (...args: unknown[]) => void>; setState(value: unknown): void }
			>;
			stores.tools?.getState().hydrateMessages?.(messages);
			stores.messages?.setState({ messages });
		});
		const group = page.locator(".omp-execution-group-header[aria-expanded='false']").first();
		if (await group.count()) await group.click();
		const row = page.locator("[data-file-change-placeholder]").first();
		const header = page.locator(".omp-tool-header", { hasText: /table\.ts/ }).first();
		await header.waitFor();
		if ((await header.getAttribute("aria-expanded")) === "false") await header.click();
		await row.waitFor();
		const reply = page.getByText("The table is written.").first();
		const offset = async () =>
			(await reply.evaluate(el => el.getBoundingClientRect().top)) -
			(await header.evaluate(el => el.getBoundingClientRect().top));
		const before = await offset();
		release();
		await expect(row).toHaveCount(0);
		await page.waitForTimeout(300);
		expect(Math.abs((await offset()) - before)).toBeLessThanOrEqual(2);
	} finally {
		release();
		await context.close();
	}
});

test("a phone reads the whole computer-use fallback notice, its reason and the settings path, with a tap", async () => {
	test.setTimeout(180_000);
	const context = await phone();
	const page = await context.newPage();
	try {
		await openHarness(page);
		await page.evaluate(() => {
			const at = Date.now() - 60_000;
			window.__stores?.messages.setState({
				messages: [
					{ role: "user", content: [{ type: "text", text: "Click the Save button" }], timestamp: at },
					{
						role: "custom",
						customType: "momo-computer-use",
						content: "",
						display: true,
						details: { v: 1, reason: "missing" },
						timestamp: at + 1_000,
					},
				],
			});
		});
		const note = page.locator("[data-computer-use-note]");
		const row = note.locator("button[aria-expanded]");
		await expect(row).toHaveAttribute("aria-expanded", "false");
		await row.tap();
		await expect(row).toHaveAttribute("aria-expanded", "true");
		for (const words of ["Not installed yet.", "Settings › Agent behavior › Computer use"]) {
			const shown = note.getByText(words);
			await expect(shown).toBeInViewport();
			// Whole on screen: not clipped to the row's one line.
			expect(await shown.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
		}
	} finally {
		await context.close();
	}
});

/** Starts a streaming reply in the harness and sets its text. */
async function streamText(page: Page, text: string): Promise<void> {
	await page.evaluate(value => {
		const messages = window.__stores?.messages;
		if (!(messages?.getState() as { streamingMessage?: unknown } | undefined)?.streamingMessage)
			messages?.setState({ streamingMessage: { role: "assistant", content: [], timestamp: Date.now() } as never });
		window.__stores?.session.setState({ isStreaming: true });
		messages?.setState({ streamingText: value });
	}, text);
	await page.waitForTimeout(120);
}

test("a word selected while it fades in stays selected as the reply goes on", async () => {
	test.setTimeout(180_000);
	const context = await browser.newContext({ viewport: { width: 1280, height: 860 } });
	const page = await context.newPage();
	try {
		await openHarness(page);
		await streamText(page, "The answer starts here and SELECTME");
		await page.evaluate(() => {
			const tail = document.querySelector(".omp-streaming-tail");
			const walker = document.createTreeWalker(tail as Node, NodeFilter.SHOW_TEXT);
			for (let node = walker.nextNode(); node; node = walker.nextNode()) {
				const at = node.textContent?.indexOf("SELECTME") ?? -1;
				if (at < 0) continue;
				const range = document.createRange();
				range.setStart(node, at);
				range.setEnd(node, at + "SELECTME".length);
				document.getSelection()?.removeAllRanges();
				document.getSelection()?.addRange(range);
				return;
			}
		});
		expect(await page.evaluate(() => document.getSelection()?.toString())).toBe("SELECTME");
		await page.waitForTimeout(370);
		await streamText(page, "The answer starts here and SELECTME and then a few more words arrive");
		await page.waitForTimeout(500);
		expect(await page.evaluate(() => document.getSelection()?.toString())).toBe("SELECTME");
	} finally {
		await context.close();
	}
});

test("an equation selected in the streaming paragraph stays selected when the paragraph completes", async () => {
	test.setTimeout(180_000);
	const context = await browser.newContext({ viewport: { width: 1280, height: 860 } });
	const page = await context.newPage();
	try {
		await openHarness(page);
		await streamText(page, "The area is $x^2 + y$ for each side");
		await page.locator(".omp-streaming-tail .katex").first().waitFor();
		await page.evaluate(() => {
			const math = document.querySelector(".omp-streaming-tail .katex-html");
			const range = document.createRange();
			range.selectNodeContents(math as Node);
			document.getSelection()?.removeAllRanges();
			document.getSelection()?.addRange(range);
		});
		const before = await page.evaluate(() => document.getSelection()?.toString() ?? "");
		expect(before.length).toBeGreaterThan(0);
		await streamText(page, "The area is $x^2 + y$ for each side.\n\nThe next paragraph begins");
		await page.waitForTimeout(300);
		const after = await page.evaluate(() => {
			const selection = document.getSelection();
			const node = selection?.rangeCount ? selection.getRangeAt(0).commonAncestorContainer : null;
			const element = node instanceof Element ? node : node?.parentElement;
			return { text: selection?.toString() ?? "", inMath: Boolean(element?.closest(".katex")) };
		});
		expect(after.inMath).toBe(true);
		expect(after.text.length).toBeGreaterThan(0);
	} finally {
		await context.close();
	}
});

test("a word selected in the streaming paragraph stays selected when the paragraph completes", async () => {
	test.setTimeout(180_000);
	const context = await browser.newContext({ viewport: { width: 1280, height: 860 } });
	const page = await context.newPage();
	try {
		await openHarness(page);
		await streamText(page, "The answer starts here and SELECTME in the open paragraph");
		await page.evaluate(() => {
			const tail = document.querySelector(".omp-streaming-tail");
			const walker = document.createTreeWalker(tail as Node, NodeFilter.SHOW_TEXT);
			for (let node = walker.nextNode(); node; node = walker.nextNode()) {
				const at = node.textContent?.indexOf("SELECTME") ?? -1;
				if (at < 0) continue;
				const range = document.createRange();
				range.setStart(node, at);
				range.setEnd(node, at + "SELECTME".length);
				document.getSelection()?.removeAllRanges();
				document.getSelection()?.addRange(range);
				return;
			}
		});
		await streamText(page, "The answer starts here and SELECTME in the open paragraph.\n\nThe next paragraph begins");
		await page.waitForTimeout(400);
		expect(await page.evaluate(() => document.getSelection()?.toString())).toBe("SELECTME");
	} finally {
		await context.close();
	}
});
