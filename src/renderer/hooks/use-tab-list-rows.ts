import { useEffect, useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { shallow } from "zustand/vanilla/shallow";
import { useBotsStore } from "../stores/bots";
import { sessionListFeed } from "../stores/session-list";
import { type TabRowOf, useTabsStore } from "../stores/tabs";
import { botHomeName } from "./use-bot-home-name";

/**
 * The row a tab's session has in the list its computer keeps (this computer's global list for a local tab, the
 * host's for a paired device's), for what a tab alone does not carry: the automatic title of a tab whose omp has not
 * reported it yet, and the first prompt an untitled tab is named by (as the sidebar and the focused tab name it). Reads the feeds as they are (the sidebar holds them live); nothing here asks the host.
 */
export function useTabListRows(): TabRowOf {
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
	const [lists, setLists] = useState(
		() => new Map(feeds.map(({ device, feed }) => [device, feed.store.getState().sessions])),
	);
	useEffect(() => {
		const update = () => {
			const next = new Map(feeds.map(({ device, feed }) => [device, feed.store.getState().sessions]));
			setLists(held => (shallow(held, next) ? held : next));
		};
		update();
		const stops = feeds.map(({ feed }) =>
			feed.store.subscribe((next, previous) => {
				if (next.sessions !== previous.sessions) update();
			}),
		);
		return () => {
			for (const stop of stops) stop();
		};
	}, [feeds]);
	return tab => {
		const rows = lists.get(tab.device ?? "");
		const row = rows?.find(
			row =>
				(tab.sessionPath !== undefined && row.path === tab.sessionPath) ||
				(tab.openedAs !== undefined && (row.path === tab.openedAs || row.sessionRef === tab.openedAs)) ||
				(tab.sessionId !== undefined && row.id === tab.sessionId),
		);
		const home = botHomeName(tab, bots);
		return home ? { ...row, title: row?.title ?? null, homeName: home } : row;
	};
}
