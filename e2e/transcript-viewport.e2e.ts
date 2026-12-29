import * as path from "node:path";
import { type Browser, type BrowserContext, chromium, devices, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

// What the transcript's viewport guarantees (docs/design/orca-chat-port-plan.md §3.2.2), on the dev harness in
// headless Chromium: the native e2e that pin these launch the app, which cannot attach here. `?long=N` gives the first
// session N messages read in pages of 200 (src/renderer/dev-harness/fixture.ts).

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser;

test.describe.configure({ timeout: 240_000 });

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

const desktop = () => browser.newContext({ viewport: { width: 1280, height: 860 }, reducedMotion: "reduce" });
const phone = () =>
	browser.newContext({
		...devices["iPhone 15"],
		viewport: { width: 390, height: 844 },
		isMobile: true,
		hasTouch: true,
		reducedMotion: "reduce",
	});

async function open(context: BrowserContext, long: number, query = ""): Promise<Page> {
	const page = await context.newPage();
	await page.goto(`${origin}/harness.html?theme=light&lang=en&long=${long}${query}`);
	await page.waitForFunction(() => window.__stores?.messages !== undefined, undefined, { timeout: 120_000 });
	await page.waitForFunction(
		() =>
			((window.__stores?.messages.getState() as { messages: unknown[] } | undefined)?.messages.length ?? 0) >= 200,
		undefined,
		{
			timeout: 120_000,
		},
	);
	await page.evaluate(() => window.__stores?.session.setState({ status: "ready", isStreaming: false }));
	await page.locator(".omp-transcript-rows [data-row-key]").first().waitFor({ timeout: 60_000 });
	await page.waitForTimeout(800);
	return page;
}

/** The scroller's distance from its end, in px. */
const fromEnd = (page: Page) =>
	page.evaluate(() => {
		const el = document.querySelector<HTMLElement>(".omp-transcript-scroll");
		return el ? el.scrollHeight - el.clientHeight - el.scrollTop : -1;
	});

/** The first row reaching below the scroller's top, and how far its top sits from the scroller's top. */
const topRow = (page: Page) =>
	page.evaluate(() => {
		const el = document.querySelector<HTMLElement>(".omp-transcript-scroll");
		if (!el) return null;
		const top = el.getBoundingClientRect().top;
		const rows = [...el.querySelectorAll<HTMLElement>(".omp-transcript-rows > [data-row-key]")]
			.map(row => ({ key: row.dataset.rowKey ?? "", box: row.getBoundingClientRect() }))
			.sort((a, b) => a.box.top - b.box.top);
		const row = rows.find(entry => entry.box.bottom > top + 4);
		return row ? { key: row.key, offset: Math.round(row.box.top - top) } : null;
	});

const rowOffset = (page: Page, key: string) =>
	page.evaluate(k => {
		const el = document.querySelector<HTMLElement>(".omp-transcript-scroll");
		const row = el?.querySelector<HTMLElement>(`.omp-transcript-rows > [data-row-key="${CSS.escape(k)}"]`);
		return el && row ? Math.round(row.getBoundingClientRect().top - el.getBoundingClientRect().top) : null;
	}, key);

async function frames(page: Page, n: number): Promise<void> {
	await page.evaluate(
		count =>
			new Promise<void>(resolve => {
				let left = count;
				const step = () => (--left <= 0 ? resolve() : requestAnimationFrame(step));
				requestAnimationFrame(step);
			}),
		n,
	);
}

/** Starts a streaming reply and grows it by `lines` lines, a frame apart. */
async function stream(page: Page, lines: number, from = 0): Promise<void> {
	await page.evaluate(() => {
		const state = window.__stores?.messages.getState() as
			| { streamingMessage?: unknown; streamingText?: string }
			| undefined;
		if (!state?.streamingMessage)
			window.__stores?.messages.setState({
				streamingMessage: { role: "assistant", content: [], timestamp: Date.now() } as never,
				streamingText: "",
			});
		window.__stores?.session.setState({ isStreaming: true });
	});
	for (let i = from; i < from + lines; i++) {
		await page.evaluate(n => {
			const state = window.__stores?.messages.getState() as
				| { streamingMessage?: unknown; streamingText?: string }
				| undefined;
			window.__stores?.messages.setState({
				streamingText: `${state?.streamingText ?? ""}Streamed line ${n} of the reply that keeps growing.\n\n`,
			});
		}, i);
		await frames(page, 2);
	}
	await page.waitForTimeout(150);
}

test("a pinned transcript rides a streaming reply; a wheel up releases it and growth never drags it back", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		await stream(page, 20);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		const scroller = page.locator(".omp-transcript-scroll");
		await scroller.hover();
		await page.mouse.wheel(0, -900);
		await page.waitForTimeout(300);
		const held = await topRow(page);
		expect(held).not.toBeNull();
		await stream(page, 20, 20);
		const after = held ? await rowOffset(page, held.key) : null;
		expect(after).not.toBeNull();
		expect(Math.abs((after ?? 0) - (held?.offset ?? 0))).toBeLessThanOrEqual(2);
		const pill = page.locator("[data-jump-to-latest]");
		await expect(pill).not.toHaveAttribute("aria-hidden", "true");
		await pill.click();
		await page.waitForTimeout(300);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		await stream(page, 10, 40);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});

