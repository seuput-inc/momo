/**
 * Opt-in Chromium layout and IME audit. ComposerField.test.tsx and BotRoom.test.tsx cover the fields
 * without layout. Use the session-switch-performance harness (no native host or real profile).
 * After bun run build:
 * NODE_ENV=production MOMO_TYPING=1 bunx playwright test typing-performance --trace off --output <private-dir>
 * MOMO_TYPING_CASES=idle,combined selects cases. MOMO_TYPING_CPU=4 stresses the renderer.
 * MOMO_TYPING_BASE=<commit> MOMO_TYPING_ROUNDS=4 compares a renderer-only base in AB/BA order.
 * MOMO_TYPING_HIDE=1 keeps the progress pushes but closes the sidebar after verifying the rows.
 * MOMO_TYPING_FOLD=1 keeps the sidebar visible but folds the fixture projects.
 * Time CDP dispatch to the first animation frame with the updated value, before raster/display.
 * Each Korean syllable has three composition updates and one commit. One foreground stream,
 * any others in background tabs. setInterval rates are targets, see actual ticks and updates.
 * The JSON attachment includes per-edit timings. MOMO_TYPING_P95_MS optionally gates each row.
 */
import { writeFile } from "node:fs/promises";
import { setTimeout as delay } from "node:timers/promises";
import { chromium, expect, type Page, test } from "@playwright/test";
import { ROOM_LIVE } from "../src/shared/bots";
import { IPC_EVENTS } from "../src/shared/ipc-types";
import { closeBrowser } from "./harness";
import { observeMachine, withSubjects } from "./typing-subjects";

const cases = [
	{ name: "idle", sessions: 13, running: 0, streams: 0, sidebar: false },
	{ name: "sessions", sessions: 100, running: 0, streams: 0, sidebar: false },
	{ name: "one", sessions: 100, running: 13, streams: 1, sidebar: false },
	...[13, 100].flatMap(sessions =>
		[false, true].flatMap(sidebar =>
			[0, 13].map(streams => ({
				name:
					(sessions === 13 ? "small-" : "") +
					(sidebar ? (streams ? "combined" : "sidebar") : streams ? "streams" : "running"),
				sessions,
				running: 13,
				streams,
				sidebar,
			})),
		),
	),
];
type Load = (typeof cases)[number];

async function startLoad(page: Page, load: Load, group: boolean) {
	await page.waitForFunction(n => {
		const state = window.__stores?.tabs?.getState() as { tabs: unknown[] } | undefined;
		return state?.tabs.length === n;
	}, load.sessions);
	if (group) await page.locator('[data-bot-group-row="room-release"]').click();
	const field = page.locator(group ? "[data-bot-room] textarea" : "[data-composer-input]:visible");
	await expect(field).toBeVisible();
	await expect(page.locator(".omp-session-sidebar").first()).toBeVisible();
	await page.evaluate(
		async ({ load, group, batch, status, room }) => {
			const harness = window.__harness;
			if (!harness) throw new Error("Missing fixture transport");
			const tabs = await window.omp.tabs.list();
			if (tabs.length !== load.sessions) throw new Error("Wrong session count");
			const busy = tabs.slice(0, load.running);
			for (const [index, tab] of tabs.entries()) {
				const running = index < load.running;
				if (running) harness.emit(status, { ...tab, status: "running" });
				harness.summaries.tab(tab.tabId, {
					sessionPath: tab.sessionPath ?? undefined,
					cwd: tab.cwd,
					title: tab.title ?? undefined,
					sessionId: tab.sessionId,
					status: running ? "running" : "ready",
				});
			}
			harness.summaries.current();
			if (group) harness.emit(room, { room: "room-release", reset: true, live: [] });
			const counts = { ticks: 0, updates: 0 };
			Reflect.set(window, "typingLoad", counts);
			// The same running rows in every factorial cell. Change their progress without changing the titles.
			if (load.sidebar)
				setInterval(() => {
					counts.updates++;
					for (const tab of busy)
						harness.summaries.progress(tab.tabId, {
							id: "job",
							index: 1,
							assignment: "Check results",
							tokens: counts.updates,
						});
					harness.summaries.current();
				}, 120);
			if (!load.streams) return;
			const timestamp = Date.now();
			let text = "";
			const stream = () => {
				const tick = ++counts.ticks;
				const delta =
					tick === 1
						? "Checking **results** for the current build and the next batch.\n\n".repeat(48)
						: `sample${tick} ${tick % 8 === 0 ? "\n\n" : ""}`;
				const at = text.length;
				text += delta;
				for (const [i, { tabId }] of busy.slice(0, load.streams).entries()) {
					// One visible reply and the rest background sessions. The group uses the room's own delta path.
					if (group && i === 0) {
						harness.emit(room, {
							room: "room-release",
							live: [{ bot: "ada", tabId, phase: "writing", at, text: delta }],
						});
						continue;
					}
					const message = { role: "assistant", timestamp, content: [{ type: "text", text }] };
					const payload = tick === 1 ? [{ type: "message_start", message: { ...message, content: [] } }] : [];
					harness.emit(batch, {
						tabId,
						payload: [
							...payload,
							{
								type: "message_update",
								message,
								assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta, partial: message },
							},
						],
					});
				}
			};
			stream();
			setInterval(stream, 16);
		},
		{ load, group, batch: IPC_EVENTS.EVENTS_BATCH, status: IPC_EVENTS.TAB_STATUS, room: ROOM_LIVE },
	);
	if (load.streams)
		await expect(page.locator(group ? '[data-bot-room-live="ada"]' : ".omp-streaming").first()).toContainText(
			"sample",
		);
	if (load.sidebar) await expect(page.locator("[data-sidebar-subagents-toggle]").first()).toBeVisible();
	await expect(page.locator(".omp-session-sidebar [data-session-path]")).toHaveCount(load.sessions);
	if (process.env.MOMO_TYPING_HIDE === "1") {
		await page.evaluate(() => window.__stores?.ui.setState({ sidebarVisible: false }));
		await expect(page.locator(".omp-session-sidebar")).toHaveCount(0);
	} else if (process.env.MOMO_TYPING_FOLD === "1") {
		for (const header of await page.locator("[data-workspace-group] > button[data-roving-item]").all()) {
			if ((await header.getAttribute("aria-expanded")) === "true") await header.click();
		}
		await expect(page.locator(".omp-session-sidebar [data-session-path]")).toHaveCount(0);
		await expect(page.locator(".omp-session-sidebar").first()).toBeVisible();
	}
	await field.focus();
	await expect(field).toHaveValue("");
	return field;
}

