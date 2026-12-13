import { useEffect, useMemo } from "react";
import { sessionPathOptionsForPlatform } from "../../shared/session-path-match";
import { sessionWork, workHome } from "../lib/session-work";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../stores/agent-review";
import { listedBotItems, useBotsStore } from "../stores/bots";
import { summariesOf, useHostedSessionsStore } from "../stores/hosted-sessions";
import { usePairedHosts } from "../stores/remote";
import { useTabsStore } from "../stores/tabs";
import { useSessionList } from "./use-session-list";

/** The pane title, Send ring and particle field follow the same family, even when the sidebar is closed. */
export function useSessionWork(tabId: string): number {
	const tabs = useTabsStore(s => s.tabs);
	const parent = tabs.find(tab => tab.id === tabId);
	const device = parent?.device;
	const hosts = usePairedHosts();
	const host = hosts.find(h => h.deviceId === device);
	const { sessions } = useSessionList("global", device, {
		read:
			!!parent &&
			(!device || host?.state === "online") &&
			!!window.omp?.events?.onSessionsChanged &&
			!!window.omp?.sessions?.listShared,
	});
	const summaries = useHostedSessionsStore(s => summariesOf(s, device));
	const remoteOpened = useHostedSessionsStore(s => (device ? host?.remoteOpened : s.remoteOpened));
	const reviews = useAgentReviewStore(s => s.byTab);
	const options = useMemo(() => sessionPathOptionsForPlatform(host?.platform), [host?.platform]);
	const bot = useBotsStore(s => parent && workHome(parent, s.state.bots, sessions, options));
	// Link-only deltas replace individual rows in place, leaving the outer state unchanged.
	const revision = useBotsStore(s => bot && s.linkRevision(device, bot.id));
	const state = useBotsStore(s => bot && s.state);
	useEffect(ensureAgentReviewSubscription, []);
	return useMemo(() => {
		if (!parent || (host && host.state !== "online")) return 0;
		if (device && !host && state?.remote?.some(copy => copy.device === device && !copy.online)) return 0;
		const items = state && bot && revision !== undefined ? listedBotItems(state, device, bot.id) : undefined;
		return sessionWork({
			parent,
			tabs,
			reviews,
			summaries,
			rows: sessions,
			remoteOpened,
			options,
			offline: new Set(hosts.filter(h => h.state !== "online").map(h => h.deviceId)),
			bot,
			items,
		});
	}, [parent, tabs, reviews, summaries, sessions, remoteOpened, host, hosts, bot, state, revision, options, device]);
}
