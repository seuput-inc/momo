/**
 * A bot's page (its items and settings) and a group's room, each a tab of the strip (`stores/page-tabs.ts`): the
 * sidebar's rows and menus, a chat's bot banner, a room's member menu, the question inbox and New group open them here.
 */
import { create } from "zustand";
import type { Bot } from "../../../shared/bots";
import { drawerModeNow } from "../../hooks/use-shell-mode";
import { pageKey } from "../../lib/page-tab-memory";
import { type RoomRef, roomKey } from "../../lib/rooms";
import { openPageTab } from "../../stores/page-tabs";
import { useUiStore } from "../../stores/ui";

export const BOT_PAGE_TABS = ["items", "chats", "settings"] as const;
export type BotPageTab = (typeof BOT_PAGE_TABS)[number];

/** One of a bot's own files its Settings opens on (the side panel's Identity rows); taken once by `BotSettings`. */
export type BotFilePage = "soul" | "memory";

/** The file asked for, and the bot's page (its `botPageKey`) that opens it; `forPage` null: the side panel's Settings. */
export const useBotFileRequest = create<{ filePage: BotFilePage | null; forPage: string | null }>()(() => ({
	filePage: null,
	forPage: null,
}));

/** Older page state can still name the removed Activity tab. */
export function botPageTab(tab: string): BotPageTab {
	return BOT_PAGE_TABS.find(id => id === tab) ?? "items";
}

/**
 * What the bot's page shows for `view`: Items or Settings. Its Home chat button opens the home chat, whose side panel
 * and the sidebar list the others, so the page has Chats only for a bot without a home chat.
 */
export function botPageView(bot: Pick<Bot, "home"> | undefined, view: string): BotPageTab {
	const tab = botPageTab(view);
	return tab === "chats" && bot?.home ? "items" : tab;
}

export const botPageKey = pageKey;

/** The tab shows in the drawer's place too, also when it was on screen already. */
function putDrawerAway(): void {
	if (drawerModeNow()) useUiStore.setState({ sidebarVisible: false });
}

/** Shows the bot's page in its tab (its Items, or `tab`). */
export function openBotPage(botId: string, tab: BotPageTab = "items", device?: string): void {
	openPageTab("bot", botPageKey(botId, device), botPageTab(tab));
	putDrawerAway();
}

/** Shows the bot's SOUL.md or MEMORY.md, read and edited in its Settings. */
export function openBotFile(botId: string, file: BotFilePage, device?: string): void {
	useBotFileRequest.setState({ filePage: file, forPage: botPageKey(botId, device) });
	openBotPage(botId, "settings", device);
}

/**
 * Shows that file in the Settings tab of the side panel beside the bot's chat, where the panel's Identity row asked
 * for it: the chat stays in view.
 */
export function openBotFileInPanel(file: BotFilePage): void {
	useBotFileRequest.setState({ filePage: file, forPage: null });
	useUiStore.getState().setPanelTab("bot-settings");
}

/** Shows a group's room in its tab. */
export function openRoomPage(room: RoomRef): void {
	openPageTab("room", roomKey(room));
	putDrawerAway();
}
