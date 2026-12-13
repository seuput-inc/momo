/**
 * Which bot the Bots page shows and on which tab (Orca's bot panel place, `settings-view/bot-settings-place.ts`):
 * the sidebar's row menu, a chat's bot banner, the palette and Settings › Bots open it here.
 */
import { create } from "zustand";
import { useUiStore } from "../../stores/ui";

export const BOT_PAGE_TABS = ["items", "chats", "settings"] as const;
export type BotPageTab = (typeof BOT_PAGE_TABS)[number];

/** One of a bot's own files its Settings opens on (the side panel's Identity rows); taken once by `BotSettings`. */
export type BotFilePage = "soul" | "memory";

/** The Bots page's detail: a bot (on one of its tabs) or a group's room (`roomId`, which wins while set). */
export const useBotPage = create<{
	botId: string | null;
	tab: BotPageTab;
	roomId: string | null;
	filePage: BotFilePage | null;
}>()(() => ({
	botId: null,
	tab: "items",
	roomId: null,
	filePage: null,
}));

/** Older page state can still name the removed Activity tab. */
export function botPageTab(tab: string): BotPageTab {
	return BOT_PAGE_TABS.find(id => id === tab) ?? "items";
}

export function botPageKey(id: string, device?: string): string {
	return device ? `${device}\0${id}` : id;
}

/** Shows the bot on the Bots page (its Items, or `tab`). */
export function openBotPage(botId: string, tab: BotPageTab = "items", device?: string): void {
	useBotPage.setState({ botId: botPageKey(botId, device), tab: botPageTab(tab), roomId: null });
	useUiStore.getState().openBots();
}

/** Shows the bot's SOUL.md or MEMORY.md, read and edited in its Settings. */
export function openBotFile(botId: string, file: BotFilePage, device?: string): void {
	useBotPage.setState({ filePage: file });
	openBotPage(botId, "settings", device);
}

/**
 * Shows that file in the Settings tab of the side panel beside the bot's chat, where the panel's Identity row asked
 * for it: the chat stays in view.
 */
export function openBotFileInPanel(file: BotFilePage): void {
	useBotPage.setState({ filePage: file });
	useUiStore.getState().setPanelTab("bot-settings");
}

/** Shows a group's room on the Bots page. */
export function openRoomPage(roomId: string): void {
	useBotPage.setState({ roomId });
	useUiStore.getState().openBots();
}