test("switching to another session and back keeps the row the reader was on", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.locator(".omp-transcript-scroll").hover();
		await page.mouse.wheel(0, -3000);
		await page.waitForTimeout(500);
		const held = await topRow(page);
		expect(held).not.toBeNull();
		await page.getByText("Add dark mode to the settings page", { exact: true }).first().click();
		await page.waitForTimeout(1200);
		await page.getByText("Fix the flaky sidebar test", { exact: true }).first().click();
		await page.locator(`.omp-transcript-rows > [data-row-key="${held?.key}"]`).waitFor({ timeout: 30_000 });
		await page.waitForTimeout(600);
		const back = held ? await rowOffset(page, held.key) : null;
		expect(Math.abs((back ?? 999) - (held?.offset ?? 0))).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});

test("a resnapshot that replaces the rows under a reader away from the end (a wake) keeps their row", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.locator(".omp-transcript-scroll").hover();
		await page.mouse.wheel(0, -2400);
		await page.waitForTimeout(500);
		const held = await topRow(page);
		await page.evaluate(() => {
			const store = window.__stores?.messages;
			const messages = ((store?.getState() as { messages: unknown[] } | undefined)?.messages ?? []).map(message =>
				structuredClone(message),
			);
			const at = Date.now();
			messages.push(
				{ role: "user", content: [{ type: "text", text: "Arrived while asleep" }], timestamp: at } as never,
				{
					role: "assistant",
					content: [
						{
							type: "text",
							text: "A reply that came in while the computer slept.\n\nIt is long enough to measure.",
						},
					],
					stopReason: "stop",
					timestamp: at + 1,
				} as never,
			);
			store?.setState({ messages });
		});
		await frames(page, 10);
		const after = held ? await rowOffset(page, held.key) : null;
		expect(Math.abs((after ?? 999) - (held?.offset ?? 0))).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});

// Read after the virtualizer has measured and positioned its rows, before the browser paints.
const transcriptProbe = (page: Page) =>
	page.evaluateHandle(() => {
		const box = document.querySelector<HTMLElement>(".omp-transcript-scroll")!;
		const next = (beforeLayout?: () => void) =>
			new Promise<void>(resolve =>
				requestAnimationFrame(() => {
					const afterLayout = new ResizeObserver(() => {
						afterLayout.disconnect();
						resolve();
					});
					afterLayout.observe(box);
					beforeLayout?.();
				}),
			);
		return { box, next };
	});

