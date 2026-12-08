/**
 * Opt-in captures of a bot chat's questions (`MOMO_BOT_QUESTIONS_SHOTS=<dir>`), on the dev harness
 * (`vite.harness.config.ts`, `?quiet=bot-asks`: three questions waiting, long quick replies among them): the side
 * panel's Home with Needs you folded to one line per question and the folded bar above the composer, then the card the
 * bar opens with its quick replies in full, also in a narrower window where they wrap. Writes `bot-questions-<state>-<theme>-<lang>.png`.
 * Behaviour is covered by `SessionQuestionsCard.test.tsx`, `BotInspectorHome.test.tsx`, `bot-questions.test.ts`.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const SHOTS = process.env.MOMO_BOT_QUESTIONS_SHOTS;

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

test.skip(!SHOTS, "captures only: set MOMO_BOT_QUESTIONS_SHOTS=<dir>");

test.beforeAll(async () => {
	if (!SHOTS) return;
	await fs.mkdir(SHOTS, { recursive: true });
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

for (const theme of ["light", "dark"] as const)
	for (const lang of ["ko", "en"] as const)
		test(`bot questions ${theme} ${lang}`, async () => {
			test.setTimeout(180_000);
			if (!browser || !SHOTS) return;
			const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" });
			const page = await context.newPage();
			try {
				await page.goto(`${origin}/harness.html?theme=${theme}&lang=${lang}&quiet=bot-asks`);
				await page.locator("[data-bot-questions-bar]").waitFor({ timeout: 90_000 });
				// The side panel on the bot's Home, as the owner's screenshot had it.
				await page.evaluate(() => {
					const stores = (window as unknown as { __stores?: Record<string, { setState: (s: object) => void }> })
						.__stores;
					stores?.ui?.setState({ panelTab: "bot-home", panelVisible: true });
				});
				await page.locator("[data-inspector-needs]").waitFor({ timeout: 30_000 });
				await expect(page.locator("[data-inspector-needs] [data-inspector-needs-you]")).toHaveCount(3);
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-questions-folded-${theme}-${lang}.png`) });

				// A Home row opens its card over the composer; the stepper reaches the question with long replies.
				await page.locator('[data-inspector-needs-you="ask-5"] button').first().click();
				const card = page.locator('[data-bot-question-card="ask-5"]');
				await card.waitFor();
				await expect(card.locator("[data-bot-question-pager]")).toContainText("2 / 3");
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-questions-open-${theme}-${lang}.png`) });
				// A narrower window: the long quick replies wrap to their whole words, never an ellipsis.
				await page.setViewportSize({ width: 760, height: 820 });
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-questions-open-narrow-${theme}-${lang}.png`) });
			} finally {
				await context.close();
			}
		});
