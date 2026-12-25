/**
 * The composer's working cue on the fake omp: a particle field behind the box's content while the main turn runs
 * (Stop), the field of the background work alone plus a still ring and tooltip on Send while the turn is idle but a
 * subagent still runs, and a still warning tint while a question waits on the user. Also pins what the cue costs: its
 * loops move transform, translate and opacity only (no repaint per frame), the renderer and GPU stay quiet beside it,
 * and a reduced-motion user gets a still rim and no particle. Captures in light/dark × en/ko go to
 * `MOMO_COMPOSER_LIVE_CAPTURES` (default: the test output). The field beside the sidebar's shimmering titles:
 * `e2e/row-glow-harness.e2e.ts`.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type Page, test } from "@playwright/test";
import { cpu, gpuStatus } from "./fixture/webview-metrics";
import { exitApp, launchApp, variants } from "./harness";

type Language = "en" | "ko";
type Theme = "light" | "dark";

const TEXT = {
	en: { send: "Send", stop: "Stop", hint: "Background agents running: 2. Sending now starts right away." },
	ko: {
		send: "보내기",
		stop: "중단",
		hint: "2개 에이전트가 백그라운드에서 작업 중이에요. 지금 보내도 바로 시작해요.",
	},
} as const;

async function launch(language: Language, theme: Theme, args: string[] = []) {
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-composer-live-")));
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language, themeName: theme, firstRunComplete: true }),
	);
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile: root,
		args,
	});
	const page = await app.firstWindow();
	await page.setViewportSize({ width: 1100, height: 800 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
		.toBe("ready");
	return { app, page, root };
}

async function fixture(page: Page, line: string): Promise<void> {
	const response = await page.evaluate(command => window.omp.rpc.command({ type: "bash", command }), line);
	expect(response.success).toBe(true);
}

async function send(page: Page, text: string): Promise<void> {
	const input = page.locator("textarea").first();
	await input.fill(text);
	await input.press("Enter");
	await expect(input).toHaveValue("");
}

/**
 * Whether the app drew this window in its software-compositing form: the same `html[data-gpu]` signal the CSS reads.
 * Main sets it once the GPU process has reported (`getGPUInfo("complete")`), so wait for that, then give the
 * attribute a moment; a hardware window never gets it.
 */
async function softwareMarked(page: Page): Promise<boolean> {
	return page
		.waitForFunction(() => document.documentElement.dataset.gpu === "software", undefined, { timeout: 3000 })
		.then(() => true)
		.catch(() => false);
}

/** The app's looping cues, one of each, in a fixed-width probe box. */
const LOOPS = ["animate-spin", "omp-pulse-dot", "omp-work-pulse", "omp-indeterminate-progress"];

/** Mount the probe box and report exactly which cues have an endless animation. */
async function probeLoops(page: Page): Promise<string[]> {
	return page.evaluate(classes => {
		let box = document.querySelector<HTMLElement>("[data-loop-probe]");
		if (!box) {
			box = document.createElement("div");
			box.dataset.loopProbe = "";
			box.style.cssText = "position:fixed;left:0;top:0;width:200px";
			for (const cls of classes) {
				const cue = document.createElement("div");
				cue.className = cls;
				cue.style.height = "4px";
				box.append(cue);
			}
			document.body.append(box);
		}
		return [...box.children]
			.filter(cue => cue.getAnimations()[0]?.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY)
			.map(cue => cue.className);
	}, LOOPS);
}