type Language = "en" | "ko";
function inputs(language: Language) {
	const english = "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijkl";
	let prefix = "";
	if (language === "en")
		return Array.from(english, (text, i) => ({
			text,
			value: english.slice(0, i + 1),
			compose: false,
		}));
	return [
		"ㅎ하한",
		"ㄱ그글",
		"ㅇ이입",
		"ㄹ려력",
		"ㅂ바반",
		"ㅂ보복",
		"ㅅ시실",
		"ㅎ허험",
		"ㅁ무문",
		"ㅈ자장",
		"ㅈ자작",
		"ㅅ서성",
	].flatMap(parts => {
		const steps = Array.from(parts, text => ({ text, value: prefix + text, compose: true }));
		const text = parts.slice(-1);
		prefix += text;
		return [...steps, { text, value: prefix, compose: false }];
	});
}

function distribution(samples: number[]) {
	const sorted = samples.toSorted((a, b) => a - b);
	const at = (q: number) => Number(sorted[Math.ceil(q * sorted.length) - 1]?.toFixed(1));
	const mid = Math.floor(sorted.length / 2);
	const median = sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
	return { median: Number(median.toFixed(1)), p95: at(0.95), max: at(1) };
}

async function measure(page: Page, load: Load, group: boolean, language: Language, cpu: number) {
	const cdp = await page.context().newCDPSession(page);
	await expect(page.locator("[data-composer-input]:visible")).toBeVisible({ timeout: 60_000 });
	await page.evaluate(() => document.fonts.ready.then(() => undefined));
	// Match the two monotonic clocks using the shortest round trip. Starting in a page event
	// handler would miss the time the key spent queued behind rendering.
	const probes = [];
	for (let i = 0; i < 20; i++) {
		const start = performance.now();
		const now = await page.evaluate(() => performance.now());
		const rtt = performance.now() - start;
		probes.push({ rtt, offset: now - start - rtt / 2 });
	}
	const clock = probes.sort((a, b) => a.rtt - b.rtt)[0];
	const field = await startLoad(page, load, group);
	await cdp.send("Emulation.setCPUThrottlingRate", { rate: cpu });
	const finish = await field.evaluateHandle((el: HTMLTextAreaElement) => {
		const edits: { value: string; input: number; frame?: number; shown?: string }[] = [];
		const counts = Reflect.get(window, "typingLoad") as { ticks: number; updates: number };
		const before = { ...counts };
		let commits = 0;
		let staleFrames = 0;
		el.addEventListener("compositionend", () => commits++);
		el.addEventListener("input", () => {
			const index = edits.push({ value: el.value, input: performance.now() }) - 1;
			requestAnimationFrame(() => {
				const shown = el.value;
				if (shown !== edits.at(-1)?.value) staleFrames++;
				// A timer posted here can run many frames late under load. Sample in the frame itself.
				Object.assign(edits[index], { shown, frame: performance.now() });
			});
		});
		return async () => {
			await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
			return {
				edits,
				staleFrames,
				commits,
				final: el.value,
				ticks: counts.ticks - before.ticks,
				updates: counts.updates - before.updates,
			};
		};
	});
	const steps = inputs(language);
	// Schedule from outside the renderer. Never wait for the previous key to be processed.
	const machine = observeMachine();
	const start = performance.now();
	const sent = await Promise.all(
		steps.map(async ({ text, compose }, index) => {
			await delay(Math.max(0, start + index * 35 - performance.now()));
			const time = performance.now() + clock.offset;
			if (language === "en") {
				const key = { key: text, code: /[0-9]/.test(text) ? `Digit${text}` : `Key${text.toUpperCase()}` };
				await Promise.all([
					cdp.send("Input.dispatchKeyEvent", { type: "keyDown", ...key, text }),
					cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...key }),
				]);
			} else if (compose) {
				await cdp.send("Input.imeSetComposition", { text, selectionStart: 1, selectionEnd: 1 });
			} else await cdp.send("Input.insertText", { text });
			return time;
		}),
	);
	const result = await finish.evaluate(done => done());
	const host = machine();
	const label = [group ? "group" : "chat", load.name, language].join("/");
	expect(
		result.edits.map(edit => edit.value),
		label,
	).toEqual(steps.map(step => step.value));
	expect(result.staleFrames, label).toBe(0);
	expect(result.final, label).toBe(steps.at(-1)?.value);
	expect(result.commits, label).toBe(language === "ko" ? 12 : 0);
	expect(result.ticks > 0, label).toBe(load.streams > 0);
	expect(result.updates > 0, label).toBe(load.sidebar);
	await expect(field).toBeFocused();
	const samples = result.edits.map(({ input, value, frame, shown }, i) => {
		if (!frame || shown === undefined) throw new Error(`${label} missing frame ${i}`);
		return { value, shown, inputMs: input - sent[i], frameMs: frame - sent[i] };
	});
	const frame = distribution(samples.map(s => s.frameMs));
	const row = {
		label,
		host,
		frame,
		input: distribution(samples.map(s => s.inputMs)),
		ticks: result.ticks,
		updates: result.updates,
		coalesced: samples.filter(s => s.shown !== s.value).length,
		final: result.final,
		rtt: clock.rtt,
	};
	console.log(JSON.stringify(row));
	if (process.env.MOMO_TYPING_P95_MS)
		expect.soft(frame.p95, label).toBeLessThanOrEqual(Number(process.env.MOMO_TYPING_P95_MS));
	return { ...row, load, samples };
}

