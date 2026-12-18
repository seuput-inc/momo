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
			const measurements = await page.evaluateHandle(() => {
				const long: number[] = [];
				new PerformanceObserver(list => {
					for (const entry of list.getEntries()) long.push(entry.duration);
				}).observe({ type: "longtask" });

				// Count dispatches independently. Events below the threshold or still awaiting delivery
				// at the snapshot have no timing. Never record typed characters or event targets.
				const names = ["keydown", "keypress", "keyup", "input", "beforeinput"];
				const dispatched = { typing: 0, escape: 0 };
				let escapeStart = Infinity;
				for (const name of names) {
					window.addEventListener(
						name,
						event => {
							if (event instanceof KeyboardEvent && event.key === "Escape" && event.type === "keydown")
								escapeStart = event.timeStamp;
							dispatched[event.timeStamp < escapeStart ? "typing" : "escape"]++;
						},
						true,
					);
				}
				const entries: PerformanceEntry[] = [];
				const observer = new PerformanceObserver(list => entries.push(...list.getEntries()));
				const durationThreshold = 16;
				observer.observe({ type: "event", durationThreshold } as PerformanceObserverInit);
				window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } }));
				return () => {
					// Classify by event time even when the observer delivers a typing event after Escape.
					const timings = entries
						.concat(observer.takeRecords())
						.filter(entry => names.includes(entry.name))
						.map(entry => {
							const { name, interactionId, startTime, processingStart, processingEnd, duration } =
								entry as PerformanceEventTiming;
							const phase = startTime < escapeStart ? "typing" : "escape";
							return { phase, name, interactionId, startTime, processingStart, processingEnd, duration };
						});
					return {
						long,
						timings,
						dispatched,
						durationThreshold,
						supported: PerformanceObserver.supportedEntryTypes.includes("event"),
					};
				};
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
			const { long, timings, dispatched, durationThreshold, supported } = await measurements.evaluate(read =>
				read(),
			);
			const events = timings.map(event => event.duration);
			for (const phase of ["typing", "escape"] as const) {
				const samples = timings.filter(event => event.phase === phase);
				console.log(
					`[find timing] ${count} ${phase} supported=${supported} threshold=${durationThreshold}ms observed=${samples.length}/${dispatched[phase]} dispatched (missing may be below threshold or pending). Presentation delay is estimated because duration is rounded.`,
				);
				for (const sample of samples) {
					const { startTime, processingStart, processingEnd, duration } = sample;
					console.log(
						`[find event] ${count} ${JSON.stringify({
							...sample,
							waitMs: processingStart - startTime,
							processingMs: processingEnd - processingStart,
							estimatedPresentationMs: Math.max(0, duration - (processingEnd - startTime)),
						})}`,
					);
				}
			}
			console.log(
				`[find budget] ${count} messages: typing 10 keys ${typing} ms, longest key event ${events.length ? `${Math.max(...events)} ms` : "unobserved"}, long tasks ${JSON.stringify(long.map(Math.round))}, status after 3 s "${status}", Escape ${closed} ms`,
			);
			expect(long, "no main-thread task of 50 ms or more").toEqual([]);
			expect(Math.max(0, ...events), "each key handled within 50 ms").toBeLessThan(50);
			expect(closed).toBeLessThan(500);
		} finally {
			await page.close();
		}
	});
}
