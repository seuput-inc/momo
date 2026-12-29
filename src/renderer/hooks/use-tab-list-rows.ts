import { useCallback, useMemo, useSyncExternalStore } from "react";
import { useShallow } from "zustand/react/shallow";
import { shallow } from "zustand/vanilla/shallow";
import type { SessionInfo } from "../../shared/ipc-types";
import { useBotsStore } from "../stores/bots";
import { sessionListFeed } from "../stores/session-list";
import { type SessionTab, type TabRowOf, useTabsStore } from "../stores/tabs";
import { botHomeName } from "./use-bot-home-name";

export function listedRow(rows: readonly SessionInfo[] | undefined, tab: SessionTab) {
	return rows?.find(
		row =>
			(tab.sessionPath !== undefined && row.path === tab.sessionPath) ||
			(tab.openedAs !== undefined && (row.path === tab.openedAs || row.sessionRef === tab.openedAs)) ||
			(tab.sessionId !== undefined && row.id === tab.sessionId),
	);
}

export function listedTitle(row: SessionInfo | undefined) {
	return row && { title: row.title, firstMessage: row.firstMessage, autoTitle: row.autoTitle };
}

// A chip can ask for its name, bot home and automatic title separately. Search each list once per tab.
function tabTitles(lists: Map<string, SessionInfo[]>): TabRowOf {
	const cache = new WeakMap<SessionTab, ReturnType<TabRowOf>>();
	return tab => {
		if (!cache.has(tab)) cache.set(tab, listedTitle(listedRow(lists.get(tab.device ?? ""), tab)));
		return cache.get(tab);
	};
}

/**
 * The row a tab's session has in the list its computer keeps (this computer's global list for a local tab, the
 * host's for a paired device's), for what a tab alone does not carry: the automatic title of a tab whose omp has not
 * reported it yet, and the first prompt an untitled tab is named by (as the sidebar and the focused tab name it).
 * Reads the feeds as they are (the sidebar holds them live); nothing here asks the host.
 */
export function useTabListRows(only?: readonly SessionTab[]): TabRowOf {
	const bots = useBotsStore(useShallow(s => s.state.bots));
	const devices = useTabsStore(state =>
		[...new Set(state.tabs.flatMap(tab => (tab.device ? [tab.device] : [])))].sort().join("\n"),
	);
	const feeds = useMemo(
		() => [
			{ device: "", feed: sessionListFeed("global") },
			...devices
				.split("\n")
				.filter(Boolean)
				.map(device => ({ device, feed: sessionListFeed("global", device) })),
		],
		[devices],
	);
	const subscribe = useCallback(
		(changed: () => void) => {
			const stops = feeds.map(({ feed }) => feed.store.subscribe(changed));
			return () => {
				for (const stop of stops) stop();
			};
		},
		[feeds],
	);
	const read = useMemo(() => {
		let last: Map<string, SessionInfo[]> | undefined;
		let held: TabRowOf | undefined;
		return () => {
			const lists = new Map(feeds.map(({ device, feed }) => [device, feed.store.getState().sessions]));
			if (held && shallow(last, lists)) return held;
			last = lists;
			const lookup = tabTitles(lists);
			// A session growing or moving to the front need not redraw the strip. Recheck the actual matches
			// in list order, including aliases. A different set of tabs starts from the latest lists.
			const previous = held;
			if (previous && only?.every(tab => shallow(previous(tab), lookup(tab)))) return previous;
			held = lookup;
			return lookup;
		};
	}, [feeds, only]);
	const rowOf = useSyncExternalStore(subscribe, read);
	return tab => {
		const row = rowOf(tab);
		const home = botHomeName(tab, bots);
		return home ? { ...row, title: row?.title ?? null, homeName: home } : row;
	};
}
