/**
 * Keeps the window's page tabs (`stores/page-tabs.ts`) in step with what they stand among: their places as the strip's
 * sessions come and go, their memory over a restart, and those whose bot or group was deleted closed. A chunk of its own,
 * loaded once a page tab is open (`AppShell`): most windows have none.
 */
import { useBotsStore } from "../stores/bots";
import { entryOf, type PageTab, stripItemsOf, usePageTabs } from "../stores/page-tabs";
import { tabSessionKeys, useTabsStore } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import { type PageTabMemory, readPageTabs, windowSlot, writePageTabs } from "./page-tab-memory";
import { roomByKey } from "./rooms";
import { discardPageTab } from "./strip-tabs";

/**
 * Keeps the order as the strip draws it, and the tabs over a restart. The order is read again only from the core's own
 * tab list: last run's ghosts and a list not here yet would lose the places. Returns the unsubscribe.
 */
function keepPageTabs(saved: PageTabMemory): () => void {
	let settled = saved.tabs.length === 0;
	const save = () => {
		const { tabs, order } = usePageTabs.getState();
		writePageTabs({ tabs, order, active: useUiStore.getState().pageTab });
	};
	const follow = () => {
		const { tabs, listed } = useTabsStore.getState();
		const pages = usePageTabs.getState();
		if (pages.tabs.length === 0 || !listed || tabs.some(tab => tab.ghost)) return;
		// A window that is new in a slot an older one had holds none of its sessions: those page tabs were the older one's.
		if (!settled) {
			settled = true;
			const known = new Set(tabs.flatMap(tab => [tab.id, ...tabSessionKeys(tab)]));
			const sessions = saved.order.filter(entry => entry.keys?.length);
			const theirs = sessions.every(entry => ![entry.id, ...(entry.keys ?? [])].some(key => known.has(key)));
			if (windowSlot() !== "0" && sessions.length > 0 && theirs) {
				const old = new Set(saved.tabs.map(tab => tab.id));
				if (old.has(useUiStore.getState().pageTab ?? "")) useUiStore.getState().closeDestination();
				usePageTabs.setState(state => ({ tabs: state.tabs.filter(tab => !old.has(tab.id)) }));
				return;
			}
		}
		const order = stripItemsOf().map(entryOf);
		if (JSON.stringify(order) !== JSON.stringify(pages.order)) usePageTabs.setState({ order });
	};
	const offTabs = useTabsStore.subscribe((next, previous) => {
		if (next.tabs !== previous.tabs || next.listed !== previous.listed || next.split !== previous.split) follow();
	});
	const offPages = usePageTabs.subscribe(save);
	const offUi = useUiStore.subscribe((next, previous) => {
		if (next.pageTab !== previous.pageTab) save();
	});
	follow();
	save();
	return () => {
		offTabs();
		offPages();
		offUi();
	};
}

/** Whether the bot or the group a page tab shows is in the list; null while its computer's list is not read live. */
function listed(tab: PageTab): boolean | null {
	const { state, hostLive } = useBotsStore.getState();
	const [id, device] = tab.key.split("\0").reverse();
	if (!hostLive(device)) return null;
	if (tab.kind === "room") return roomByKey(state.rooms, tab.key) !== undefined;
	return state.bots.some(bot => bot.id === id && bot.device === device);
}

/** Keeps the page tabs' places and memory, and closes those whose bot or group was deleted. Returns the unsubscribe. */
export function installPageTabs(): () => void {
	const saved = readPageTabs();
	// One opened a moment ago may be newer than the list: only what the list held once, or last run's tabs, can be gone.
	const known = new Set(saved.tabs.map(tab => tab.id));
	const prune = () => {
		for (const tab of usePageTabs.getState().tabs) {
			const here = listed(tab);
			if (here) known.add(tab.id);
			else if (here === false && known.delete(tab.id)) discardPageTab(tab.id);
		}
	};
	const offKeep = keepPageTabs(saved);
	const offBots = useBotsStore.subscribe((next, previous) => {
		if (
			next.live !== previous.live ||
			next.state.bots !== previous.state.bots ||
			next.state.rooms !== previous.state.rooms
		)
			prune();
	});
	prune();
	return () => {
		offKeep();
		offBots();
	};
}
