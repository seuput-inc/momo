/**
 * Opt-in captures of a bot's New chat (`MOMO_BOT_NEW_CHAT_SHOTS=<dir>`, #251), on the dev harness
 * (`vite.harness.config.ts`, `?quiet=bot`): the bot's Chats tab in the side panel and its sidebar rows before New chat,
 * then after the host answered it the way the core does (`open_home_chat` with `newChat`: the Home stays `home`, the
 * new chat joins `sessions`). The Home row stays first and named Home; the new chat lists under it.
 * Writes `bot-new-chat-<state>-<theme>-<lang>.png`. Behaviour is covered by `BotChats.test.tsx` and
 * `runtime/bot_chat/tests.rs`.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { type Browser, chromium, expect, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { ITEMS_V2_CHANGED } from "../src/shared/bots";

const SHOTS = process.env.MOMO_BOT_NEW_CHAT_SHOTS;

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;

test.skip(!SHOTS, "captures only: set MOMO_BOT_NEW_CHAT_SHOTS=<dir>");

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

for (const theme of ["dark", "light"] as const)
	for (const lang of ["ko", "en"] as const)
		test(`bot new chat ${theme} ${lang}`, async () => {
			test.setTimeout(180_000);
			if (!browser || !SHOTS) return;
			const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" });
			const page = await context.newPage();
			try {
				await page.goto(`${origin}/harness.html?theme=${theme}&lang=${lang}&quiet=bot`);
				await page.locator("[data-bot-row]").first().waitFor({ timeout: 90_000 });
				await page.evaluate(() => window.__stores?.ui?.setState({ panelTab: "bot-chats", panelVisible: true }));
				const panel = page.locator("[data-bot-chats-panel]");
				await panel.waitFor({ timeout: 30_000 });
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-new-chat-before-${theme}-${lang}.png`) });

				// New chat; the host answers as the core now does: Home kept, the new chat added beside it.
				await panel.locator("[data-bot-new-chat]").click();
				const ko = lang === "ko";
				await page.evaluate(
					async ([channel, title]) => {
						const harness = window.__harness;
						if (!harness) throw new Error("No harness");
						const state = await window.omp.bots.command({ action: "get" });
						const bot = state.bots[0];
						if (!bot?.home) throw new Error("No bot Home");
						const added = `${bot.folder}/new-side-chat.jsonl`;
						const now = new Date().toISOString();
						harness.sessions.unshift({
							path: added,
							id: "new-side-chat",
							title,
							cwd: bot.folder,
							created: now,
							modified: now,
							messageCount: 2,
							size: 2048,
							status: "complete",
							firstMessage: title,
						});
						const next = {
							...state,
							bots: [{ ...bot, sessions: [...bot.sessions, added] }, ...state.bots.slice(1)],
						};
						harness.bots = async () => next;
						harness.emit(channel, { device: null, reseed: true });
						harness.emit("sessions:changed", {});
					},
					[ITEMS_V2_CHANGED, ko ? "새 서브 채팅" : "New side chat"] as const,
				);
				// The harness has no tab host behind New chat: its "could not open" notice is the harness's, not the app's.
				await page.evaluate(() => window.__stores?.toast?.setState({ toasts: [] }));
				const fold = page.locator("[data-bot-fold]").first();
				if ((await fold.getAttribute("aria-expanded")) !== "true") await fold.click();
				await expect(panel.locator("[data-bot-chat]").first()).toHaveAttribute("data-bot-chat", "home");
				await expect(panel).toContainText(ko ? "새 서브 채팅" : "New side chat");
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-new-chat-after-${theme}-${lang}.png`) });

				// Set as home chat on the new chat's menu; the host answers with it as Home, the former Home beside it.
				const sideRow = panel.locator('[data-bot-chat="side"]', { hasText: ko ? "새 서브 채팅" : "New side chat" });
				await sideRow.hover();
				await sideRow.locator("button[aria-haspopup='menu']").click();
				const setHome = page.locator("[role='menu'] button", {
					hasText: ko ? "홈 채팅으로 지정" : "Set as home chat",
				});
				await setHome.waitFor();
				await page.waitForTimeout(300);
				await page.screenshot({ path: path.join(SHOTS, `bot-set-home-menu-${theme}-${lang}.png`) });
				await page.evaluate(async () => {
					const harness = window.__harness;
					if (!harness?.bots) throw new Error("No harness host");
					const state = await harness.bots({ action: "get" });
					const bot = state.bots[0]!;
					const added = bot.sessions.at(-1)!;
					const next = { ...state, bots: [{ ...bot, home: added }, ...state.bots.slice(1)] };
					harness.bots = async () => next;
				});
				await setHome.click();
				await page.evaluate(
					channel => window.__harness?.emit(channel, { device: null, reseed: true }),
					ITEMS_V2_CHANGED,
				);
				await expect(panel.locator('[data-bot-chat="home"]')).toContainText(
					ko ? "Synthetic bot 홈 채팅" : "Synthetic bot Home chat",
				);
				await page.waitForTimeout(400);
				await page.screenshot({ path: path.join(SHOTS, `bot-set-home-after-${theme}-${lang}.png`) });
			} finally {
				await context.close();
			}
		});