test("typing during concurrent replies and sidebar updates", async () => {
	test.skip(process.env.MOMO_TYPING !== "1", "Explicit typing audit");
	test.setTimeout(900_000);
	const cpu = Number(process.env.MOMO_TYPING_CPU ?? 1);
	const wanted = process.env.MOMO_TYPING_CASES?.split(",");
	const selected = cases.filter(row => !wanted || wanted.includes(row.name));
	expect(selected.length).toBeGreaterThan(0);
	const rows: (Awaited<ReturnType<typeof measure>> & { subject: string; round: number })[] = [];
	const browser = await chromium.launch();
	try {
		await withSubjects(async (origin, subject, round) => {
			console.log({ subject, round });
			for (const load of selected)
				for (const group of [false, true])
					for (const language of ["en", "ko"] as const) {
						const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
						const errors: string[] = [];
						page.on("pageerror", e => errors.push(e.message));
						try {
							await page.goto(
								`${origin}harness.html?platform=win32&lang=ko&quiet=bot-group&switch=${load.sessions - 3}&turns=1`,
							);
							rows.push({ subject, round, ...(await measure(page, load, group, language, cpu)) });
							expect(errors).toEqual([]);
						} finally {
							await page.context().close();
						}
					}
		});
	} finally {
		await closeBrowser(browser);
		const path = test.info().outputPath("typing.json");
		await writeFile(
			path,
			JSON.stringify({
				chromium: browser.version(),
				cpu,
				hidden: process.env.MOMO_TYPING_HIDE === "1",
				folded: process.env.MOMO_TYPING_FOLD === "1",
				rows,
			}),
		);
		await test.info().attach("typing.json", { path, contentType: "application/json" });
	}
});