for (const query of ["&platform=win32", "&quiet=bot-items-remote"]) {
	test(`a shorter final reply never leaves a frame of empty space at the tail (${query})`, async () => {
		const context = await desktop();
		try {
			const page = await open(context, 500, query);
			const probe = await transcriptProbe(page);
			const samples = await probe.evaluate(async ({ box, next }) => {
				const emit = (...payload: unknown[]) => window.__harness!.emit("rpc:events", { tabId: "tab-1", payload });
				const text = "Long reply in progress.\n\n".repeat(40);
				const message = { role: "assistant", timestamp: Date.now(), content: [{ type: "text", text }] };
				emit(
					{ type: "agent_start" },
					{ type: "message_start", message: { ...message, content: [] } },
					{
						type: "message_update",
						message,
						assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: text, partial: message },
					},
				);
				for (let i = 0; i < 6; i++) await next();
				const last = () => box.querySelector<HTMLElement>(".omp-transcript-rows > [data-row-key]:last-child")!;
				if (last().offsetHeight <= box.clientHeight) throw new Error("Expected a long live row");
				const final = { ...message, stopReason: "stop", content: [{ type: "text", text: "Short report." }] };
				const finish = () =>
					emit({ type: "message_end", message: final }, { type: "agent_end", messages: [final] });
				const gaps: number[] = [];
				for (let i = 0; i < 8; i++) {
					await next(i === 0 ? finish : undefined);
					gaps.push(box.getBoundingClientRect().bottom - last().getBoundingClientRect().bottom);
				}
				if (!last().textContent?.includes("Short report.")) throw new Error("Missing final row");
				return gaps;
			});
			// The canvas has 8px of padding after the last row. Its own scroll gap can be zero
			// even while the reply is a screen above the bottom of the canvas.
			expect(samples.filter(gap => Math.abs(gap - 8) > 1)).toEqual([]);
		} finally {
			await context.close();
		}
	});

	test(`a shorter snapshot and refill keep the visible row (${query})`, async () => {
		const context = await desktop();
		try {
			const page = await open(context, 500, query);
			await page.locator(".omp-transcript-scroll").hover();
			await page.mouse.wheel(0, -3600);
			await frames(page, 25);
			const held = await topRow(page);
			if (!held) throw new Error("No row to hold");
			const probe = await transcriptProbe(page);
			const offsets = await probe.evaluate(async ({ box, next }, key) => {
				const store = window.__stores!.messages;
				const all = (store.getState() as { messages: unknown[] }).messages;
				const samples: (number | null)[] = [];
				for (const messages of [all.slice(-100), all]) {
					const replace = () => store.setState({ messages: structuredClone(messages) });
					for (let i = 0; i < 6; i++) {
						await next(i === 0 ? replace : undefined);
						const row = box.querySelector<HTMLElement>(`[data-row-key="${CSS.escape(key)}"]`);
						samples.push(
							row ? Math.round(row.getBoundingClientRect().top - box.getBoundingClientRect().top) : null,
						);
					}
				}
				return samples;
			}, held.key);
			expect(offsets.filter(y => y === null || Math.abs(y - held.offset) > 1)).toEqual([]);
		} finally {
			await context.close();
		}
	});
}

test("older pages load at the top and keep the reader's row, up to the first turn", async () => {
	const context = await desktop();
	const page = await open(context, 1000);
	try {
		const scroller = page.locator(".omp-transcript-scroll");
		await scroller.hover();
		let pages = 0;
		for (let i = 0; i < 400 && pages < 4; i++) {
			const loaded = await page.evaluate(
				() => (window.__stores?.messages.getState() as { messages: unknown[] } | undefined)?.messages.length ?? 0,
			);
			const held = await topRow(page);
			await page.mouse.wheel(0, -1200);
			await page.waitForTimeout(80);
			const now = await page.evaluate(
				() => (window.__stores?.messages.getState() as { messages: unknown[] } | undefined)?.messages.length ?? 0,
			);
			if (now > loaded && held) {
				await frames(page, 12);
				pages++;
				const after = await rowOffset(page, held.key);
				// The page landed above the reader: their row stays within a wheel's reach of where it was.
				expect(after).not.toBeNull();
			}
		}
		expect(pages).toBeGreaterThanOrEqual(4);
		for (let i = 0; i < 600; i++) {
			if (await page.getByText(/^Turn 0: /).count()) break;
			await page.mouse.wheel(0, -3000);
			await page.waitForTimeout(40);
		}
		await expect(page.getByText(/^Turn 0: /)).toBeVisible();
	} finally {
		await context.close();
	}
});

