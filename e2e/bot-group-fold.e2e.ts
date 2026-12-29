/**
 * A long post between bots in a group's room (#1041, #1044), on the dev harness (`?quiet=bot-group&groups=talk`): folded, it is
 * two lines high with Show more at the end of the second; opened, Show less stands under its words. A short one has
 * neither, and a member that had nothing to add is not told under the post, one that failed is. Chromium and WebKit,
 * 1280×860 and 390×844. MOMO_GROUP_FOLD_SHOTS=<dir> writes captures. Also checks Jump to latest beside an
 * expanded post. BotRoom.test.tsx covers scroll tracking and posts arriving while reading.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test, webkit } from "@playwright/test";
import sharp from "sharp";
import { createServer, type ViteDevServer } from "vite";
import { closeBrowser, launchBrowser } from "./harness";

const SHOTS = process.env.MOMO_GROUP_FOLD_SHOTS;
const ENGINES = { chromium, webkit } as const;
const SIZES = { desktop: { width: 1280, height: 860 }, mobile: { width: 390, height: 844 } } as const;

let server: ViteDevServer | undefined;
let origin = "";
const browsers: Partial<Record<keyof typeof ENGINES, Browser>> = {};

test.beforeAll(async () => {
	if (SHOTS) await fs.mkdir(SHOTS, { recursive: true });
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
});

test.afterAll(async () => {
	for (const browser of Object.values(browsers)) await closeBrowser(browser);
	await server?.close();
});

for (const engine of ["chromium", "webkit"] as const)
	for (const size of ["desktop", "mobile"] as const)
		for (const [lang, theme] of [
			["ko", "light"],
			["ko", "dark"],
			["en", "light"],
		] as const)
			test(`Show more ends the second line (${engine}, ${size}, ${lang}, ${theme})`, async () => {
				test.setTimeout(180_000);
				browsers[engine] ??= await launchBrowser(ENGINES[engine]);
				const mobile = size === "mobile";
				const context = await browsers[engine].newContext({
					viewport: SIZES[size],
					reducedMotion: "reduce",
					deviceScaleFactor: 2,
					hasTouch: mobile,
				});
				const page = await context.newPage();
				const shot = async (view: string) => {
					if (!SHOTS) return;
					await page.screenshot({ path: path.join(SHOTS, `${view}-${size}-${theme}-${lang}-${engine}.png`) });
				};
				try {
					await page.goto(
						`${origin}/harness.html?theme=${theme}&lang=${lang}&quiet=bot-group&groups=talk${mobile ? "&web=1" : "&platform=darwin"}`,
					);
					await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
					await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
					if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
					await page.locator("[data-bot-group-row]").click();
					const room = page.locator("[data-bot-room]");
					const long = room.locator('[data-bot-room-post="2"] [data-bot-room-aside]');
					const toggle = long.locator("[data-bot-room-fold]");
					await expect(toggle).toHaveAttribute("aria-expanded", "false");

					/** The post's words and its button, in px from the top of the post's words. */
					const measure = () =>
						long.evaluate(aside => {
							const words = aside.querySelector(".omp-room-fold");
							const button = aside.querySelector("[data-bot-room-fold]");
							const first = words?.querySelector("p, .omp-md-p");
							if (!words || !button || !first) throw new Error("not drawn");
							const box = aside.getBoundingClientRect();
							const at = button.getBoundingClientRect();
							return {
								line: Number.parseFloat(getComputedStyle(first).lineHeight),
								height: box.height,
								words: words.getBoundingClientRect().height,
								top: at.top - box.top,
								bottom: at.bottom - box.top,
								fromEnd: box.right - at.right,
								pressed: document.elementFromPoint(at.left + 2, at.top + at.height / 2) === button,
							};
						});
					const folded = await measure();
					// The button adds no height: the post is as high as its two lines.
					expect(folded.height).toBeCloseTo(folded.words, 0);
					expect(Math.abs(folded.height - 2 * folded.line)).toBeLessThan(folded.line / 3);
					expect(folded.top).toBeGreaterThanOrEqual(folded.height - folded.line - 1);
					expect(folded.bottom).toBeLessThanOrEqual(folded.height + 1);
					expect(Math.abs(folded.fromEnd)).toBeLessThan(1);
					expect(folded.pressed).toBe(true);

					await expect(room.locator('[data-bot-room-post="3"] [data-bot-room-aside]')).toBeVisible();
					await expect(room.locator('[data-bot-room-post="3"] [data-bot-room-fold]')).toHaveCount(0);
					// Of the four asked, only the one that failed is told.
					await expect(room.locator("[data-bot-room-turn]")).toHaveCount(1);
					await expect(room.locator('[data-bot-room-turn="failed"]')).toContainText(
						lang === "ko" ? "일시정지된 봇이에요." : "This bot is paused.",
					);
					await room.locator('[data-bot-room-post="1"]').scrollIntoViewIfNeeded();
					await shot("folded");

					await toggle.focus();
					await page.keyboard.press("Enter");
					await expect(toggle).toHaveAttribute("aria-expanded", "true");
					await expect(toggle).toBeFocused();
					const whole = await measure();
					expect(whole.words).toBeGreaterThan(folded.words + folded.line);
					expect(whole.top).toBeGreaterThanOrEqual(whole.words - 1);
					await shot("whole");
					await toggle.click();
					expect((await measure()).height).toBeCloseTo(folded.height, 0);
				} finally {
					await context.close();
				}
			});

