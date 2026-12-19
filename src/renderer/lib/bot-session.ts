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
	if (!tab.previousChatPaths) return path && (replacementChat(bot, path, options) ?? path);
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

/** The list may group a live B under A until the feed catches up. Only the
 * action target goes to IPC. Conversely, a host replacement B beats a stale
 * tab still on A. Never send A's native resume handle with B. */
export function botChatTarget(
	tabs: readonly SessionTab[],
	bot: BotIdentity,
	rowPath: string,
	options?: SessionPathMatchOptions,
) {
	const registered = registeredBotPath(bot, rowPath, options);
	const listed = registered ?? rowPath;
	const tab =
		findBotChatTab(tabs, bot, listed, options) ??
		(!registered
			? tabs.find(
					candidate =>
						!candidate.ghost &&
						candidate.device === bot.device &&
						(!candidate.botChatId || candidate.botChatId === bot.id) &&
						candidate.previousChatPaths?.some(prior => sameSessionPath(prior, rowPath, options)),
				)
			: undefined);
	const live = tab?.sessionPath;
	const path = live ? (registeredBotPath(bot, live, options) ?? live) : listed;
	return { path, tab, registered, ownsPath: sameSessionPath(path, live, options) };
}