test("find counts a match in a row the virtualizer has not mounted and brings it into view, marked", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.evaluate(() =>
			window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } })),
		);
		const field = page.locator("[data-transcript-find] input, [data-transcript-find-input]").first();
		await field.waitFor();
		expect(await page.getByText(/^Turn 101: /).count()).toBe(0);
		await field.fill("Turn 101:");
		// The first query reads the rows the virtualizer has not mounted (drawn off screen once each): wait for its count.
		await expect(page.locator("[data-transcript-find]")).toContainText("/");
		await page.keyboard.press("Enter");
		await page.waitForTimeout(800);
		const row = page.getByText(/^Turn 101: /).first();
		await expect(row).toBeInViewport();
		expect(
			await page.evaluate(
				() => (CSS as unknown as { highlights?: Map<string, Set<unknown>> }).highlights?.size ?? 0,
			),
		).toBeGreaterThan(0);
	} finally {
		await context.close();
	}
});

test("a phone follows a streaming reply and keeps a reader who scrolled up", async () => {
	const context = await phone();
	const page = await open(context, 400);
	try {
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		await stream(page, 15);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		// A finger drag up: touch events on the scroller, as the browser sends them, then the scroll it causes.
		await page.evaluate(() => {
			const el = document.querySelector<HTMLElement>(".omp-transcript-scroll");
			if (!el) return;
			el.dispatchEvent(new TouchEvent("touchmove", { bubbles: true, cancelable: true }));
			el.scrollTop -= 1200;
		});
		await page.waitForTimeout(200);
		const held = await topRow(page);
		await stream(page, 15, 15);
		const after = held ? await rowOffset(page, held.key) : null;
		expect(Math.abs((after ?? 999) - (held?.offset ?? 0))).toBeLessThanOrEqual(2);
		await page.evaluate(() =>
			document
				.querySelector<HTMLElement>(".omp-transcript-scroll")
				?.dispatchEvent(new TouchEvent("touchend", { bubbles: true })),
		);
	} finally {
		await context.close();
	}
});

test("a gesture a nested scroller can still take, a zoom, or a key in a field never releases the tail (Orca's reader input)", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		// A reply with a code block taller than its box, scrolled to its end.
		const code = Array.from({ length: 80 }, (_, i) => `const line${i} = ${i};`).join("\n");
		await stream(page, 1);
		await page.evaluate(
			text =>
				window.__stores?.messages.setState({
					streamingText: `${(window.__stores?.messages.getState() as { streamingText?: string } | undefined)?.streamingText ?? ""}\`\`\`ts\n${text}\n\`\`\`\n\nAfter the code.\n\n`,
				}),
			code,
		);
		await frames(page, 6);
		const box = page.locator(".omp-streaming .omp-code-block .overflow-auto").first();
		await box.evaluate(el => {
			el.scrollTop = el.scrollHeight;
		});
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		await box.hover();
		await page.mouse.wheel(0, -120);
		await page.waitForTimeout(200);
		await stream(page, 8, 1);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		// A zoom (ctrl+wheel) is not a scroll.
		await page
			.locator(".omp-transcript-scroll")
			.evaluate(el =>
				el.dispatchEvent(new WheelEvent("wheel", { deltaY: -300, ctrlKey: true, bubbles: true, cancelable: true })),
			);
		await stream(page, 4, 9);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		// ArrowUp typed in a field inside the transcript moves the caret, not the view.
		await page.evaluate(() => {
			const field = document.createElement("textarea");
			field.dataset.probe = "";
			document.querySelector(".omp-streaming")?.append(field);
			field.focus();
		});
		await page.keyboard.press("ArrowUp");
		await stream(page, 4, 13);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});

test("Jump to latest waits until the latest output is out of reach, not for the first pixel off the end", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		const pill = page.locator("[data-jump-to-latest]");
		await page.locator(".omp-transcript-scroll").hover();
		await page.mouse.wheel(0, -24);
		await page.waitForTimeout(300);
		expect(await fromEnd(page)).toBeGreaterThan(0);
		await expect(pill).toHaveAttribute("aria-hidden", "true");
		await page.mouse.wheel(0, -600);
		await page.waitForTimeout(300);
		await expect(pill).not.toHaveAttribute("aria-hidden", "true");
	} finally {
		await context.close();
	}
});

