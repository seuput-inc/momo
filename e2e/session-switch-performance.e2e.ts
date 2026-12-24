import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { chromium, expect, type Page, test } from "@playwright/test";
import { createServer } from "vite";
import { freePort } from "./fixture/test-ports";
import { closeBrowser } from "./harness";

// Opt-in: from the pick to the first frame holding the picked session's newest reply, with hundreds of sessions
// listed and long working transcripts (src/renderer/dev-harness/fixture-switch.ts), on production React.
//   NODE_ENV=production MOMO_SWITCH_SUBJECTS=before=<checkout>,after=<checkout> playwright test session-switch-performance
// MOMO_SWITCH_SCENARIOS picks scenarios (default all), MOMO_SWITCH_RUNS (5) sessions a step, MOMO_SWITCH_OUT the JSON.

const subjects = (process.env.MOMO_SWITCH_SUBJECTS ?? "")
	.split(",")
	.filter(Boolean)
	.map(entry => {
		const [name = "", dir = ""] = entry.split("=");
		return { name, dir };
	});
const runs = Number(process.env.MOMO_SWITCH_RUNS ?? 5);
const wanted = process.env.MOMO_SWITCH_SCENARIOS?.split(",");
/** Longer than a hidden tab keeps its rows: `DEFAULT_CAP_GRACE_MS` and a sweep (`lib/tab-dehydration.ts`). */
const RELEASED_AFTER_MS = 32_000;

// The host's own times: what the native measurement (`sessions::switch_bench`) gives for a subject's `open` and `tail`
// (MOMO_SWITCH_HOST, `before=open=150;after=open=2&tail=6`), the same for all by default; `boot` is an agent's start.
const HOST = "open=150&tail=20";
const hosts = new Map(
	(process.env.MOMO_SWITCH_HOST ?? "")
		.split(";")
		.filter(Boolean)
		.map(entry => [entry.slice(0, entry.indexOf("=")), entry.slice(entry.indexOf("=") + 1)] as const),
);
const SCENARIOS = [
	{ name: "desktop", query: "switch=14&rows=300&boot=800", cpu: 1 },
	{ name: "paired", query: "switch=14&rows=300&boot=800&rtt=80", cpu: 1 },
	{ name: "phone", query: "switch=14&rows=300&boot=800&rtt=150", cpu: 4 },
].filter(scenario => wanted?.includes(scenario.name) ?? true);

interface Sample {
	paintMs: number;
	longestTaskMs: number;
	blockedMs: number;
}

/** Pick a session the way the app does and time the first painted frame that holds `marker`. */
async function pick(page: Page, how: "tab" | "open", id: string, marker: string): Promise<Sample> {
	return page.evaluate(
		async ({ how, id, marker }) => {
			const tasks: number[] = [];
			const observer = new PerformanceObserver(list => {
				for (const entry of list.getEntries()) tasks.push(entry.duration);
			});
			observer.observe({ type: "longtask" });
			const start = performance.now();
			const tabs = window.__stores?.tabs as unknown as {
				getState(): { switchTab(id: string): void; openTab(args: { sessionPath: string; kind: string }): void };
			};
			if (!tabs) throw new Error("The harness did not expose its stores");
			if (how === "tab") void tabs.getState().switchTab(id);
			else void tabs.getState().openTab({ sessionPath: id, kind: "agent" });
			const frame = () => new Promise<number>(resolve => requestAnimationFrame(resolve));
			while (
				!document
					.querySelector("[data-transcript-kind]")
					?.parentElement?.parentElement?.textContent?.includes(marker)
			) {
				await frame();
				if (performance.now() - start > 30_000) throw new Error(`${marker} never came`);
			}
			await new Promise(resolve => setTimeout(resolve, 0));
			const paintMs = performance.now() - start;
			await new Promise(resolve => setTimeout(resolve, 250));
			observer.disconnect();
			return {
				paintMs,
				longestTaskMs: Math.max(0, ...tasks),
				blockedMs: tasks.reduce((sum, ms) => sum + Math.max(0, ms - 50), 0),
			};
		},
		{ how, id, marker },
	);
}

const median = (values: number[]) => values.toSorted((a, b) => a - b)[Math.floor(values.length / 2)] ?? 0;
const summary = (samples: Sample[]) => ({
	paintMs: Math.round(median(samples.map(sample => sample.paintMs))),
	worstPaintMs: Math.round(Math.max(...samples.map(sample => sample.paintMs))),
	longestTaskMs: Math.round(median(samples.map(sample => sample.longestTaskMs))),
	blockedMs: Math.round(median(samples.map(sample => sample.blockedMs))),
});

test.describe.configure({ mode: "parallel" });
for (const subject of subjects.length > 0 ? subjects : [{ name: "none", dir: "" }])
	for (const scenario of SCENARIOS)
		test(`picking a session among hundreds paints its conversation: ${scenario.name}, ${subject.name}`, async () => {
			test.skip(subject.dir === "", "Explicit local performance audit");
			test.setTimeout(300_000);
			// Its own dependency cache: two checkouts' servers run side by side, and may share node_modules.
			const cacheDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-switch-vite-"));
			const server = await createServer({
				configFile: path.join(subject.dir, "vite.harness.config.ts"),
				mode: "production",
				cacheDir,
				server: {
					host: "127.0.0.1",
					port: await freePort(),
					strictPort: true,
					hmr: false,
					watch: null,
					fs: { strict: false },
				},
				logLevel: "error",
			});
			await server.listen();
			const browser = await chromium.launch();
			try {
				const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
				await page.goto(
					`${server.resolvedUrls?.local[0]}harness.html?${scenario.query}&${hosts.get(subject.name) ?? HOST}`,
				);
				await expect(page.locator("[data-transcript-kind]").first()).toBeVisible({ timeout: 60_000 });
				await page.waitForFunction(() => {
					const state = window.__stores?.tabs?.getState() as { tabs: unknown[] } | undefined;
					return (state?.tabs.length ?? 0) > 14;
				});
				await page.waitForTimeout(3000);
				const cdp = await page.context().newCDPSession(page);
				await cdp.send("Emulation.setCPUThrottlingRate", { rate: scenario.cpu });
				const steps: Record<string, Sample[]> = { first: [], back: [], saved: [], released: [] };
				const tab = (i: number) => pick(page, "tab", `switch-${i}`, `switch-${i} answer 49`);
				for (let i = 0; i < runs; i++) steps.first?.push(await tab(i));
				for (let i = 0; i < runs; i++) steps.back?.push(await tab(i));
				const left = Date.now();
				for (let i = 0; i < runs; i++) {
					const id = `sess-row-${i + 20}`;
					steps.saved?.push(await pick(page, "open", `-Users-dev-projects-momo/${id}.jsonl`, `${id} answer 49`));
				}
				// More sessions than keep their rows, or than the page's stored snapshots hold; then the first ones again.
				for (let i = runs; i < 14; i++) await tab(i);
				await page.waitForTimeout(Math.max(0, RELEASED_AFTER_MS - (Date.now() - left)));
				for (let i = 0; i < runs; i++) steps.released?.push(await tab(i));
				for (const [step, samples] of Object.entries(steps)) {
					const row = JSON.stringify({
						subject: subject.name,
						scenario: scenario.name,
						step,
						...summary(samples),
					});
					console.log(row);
					if (process.env.MOMO_SWITCH_OUT) await fs.appendFile(process.env.MOMO_SWITCH_OUT, `${row}\n`);
				}
			} finally {
				await closeBrowser(browser);
				await server.close();
			}
		});
