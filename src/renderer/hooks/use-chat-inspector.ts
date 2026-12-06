import { useLayoutEffect, useRef } from "react";
import { type Bot, itemsNeedingYou } from "../../shared/bots";
import { useBotsAvailable } from "../lib/bots-source";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../stores/bots";
import { useTabsStore } from "../stores/tabs";
import { type PanelView, PROJECT_DEFAULT_VIEW, panelEditorDirty, useUiStore } from "../stores/ui";

export function useInspectorBot() {
	const enabled = useBotsAvailable();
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
 * the panel's toggle carries while the panel is closed, the same rule as the sidebar's bot row (`useBotFacts`).
 */
export function useInspectorNeedsYou(): number {
	const bot = useInspectorBot();
	return useBotsStore(s =>
		bot ? itemsNeedingYou(listedBotItems(s.state, bot.device, bot.id), null, Date.now()).length : 0,
	);
}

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

/** The shell stays mounted when the panel is closed. Keep its view and fold for each bot, apart from ordinary chats. */
export function useChatInspector(compact: boolean) {
	const bot = useInspectorBot();
	const key = inspectorKey(bot);
	const dirty = useUiStore(panelEditorDirty);
	const previous = useRef("");
	const choices = useRef(new Map<string, { panelTab: PanelView; panelVisible: boolean }>());
	useLayoutEffect(() => {
		if (dirty) return;
		shownKey = key;
		if (key === previous.current) return;
		const { panelTab, panelVisible } = useUiStore.getState();
		choices.current.set(previous.current, {
			panelTab: panelTab === "subagent" ? (previous.current ? "bot-home" : PROJECT_DEFAULT_VIEW) : panelTab,
			panelVisible,
		});
		previous.current = key;
		useUiStore.setState(
			choices.current.get(key) ?? { panelTab: key ? "bot-home" : PROJECT_DEFAULT_VIEW, panelVisible: !compact },
		);
		// A request for this bot's panel made while another chat was shown; another bot's chat drops it (a chat that
		// is no bot's, such as a tab on its way to the bot's chat, keeps it).
		if (key && wantedKey === key) showBotHome();
		if (key) wantedKey = null;
	}, [key, dirty, compact]);
}