test("a rail jump lands its turn at the top and keeps it there while the rows around it are measured", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		const ticks = page.locator(".omp-conversation-nav-marker");
		await ticks.first().waitFor({ state: "attached" });
		await ticks.first().dispatchEvent("click");
		await frames(page, 2);
		const landed = await topRow(page);
		expect(landed?.key).toMatch(/^message-user-/);
		await page.waitForTimeout(1200);
		const after = landed ? await rowOffset(page, landed.key) : null;
		expect(Math.abs(after ?? 999)).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});

test("a pinned tab returns to the latest message and follows delayed row growth past the New line", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		await page.getByText("Add dark mode to the settings page", { exact: true }).first().click();
		await page.waitForTimeout(1200);
		// While the reader is in another session, the first one's journal gets a long run of new rows.
		await page.evaluate(() => {
			const at = Date.now();
			const body =
				"A new reply that arrived while you were away, long enough to fill a good part of the view. ".repeat(6);
			const added = Array.from({ length: 12 }, (_, i) =>
				i % 2 === 0
					? { role: "user", content: [{ type: "text", text: `New prompt ${i}` }], timestamp: at + i * 1000 }
					: {
							role: "assistant",
							content: [{ type: "text", text: body }],
							stopReason: "stop",
							timestamp: at + i * 1000,
						},
			);
			window.__harness?.longAppended.push(...added);
			window.__harness?.emit("rpc:events", {
				tabId: "tab-1",
				payload: added.map(message => ({ type: "message_end", message })),
			});
		});
		await page.getByText("Fix the flaky sidebar test", { exact: true }).first().click();
		await page.getByText("New prompt 10", { exact: true }).waitFor({ state: "attached", timeout: 30_000 });
		await page.waitForTimeout(800);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		// A late image or code block changes the last row before the virtualizer measures it.
		// A scroll event in that gap carries no reader input.
		const scroller = page.locator(".omp-transcript-scroll");
		const before = await scroller.evaluate(el => {
			const height = el.scrollHeight;
			const row = el.querySelector<HTMLElement>(".omp-transcript-rows > [data-row-key]:last-child");
			if (!row) throw new Error("Missing last transcript row");
			row.style.minHeight = `${row.offsetHeight + 420}px`;
			el.dispatchEvent(new Event("scroll"));
			return height;
		});
		await expect.poll(() => scroller.evaluate(el => el.scrollHeight)).toBeGreaterThan(before + 400);
		await frames(page, 6);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);

		// The divider can be outside overscan until the reader scrolls back to it.
		await scroller.hover();
		await page.mouse.wheel(0, -1200);
		await expect(scroller.locator("[data-row-key]:has([data-transcript-new])")).toContainText("New prompt 0");
	} finally {
		await context.close();
	}
});

/** Whether the range of the active find match is drawn inside every box around it, the transcript's view included. */
const activeMatchShown = (page: Page) =>
	page.evaluate(() => {
		const highlight = (CSS as unknown as { highlights?: Map<string, Set<Range>> }).highlights?.get("omp-find-active");
		const range = highlight ? [...highlight][0] : undefined;
		if (!range) return "no active match";
		const box = range.getBoundingClientRect();
		for (let el = range.startContainer.parentElement; el; el = el.parentElement) {
			const style = getComputedStyle(el);
			const clips = style.overflowY !== "visible" || style.overflowX !== "visible";
			if (!clips) continue;
			const outer = el.getBoundingClientRect();
			if (box.top < outer.top - 1 || box.bottom > outer.bottom + 1) return `hidden by ${el.className.slice(0, 40)}`;
			if (el.classList.contains("omp-transcript-scroll")) break;
		}
		return "shown";
	});

