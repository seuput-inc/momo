/** What a page tab is called: its group's name, or its bot's and which view of the bot it shows. */
import { useShallow } from "zustand/react/shallow";
import type { ListedBotsState } from "../../../shared/items-v2";
import { useT } from "../../lib/i18n";
import { roomByKey } from "../../lib/rooms";
import type { TitleParts } from "../../lib/session-title";
import { useBotsStore } from "../../stores/bots";
import { type PageTab, usePageTabs } from "../../stores/page-tabs";
import { botPageView } from "../bots/bot-page";

const botOf = (tab: PageTab, state: ListedBotsState) => {
	const [id, device] = tab.key.split("\0").reverse();
	return state.bots.find(bot => bot.id === id && bot.device === device);
};

const ownName = (tab: PageTab, state: ListedBotsState): string | undefined =>
	tab.kind === "room" ? roomByKey(state.rooms, tab.key)?.name : botOf(tab, state)?.name;

const VIEW_LABEL: Record<string, string> = { chats: "bots.pane.chats", settings: "bots.pane.settings" };

/** Every page tab's title by its id: the bot's view stands where a session's automatic title does. */
export function usePageTabTitles(): ReadonlyMap<string, TitleParts> {
	const t = useT();
	const tabs = usePageTabs(s => s.tabs);
	const names = useBotsStore(useShallow(s => tabs.map(tab => ownName(tab, s.state))));
	const views = useBotsStore(useShallow(s => tabs.map(tab => botPageView(botOf(tab, s.state), tab.view))));
	// Another computer's group says whose it is, as its bots do: it can be called what one here is.
	const owners = useBotsStore(
		useShallow(s =>
			tabs.map(tab => {
				const device = tab.kind === "room" ? roomByKey(s.state.rooms, tab.key)?.device : undefined;
				return device && s.state.remote?.find(host => host.device === device)?.name;
			}),
		),
	);
	return new Map(
		tabs.map((tab, index) => [
			tab.id,
			tab.kind === "room"
				? { title: names[index] ?? t("bots.groups.section"), auto: owners[index] }
				: { title: names[index] ?? t("destination.bots"), auto: t(VIEW_LABEL[views[index]] ?? "bots.pane.items") },
		]),
	);
}

export function usePageTabName(id: string | null): string {
	return usePageTabTitles().get(id ?? "")?.title ?? "";
}
