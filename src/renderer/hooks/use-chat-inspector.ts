import { useLayoutEffect, useRef } from "react";
import { type Bot, itemsNeedingYou, type Room } from "../../shared/bots";
import { useBotsAvailable } from "../lib/bots-source";
import { pageTabId } from "../lib/page-tab-memory";
import { roomBots, roomKey } from "../lib/rooms";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../stores/bots";
import { useTabsStore } from "../stores/tabs";
import { type PanelView, PROJECT_DEFAULT_VIEW, panelEditorDirty, shownRoom, useUiStore } from "../stores/ui";

/** The page tab of the bot group the panel follows (`room:<id>`), whether or not its room was read yet; else null. */
export const useInspectorRoom = (): string | null => useUiStore(s => (panelEditorDirty(s) ? null : shownRoom(s)));

const roomOf = (rooms: readonly Room[] | undefined, tab: string) =>
	rooms?.find(room => pageTabId("room", roomKey(room)) === tab);

/** The bot whose chat the panel follows; none beside a group's room or a project's session. */
export function useInspectorBot() {
	const room = useInspectorRoom();
	const enabled = useBotsAvailable() && !room;
	// The panel pins to the tab whose unsaved Files edits it draws; a Files pane of the split keeps its own.
	const pinned = useUiStore(s => (panelEditorDirty(s) ? s.fileEditTabId : null));
	const tab = useTabsStore(s => s.tabs.find(tab => tab.id === (pinned ?? s.activeTabId)));
	return useBotsStore(s =>
		enabled && tab
			? (botOfSession(s.state.bots, tab.sessionPath, tab.device) ?? botOfFolder(s.state.bots, tab.cwd, tab.device))
			: undefined,
	);
}

/**
 * The bot items waiting on the owner's answer in the chat the panel follows (Orca's `useBotNeedsYouCount`): the count
 * the panel's toggle carries while the panel is closed, the same rule as the sidebar's bot row (`useBotFacts`). A
 * group's room counts all its members'.
 */
export function useInspectorNeedsYou(): number {
	const bot = useInspectorBot();
	const room = useInspectorRoom();
	return useBotsStore(s => {
		const shown = room && roomOf(s.state.rooms, room);
		const bots = shown ? roomBots(shown, s.state.bots) : bot ? [bot] : [];
		return bots.reduce(
			(count, { device, id }) =>
				count + itemsNeedingYou(listedBotItems(s.state, device, id), null, Date.now()).length,
			0,
		);
	});
}

/** The view the panel opens on, by what it follows (`useChatInspector`'s key). */
const firstView = (key: string): PanelView =>
	key.startsWith("room:") ? "room-items" : key ? "bot-home" : PROJECT_DEFAULT_VIEW;

const inspectorKey = (bot: Pick<Bot, "id" | "device"> | undefined) => (bot ? `${bot.device ?? ""}\u0000${bot.id}` : "");

/** The bot the panel follows now (`useChatInspector`'s key), and a bot whose panel was asked for before its chat was. */
let shownKey = "";
let wantedKey: string | null = null;

function showBotHome(): void {
	useUiStore.setState({ panelTab: "bot-home", panelVisible: true });
}

/**
 * Opens the side panel on a bot's Home view (an item chip in its chat, the question inbox's Open in chat, a board
 * row): at once when the panel already follows that bot's chat, else as soon as its chat becomes the one it follows, so
 * the panel choice remembered for the chat being left stays as it was.
 */
export function revealBotPanel(bot: Pick<Bot, "id" | "device">): void {
	const key = inspectorKey(bot);
	if (key === shownKey) {
		wantedKey = null;
		showBotHome();
	} else wantedKey = key;
}

/**
 * The shell stays mounted when the panel is closed. Keep its view and fold for each bot and each bot group, apart from
 * ordinary chats.
 */
export function useChatInspector(compact: boolean) {
	const bot = useInspectorBot();
	const key = useInspectorRoom() ?? inspectorKey(bot);
	const dirty = useUiStore(panelEditorDirty);
	const previous = useRef("");
	const choices = useRef(new Map<string, { panelTab: PanelView; panelVisible: boolean }>());
	useLayoutEffect(() => {
		if (dirty) return;
		shownKey = key;
		if (key === previous.current) return;
		const { panelTab, panelVisible } = useUiStore.getState();
		choices.current.set(previous.current, {
			panelTab: panelTab === "subagent" ? firstView(previous.current) : panelTab,
			panelVisible,
		});
		previous.current = key;
		useUiStore.setState(choices.current.get(key) ?? { panelTab: firstView(key), panelVisible: !compact });
		// A request for this bot's panel made while another chat was shown; another bot's chat drops it (a chat that
		// is no bot's, such as a tab on its way to the bot's chat, keeps it).
		if (key && wantedKey === key) showBotHome();
		if (key) wantedKey = null;
	}, [key, dirty, compact]);
}