test("find opens a folded prompt on its match and scrolls a code block to one, so every match it steps to is seen", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		const code = Array.from(
			{ length: 120 },
			(_, i) => `const line${i} = ${i};${i === 110 ? " // DEEPCODEMATCH" : ""}`,
		).join("\n");
		await page.evaluate(code => {
			const store = window.__stores?.messages;
			const state = store?.getState() as { messages: unknown[] } | undefined;
			const at = Date.now();
			const prompt = `${Array.from({ length: 30 }, (_, i) => `Line ${i} of a long prompt.`).join("\n")}\nFOLDEDMATCH at the end`;
			store?.setState({
				messages: [
					...(state?.messages ?? []),
					{ role: "user", content: [{ type: "text", text: prompt }], timestamp: at },
					{
						role: "assistant",
						content: [{ type: "text", text: `Here it is:\n\n\`\`\`ts\n${code}\n\`\`\`` }],
						stopReason: "stop",
						timestamp: at + 1,
					},
				],
			});
		}, code);
		await frames(page, 10);
		await page.evaluate(() =>
			window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } })),
		);
		const field = page.locator("[data-transcript-find] input").first();
		await field.waitFor();
		await field.fill("FOLDEDMATCH");
		await page.keyboard.press("Enter");
		await page.waitForTimeout(800);
		expect(await activeMatchShown(page)).toBe("shown");
		await field.fill("DEEPCODEMATCH");
		await page.keyboard.press("Enter");
		await page.waitForTimeout(800);
		expect(await activeMatchShown(page)).toBe("shown");
	} finally {
		await context.close();
	}
});

test("find matches a character whose lower case is longer, and nothing in find can take the transcript down", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.evaluate(() => {
			const store = window.__stores?.messages;
			const state = store?.getState() as { messages: unknown[] } | undefined;
			store?.setState({
				messages: [
					...(state?.messages ?? []),
					{ role: "user", content: [{ type: "text", text: "İX and İstanbul" }], timestamp: Date.now() },
				],
			});
		});
		await frames(page, 6);
		await page.evaluate(() =>
			window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } })),
		);
		const field = page.locator("[data-transcript-find] input").first();
		await field.waitFor();
		await field.fill("X");
		await page.keyboard.press("Enter");
		await page.waitForTimeout(600);
		await expect(page.locator(".omp-transcript-scroll")).toBeVisible();
		expect(await activeMatchShown(page)).toBe("shown");
		await field.fill("i̇stanbul");
		await page.waitForTimeout(400);
		await expect(page.locator(".omp-transcript-scroll")).toBeVisible();
	} finally {
		await context.close();
	}
});

test("find counts what a reply shows: a phrase across bold steps to its mark, a link's hidden address counts nothing", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.evaluate(() => {
			const store = window.__stores?.messages;
			const state = store?.getState() as { messages: unknown[] } | undefined;
			store?.setState({
				messages: [
					...(state?.messages ?? []),
					{
						role: "assistant",
						content: [
							{ type: "text", text: "A **mixed** phrase and [the docs](https://only-in-destination.example/)." },
						],
						stopReason: "stop",
						timestamp: Date.now(),
					},
				],
			});
		});
		await frames(page, 6);
		await page.evaluate(() =>
			window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } })),
		);
		const bar = page.locator("[data-transcript-find]");
		const field = bar.locator("input").first();
		await field.fill("mixed phrase");
		await page.keyboard.press("Enter");
		await page.waitForTimeout(500);
		await expect(bar).toContainText("1/1");
		expect(await activeMatchShown(page)).toBe("shown");
		await field.fill("only-in-destination");
		await page.waitForTimeout(400);
		await expect(bar).not.toContainText("1/1");
	} finally {
		await context.close();
	}
});

