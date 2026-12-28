import * as fs from "node:fs/promises";
import * as path from "node:path";
import { expect, type Locator, type Page } from "@playwright/test";
import { en } from "../src/renderer/locales/en";
import { ko } from "../src/renderer/locales/ko";
import { cssString } from "./harness";

/** Test setup follows the host's Home resolution on desktop and phone. An ordinary folder spawn is refused. */
export async function spawnBotHome(page: Page, id: string): Promise<string> {
	const opened = await page.evaluate(id => window.omp.tabs.spawn({ botHome: { id, rotate: false } }), id);
	const tab = opened?.tabId ?? opened?.ownerTabId;
	if (!tab) throw new Error(`No home chat for bot ${id}: ${JSON.stringify(opened)}`);
	await expect
		.poll(() => page.evaluate(async id => (await window.omp.tabs.list()).find(t => t.tabId === id)?.status, tab), {
			timeout: 60_000,
		})
		.toBe("ready");
	return tab;
}

/** The first reply may include the bot's welcome. Wait for the owner's turn to end before delegating work. */
export async function startBotHome(page: Page, id: string, message: string): Promise<string> {
	const tab = await spawnBotHome(page, id);
	const answer = await page.evaluate(
		([tab, message]) => window.omp.rpc.commandForTab(tab, { type: "prompt", message }),
		[tab, message] as const,
	);
	expect(answer.success).toBe(true);
	await expect
		.poll(
			() =>
				page.evaluate(
					async id => (await window.omp.bots.command({ action: "get" })).bots.find(bot => bot.id === id),
					id,
				),
			{ timeout: 60_000 },
		)
		.toMatchObject({ home: expect.any(String), firstRun: false });
	return tab;
}

/** A journal from before the one-Home change. No command creating another bot chat is needed to seed one. */
export async function seedBotJournal(agent: string, cwd: string, id: string, text?: string): Promise<string> {
	const file = path.join(agent, "sessions", "fixture", `1761955200000_${id}.jsonl`);
	const timestamp = "2025-11-01T00:00:00.000Z";
	const lines = [JSON.stringify({ type: "session", version: 3, id, timestamp, cwd })];
	if (text)
		lines.push(
			JSON.stringify({
				type: "message",
				id: "handover",
				parentId: null,
				timestamp,
				message: { role: "user", content: text, timestamp: Date.parse(timestamp) },
			}),
		);
	await fs.mkdir(path.dirname(file), { recursive: true });
	await fs.writeFile(file, `${lines.join("\n")}\n`, { flag: "wx" });
	return file;
}

/** No child disclosures or session rows, including workers that belong in the project list. */
export async function expectFlatBotRows(page: Page): Promise<void> {
	await expect(
		page.locator(
			"[data-bot-fold], [data-bot-chats], [data-bot-worker-rows], [data-bot-entry] [data-session-path], [data-bot-entry] [data-device-session]",
		),
	).toHaveCount(0);
}

/** Extra items in the busy group fixture, on top of its two working, one waiting and two planned. */
export const BUSY_GROUP_WORK = "&work=1,7,2,2";

/** The sidebar lists working, needs you, waiting and planned in that order. */
export async function expectBusyGroupCounts(counts: Locator): Promise<void> {
	await expect(counts).toHaveText(["9", "1", "3", "4"]);
	await expect(counts.nth(1)).toHaveAttribute("data-bot-count", "needs_you");
}

function menuAction(page: Page, key: "bots.menu.page" | "bots.menu.settings") {
	const action = (name: string) => page.getByRole("menuitem", { name, exact: true });
	return action(en[key]).or(action(ko[key]));
}

/** The list must be on screen (a phone's drawer open). With no id, choose the first bot listed. */
export async function openBotMenu(page: Page, id: string | null): Promise<string> {
	const row = page.locator(`${id === null ? "[data-bot-row]" : `[data-bot-row=${cssString(id)}]`}:visible`).first();
	const bot = await row.getAttribute("data-bot-row");
	if (!bot) throw new Error("The bot row has no ID");
	// A phone's long press sends the same event; a synthetic touch never starts the shell's timer.
	await row.dispatchEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 40, clientY: 200 });
	await expect(menuAction(page, "bots.menu.page")).toBeVisible();
	await expect(page.getByRole("menuitem", { name: /^(Chats|New chat|채팅|새 채팅)$/ })).toHaveCount(0);
	return bot;
}

/** Shows the bot's Items or Settings in its tab and returns its page. */
export async function openBotTab(
	page: Page,
	id: string | null,
	view: "items" | "settings" = "items",
): Promise<Locator> {
	const bot = await openBotMenu(page, id);
	await menuAction(page, view === "items" ? "bots.menu.page" : "bots.menu.settings").click();
	return page.locator(`[data-bot-pane=${cssString(bot)}]:visible`);
}
