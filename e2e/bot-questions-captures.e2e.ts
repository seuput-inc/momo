/**
 * Opt-in captures of a bot chat's questions (`MOMO_BOT_QUESTIONS_SHOTS=<dir>`), on the dev harness
 * (`vite.harness.config.ts`, `?quiet=bot-asks`: three questions waiting, long quick replies among them): the side
 * panel's Home with Needs you folded to one line per question and the folded bar above the composer, then the card the
 * bar opens with its quick replies in full, also in a narrower window where they wrap. Writes `bot-questions-<state>-<theme>-<lang>.png`.
 * `?quiet=bot-steps` (an item that asks three questions at once) is captured on a desktop and a 390 px phone as
 * `bot-steps-<1|2|3|inbox-open>-<desktop|phone>-<theme>-<lang>.png`.
 * Behaviour is covered by `SessionQuestionsCard.test.tsx`, `BotInspectorHome.test.tsx`, `bot-questions.test.ts`.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, devices, expect, test } from "@playwright/test";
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

const WRITTEN = {
	ko: ["금요일 오전 10시, 스테이징 확인 뒤에", "윈도 업데이트 경로도 확인", "질문카드가 한 문항씩 넘어가요"],
	en: ["Friday 10 AM, after staging looks good", "The Windows update path too", "Question cards go one at a time"],
};

for (const shell of ["desktop", "phone"] as const)
	for (const theme of ["light", "dark"] as const)
		for (const lang of ["ko", "en"] as const)
			test(`bot question steps ${shell} ${theme} ${lang}`, async () => {
				test.setTimeout(180_000);
				if (!browser || !SHOTS) return;
				const phone = shell === "phone";
				const context = await browser.newContext({
					...(phone ? devices["iPhone 15"] : {}),
					viewport: phone ? { width: 390, height: 844 } : { width: 1280, height: 860 },
					deviceScaleFactor: 2,
					reducedMotion: "reduce",
				});
				const page = await context.newPage();
				const shoot = (name: string) =>
					page.screenshot({ path: path.join(SHOTS, `bot-steps-${name}-${shell}-${theme}-${lang}.png`) });
				try {
					await page.goto(
						`${origin}/harness.html?theme=${theme}&lang=${lang}&quiet=bot-steps${phone ? "" : "&platform=darwin"}`,
					);
					await page.locator("[data-bot-questions-bar]").click({ timeout: 90_000 });
					const card = page.locator('[data-bot-question-card="ask-7"]');
					// The card's chunk may still be loading; the bar opens the first item's card, the pager goes on to ours.
					const shown = page.locator("[data-bot-question-card]");
					await expect(shown).toBeVisible();
					if ((await shown.getAttribute("data-bot-question-card")) !== "ask-7")
						await page.locator("[data-bot-question-next]").click();
					await expect(card).toBeVisible();
					/** Nothing on the page reaches past its side. */
					const fits = () =>
						expect
							.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth))
							.toBe(true);
					const box = card.locator("textarea");
					const [first, second, third] = WRITTEN[lang];
					/** The step is shown with its words and check, and the card's own motion is over. */
					const settled = async (step: number, words: string) => {
						await expect(card.locator(`[data-answer-step="${step}"]`)).toBeVisible();
						await expect(box).toHaveValue(words);
						const tab = card.locator(`[data-ask-step="${step}"]`);
						await expect(tab).toHaveAttribute("aria-selected", "true");
						await expect(tab.locator("svg")).toBeVisible();
						await fits();
						expect(await card.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
						await card.evaluate(async node => {
							await document.fonts.ready;
							const ending = node
								.getAnimations({ subtree: true })
								.filter(motion => motion.effect?.getComputedTiming().endTime !== Number.POSITIVE_INFINITY);
							await Promise.allSettled(ending.map(motion => motion.finished));
						});
					};
					await box.fill(first);
					await settled(0, first);
					await shoot("1");
					await card.locator("[data-answer-next]").click();
					await card.locator("[data-choice]").nth(0).click();
					await box.fill(second);
					await settled(1, second);
					await shoot("2");
					await card.locator("[data-answer-next]").click();
					await box.fill(third);
					await settled(2, third);
					await shoot("3");
					// Back at the first question the words are still there.
					await card.locator('[data-ask-step="0"]').click();
					await expect(box).toHaveValue(first);
					// The inbox shows the same ask's progress, and its first Send opens the question left without an answer.
					await page.evaluate(() => window.__stores?.ui.setState({ destination: "questions" }));
					const row = page.locator('[data-item-id="ask-7"]');
					await row.locator("textarea").fill(first);
					await expect(row.locator("[data-answer-progress]")).toContainText("1/3");
					await page.locator("[data-inbox-send]").click();
					await expect(row.locator('[data-answer-step="1"] [data-choice]').first()).toBeInViewport();
					await expect(row.locator('[data-answer-step="1"] textarea')).toBeInViewport();
					await expect(page.locator("[data-inbox-send]")).toContainText("2");
					await shoot("inbox-open");
					await fits();
				} finally {
					await context.close();
				}
			});