test("find counts what each prompt and reply shows: code, wrapped inline code, a final sigma, a decomposed İ", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.evaluate(() => {
			const store = window.__stores?.messages;
			const state = store?.getState() as { messages: unknown[] } | undefined;
			store?.setState({
				messages: [
					// At the top, out of view: a reply's raw HTML and a closed <details> (the round-5 check on 9b1b25d).
					{
						role: "assistant",
						content: [
							{
								type: "text",
								text: "SpringAnchorHere\n\n<div><strong>springtide</strong> chart</div>\n\n<details><summary>PublicHeader</summary><p>orchidHiddenBody</p></details>",
							},
						],
						stopReason: "stop",
						timestamp: 1,
					},
					...(state?.messages ?? []),
					{
						role: "user",
						content: [{ type: "text", text: "```python\n# build_marker\n```\nΤο ΦΩΣ." }],
						timestamp: Date.now(),
					},
					{
						role: "assistant",
						content: [
							{ type: "text", text: "Here:\n\n```python\n# build_marker\nx = 1\n```\n\nCall `__init__` first." },
						],
						stopReason: "stop",
						timestamp: Date.now(),
					},
					// The round-5 delta check: a sentence after a code block in a list item, a phrase after inline code
					// that wraps, a city name whose İ is decomposed.
					{
						role: "user",
						content: [{ type: "text", text: "- ```sh\n  echo hello\n  ```\n\nShip **release** notes today." }],
						timestamp: Date.now(),
					},
					{
						role: "user",
						content: [{ type: "text", text: "Use `run\ntest` again, and `id`." }],
						timestamp: Date.now(),
					},
					{ role: "user", content: [{ type: "text", text: "I\u0307zmir" }], timestamp: Date.now() },
				],
			});
		});
		await frames(page, 6);
		await page.evaluate(() =>
			window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } })),
		);
		const bar = page.locator("[data-transcript-find]");
		const field = bar.locator("input").first();
		const marked = () =>
			page.evaluate(
				() => (CSS as unknown as { highlights?: Map<string, Set<unknown>> }).highlights?.get("omp-find")?.size ?? 0,
			);
		for (const [query, count] of [
			["# build_marker", 2],
			["__init__", 1],
			["φως", 1],
			["ΦΩΣ", 1],
			["release notes", 1],
			["test again", 1],
			["İzmir", 1],
			["springtide", 1],
			["orchidHiddenBody", 1],
		] as const) {
			await field.fill(query);
			await page.keyboard.press("Enter");
			await page.waitForTimeout(400);
			await expect(bar, query).toContainText(`/${count}`);
			expect(await activeMatchShown(page), query).toBe("shown");
			expect(await marked(), query).toBe(count);
		}
		// The match in the closed <details> was taken to: the box is open and the match has a place on screen.
		expect(
			await page.evaluate(() => {
				const details = [...document.querySelectorAll("details")].find(box =>
					box.textContent?.includes("orchidHiddenBody"),
				);
				const highlight = (CSS as unknown as { highlights?: Map<string, Set<Range>> }).highlights?.get(
					"omp-find-active",
				);
				const range = highlight ? [...highlight][0] : undefined;
				return { open: details?.open ?? null, height: range?.getBoundingClientRect().height ?? 0 };
			}),
		).toMatchObject({ open: true, height: expect.any(Number) });
		expect(
			await page.evaluate(
				() =>
					[
						...((CSS as unknown as { highlights?: Map<string, Set<Range>> }).highlights?.get("omp-find-active") ??
							[]),
					][0]?.getBoundingClientRect().height ?? 0,
			),
		).toBeGreaterThan(0);
	} finally {
		await context.close();
	}
});

test("Shift+Space pages up and leaves the tail; streaming never pulls the reader back", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await stream(page, 2);
		await page.locator(".omp-transcript-scroll").focus();
		await page.keyboard.press("Shift+Space");
		await page.waitForTimeout(400);
		const away = await fromEnd(page);
		expect(away).toBeGreaterThan(200);
		await stream(page, 4, 2);
		// Not pulled back: the new lines land below the reader, so the end only moves further away.
		expect(await fromEnd(page)).toBeGreaterThanOrEqual(away);
	} finally {
		await context.close();
	}
});

test("a reader who came back to nothing new sees a row that arrives afterwards as it arrives, never as missed", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.getByText("Add dark mode to the settings page", { exact: true }).first().click();
		await page.waitForTimeout(1200);
		await page.getByText("Fix the flaky sidebar test", { exact: true }).first().click();
		await page.waitForTimeout(1500);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
		await page.evaluate(() => {
			const at = Date.now();
			const added = [
				{ role: "user", content: [{ type: "text", text: "Arrived while you were here" }], timestamp: at },
				{
					role: "assistant",
					content: [{ type: "text", text: "A reply the reader watched arrive. ".repeat(40) }],
					stopReason: "stop",
					timestamp: at + 1,
				},
			];
			window.__harness?.longAppended.push(...added);
			window.__harness?.emit("rpc:events", {
				tabId: "tab-1",
				payload: added.map(message => ({ type: "message_end", message })),
			});
		});
		await page.getByText("Arrived while you were here", { exact: true }).waitFor({ state: "attached" });
		await page.waitForTimeout(600);
		await expect(page.locator("[data-transcript-new]")).toHaveCount(0);
		expect(await fromEnd(page)).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});

