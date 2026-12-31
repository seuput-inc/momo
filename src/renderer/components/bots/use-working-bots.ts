import { useStore } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room } from "../../../shared/bots";
import { useHostSessionLists } from "../../hooks/use-host-session-lists";
import { holdsBot } from "../../lib/rooms";
import { sessionRun } from "../../lib/session-run";
import { useGroupBackground } from "../../stores/bot-background";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { summariesOf, tabSummary, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { isPageTab, type StripItem } from "../../stores/page-tabs";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { sessionListFeed } from "../../stores/session-list";
import { useOfflineBotHosts } from "./BotOwner";
import { botWorkRuns } from "./bot-view";

/** A group's members need the same opener lists and live summaries as individual bot tabs, even with no tab here. */
export function useWorkingBots(
	visible: readonly Bot[],
	rooms: readonly Pick<Room, "members" | "roster" | "threads">[] = [],
	{ byTab, listed }: { byTab?: ReadonlyMap<StripItem, Bot>; listed?: boolean } = {},
) {
	const offline = useOfflineBotHosts();
	const hosts = [...new Set(visible.flatMap(bot => (bot.device ? [bot.device] : [])))];
	const lists = useHostSessionLists(hosts, []);
	const localRows = useStore(sessionListFeed("global").view, s =>
		visible.some(bot => !bot.device) ? s.sessions : undefined,
	);
	// ItemFeed can replace a single slot in place without changing the outer list.
	const items = useBotsStore(
		useShallow(({ state }) => visible.flatMap(bot => listedBotItems(state, bot.device, bot.id))),
	);
	const background = useGroupBackground(visible, listed ? [] : rooms);
	const working = useHostedSessionsStore(
		useShallow(s => {
			const busy = new Set<Bot>();
			for (const [tab, bot] of byTab ?? []) {
				if (busy.has(bot) || (bot.device && offline.has(bot.device))) continue;
				if (!isPageTab(tab) && sessionRun(tabSummary(s, tab, sessionPathOptionsForDevice(bot.device))).running)
					busy.add(bot);
			}
			for (const [i, bot] of visible.entries()) {
				if (busy.has(bot) || (bot.device && offline.has(bot.device))) continue;
				const options = sessionPathOptionsForDevice(bot.device);
				const own = items.filter(item => item.bot === bot.id && item.device === bot.device);
				const rows = bot.device ? lists.get(bot.device) : localRows;
				if (background[i] || botWorkRuns(bot, summariesOf(s, bot.device), own, options, rows)) {
					busy.add(bot);
					continue;
				}
				// A dedicated room thread need not be in the member's ordinary chat list.
				for (const room of rooms) {
					const path = room.threads[bot.id];
					if (!path || !holdsBot(room, bot)) continue;
					const summary = tabSummary(s, { id: "", device: bot.device, sessionPath: path }, options);
					if (sessionRun(summary).running && !summary?.awaitingConnection) busy.add(bot);
				}
			}
			return busy;
		}),
	);
	return { working, background };
}