for (const language of variants(["en", "ko"] as const))
	for (const theme of variants(["light", "dark"] as const))
		test(`the composer shows work in progress: turn, background agents, a waiting question (${language} ${theme})`, async () => {
			test.setTimeout(180_000);
			const text = TEXT[language];
			const { app, page, root } = await launch(language, theme);
			const captures = process.env.MOMO_COMPOSER_LIVE_CAPTURES;
			if (captures) await fs.mkdir(captures, { recursive: true });
			/** `whole`: the window itself, shot at the device scale (a CSS-scale shot resizes the page and the open tooltip closes). */
			const capture = async (stage: string, above = 12, whole = false) => {
				const file = `composer-live-${stage}-${language}-${theme}.png`;
				const target = captures ? path.join(captures, file) : test.info().outputPath(file);
				if (whole) {
					await page.screenshot({ path: target });
					return;
				}
				const box = await page.locator(".omp-composer-box").first().boundingBox();
				if (!box) throw new Error("expected the composer box");
				await page.screenshot({
					path: target,
					clip: { x: box.x - 16, y: box.y - above, width: box.width + 32, height: box.height + above + 16 },
					scale: "css",
				});
			};
			try {
				const errors: string[] = [];
				page.on("pageerror", error => errors.push(error.message));
				const live = page.locator(".omp-composer-box > .omp-composer-particles");
				const ring = page.locator(".omp-composer-send-live[data-composer-live]");

				// Idle: nothing moves.
				await expect(live).toHaveCount(0);
				await expect(ring).toHaveCount(0);

				// State 1: a turn runs, Stop is the action, the particles drift.
				await send(page, "fixture stream");
				await expect(page.getByRole("button", { name: text.stop })).toBeVisible();
				await expect(live).toHaveAttribute("data-working", "turn");
				await expect(page.locator(".omp-live-edge")).toHaveCount(0);
				await expect(ring).toHaveCount(0);
				await page.waitForTimeout(700);
				await capture("turn");

				// Its only loops are the rim's breath and each depth's drift and bob, on transform, translate and opacity:
				// nothing repaints per frame.
				const software = await softwareMarked(page);
				const animated = await live.evaluate(layer =>
					layer
						.getAnimations({ subtree: true })
						.filter(animation => animation.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY)
						.map(animation => ({
							name: animation instanceof CSSAnimation ? animation.animationName : "",
							props: [
								...new Set(
									(animation.effect as KeyframeEffect).getKeyframes().flatMap(frame => Object.keys(frame)),
								),
							].filter(key => !["offset", "easing", "composite", "computedOffset"].includes(key)),
							state: animation.playState,
						})),
				);
				// Software compositing (the app's own `html[data-gpu]` signal) keeps the same loops, held to ten frames a
				// second by the cue clock (their play state stays running).
				expect(new Set(animated.map(animation => animation.name))).toEqual(
					new Set(["omp-composer-rim-breathe", "omp-particles-drift", "omp-particles-bob"]),
				);
				expect(animated.every(animation => animation.state === "running")).toBe(true);
				expect(
					animated
						.flatMap(animation => animation.props)
						.filter(prop => !["opacity", "transform", "translate"].includes(prop)),
				).toEqual([]);
				// Under the box's content, taking no pointer, hidden from assistive tech.
				await expect(live).toHaveCSS("pointer-events", "none");
				await expect(live).toHaveAttribute("aria-hidden", "true");
				expect(await live.locator("[data-particle]").count()).toBeGreaterThan(0);

				// Typing during the turn: the particles stay behind the text (the field is above them).
				const input = page.locator("textarea").first();
				await input.fill("draft");
				await expect(live).toHaveAttribute("data-working", "turn");
				await expect(live).toHaveCSS("z-index", "-1");
				await capture("turn-typing");
				await input.fill("");

				// The turn ends; no agents run: the cue leaves.
				await fixture(page, "fixture:finish");
				await expect(page.getByRole("button", { name: text.send })).toBeVisible();
				await expect(live).toHaveCount(0);

				// State 2: idle, but a subagent still runs. Send stays Send, the field stays, a ring with the hint.
				await fixture(page, "fixture:subagents");
				await expect(live).toHaveAttribute("data-working", "background");
				await expect(ring).toHaveCount(1);
				await expect(page.getByRole("button", { name: text.send })).toBeVisible();
				// Re-hover until the tooltip shows: under load the Send button can re-render under a single hover.
				await expect(async () => {
					await page.mouse.move(5, 5);
					await page.getByRole("button", { name: text.send }).hover();
					await expect(page.getByRole("tooltip")).toContainText(text.hint, { timeout: 2000 });
				}).toPass({ timeout: 15_000 });
				await page.waitForTimeout(250);
				await capture("background-hint", 90, true);
				await page.mouse.move(5, 5);
				await expect(page.getByRole("tooltip")).toHaveCount(0);
				await capture("background");

				// The cost, while the cue runs and with it off: 16 s of sampling, so it runs with the other
				// performance measurements (MOMO_PERFORMANCE=1), not in every run.
				const measure = process.env.MOMO_PERFORMANCE === "1";
				let on = { renderer: 0, gpu: 0 };
				let strong = on;
				let bare = on;
				if (measure) {
					await page.waitForTimeout(1000);
					on = await cpu(app, 4000);
					await page.evaluate(() =>
						document
							.querySelector(".omp-composer-box > .omp-composer-particles")
							?.setAttribute("data-working", "turn"),
					);
					strong = await cpu(app, 4000);
					bare = strong;
					if (software) {
						// Hidden, not removed: React still owns the node and unmounts it later.
						await page.evaluate(() => {
							const cue = document.querySelector<HTMLElement>(".omp-composer-box > .omp-composer-particles");
							if (cue) cue.style.display = "none";
						});
						bare = await cpu(app, 4000);
					}
				}
				for (const id of ["sa-explore", "sa-nested"]) await fixture(page, `fixture:subagents:finish:${id}`);
				await expect(live).toHaveCount(0);
				if (software) await expect(page.locator("html")).toHaveAttribute("data-gpu", "software");
				if (measure) {
					await page.waitForTimeout(1000);
					const off = await cpu(app, 4000);
					console.log(
						`composer-live cpu ${language}-${theme} ${JSON.stringify({ off, background: on, turn: strong })}`,
					);
					// Measured here: +0.4 % renderer, +1.4 % GPU of one core; a repainting animation costs several times that.
					// Only meaningful with GPU compositing: a GPU-less runner (Windows CI) composites in software, where
					// any animation costs the "GPU" process real CPU.
					// `software` was read above, from the app's own signal.
					// A hosted runner's virtual GPU costs more per frame than a real one: 4.8 to 5.6 % there.
					const gpuBudget = process.env.GITHUB_ACTIONS ? 8 : 4;
					if (!software) {
						expect(strong.gpu - off.gpu).toBeLessThan(gpuBudget);
						expect(strong.renderer - off.renderer).toBeLessThan(process.env.GITHUB_ACTIONS ? 4 : 2);
					} else {
						// Software compositing (a GPU-less runner): the cue is the still form, never an animation. The agents
						// and the turn cost what they cost there (`off` has none running), so compare with the cue removed.
						// A runner without a GPU is busy and noisy (a few % either way).
						expect(strong.gpu - bare.gpu).toBeLessThan(5);
						expect(strong.renderer - bare.renderer).toBeLessThan(5);
					}
				}

				// A question waiting on the user wins over a running turn: no particles, a still warning tint stays.
				await send(page, "fixture ask");
				await expect(page.getByRole("dialog").or(page.locator(".omp-prompt-card")).first()).toBeVisible();
				await expect(live).toHaveAttribute("data-working", "waiting");
				await expect(live.locator(".omp-particles")).toHaveCount(0);
				await expect
					.poll(() =>
						live.evaluate(
							layer =>
								layer
									.getAnimations({ subtree: true })
									.filter(
										animation =>
											animation.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY,
									).length,
						),
					)
					.toBe(0);
				await capture("asking", 260);
				expect(errors).toEqual([]);
			} finally {
				await exitApp(app);
				await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
			}
		});