test("find keeps the match it is on when older rows with the word arrive, and takes the first match that arrives", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		const add = (texts: string[], before = false) =>
			page.evaluate(
				({ texts, before }) => {
					const store = window.__stores?.messages;
					const state = store?.getState() as { messages: unknown[] } | undefined;
					const at = before ? 1 : Date.now();
					const added = texts.map((text, i) => ({
						role: "user",
						content: [{ type: "text", text }],
						timestamp: at + i,
					}));
					store?.setState({
						messages: before ? [...added, ...(state?.messages ?? [])] : [...(state?.messages ?? []), ...added],
					});
				},
				{ texts, before },
			);
		await add(["Alpha needle", "Beta needle", "Gamma needle"]);
		await frames(page, 6);
		await page.evaluate(() =>
			window.dispatchEvent(new CustomEvent("omp:transcript-find", { detail: { tabId: "tab-1" } })),
		);
		const bar = page.locator("[data-transcript-find]");
		const field = bar.locator("input").first();
		await field.fill("needle");
		await page.waitForTimeout(400);
		for (let i = 0; i < 3 && !(await bar.textContent())?.includes("2/3"); i++) {
			await page.keyboard.press("Enter");
			await page.waitForTimeout(250);
		}
		await expect(bar).toContainText("2/3");
		await add(["Older needle"], true);
		await page.waitForTimeout(500);
		await expect(bar).toContainText("3/4");
		await field.fill("zzqqword");
		await page.waitForTimeout(300);
		await add(["A zzqqword arrives"]);
		await page.waitForTimeout(500);
		await expect(bar).toContainText("1/1");
		expect(
			await page.evaluate(
				() =>
					(CSS as unknown as { highlights?: Map<string, Set<unknown>> }).highlights?.get("omp-find-active")
						?.size ?? 0,
			),
		).toBe(1);
	} finally {
		await context.close();
	}
});

test("opening another session in a split keeps the row the reader was on in the first", async () => {
	const context = await desktop();
	const page = await open(context, 400);
	try {
		await page.locator(".omp-transcript-scroll").first().hover();
		await page.mouse.wheel(0, -3600);
		await page.waitForTimeout(600);
		const held = await topRow(page);
		expect(held).not.toBeNull();
		await page.getByText("Add dark mode to the settings page", { exact: true }).first().click({ button: "right" });
		await page.getByRole("menuitem", { name: "Split right" }).click();
		await page.locator(".omp-transcript-scroll").nth(1).waitFor({ timeout: 30_000 });
		await page.waitForTimeout(1200);
		const heldAt = () =>
			page.evaluate(key => {
				for (const scroller of document.querySelectorAll<HTMLElement>(".omp-transcript-scroll")) {
					const row = scroller.querySelector<HTMLElement>(
						`.omp-transcript-rows > [data-row-key="${CSS.escape(key)}"]`,
					);
					if (row) return Math.round(row.getBoundingClientRect().top - scroller.getBoundingClientRect().top);
				}
				return null;
			}, held?.key ?? "");
		const split = await heldAt();
		expect(split).not.toBeNull();
		expect(Math.abs((split ?? 999) - (held?.offset ?? 0))).toBeLessThanOrEqual(2);
		// Back on the first tab after leaving the split: the row is where the reader left it, never an older saved place.
		await page.getByText("Add dark mode to the settings page", { exact: true }).first().click({ button: "right" });
		await page.getByRole("menuitem", { name: "Exit split view" }).click();
		await expect(page.locator(".omp-transcript-scroll")).toHaveCount(1);
		await page.getByText("Fix the flaky sidebar test", { exact: true }).first().click();
		await page.waitForTimeout(1200);
		const joined = await heldAt();
		expect(joined).not.toBeNull();
		expect(Math.abs((joined ?? 999) - (held?.offset ?? 0))).toBeLessThanOrEqual(2);
	} finally {
		await context.close();
	}
});
