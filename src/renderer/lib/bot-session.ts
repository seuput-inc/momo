import { type BotChatRegistry, registeredBotPath, replacementChat } from "../../shared/bot-row-owners";
import type { Bot } from "../../shared/bots";
import { isNativeSessionId } from "../../shared/native-session";
import {
	findSessionTab,
	indexBySessionPath,
	indexSessionTabs,
	type SessionPathMatchOptions,
	sameSessionPath,
} from "../../shared/session-path-match";
import type { SessionTab } from "../stores/tabs";

export type BotIdentity = Pick<Bot, "id" | "device"> & BotChatRegistry;

export { registeredBotPath, replacementChat };

/** The owning host resolves one Home for every viewer. */
export function botChatHome(bot: Bot): string | null {
	return bot.home;
}

/** Only the host can link different reopen IDs. A tab can be reused for a new chat between snapshots. */
export function botTabPath(bot: BotIdentity, tab: SessionTab, options?: SessionPathMatchOptions): string | undefined {
	if (
		tab.device !== bot.device ||
		tab.ghost ||
		tab.placeholder ||
		tab.unstarted ||
		(tab.botChatId && tab.botChatId !== bot.id)
	)
		return;
	if (tab.sessionPath) return replacementChat(bot, tab.sessionPath, options) ?? tab.sessionPath;
	if (tab.sessionId && isNativeSessionId(tab.sessionId)) return registeredBotPath(bot, tab.sessionId, options);
}

export function findBotChatTab(
	tabs: readonly SessionTab[],
	bot: BotIdentity,
	path: string | null,
	options?: SessionPathMatchOptions,
): SessionTab | undefined {
	if (!path) return;
	return (
		findSessionTab(tabs, path, bot.device, options) ??
		tabs.find(tab => sameSessionPath(botTabPath(bot, tab, options), path, options))
	);
}

/** findBotChatTab for a full list. Direct matches still take precedence over aliases. */
export function indexBotChatTabs(tabs: readonly SessionTab[], bot: BotIdentity, options?: SessionPathMatchOptions) {
	const direct = indexSessionTabs(tabs, bot.device, options);
	const resolved = indexBySessionPath(tabs, tab => botTabPath(bot, tab, options), options);
	return (path: string | null) => (path ? (direct(path) ?? resolved(path)) : undefined);
}

export function botChatTarget(
	tabs: readonly SessionTab[],
	bot: BotIdentity,
	rowPath: string,
	options?: SessionPathMatchOptions,
) {
	const registered = registeredBotPath(bot, rowPath, options);
	const path = registered ?? rowPath;
	return { path, registered, tab: findBotChatTab(tabs, bot, path, options) };
}
