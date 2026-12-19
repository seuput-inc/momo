import type { Bot } from "../../shared/bots";
import { isNativeSessionId } from "../../shared/native-session";
import { findSessionTab, type SessionPathMatchOptions, sameSessionPath } from "../../shared/session-path-match";
import type { SessionTab } from "../stores/tabs";

type Registry = Partial<Pick<Bot, "home" | "chatHome" | "sessions" | "sessionAliases">>;
export type BotIdentity = Pick<Bot, "id" | "device"> & Registry;

/** Use the host's registered spelling for files. Provider IDs are opaque. */
function listedPath(bot: Registry, path: string, options?: SessionPathMatchOptions) {
	if (bot.home === path || bot.sessions?.includes(path)) return path;
	if (isNativeSessionId(path)) return;
	if (sameSessionPath(bot.home, path, options)) return bot.home ?? undefined;
	return bot.sessions?.find(candidate => sameSessionPath(candidate, path, options));
}

/** Only the host can identify a replacement before the tab changes. A current
 * chat always wins over an outdated alias, including on a switch back. */
export function replacementChat(bot: Registry, path: string, options?: SessionPathMatchOptions): string | undefined {
	const aliases = bot.sessionAliases;
	if (!aliases) return;
	const key = Object.hasOwn(aliases, path)
		? path
		: isNativeSessionId(path)
			? undefined
			: Object.keys(aliases).find(candidate => sameSessionPath(candidate, path, options));
	if (!key || listedPath(bot, path, options)) return;
	const current = aliases[key];
	return current ? listedPath(bot, current, options) : undefined;
}

export function registeredBotPath(bot: Registry, path: string, options?: SessionPathMatchOptions): string | undefined {
	return (
		listedPath(bot, path, options) ??
		replacementChat(bot, path, options) ??
		(sameSessionPath(bot.chatHome, path, options) ? bot.chatHome : undefined)
	);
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
