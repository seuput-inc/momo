/**
 * Where the user has been in this window, for three surfaces:
 * - the ⌃⇥ switcher and the tab overview list open tabs most recent first (`mru`);
 * - ⌘[ / ⌘] (Windows ⌥← / ⌥→) step back and forward through what had focus —
 *   a tab (a session's, or a page tab: a bot group's room, a bot's page), or a page (Settings, Agents, Insights) —
 *   like a browser's history.
 *
 * `installTabHistory()` watches the tabs and ui stores once per window (App);
 * the stores themselves stay unaware of it.
 */

import { create } from "zustand";
import { usePageTabs } from "../stores/page-tabs";
import { useTabsStore } from "../stores/tabs";
import { type Destination, useUiStore } from "../stores/ui";

/** One place in the history: the focused tab and the destination shown over it. */
export interface HistoryEntry {
	tabId: string | null;
	destination: Destination;
	/** The page tab shown, or the one the destination stood over. */
	pageTab: string | null;
}

/** Back steps kept; the oldest go first. */
const HISTORY_LIMIT = 50;

interface TabHistoryState {
	/** Open tab ids, session and page tabs alike, most recently focused first. */
	mru: string[];
	back: HistoryEntry[];
	forward: HistoryEntry[];
}

export const useTabHistoryStore = create<TabHistoryState>()(() => ({ mru: [], back: [], forward: [] }));

const sameEntry = (a: HistoryEntry, b: HistoryEntry) =>
	a.tabId === b.tabId && a.destination === b.destination && a.pageTab === b.pageTab;

function currentEntry(): HistoryEntry {
	const { destination, pageTab } = useUiStore.getState();
	return { tabId: useTabsStore.getState().activeTabId, destination, pageTab };
}

/** Set while back/forward applies an entry, so the move itself is not recorded as a new step. */
let navigating = false;

export function installTabHistory(): () => void {
	let last = currentEntry();
	/**
	 * A page or page tab was just left for the session under it. Going to another session's tab leaves first and switches
	 * in the same task (`focusSessionTab`): the session in between was never on screen, so it is no step back.
	 */
	let passing = false;
	const seed = useTabsStore.getState();
	useTabHistoryStore.setState({
		mru: [
			...(seed.activeTabId ? [seed.activeTabId] : []),
			...seed.tabs.map(tab => tab.id).filter(id => id !== seed.activeTabId),
			...usePageTabs.getState().tabs.map(tab => tab.id),
		],
		back: [],
		forward: [],
	});
	const record = () => {
		const next = currentEntry();
		const tabs = useTabsStore.getState().tabs;
		const open = new Set([...tabs, ...usePageTabs.getState().tabs].map(tab => tab.id));
		useTabHistoryStore.setState(state => {
			// MRU: the focused tab first, closed tabs out, new tabs at the end.
			// Consume each id once. The Set keeps any new tabs in strip order.
			const mru: string[] = [];
			if (next.pageTab && open.delete(next.pageTab)) mru.push(next.pageTab);
			// Under a page tab the session on screen last keeps its own place.
			else if (next.tabId && open.delete(next.tabId)) mru.push(next.tabId);
			for (const id of state.mru) if (open.delete(id)) mru.push(id);
			for (const id of open) mru.push(id);
			if (navigating || sameEntry(next, last)) {
				return mru.length === state.mru.length && mru.every((id, i) => id === state.mru[i]) ? state : { mru };
			}
			if (passing && next.destination === "session") return { mru };
			return { mru, back: [...state.back, last].slice(-HISTORY_LIMIT), forward: [] };
		});
		passing = last.destination !== "session" && next.destination === "session" && next.tabId === last.tabId;
		if (passing)
			queueMicrotask(() => {
				passing = false;
			});
		last = next;
	};
	const unsubscribeTabs = useTabsStore.subscribe((next, previous) => {
		if (
			next.activeTabId === previous.activeTabId &&
			(next.tabs === previous.tabs ||
				(next.tabs.length === previous.tabs.length &&
					next.tabs.every((tab, index) => tab.id === previous.tabs[index]?.id)))
		)
			return;
		record();
	});
	const unsubscribeUi = useUiStore.subscribe((next, previous) => {
		if (next.destination !== previous.destination || next.pageTab !== previous.pageTab) record();
	});
	const unsubscribePages = usePageTabs.subscribe((next, previous) => {
		if (next.tabs.length !== previous.tabs.length) record();
	});
	return () => {
		unsubscribeTabs();
		unsubscribePages();
		unsubscribeUi();
	};
}

/** Whether an entry can still be shown: its tab (if any) is open. */
function reachable(entry: HistoryEntry): boolean {
	if (entry.pageTab !== null && !usePageTabs.getState().tabs.some(tab => tab.id === entry.pageTab)) return false;
	return entry.tabId === null || useTabsStore.getState().tabs.some(tab => tab.id === entry.tabId);
}

async function apply(entry: HistoryEntry): Promise<void> {
	navigating = true;
	try {
		const ui = useUiStore.getState();
		if (entry.destination === "tab" && entry.pageTab !== null) {
			// The session under it stays: switching it would bring that session forward.
			ui.showPageTab(entry.pageTab);
			return;
		}
		if (entry.destination === "session" || entry.destination === "tab") ui.closeDestination();
		else {
			if (ui.pageTab !== entry.pageTab) useUiStore.setState({ pageTab: entry.pageTab });
			ui.openDestination(entry.destination);
		}
		const tabs = useTabsStore.getState();
		if (entry.tabId && entry.tabId !== tabs.activeTabId) await tabs.switchTab(entry.tabId);
	} finally {
		navigating = false;
	}
}

/** Step back (`-1`) or forward (`1`); false when there is nowhere to go. */
export async function navigateHistory(direction: -1 | 1): Promise<boolean> {
	const state = useTabHistoryStore.getState();
	const from = direction < 0 ? [...state.back] : [...state.forward];
	const here = currentEntry();
	let target: HistoryEntry | undefined;
	while (from.length > 0) {
		const candidate = direction < 0 ? from.pop() : from.shift();
		if (candidate && reachable(candidate) && !sameEntry(candidate, here)) {
			target = candidate;
			break;
		}
	}
	if (!target) {
		useTabHistoryStore.setState(direction < 0 ? { back: from } : { forward: from });
		return false;
	}
	useTabHistoryStore.setState(
		direction < 0
			? { back: from, forward: [here, ...state.forward] }
			: { forward: from, back: [...state.back, here].slice(-HISTORY_LIMIT) },
	);
	await apply(target);
	return true;
}