test("Jump to latest stays clear of a long expanded group reply", async () => {
	browsers.chromium ??= await launchBrowser(chromium);
	const page = await browsers.chromium.newPage({
		viewport: { width: 1452, height: 900 },
		deviceScaleFactor: 1.25,
		reducedMotion: "reduce",
	});
	try {
		const words = encodeURIComponent(`@Mina ${"Read this long reply one line at a time. ".repeat(120)}`);
		await page.goto(`${origin}/harness.html?quiet=bot-group&groups=talk&platform=darwin&lang=en&words=${words}`);
		await page.locator("[data-bot-group-row]").click();
		const post = page.locator('[data-bot-room-post="2"]');
		await post.locator("[data-bot-room-fold]").click();
		const messages = page.locator("[data-bot-room-messages]");
		await messages.evaluate(box => box.scrollTo(0, 0));
		const jump = page.getByRole("button", { name: "Jump to latest" });
		await expect(jump).toBeVisible();
		const arrow = await jump.boundingBox();
		const reply = await post.locator(".omp-room-aside").boundingBox();
		if (!arrow || !reply) throw new Error("Missing jump button or reply");
		expect(arrow.y).toBeGreaterThan(reply.y);
		expect(arrow.y + arrow.height).toBeLessThan(reply.y + reply.height);
		expect(arrow.x + arrow.width).toBeLessThanOrEqual(reply.x);
		await jump.press("Enter");
		await expect(jump).toHaveCount(0);
		expect(await messages.evaluate(box => box.scrollHeight - box.clientHeight - box.scrollTop)).toBeLessThan(1);
	} finally {
		await page.close();
	}
});

/** Second lines with words, a code block or a table up to their very end. A folded code block shows no bar. */
const FULL = {
	words: `@미나 ${"멤버 목록의 간격을 고치고 휴대폰 화면에서 이름이 잘리지 않는지 다시 확인했어요. ".repeat(12)}`,
	unbroken: `@미나 ${"https://example.com/a/very/long/address/that/never/breaks/".repeat(12)}`,
	code: `@미나 확인할 명령이에요.\n\n\`\`\`sh\n${"bun run check && bun run build && git diff --check; ".repeat(5)}\nbun test\nbun run dev\nbun run gate\n\`\`\``,
	table: `@미나\n\n| 화면 | 상태 | 메모 |\n| --- | --- | --- |\n${"| 휴대폰 멤버 목록 | 확인 | 이름이 잘리지 않아요 |\n".repeat(5)}`,
};

for (const engine of ["chromium", "webkit"] as const)
	for (const [size, theme] of [
		["desktop", "light"],
		["mobile", "dark"],
		// The other two only for their captures.
		...(SHOTS
			? ([
					["desktop", "dark"],
					["mobile", "light"],
				] as const)
			: []),
	] as const)
		test(`Show more never lies on the words of a full second line (${engine}, ${size}, ${theme})`, async () => {
			test.setTimeout(180_000);
			browsers[engine] ??= await launchBrowser(ENGINES[engine]);
			const mobile = size === "mobile";
			const context = await browsers[engine].newContext({
				viewport: SIZES[size],
				reducedMotion: "reduce",
				deviceScaleFactor: 2,
				hasTouch: mobile,
			});
			const page = await context.newPage();
			try {
				for (const [name, words] of Object.entries(FULL)) {
					await page.goto(
						`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-group&groups=talk&words=${encodeURIComponent(words)}${mobile ? "&web=1" : "&platform=darwin"}`,
					);
					await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
					await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
					if (mobile) await page.evaluate(() => window.__stores?.ui?.setState({ sidebarVisible: true }));
					await page.locator("[data-bot-group-row]").click();
					const long = page.locator('[data-bot-room-post="2"] [data-bot-room-aside]');
					await expect(long.locator("[data-bot-room-fold]"), name).toHaveText("더 보기");
					const box = await long.boundingBox();
					const more = await long.locator("[data-bot-room-fold]").boundingBox();
					if (!box || !more) throw new Error("not drawn");
					expect(more.y + more.height, name).toBeLessThanOrEqual(box.y + box.height + 1);
					expect(more.x + more.width, name).toBeLessThanOrEqual(box.x + box.width + 1);
					if (SHOTS)
						await page.locator("[data-bot-room-messages]").screenshot({
							path: path.join(SHOTS, `full-${name}-${size}-${theme}-${engine}.png`),
						});
					// Two lines of the same height whatever stands on them, and words on the second.
					const second = await long.locator(".omp-room-fold").evaluate(fold => {
						const { top, height } = fold.getBoundingClientRect();
						const line = Number.parseFloat(
							getComputedStyle(fold.querySelector("p, .omp-md-p") ?? fold).lineHeight,
						);
						const range = document.createRange();
						range.selectNodeContents(fold);
						const words = [...range.getClientRects()].some(rect => {
							const middle = rect.top + rect.height / 2 - top;
							return rect.width > 0 && rect.height > 8 && rect.height < 30 && middle > line && middle < 2 * line;
						});
						return { height, line, words };
					});
					expect(Math.abs(second.height - 2 * second.line), name).toBeLessThan(1.5);
					expect(second.words, name).toBe(true);
					// Without its own letters, what stands where they were is the page alone.
					await long.locator("[data-bot-room-fold]").evaluate(button => {
						button.style.color = "transparent";
					});
					const under = await page.screenshot({
						clip: { x: more.x, y: more.y, width: more.width, height: more.height },
					});
					const { channels } = await sharp(under).stats();
					for (const channel of channels) expect(channel.max - channel.min, name).toBeLessThanOrEqual(2);
				}
			} finally {
				await context.close();
			}
		});
