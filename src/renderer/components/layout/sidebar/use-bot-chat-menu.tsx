import { MoreHorizontal } from "lucide-react";
import { useState } from "react";
import type { Bot } from "../../../../shared/bots";
import type { SessionInfo } from "../../../../shared/ipc-types";
import { isNativeSessionId, isSessionRef } from "../../../../shared/native-session";
import { findSessionTab, sameSessionPath } from "../../../../shared/session-path-match";
import type { RowSession } from "../../../../shared/sidebar-rows";
import { findBotChatTab } from "../../../lib/bot-session";
import { copyText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { sessionDisplayTitle } from "../../../lib/session-title";
import { performTabClose } from "../../../lib/tab-close";
import { botChatReplaced, botChatSwitched, useBotsStore } from "../../../stores/bots";
import { useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { sessionPathOptionsForDevice } from "../../../stores/remote";
import { useTabsStore } from "../../../stores/tabs";
import { toast } from "../../../stores/toast";
import { isChatBusy, useBotChatDelete } from "../../bots/use-bot-chat-delete";
import { previousChats, usePreviousChats } from "../../bots/use-previous-chats";
import { ContextMenu, type ContextMenuAnchor, IconButton } from "../../common";
import { sessionMenuItems } from "./session-menu";

/** Context-menu position under the focused row or its menu button. */
export const anchorBelow = (element: HTMLElement): ContextMenuAnchor => {
	const rect = element.getBoundingClientRect();
	return {
		x: Number.isFinite(rect.left) ? rect.left : 8,
		y: (Number.isFinite(rect.bottom) ? rect.bottom : 40) + 4,
	};
};

export function SessionRowMenuButton({ onOpen }: { onOpen: (anchor: ContextMenuAnchor) => void }) {
	const t = useT();
	return (
		<IconButton
			data-sidebar-row-menu
			icon={<MoreHorizontal />}
			label={t("sidebar.sessionMenu")}
			onClick={event => onOpen(anchorBelow(event.currentTarget))}
			size="sm"
			tabIndex={-1}
		/>
	);
}

/** A native chat can only be renamed by its live lane. */
export function canRenameBotChat(path: string, hasTab: boolean) {
	return isSessionRef(path) && (hasTab || !isNativeSessionId(path));
}

export interface ChatMenu {
	anchor: ContextMenuAnchor;
	bot: Bot;
	/** Home may have no file or tab yet. */
	session: RowSession | null;
}

/** One menu for both computers' bot rows. A bot's folder, archive and ordering are not project actions. */
export function useBotChatMenu(startRename: (session: SessionInfo, bot: Bot) => void) {
	const t = useT();
	const [menu, setMenu] = useState<(ChatMenu & { tabPath?: string; tabId?: string }) | null>(null);
	const previous = usePreviousChats();
	const { askDelete, deleteDialog } = useBotChatDelete();
	const menuPath = menu?.session?.path ?? menu?.bot.home;
	const busy = useHostedSessionsStore(() => !!menuPath && isChatBusy(menuPath, menu?.bot.device));

	const open = (row: ChatMenu) => {
		const { bot, session } = row;
		const path = session?.path ?? bot.home;
		// During a feed-first handoff the visible row can already be B while the tab still holds A.
		const tab = findBotChatTab(useTabsStore.getState().tabs, bot, path, sessionPathOptionsForDevice(bot.device));
		setMenu({ ...row, tabPath: tab?.sessionPath, tabId: tab?.id });
	};
	const renderMenu = ({ anchor, bot: clicked, session, tabPath, tabId }: NonNullable<typeof menu>) => {
		const { device } = clicked;
		const bot = useBotsStore.getState().state.bots.find(row => row.id === clicked.id && row.device === device);
		if (!bot) return null;
		const options = sessionPathOptionsForDevice(device);
		const path = session?.path ?? clicked.home;
		const home = !session || sameSessionPath(path, bot.home, options);
		const name = home ? t("bots.chats.homeOf", { name: bot.name }) : sessionDisplayTitle(session, "");
		const title = name || t("bots.chats.untitled");
		const { tabs } = useTabsStore.getState();
		const menuTab = () => {
			const { tabs } = useTabsStore.getState();
			if (
				tabPath &&
				!sameSessionPath(tabPath, path, options) &&
				!sameSessionPath(botChatReplaced(clicked, tabPath), path, options)
			)
				return;
			const direct = findSessionTab(tabs, tabPath ?? path, device, options);
			if (direct || !session?.liveTabId) return direct;
			const live = tabs.find(
				row => !row.ghost && !row.sessionPath && row.device === device && row.id === session.liveTabId,
			);
			if (!live) return;
			// A reused tab can lose its path. Only an unsaved row is identified by the tab alone.
			if (live.sessionId) return live.sessionId === session.id || live.sessionId === path ? live : undefined;
			if (session.path === `tab:${live.id}` && session.id === session.path) return live;
		};
		const tab = menuTab();
		// A registered native id can be deleted even without a tab. A tab id alone has no session to delete.
		const editable = !home && path !== null && isSessionRef(path);
		const items = sessionMenuItems({
			facts: {
				stored: editable,
				hasTab: !!tab,
				busy: tab?.status === "running" || !!tab?.compacting || busy,
				canCloseTab: tabs.filter(entry => !entry.ghost).length > 1,
				tabFocused: false,
				tabInSplit: false,
				splitShown: false,
				unread: false,
				chat: true,
				pinned: false,
				archived: false,
				agentHidden: false,
				canMoveUp: false,
				canMoveDown: false,
			},
			actions: {
				closeTab: tab
					? () => {
							const current = menuTab();
							if (current?.id === tab.id) performTabClose(current, { rejectIfBusy: true });
						}
					: undefined,
				rename:
					!home && canRenameBotChat(session.path, !!tab)
						? () => startRename({ ...session, device }, clicked)
						: undefined,
				copyTitle: () => void copyText(title),
				remove: editable ? () => askDelete({ bot: clicked, path, title }) : undefined,
			},
			t,
			altHint: false,
		});
		return (
			<ContextMenu
				ariaLabel={title}
				items={[...previous.menusFor(bot)(path), ...items].map(item => ({
					...item,
					onSelect: modifiers => {
						setMenu(null);
						const direct = sameSessionPath(tabPath, path, options);
						if (path && botChatSwitched(clicked, path, direct ? tabId : undefined)) {
							if (item.id === "session-rename") toast({ variant: "error", message: t("sidebar.renameFailed") });
							else if (item.id === "session-delete")
								toast({ variant: "error", message: t("bots.chats.deleteFailed") });
							else if (item.id === "session-copy-title") item.onSelect(modifiers);
							return;
						}
						item.onSelect(modifiers);
					},
				}))}
				onClose={() => setMenu(null)}
				x={anchor.x}
				y={anchor.y}
			/>
		);
	};
	return {
		open,
		matches: (bot: Bot, rows: readonly SessionInfo[], query: string) =>
			query ? previous.matches(previousChats(bot, rows), query, true) : [],
		askDelete,
		overlays: (
			<>
				{menu && renderMenu(menu)}
				{previous.overlay}
				{deleteDialog}
			</>
		),
	};
}
