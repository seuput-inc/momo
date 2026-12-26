/**
 * Lazy-loaded bot deletion tab pruning: drops exactly the chats core's completed delete names as removed
 * (`bot_delete.rs` `DeletePlan::deleted`, the reply's `deleted`), by tab id or exact session path, never by folder.
 * A chat moved into a subfolder or a tab opened in the bot's folder after the confirmation is not in that list and
 * stays open. Loaded on demand only when a bot deletion completes so it stays off the first-screen JS budget.
 */
import type { BotDeletedSession } from "../../shared/bots";
import { sameSessionPath } from "../../shared/session-path-match";
import { removeTranscriptSnapshots } from "../lib/transcript-snapshot";
import { sessionPathOptionsForDevice } from "./remote";
import type { ClosedTab, SessionTab, TabsStore } from "./tabs";

export interface DeletedBotPruneTarget {
	id: string;
	/** The computer the bot lives on (absent: this one): what an entry without its own `device` was on. */
	device?: string;
	/** Core's confirmed list of what the delete removed; empty (or an older host that names none): nothing is dropped. */
	deleted: readonly BotDeletedSession[];
}

export async function pruneDeletedBotTabs(
	get: () => TabsStore,
	set: (updater: (current: { closedTabs: ClosedTab[] }) => { closedTabs: ClosedTab[] }) => void,
	bot: DeletedBotPruneTarget,
): Promise<void> {
	if (bot.deleted.length === 0) return;
	// A tab with a session file counts by that file only: one that held a deleted chat and switched to another session
	// is not the deleted chat (a tab-only chat, by the tab id core named, has no file yet).
	const confirmed = (entry: { id?: string; device?: string; sessionPath?: string }): boolean =>
		bot.deleted.some(
			item =>
				(item.device ?? bot.device) === entry.device &&
				(entry.sessionPath
					? sameSessionPath(item.path, entry.sessionPath, sessionPathOptionsForDevice(entry.device))
					: item.path === entry.id),
		);
	// The host names these as deleted for good, by whichever computer asked.
	for (const item of bot.deleted) removeTranscriptSnapshots([item.path], item.device ?? bot.device);
	const matching = get()
		.tabs.filter(confirmed)
		.map(tab => tab.id);
	if (matching.length > 0) {
		const listed = await window.omp.tabs.list().catch(() => null);
		const liveOnHost = listed ? new Set(listed.map(info => info.tabId)) : null;
		for (const id of matching) {
			// Read again after each await: a tab that now holds a live session is not closed.
			const tab: SessionTab | undefined = get().tabs.find(entry => entry.id === id);
			if (!tab || !confirmed(tab)) continue;
			if (tab.ghost || (liveOnHost !== null && !liveOnHost.has(tab.id))) {
				// Ghost tab or already closed on the host by core's confirmed deletion: drop cleanly.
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
		closedTabs: current.closedTabs.filter(entry => !confirmed(entry)),
	}));
}