test("reduced motion gets a still rim and no particle, and a hidden window pauses the field", async () => {
	test.setTimeout(120_000);
	const { app, page, root } = await launch("en", "light");
	try {
		await page.emulateMedia({ reducedMotion: "reduce" });
		await send(page, "fixture stream");
		const live = page.locator(".omp-composer-box > .omp-composer-particles");
		await expect(live).toHaveAttribute("data-working", "turn");
		// The cue's own loops (a turn's spinner keeps turning whatever the cue does).
		const loops = () =>
			live.evaluate(layer =>
				layer
					.getAnimations({ subtree: true })
					.filter(animation => animation.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY)
					.map(animation => animation.playState),
			);
		await expect.poll(loops).toEqual([]);
		await expect(live.locator(".omp-composer-particles-rim")).toBeVisible();
		await expect(live.locator(".omp-particles")).toBeHidden();
		await page.emulateMedia({ reducedMotion: "no-preference" });
		// Hardware and software compositing alike get the moving field once the media allows motion.
		await expect.poll(async () => (await loops()).length > 0).toBe(true);
		// Every looping cue keeps looping (no still rule leaks from the reduced-motion block).
		expect(await probeLoops(page)).toEqual(LOOPS);
		await page.evaluate(() => {
			Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
			document.dispatchEvent(new Event("visibilitychange"));
		});
		await expect(live).toHaveAttribute("data-paused", "");
		await expect.poll(async () => (await loops()).every(state => state === "paused")).toBe(true);
	} finally {
		await exitApp(app);
		await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});

test("software compositing keeps every cue looping, held to ten frames a second (and, measured, the cost stays flat)", async () => {
	test.setTimeout(120_000);
	// `--disable-gpu` is the same switch the crash fallback honours (main/gpu-fallback.ts): Chromium composites in software.
	const { app, page, root } = await launch("en", "light", ["--disable-gpu"]);
	try {
		const status = await gpuStatus(app);
		expect(status.startsWith("enabled")).toBe(false);
		await expect(page.locator("html")).toHaveAttribute("data-gpu", "software");
		await send(page, "fixture stream");
		await expect(page.getByText(/Stream chunk \d+\./).last()).toBeVisible();
		const live = page.locator(".omp-composer-box > .omp-composer-particles");
		await expect(live).toHaveAttribute("data-working", "turn");
		// Every looping cue loops there too (the owner, 4 Nov 2026: the Windows PC's software fallback drew still cues
		// that read as the app having stopped), each held by lib/cue-clock.ts: running, playback rate 0, moved by the
		// clock every CUE_STEP_MS.
		expect(await probeLoops(page)).toEqual(LOOPS);
		// Keep the Animation objects in the page. A loop runs at its own pace from its mount until its animationstart
		// hands it to the clock (a frame), and the sidebar row's arc and light mount a moment after the composer's cue: so
		// the loops to measure are the very ones the wait saw held. A second read after the wait met new ones in between.
		// Only that wait may retry. A later change of membership must never erase a bad step.
		const read = await page.evaluateHandle(
			classes => () => {
				const running = new Set(
					document
						.getAnimations()
						.filter(
							loop =>
								loop.playState === "running" &&
								loop.effect?.getComputedTiming().iterations === Number.POSITIVE_INFINITY,
						),
				);
				const probes = classes.map(cls => {
					const loop = document.querySelector(`[data-loop-probe] > .${cls}`)?.getAnimations()[0];
					if (!loop || !running.has(loop)) throw new Error(`Missing or stopped infinite probe: ${cls}`);
					return loop;
				});
				return { running, probes };
			},
			LOOPS,
		);
		try {
			const failures = await read.evaluate(async snapshot => {
				const problems: string[] = [];
				const name = (loop: Animation) => (loop instanceof CSSAnimation ? loop.animationName : loop.id);
				/** The loops of the first look that finds every one held; what is still at its own pace after 5 s is named. */
				const allHeld = async (when: string) => {
					const until = performance.now() + 5000;
					for (;;) {
						const seen = snapshot();
						const loose = [...seen.running].filter(loop => loop.playbackRate !== 0);
						if (loose.length === 0) return seen;
						if (performance.now() > until) {
							for (const loop of loose) problems.push(`${name(loop)} ${when} rate ${loop.playbackRate}`);
							return seen;
						}
						await new Promise(resolve => setTimeout(resolve, 20));
					}
				};
				const first = await allHeld("initial");
				const times = new Map([...first.running].map(loop => [loop, Number(loop.currentTime)]));
				await new Promise(resolve => setTimeout(resolve, 350));
				const later = snapshot();
				// A title can appear or leave during the sample. Check every loop present at both ends.
				for (const [loop, start] of times) {
					if (!later.running.has(loop)) continue;
					const step = Number(loop.currentTime) - start;
					if (loop.playbackRate !== 0 || !(step > 0 && step < 600)) {
						problems.push(`${name(loop)} rate ${loop.playbackRate}, step ${step}ms`);
					}
				}
				first.probes.forEach((loop, i) => {
					if (later.probes[i] !== loop) problems.push(`Replaced probe: ${name(loop)}`);
				});
				// The clock takes the loops that started during the sample too.
				await allHeld("later");
				return problems;
			});
			expect(failures).toEqual([]);
		} finally {
			await read.dispose();
		}
		// The held cue costs little next to the running turn's own work: compare it with the cue absent
		// (10 s of sampling; with the other performance measurements, MOMO_PERFORMANCE=1).
		if (process.env.MOMO_PERFORMANCE === "1") {
			await page.waitForTimeout(1000);
			const withCue = await cpu(app, 4000);
			await page.evaluate(() => document.querySelector(".omp-composer-box > .omp-composer-particles")?.remove());
			await page.waitForTimeout(1000);
			const without = await cpu(app, 4000);
			console.log(`composer-live software cpu ${JSON.stringify({ withCue, without })}`);
			expect(withCue.gpu - without.gpu).toBeLessThan(3);
			expect(withCue.renderer - without.renderer).toBeLessThan(3);
		}
	} finally {
		await exitApp(app);
		await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});
