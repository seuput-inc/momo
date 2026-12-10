/**
 * Every bot's facts (`botFacts`) for the surfaces outside the sidebar (the Bots page, the palette, the composer's
 * `@` list): its chats from the session list, each read by the one run rule (`sessionRun` over the computer's
 * summaries, as the sidebar's rows read them), and its items set to Needs you.
 */
import { useMemo } from "react";
import { botFolderOf, botRowOwners } from "../../../shared/bot-row-owners";
import { type Bot, itemsNeedingYou } from "../../../shared/bots";
import { findSessionTab, sameSessionPath, sessionPathOptionsForPlatform } from "../../../shared/session-path-match";
import { useHostSessionLists } from "../../hooks/use-host-session-lists";
import { useSessionList } from "../../hooks/use-session-list";
import { ATTENTION_LABEL_KEY } from "../../lib/attention";
import { useT } from "../../lib/i18n";
import { sessionRun } from "../../lib/session-run";
import { sessionDisplayTitle } from "../../lib/session-title";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { summariesOf, tabSummary, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { usePairedHosts } from "../../stores/remote";
import { useTabsStore } from "../../stores/tabs";
import { botPageKey } from "./bot-page";
import { type BotChatFacts, type BotFacts, botChatHome, botFacts, botWorkRuns } from "./bot-view";

export function useBotFacts(bots: readonly Bot[]): ReadonlyMap<string, BotFacts> {
	const t = useT();
	const { sessions } = useSessionList("global");
	const state = useBotsStore(s => s.state);
	const tabs = useTabsStore(s => s.tabs);
	const summaries = useHostedSessionsStore(s => s.summaries);
	const hosts = usePairedHosts();
	// A paired host's bot opens workers there: the host's list names each one's opener (`botWorkRuns`).
	const botHosts = useMemo(() => [...new Set(bots.flatMap(bot => (bot.device ? [bot.device] : [])))], [bots]);
	const hostLists = useHostSessionLists(
		botHosts,
		botHosts.filter(device => hosts.some(host => host.deviceId === device && host.state === "online")),
	);
	return useMemo(() => {
		const now = Date.now();
		return new Map(
			bots.map(bot => {
				// A paired host's bot chats there: its sessions are that host's, never this computer's list.
				const home = botChatHome(bot);
				// Its chats by the bot rows' own rule (a chat file it lists, a session in its folder), paths compared by
				// their key: a Windows folder is one folder in any case and with either slash.
				const owners = bot.device ? undefined : botRowOwners([bot]);
				const chats = sessions
					.filter(session => owners !== undefined && botFolderOf(owners, session) !== undefined)
					.map((session): BotChatFacts => {
						const tab = findSessionTab(tabs, session.path);
						const run = sessionRun(
							tabSummary({ summaries }, tab ?? { id: "", sessionPath: session.path }),
							tab?.unreadDone,
						);
						return {
							path: session.path,
							title: sameSessionPath(session.path, home)
								? t("bots.chats.homeOf", { name: bot.name })
								: sessionDisplayTitle(session, ""),
							modified: session.modified,
							waiting: run.ask ? t(ATTENTION_LABEL_KEY[run.ask]) : null,
							running: run.running,
							failed: run.failed,
							unread: run.done,
						};
					});
				const items = listedBotItems(state, bot.device, bot.id);
				const needing = itemsNeedingYou(items, null, now).length;
				const busyElsewhere = botWorkRuns(
					bot,
					summariesOf({ summaries }, bot.device),
					items,
					bot.device
						? sessionPathOptionsForPlatform(hosts.find(host => host.deviceId === bot.device)?.platform)
						: undefined,
					bot.device ? hostLists.get(bot.device) : undefined,
				);
				return [botPageKey(bot.id, bot.device), botFacts(bot, chats, needing, busyElsewhere)] as const;
			}),
		);
	}, [bots, sessions, state, tabs, summaries, hosts, hostLists, t]);
}
