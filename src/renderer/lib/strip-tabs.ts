/**
 * What the strip does with its two kinds of tab alike, the sessions' (`stores/tabs.ts`) and the page tabs
 * (`stores/page-tabs.ts`): focus, close, step and go to a place. Reordering them is `strip-move.ts`.
 */
import { dropBotFileDrafts, unsavedBotFiles, useBotFileDrafts } from "../stores/bot-file-drafts";
import { dropPageTab, stripItemsOf, usePageTabs } from "../stores/page-tabs";
import { focusSessionTab, useTabsStore } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import { useTabHistoryStore } from "./tab-history";

export async function focusStripItem(id: string): Promise<void> {
	if (usePageTabs.getState().tabs.some(tab => tab.id === id)) useUiStore.getState().showPageTab(id);
	else await focusSessionTab(id);
}

/** A bot's page tab with unsaved edits of the bot's files: only the person's "Discard" closes it. */
export function pageTabUnsaved(id: string): boolean {
	const tab = usePageTabs.getState().tabs.find(known => known.id === id);
	return tab?.kind === "bot" && unsavedBotFiles(tab.key).length > 0;
}

/**
 * Closes a page tab, unless it holds unsaved edits: then it comes into view and `PageTabArea` asks whether to discard
 * them. Returns whether it closed.
 */
export function closePageTab(id: string): boolean {
	if (pageTabUnsaved(id)) {
		useUiStore.getState().showPageTab(id);
		useBotFileDrafts.setState({ closing: id });
		return false;
	}
	discardPageTab(id);
	return true;
}

/**
 * Closes a page tab with whatever was unsaved in it (the person said Discard, or its bot is gone). The one on screen
 * gives way to the tab focused before it, else to the window's session.
 */
export function discardPageTab(id: string): void {
	const { mru } = useTabHistoryStore.getState();
	const closed = usePageTabs.getState().tabs.find(tab => tab.id === id);
	if (closed?.kind === "bot") dropBotFileDrafts(closed.key);
	if (useBotFileDrafts.getState().closing === id) useBotFileDrafts.setState({ closing: null });
	dropPageTab(id);
	const ui = useUiStore.getState();
	if (ui.pageTab !== id) return;
	const pages = usePageTabs.getState().tabs;
	const sessions = useTabsStore.getState().tabs;
	const next = mru.find(known => known !== id && [...pages, ...sessions].some(tab => tab.id === known));
	const page = pages.find(tab => tab.id === next)?.id ?? null;
	// A destination page over it stays; its Back goes to what is left.
	if (ui.destination !== "tab") useUiStore.setState({ pageTab: page });
	else if (page) ui.showPageTab(page);
	else ui.closeDestination();
}

/** The strip item on screen: the page tab, else the focused session's. */
const shownItem = (): string | null => {
	const { destination, pageTab } = useUiStore.getState();
	return destination === "tab" ? pageTab : useTabsStore.getState().activeTabId;
};

export async function stepStrip(step: 1 | -1): Promise<void> {
	const ids = stripItemsOf().map(item => item.id);
	if (ids.length < 2) return;
	const from = shownItem();
	const index = from ? ids.indexOf(from) : -1;
	await focusStripItem(ids[(index + step + ids.length) % ids.length]!);
}

/** ⌘1…⌘9: the tab at that place of the strip. */
export async function focusStripAt(position: number | "last"): Promise<void> {
	const items = stripItemsOf();
	const target = position === "last" ? items.at(-1) : items[position - 1];
	if (target && target.id !== shownItem()) await focusStripItem(target.id);
}
