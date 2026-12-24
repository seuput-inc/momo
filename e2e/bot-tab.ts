/** Opens a bot's tab from its row in the sidebar (the row's menu), as the owner does. */
import type { Locator, Page } from "@playwright/test";
import { en } from "../src/renderer/locales/en";
import { ko } from "../src/renderer/locales/ko";
import { cssString } from "./harness";

/**
 * Shows the bot's Items or Settings in its tab and returns its page. The list must be on screen (a phone's drawer open).
 * `id` null: the first bot listed.
 */
export async function openBotTab(
	page: Page,
	id: string | null,
	view: "items" | "settings" = "items",
): Promise<Locator> {
	const row = page.locator(`${id === null ? "[data-bot-row]" : `[data-bot-row=${cssString(id)}]`}:visible`).first();
	const bot = await row.getAttribute("data-bot-row");
	// A phone's long press sends the same event; a synthetic touch never starts the shell's timer.
	await row.dispatchEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 40, clientY: 200 });
	const key = view === "items" ? "bots.menu.page" : "bots.menu.settings";
	const words = page.getByRole("menuitem", { name: en[key], exact: true });
	await words.or(page.getByRole("menuitem", { name: ko[key], exact: true })).click();
	return page.locator(`[data-bot-pane=${cssString(bot ?? "")}]:visible`);
}
