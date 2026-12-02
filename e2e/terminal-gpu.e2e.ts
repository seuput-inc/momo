/**
 * The terminal GPU renderer (unit 14) in real browsers: Chromium (on the machine's GPU through ANGLE, as the app's
 * WebView2 draws) and WebKit (the engine of the app's WKWebView). The page (`e2e/fixture/terminal-gpu`) draws real xterm
 * screens through `src/renderer/lib/terminal-gpu.ts` and counts every WebGL2 context it makes, so each case checks
 * what the person sees (text, cursor, selection) and that no context outlives its pane:
 * - a lost context falls back to the DOM renderer with the buffer, cursor and selection intact, the selection painted;
 * - a closed pane ends its context; past the cap the oldest pane gives its context to the newest and takes one again
 *   when used; closing every pane leaves no live context;
 * - no WebGL, a software GPU or an addon that throws leaves the DOM renderer with no page error.
 * A runner whose browser has no hardware GPU (a headless Linux or Windows CI machine) skips the cases that need one.
 *
 * `MOMO_TERMINAL_GPU_BENCH=<file.json>` also replays one 50 000-line ANSI log (burst, paced, scrolled back) through the
 * DOM and the GPU renderer in each engine, with the renderer's and GPU process's CPU time and the browser's RSS growth
 * from `ps` (macOS and Linux), and writes the numbers (docs/perf/terminal-gpu-renderer.md).
 */
import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import { createServer as createNetServer } from "node:net";
import * as path from "node:path";
import {
	type Browser,
	type BrowserServer,
	type BrowserType,
	chromium,
	expect,
	type Page,
	test,
	webkit,
} from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { closeBrowser, launchBrowser } from "./harness";

const BENCH = process.env.MOMO_TERMINAL_GPU_BENCH;
const BENCH_LINES = Number(process.env.MOMO_TERMINAL_GPU_LINES) || 50_000;

/** Chromium on the computer's GPU: headless Chromium otherwise draws WebGL with SwiftShader. */
const HARDWARE_ANGLE = ["--use-angle=metal", "--enable-gpu", "--ignore-gpu-blocklist"];

interface Engine {
	name: string;
	type: BrowserType;
	args: string[];
	/** A 4× slower CPU (Chromium only, `Emulation.setCPUThrottlingRate`): a slower computer's frame budget. */
	throttle?: number;
}
const ENGINES: Engine[] = [
	{ name: "chromium", type: chromium, args: process.platform === "darwin" ? HARDWARE_ANGLE : [] },
	{ name: "webkit", type: webkit, args: [] },
];

let server: ViteDevServer | undefined;
let origin = "";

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

test.beforeAll(async () => {
	const port = await freePort();
	server = await createServer({
		configFile: false,
		root: path.resolve("e2e/fixture/terminal-gpu"),
		server: { host: "127.0.0.1", port, strictPort: true },
		logLevel: "error",
	});
	await server.listen();
	origin = `http://127.0.0.1:${port}`;
});

test.afterAll(async () => {
	await server?.close();
});

/** The page with its errors collected: a console error or an uncaught exception fails the case. */
async function open(browser: Browser, query = ""): Promise<{ page: Page; errors: string[] }> {
	const page = await browser.newPage({ viewport: { width: 1700, height: 1100 } });
	const errors: string[] = [];
	page.on("pageerror", error => errors.push(String(error)));
	page.on("console", message => {
		if (message.type() === "error") errors.push(message.text());
	});
	await page.goto(`${origin}/${query}`);
	await page.waitForFunction(() => Boolean(window.gpuHarness));
	return { page, errors };
}

