/**
 * Find never blocks typing on reading the transcript (round 5 delta check on 9b1b25d: the first query on 5,000 rows
 * blocked input 2.4 s, on 50,000 rows 22 s). The bar reads rows in slices of at most SLICE_MS (TranscriptFindBar.tsx)
 * and the count grows as they are read. On the 5,000- and 50,000-message transcripts of the dev harness (the `?long`
 * fixture's messages), typing a query that matches nothing, then waiting while rows are read: no task on the main
 * thread runs 50 ms or longer (Long Tasks API), each key is handled within 50 ms (Event Timing), and Escape closes the
 * bar at once while reading is still going on.
 *
 * Headless Chromium on the machine running the suite; the numbers are printed for the report.
 */
import * as path from "node:path";
import { type Browser, chromium, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

test.describe.configure({ mode: "serial", timeout: 300_000 });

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
	if (!address || typeof address === "string") throw new Error("No harness port");
	origin = `http://127.0.0.1:${address.port}`;
	browser = await chromium.launch();
});

test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});

/** The harness with `count` messages in the first session, as the `?long` fixture writes them, every page loaded. */
async function transcript(count: number): Promise<Page> {
	const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
	await page.goto(`${origin}/harness.html?theme=light&lang=en`);
	await page.waitForFunction(() => window.__stores?.messages !== undefined, undefined, { timeout: 120_000 });
	await page.locator(".omp-transcript-scroll").first().waitFor({ timeout: 120_000 });
	await page.evaluate(n => {
		const words =
			"the row waits for its data before the assertion reads it and the suite passes ten times in a row".split(" ");
		const text = (i: number, k: number) =>
			Array.from({ length: k }, (_, j) => words[(i * 7 + j) % words.length]).join(" ");
		const at = Date.UTC(2026, 10, 1);
		const messages = Array.from({ length: n }, (_, i) =>
			i % 2 === 0
				? {
						role: "user",
						content: [{ type: "text", text: `Turn ${i / 2}: ${text(i, 12 + (i % 5) * 6)}` }],
						timestamp: at + i,
					}
				: {
						role: "assistant",
						content: [
							{
								type: "text",
								text:
									Array.from({ length: (i % 3) + 1 }, (_, p) => text(i + p, 30 + ((i + p) % 7) * 10)).join(
										"\n\n",
									) +
									(i % 10 === 1
										? `\n\n- one item\n- two item\n\n\`\`\`ts\nconst row${i} = await find(${i});\n\`\`\``
										: ""),
							},
						],
						stopReason: "stop",
						timestamp: at + i,
					},
		);
		window.__stores?.session.setState({ status: "ready", isStreaming: false });
		window.__stores?.messages.setState({ messages, liveMessages: [] });
	}, count);
	await page.locator(".omp-transcript-rows [data-row-key]").first().waitFor({ timeout: 120_000 });
	await page.waitForTimeout(1500);
	return page;
}

for (const count of [5_000, 50_000]) {
	test(`typing a query on ${count.toLocaleString("en")} messages never waits for find to read them`, async () => {
		const page = await transcript(count);
		try {
			await page.evaluate(() => {
				const w = window as unknown as { __long: number[]; __events: number[] };
				w.__long = [];
				w.__events = [];
				new PerformanceObserver(list => {
					for (const entry of list.getEntries()) w.__long.push(entry.duration);
				}).observe({ type: "longtask" });
				new PerformanceObserver(list => {
					for (const entry of list.getEntries())
						if (["keydown", "keypress", "keyup", "input", "beforeinput"].includes(entry.name))
							w.__events.push(entry.duration);
				}).observe({ type: "event", durationThreshold: 16 } as PerformanceObserverInit);
				window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } }));
			});
			const bar = page.locator("[data-transcript-find]");
			const field = bar.locator("input").first();
			await field.waitFor();
			const typed = Date.now();
			await page.keyboard.type("zzrareword", { delay: 40 });
			await expect(field).toHaveValue("zzrareword");
			const typing = Date.now() - typed;
			// Reading goes on: the bar says so until every row is read.
			await expect(bar).toContainText(/Searching|No results/);
			await page.waitForTimeout(3000);
			const status = await bar.textContent();
			const closing = Date.now();
			await page.keyboard.press("Escape");
			await expect(bar).toHaveCount(0);
			const closed = Date.now() - closing;
			const { long, events } = await page.evaluate(() => {
				const w = window as unknown as { __long: number[]; __events: number[] };
				return { long: w.__long, events: w.__events };
			});
			console.log(
				`[find budget] ${count} messages: typing 10 keys ${typing} ms, longest key event ${Math.max(0, ...events).toFixed(0)} ms, long tasks ${JSON.stringify(long.map(Math.round))}, status after 3 s "${status}", Escape ${closed} ms`,
			);
			expect(long, "no main-thread task of 50 ms or more").toEqual([]);
			expect(Math.max(0, ...events), "each key handled within 50 ms").toBeLessThan(50);
			expect(closed).toBeLessThan(500);
		} finally {
			await page.close();
		}
	});
}
