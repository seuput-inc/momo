import type { Bot, Item } from "../../../../shared/bots";
import { revealBotPanel } from "../../../hooks/use-chat-inspector";
import { botPageKey, openBotPage } from "../bot-page";
import { openItem } from "./item-store";

/** Kept by the list's walk, even when an archived row is not in the feed. */
export const itemPlace = (bot: string, device: string | undefined, id: string | number) =>
	`\0${JSON.stringify([botPageKey(bot, device), id])}`;

/** The bot (its `botPageKey`) and the item an open place names; an unprefixed place is the owner's own item id. */
export function parseItemPlace(owner: string, place: string): [string, string | number] {
	return place.startsWith("\0") ? (JSON.parse(place.slice(1)) as [string, string | number]) : [owner, place];
}

const places = new WeakMap<Pick<Item, "bot" | "device" | "id">, string>();
export function rowPlace(row: Pick<Item, "bot" | "device" | "id">): string {
	let key = places.get(row);
	if (key === undefined) {
		key = itemPlace(row.bot, row.device, row.id);
		places.set(row, key);
	}
	return key;
}

export function showBotItem(bot: Pick<Bot, "id" | "device">, id: string | number): void {
	openItem(botPageKey(bot.id, bot.device), itemPlace(bot.id, bot.device, id));
	openBotPage(bot.id, "items", bot.device);
}

/** The side panel's open item per bot, apart from the bot page's Items tab, so neither moves the other. */
export const panelItemsOwner = (bot: Pick<Bot, "id" | "device">) => `panel\0${botPageKey(bot.id, bot.device)}`;

/**
 * An item in the side panel beside its bot's chat (Orca's chat chip opening `BotItemPane` in the right sidebar): the
 * panel opens on the bot's Home with that item, its question and its reply box in the list's place.
 */
export function showBotItemInPanel(bot: Pick<Bot, "id" | "device">, id: string | number): void {
	openItem(panelItemsOwner(bot), itemPlace(bot.id, bot.device, id));
	revealBotPanel(bot);
}