for (const engine of ENGINES) {
	test.describe(`terminal GPU renderer in ${engine.name}`, () => {
		let browser: Browser | undefined;
		test.beforeAll(async () => {
			browser = engine.args.length
				? await engine.type.launch({ args: engine.args })
				: await launchBrowser(engine.type);
		});
		test.afterAll(async () => {
			if (browser) await closeBrowser(browser);
		});

		test("a lost context falls back to the DOM renderer with text, cursor and selection intact", async () => {
			if (!browser) throw new Error("no browser");
			const { page, errors } = await open(browser);
			test.skip(!(await page.evaluate(() => window.gpuHarness.hardware())), "no hardware GPU in this browser");
			const id = await page.evaluate(() => window.gpuHarness.mount());
			expect(await page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu"), id)).toBe(true);
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(1);
			await page.evaluate(async id => {
				const lines = Array.from(
					{ length: 400 },
					(_, index) => `\x1b[3${index % 7}mline ${index} of the log\x1b[0m`,
				);
				await window.gpuHarness.write(id, `${lines.join("\r\n")}\r\n$ echo kept`);
			}, id);
			// A row on screen: the third from the viewport's top, and the start of the next.
			const row = (await page.evaluate(id => window.gpuHarness.state(id), id)).cursor.base + 2;
			await page.evaluate(([id, row]) => window.gpuHarness.select(id, 0, row, 120), [id, row] as const);
			const before = await page.evaluate(id => window.gpuHarness.state(id), id);
			expect(before.selection).toContain(`line ${row} of the log`);
			expect(before.selectionBoxes).toBe(0);

			expect(await page.evaluate(id => window.gpuHarness.loseContext(id), id)).toBe(true);
			// The addon waits 3 s for a restore before it reports the loss.
			expect(await page.evaluate(id => window.gpuHarness.waitRenderer(id, "dom", 8000), id)).toBe(true);
			const after = await page.evaluate(id => window.gpuHarness.state(id), id);
			expect(after.text).toBe(before.text);
			expect(after.length).toBe(before.length);
			expect(after.cursor).toEqual(before.cursor);
			expect(after.selection).toBe(before.selection);
			// The DOM renderer drew the screen and the selection.
			expect(after.selectionBoxes).toBeGreaterThan(0);
			expect(after.domRows.join("\n")).toContain("$ echo kept");
			expect(after.canvases).toBe(0);
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(0);
			// That screen stays on the DOM when used again; the page writes on.
			await page.evaluate(id => window.gpuHarness.focus(id), id);
			await page.evaluate(id => window.gpuHarness.write(id, "\r\nafter the loss"), id);
			expect(await page.evaluate(id => window.gpuHarness.renderer(id), id)).toBe("dom");
			// xterm paints on the next frame after it parsed.
			await expect
				.poll(async () => (await page.evaluate(id => window.gpuHarness.state(id), id)).domRows.join("\n"))
				.toContain("after the loss");
			expect(errors).toEqual([]);
			await page.close();
		});

		test("a closed pane ends its context; past the cap the oldest gives its slot and nothing leaks", async () => {
			if (!browser) throw new Error("no browser");
			const { page, errors } = await open(browser);
			test.skip(!(await page.evaluate(() => window.gpuHarness.hardware())), "no hardware GPU in this browser");
			const ids = await page.evaluate(() => [0, 1, 2].map(() => window.gpuHarness.mount()));
			for (const id of ids)
				expect(await page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu"), id)).toBe(true);
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(3);
			// A pane the person closes (or whose panel hides it: the panel unmounts it) gives its context back at once.
			await page.evaluate(id => window.gpuHarness.dispose(id), ids[1]);
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(2);
			// Ten panes split from these: eight draw with the GPU, the two oldest with the DOM.
			const more = await page.evaluate(() => Array.from({ length: 8 }, () => window.gpuHarness.mount()));
			const all = [ids[0], ids[2], ...more] as number[];
			await page.evaluate(last => window.gpuHarness.waitRenderer(last, "gpu"), more.at(-1) ?? -1);
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(8);
			const renderers = await page.evaluate(all => all.map(id => window.gpuHarness.renderer(id)), all);
			expect(renderers).toEqual(["dom", "dom", ...Array.from({ length: 8 }, () => "gpu")]);
			// The oldest pane used again takes the slot of the pane used longest ago.
			await page.evaluate(id => window.gpuHarness.focus(id), all[0]);
			expect(await page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu"), all[0])).toBe(true);
			expect(await page.evaluate(id => window.gpuHarness.renderer(id), all[2])).toBe("dom");
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(8);
			// Every pane closed: no context is live, so a page never meets the browser's ceiling.
			await page.evaluate(all => {
				for (const id of all) window.gpuHarness.dispose(id);
			}, all);
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(0);
			// Turning the GPU off under open panes ends theirs too.
			const later = await page.evaluate(() => [window.gpuHarness.mount(), window.gpuHarness.mount()]);
			await page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu"), later[1]);
			await page.evaluate(() => window.gpuHarness.setGpu(false));
			expect(await page.evaluate(() => window.gpuHarness.live())).toBe(0);
			expect(await page.evaluate(ids => ids.map(id => window.gpuHarness.renderer(id)), later)).toEqual([
				"dom",
				"dom",
			]);
			expect(errors).toEqual([]);
			await page.close();
		});

		test("no WebGL, or an addon that throws, leaves the DOM renderer with no error", async () => {
			if (!browser) throw new Error("no browser");
			const refused = await open(browser, "?nowebgl");
			expect(await refused.page.evaluate(() => window.gpuHarness.hardware())).toBe(false);
			const id = await refused.page.evaluate(() => window.gpuHarness.mount());
			await refused.page.evaluate(id => window.gpuHarness.write(id, "no webgl here"), id);
			expect(await refused.page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu", 500), id)).toBe(false);
			// xterm paints on the next frame after it parsed.
			await expect
				.poll(async () => (await refused.page.evaluate(id => window.gpuHarness.state(id), id)).domRows.join("\n"))
				.toContain("no webgl here");
			expect(await refused.page.evaluate(() => window.gpuHarness.made())).toBe(0);
			expect(refused.errors).toEqual([]);
			await refused.page.close();

			const throwing = await open(browser);
			const thrown = await throwing.page.evaluate(() => window.gpuHarness.mount({ throwing: true }));
			await throwing.page.evaluate(id => window.gpuHarness.write(id, "the addon threw"), thrown);
			expect(await throwing.page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu", 500), thrown)).toBe(false);
			// xterm paints on the next frame after it parsed.
			await expect
				.poll(async () =>
					(await throwing.page.evaluate(id => window.gpuHarness.state(id), thrown)).domRows.join("\n"),
				)
				.toContain("the addon threw");
			expect(await throwing.page.evaluate(() => window.gpuHarness.live())).toBe(0);
			expect(throwing.errors).toEqual([]);
			await throwing.page.close();
		});
	});
}

test("headless Chromium's software GPU keeps the DOM renderer", async () => {
	// SwiftShader drew the paced log at 7 to 10 times the DOM's frame time: the probe must say no.
	const browser = await chromium.launch();
	try {
		const { page, errors } = await open(browser);
		const renderer = await page.evaluate(() => {
			const gl = document.createElement("canvas").getContext("webgl2");
			const info = gl?.getExtension("WEBGL_debug_renderer_info");
			return info ? String(gl?.getParameter(info.UNMASKED_RENDERER_WEBGL)) : "";
		});
		test.skip(!/swiftshader/i.test(renderer), `this Chromium draws WebGL with ${renderer || "nothing"}`);
		expect(await page.evaluate(() => window.gpuHarness.hardware())).toBe(false);
		const id = await page.evaluate(() => window.gpuHarness.mount());
		expect(await page.evaluate(id => window.gpuHarness.waitRenderer(id, "gpu", 500), id)).toBe(false);
		expect(errors).toEqual([]);
	} finally {
		await browser.close();
	}
});

/** The browser's processes: its own tree, and on macOS WebKit's XPC services, which launchd parents. */
function sample(pid: number, executable: string): { rssMB: number; renderer: number; gpu: number } {
	const rows = execFileSync("ps", ["-A", "-o", "pid=,ppid=,rss=,time=,command="], { encoding: "utf8" })
		.trim()
		.split("\n")
		.map(line => line.trim().split(/\s+/));
	const tree = new Set([String(pid)]);
	for (let grew = true; grew; ) {
		grew = false;
		for (const [child, parent] of rows)
			if (child && parent && tree.has(parent) && !tree.has(child)) {
				tree.add(child);
				grew = true;
			}
	}
	const root = executable.split(/[/\\]ms-playwright[/\\]/)[1]?.split(/[/\\]/)[0];
	const seconds = (time = "0:0") => time.split(":").reduce((total, part) => total * 60 + Number(part), 0);
	const out = { rssMB: 0, renderer: 0, gpu: 0 };
	for (const row of rows) {
		const command = row.slice(4).join(" ");
		if (!tree.has(row[0] ?? "") && !(root && command.includes(root))) continue;
		out.rssMB += Number(row[2]) / 1024;
		if (/--type=gpu-process|WebKit\.GPU/.test(command)) out.gpu += seconds(row[3]);
		else if (/--type=renderer|WebContent/.test(command)) out.renderer += seconds(row[3]);
	}
	return out;
}

test.describe("terminal GPU benchmark", () => {
	test.skip(!BENCH || process.platform === "win32", "MOMO_TERMINAL_GPU_BENCH=<file.json> on macOS or Linux");
	test.setTimeout(30 * 60_000);

	test("replays one ANSI log through the DOM and the GPU renderer in each engine", async () => {
		const runs: Engine[] = [
			...ENGINES,
			{ name: "chromium-cpu4x", type: chromium, args: HARDWARE_ANGLE, throttle: 4 },
			{ name: "chromium-swiftshader", type: chromium, args: [] },
		];
		const results: Record<string, unknown>[] = [];
		for (const run of runs)
			for (const mode of ["burst", "paced", "scroll"] as const)
				for (const rep of [0, 1, 2])
					for (const renderer of rep % 2 ? (["gpu", "dom"] as const) : (["dom", "gpu"] as const)) {
						// A fresh browser per replay, so one run's memory is not the next one's baseline.
						const launched: BrowserServer = await run.type.launchServer({ args: run.args });
						const browser = await run.type.connect(launched.wsEndpoint());
						try {
							const { page, errors } = await open(browser);
							const cdp = run.name.startsWith("chromium") ? await page.context().newCDPSession(page) : null;
							await cdp?.send("Performance.enable");
							if (run.throttle) await cdp?.send("Emulation.setCPUThrottlingRate", { rate: run.throttle });
							const metrics = async () =>
								cdp
									? Object.fromEntries(
											(await cdp.send("Performance.getMetrics")).metrics.map(metric => [
												metric.name,
												metric.value,
											]),
										)
									: null;
							await page.waitForTimeout(500);
							const pid = launched.process().pid ?? 0;
							const before = sample(pid, run.type.executablePath());
							const m0 = await metrics();
							const result = await page.evaluate(
								([renderer, lines, mode]) => window.gpuHarness.bench(renderer, lines, mode),
								[renderer, BENCH_LINES, mode] as const,
							);
							const m1 = await metrics();
							await page.waitForTimeout(500);
							const after = sample(pid, run.type.executablePath());
							const row = {
								engine: run.name,
								mode,
								asked: renderer,
								rep,
								...result,
								rendererCpuS: after.renderer - before.renderer,
								gpuCpuS: after.gpu - before.gpu,
								mainThreadS: m0 && m1 ? (m1.TaskDuration ?? 0) - (m0.TaskDuration ?? 0) : null,
								rssBeforeMB: before.rssMB,
								rssDeltaMB: after.rssMB - before.rssMB,
								errors: errors.length,
							};
							console.log(JSON.stringify(row));
							results.push(row);
							expect(errors).toEqual([]);
							expect(result.bufferLines).toBeGreaterThan(10_000);
						} finally {
							await browser.close();
							await launched.close();
						}
					}
		await fs.writeFile(BENCH as string, `${JSON.stringify(results, null, "\t")}\n`);
	});
});
