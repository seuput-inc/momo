/**
 * Lazy-loaded bot deletion tab pruning (mirroring core's `bot_delete.rs:206,250`).
 * Loaded on demand only when a bot deletion completes so it stays off the first-screen JS budget.
 */
import {
	normalizeSessionPathKey,
	sameSessionPath,
	sessionPathOptionsForPlatform,
} from "../../shared/session-path-match";
import type { ClosedTab, SessionTab, TabsStore } from "./tabs";

export interface DeletedBotPruneTarget {
	id: string;
	folder: string;
	device?: string;
	sessions?: readonly string[];
	otherBotSessions?: readonly string[];
}

export async function pruneDeletedBotTabs(
	get: () => TabsStore,
	set: (updater: (current: { closedTabs: ClosedTab[] }) => { closedTabs: ClosedTab[] }) => void,
	bot: DeletedBotPruneTarget,
): Promise<void> {
	const pathOptions = sessionPathOptionsForPlatform();
	const folderKey = bot.folder ? normalizeSessionPathKey(bot.folder, pathOptions) : "";
	const folderSep = folderKey.includes("\\") ? "\\" : "/";
	const folderPrefix = folderKey ? (folderKey.endsWith(folderSep) ? folderKey : `${folderKey}${folderSep}`) : "";
	const inFolder = (cwd: string | undefined): boolean => {
		if (!cwd || !folderKey) return false;
		const key = normalizeSessionPathKey(cwd, pathOptions);
		return key === folderKey || key.startsWith(folderPrefix);
	};
	const hasPath = (list: readonly string[] | undefined, value: string | undefined): boolean =>
		Boolean(value && list?.some(candidate => sameSessionPath(candidate, value, pathOptions)));
	// Mirrors core's `bot_delete.rs:206,250`: protect tabs owned by another bot and never close moved
	// chats whose cwd left the deleted bot's folder even if old `botChatId` metadata lingered.
	const matchesBot = (entry: { botChatId?: string; cwd?: string; device?: string; sessionPath?: string }) => {
		if (entry.device !== bot.device) return false;
		if (entry.botChatId && entry.botChatId !== bot.id) return false;
		if (hasPath(bot.otherBotSessions, entry.sessionPath)) return false;
		if (entry.cwd && sameSessionPath(entry.cwd, bot.folder, pathOptions)) return true;
		if (hasPath(bot.sessions, entry.sessionPath)) return true;
		return entry.botChatId === bot.id && inFolder(entry.cwd);
	};
	const matching: SessionTab[] = get().tabs.filter(matchesBot);
	if (matching.length > 0) {
		const listed = await window.omp.tabs.list().catch(() => null);
		const liveOnHost = listed ? new Set(listed.map(info => info.tabId)) : null;
		for (const tab of matching) {
			if (tab.ghost || (liveOnHost !== null && !liveOnHost.has(tab.id))) {
				// Ghost tab or already closed on the host by core's confirmed deletion plan: drop cleanly.
				await get().closeDeletedSession(tab.sessionPath ?? "", tab.id, {
					rejectIfBusy: false,
					alreadyClosedOnHost: true,
				});
				continue;
			}
			// Still open on the host: respect busy/running and unsaved-edits guards — never force-close or force-drop.
			await get().closeDeletedSession(tab.sessionPath ?? "", tab.id, { rejectIfBusy: true });
		}
	}
	set(current => ({
		closedTabs: current.closedTabs.filter(entry => !matchesBot(entry)),
	}));
}
