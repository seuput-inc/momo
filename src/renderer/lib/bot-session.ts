import type { Bot } from "../../shared/bots";
import { isNativeSessionId } from "../../shared/native-session";
import { findSessionTab, type SessionPathMatchOptions, sameSessionPath } from "../../shared/session-path-match";
import type { SessionTab } from "../stores/tabs";

type Registry = Partial<Pick<Bot, "home" | "chatHome" | "sessions" | "sessionAliases">>;
export type BotIdentity = Pick<Bot, "id" | "device"> & Registry;

/** An older feed may omit handoffs. Only the host can identify a replacement
 * before the tab changes, and only a currently registered chat is a target. */
export function replacementChat(bot: Registry, path: string): string | undefined {
	const aliases = bot.sessionAliases;
	if (!aliases || !Object.hasOwn(aliases, path) || bot.home === path || bot.sessions?.includes(path)) return;
	const current = aliases[path];
	return current && (bot.home === current || bot.sessions?.includes(current)) ? current : undefined;
}

export function registeredBotPath(bot: Registry, path: string, options?: SessionPathMatchOptions): string | undefined {
	const current = replacementChat(bot, path) ?? path;
	if (current === bot.home || current === bot.chatHome || bot.sessions?.includes(current)) return current;
	if (isNativeSessionId(current)) return;
	return [bot.home, bot.chatHome, ...(bot.sessions ?? [])].find(
		(candidate): candidate is string => !!candidate && sameSessionPath(candidate, current, options),
	);
}

/** A tab may change ID before its bot's feed. Project it under the ID the feed still
 * lists. An independently registered current ID always has its own row. */
export function botTabPath(bot: BotIdentity, tab: SessionTab, options?: SessionPathMatchOptions): string | undefined {
	const path = tab.sessionPath;
	if (
		tab.device !== bot.device ||
		tab.ghost ||
		tab.placeholder ||
		tab.unstarted ||
		(tab.botChatId && tab.botChatId !== bot.id)
	)
		return path;
	if (!path && tab.sessionId && isNativeSessionId(tab.sessionId)) {
		const registered = registeredBotPath(bot, tab.sessionId, options);
		if (registered) return registered;
	}
	if (!tab.previousChatPaths) return path && (replacementChat(bot, path) ?? path);
	// A feed can briefly list both a provisional Home and the confirmed ID that
	// replaced it on this tab. Home has a dedicated row until the feed moves it.
	if (bot.home?.startsWith("momo-pending-") && tab.previousChatPaths.includes(bot.home)) return bot.home;
	for (const candidate of [path, ...tab.previousChatPaths]) {
		const registered = candidate && registeredBotPath(bot, candidate, options);
		if (registered) return registered;
	}
	return path;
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
		tabs.find(
			tab =>
				!tab.ghost && tab.device === bot.device && sameSessionPath(botTabPath(bot, tab, options), path, options),
		)
	);
}
