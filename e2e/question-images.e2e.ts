/**
 * The pictures of a bot's question over the composer, on the dev harness (`vite.harness.config.ts`,
 * `?quiet=bot-images`): one row of small thumbnails whatever it holds, the answers under it in view, the shared viewer
 * opened, stepped and closed by keys with the card still open, and a file that is gone in a few words. The page's
 * `fs.readImage` draws the samples; which bot and computer a read names is `SessionQuestionsCard.test.tsx`'s.
 * MOMO_QUESTION_IMAGES_SHOTS=<dir> writes captures.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, devices, expect, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.MOMO_QUESTION_IMAGES_SHOTS;

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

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
	browser = await chromium.launch();
});

test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});

/** Every named file reads as a drawn sample screen, but the banner, which is gone. */
async function drawSamples(page: Page): Promise<void> {
	await page.evaluate(() => {
		const draw = (seed: number) => {
			const canvas = document.createElement("canvas");
			canvas.width = 1600;
			canvas.height = 1000;
			const pen = canvas.getContext("2d");
			if (!pen) throw new Error("no canvas");
			const box = (color: string, x: number, y: number, w: number, h: number) => {
				pen.fillStyle = color;
				pen.beginPath();
				pen.roundRect(x, y, w, h, 16);
				pen.fill();
			};
			const hue = (seed * 67) % 360;
			box("#f4f5f7", 0, 0, 1600, 1000);
			box(`hsl(${hue} 45% 32%)`, 0, 0, 340, 1000);
			for (let row = 0; row < 6; row++) box("rgb(255 255 255 / 0.28)", 40, 60 + row * 80, 240, 32);
			box(`hsl(${hue} 60% 55%)`, 400, 60, 460, 56);
			for (let row = 0; row < 4; row++) {
				box("#ffffff", 400, 170 + row * 195, 1140, 165);
				box(`hsl(${(hue + row * 40) % 360} 60% 72%)`, 430, 200 + row * 195, 104, 104);
				box("#c9ced6", 570, 210 + row * 195, 420, 30);
				box("#e1e4e9", 570, 262 + row * 195, 700, 24);
			}
			return canvas.toDataURL("image/png");
		};
		window.omp.fs.readImage = async (file: string) => {
			const seed = file.startsWith("momo-image:") ? Number(file[11]) : Number(/0(\d)-compare/.exec(file)?.[1] ?? 0);
			if (!seed) return { ok: false, dataUrl: null, mime: null, size: 0, error: "ENOENT" };
			return { ok: true, dataUrl: draw(seed + 2), mime: "image/png", size: 1 };
		};
	});
}

for (const shell of ["desktop", "phone"] as const)
	for (const theme of ["light", "dark"] as const)
		test(`a question's pictures ${shell} ${theme}`, async () => {
			test.setTimeout(180_000);
			if (!browser) throw new Error("no browser");
			const phone = shell === "phone";
			const context = await browser.newContext({
				...(phone ? devices["iPhone 15"] : {}),
				viewport: phone ? { width: 390, height: 844 } : { width: 1180, height: 760 },
				deviceScaleFactor: 2,
				reducedMotion: "reduce",
			});
			const page = await context.newPage();
			const shoot = async (name: string) => {
				if (!SHOTS) return;
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `question-images-${name}-${shell}-${theme}.png`) });
			};
			try {
				await page.goto(`${origin}/harness.html?theme=${theme}&lang=ko&quiet=bot-images`);
				await page.locator("[data-bot-questions-bar]").waitFor({ timeout: 90_000 });
				await drawSamples(page);
				await page.locator("[data-bot-questions-bar]").click();
				const card = page.locator("[data-bot-question-card]");
				const thumbs = card.locator("[data-question-images] [data-zoomable-image]");
				const viewer = page.locator("[data-image-viewer-head]");
				/** The row is one line, no answer left the window, and nothing reaches past the page's side. */
				const compact = async () => {
					const row = await card.locator("[data-question-images]").boundingBox();
					expect(row?.height).toBeLessThanOrEqual(72);
					for (const choice of await card.locator("[data-choice]").all()) await expect(choice).toBeInViewport();
					expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
				};

				// Only paths in the words, as older questions have them: the second file has just its name.
				await expect(card).toHaveAttribute("data-bot-question-card", "ask-126");
				await expect(thumbs).toHaveCount(2);
				await expect(card.locator("[data-question-text]")).not.toContainText("AppData");
				await compact();
				await shoot("several");
				await thumbs.first().focus();
				await page.keyboard.press("Enter");
				await expect(viewer).toContainText("01-compare-accounts-ko.png");
				// A phone's viewer is a sheet, stepped by its buttons or a swipe.
				if (phone) await page.locator('[data-image-step="next"]').tap();
				else await page.keyboard.press("ArrowRight");
				await expect(viewer).toContainText("02-compare-providers-ko.png");
				await shoot("viewer");
				// A digit is the card's quick reply only while the card has the keys.
				await page.keyboard.press("1");
				await page.keyboard.press("Escape");
				await expect(viewer).toHaveCount(0);
				await expect(card).toHaveAttribute("data-bot-question-card", "ask-126");
				await expect(thumbs.first()).toBeFocused();

				await card.locator("[data-bot-question-next]").click();
				await expect(card).toHaveAttribute("data-bot-question-card", "ask-127");
				await expect(thumbs).toHaveCount(1);
				await compact();
				await shoot("one");

				// More than the width holds scroll sideways; a file that is gone leaves its question answerable.
				await card.locator("[data-bot-question-next]").click();
				await expect(thumbs).toHaveCount(5);
				await compact();
				await shoot("many");
				await card.locator("[data-answer-next]").click();
				await expect(card.locator("[data-question-image-missing]")).toContainText("배너 최종.png");
				await compact();
				await expect(card.locator("[data-choice]").first()).toBeEnabled();
				await shoot("missing");
			} finally {
				await context.close();
			}
		});
