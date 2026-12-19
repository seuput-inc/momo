/**
 * A paired host's bot's chats under its row in the sidebar's Bots section (orca-bots-remote): its chats are that host's
 * sessions in the bot's folder, which the host's own section leaves out of its projects, as this computer's bot chats
 * leave its projects. Each opens as a tab of the host; the home chat first, the newest after.
 */
import { Fragment, type ReactNode, useMemo } from "react";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { sameSessionPath, sessionPathOptionsForPlatform } from "../../../shared/session-path-match";
import { profileScopedSessions } from "../../../shared/sidebar-projects";
import { useSessionList } from "../../hooks/use-session-list";
import { findBotChatTab } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import { sessionDisplayTitle } from "../../lib/session-title";
import { useSummaryMap } from "../../stores/hosted-sessions";
import { useHostView } from "../../stores/remote";
import { useProjectList } from "../../stores/sidebar-projects";
import { useTabsStore } from "../../stores/tabs";
import { anchorFromEvent, anchorFromMenuKey, ListRow, TimeAgo } from "../common";
import type { RowSelectionOf } from "../layout/sidebar/row-selection";
import { SessionRowEnd, SessionRowLine } from "../layout/sidebar/session-row-target";
import { type ChatMenu, SessionRowMenuButton } from "../layout/sidebar/use-bot-chat-menu";
import { BotHomeRow } from "./BotHomeRow";
import { openBotChat } from "./bot-launch";
import { botTree, botTreeFacts } from "./bot-view";

export function RemoteBotChats({
	onMenu,
	renameField,
	editingPath,
	bot,
	selectionOf,
	homeOnly,
}: {
	onMenu: (menu: ChatMenu) => void;
	editingPath?: string;
	renameField: (session: SessionInfo, tabId?: string) => ReactNode;
	bot: Bot;
	selectionOf: RowSelectionOf;
	homeOnly: boolean;
}) {
	const t = useT();
	const host = useHostView(bot.device);
	const online = host?.state === "online";
	const platform = host?.platform;
	const pathOptions = useMemo(() => sessionPathOptionsForPlatform(platform), [platform]);
	const { sessions } = useSessionList("global", bot.device, { read: online });
	const tabs = useTabsStore(s => s.tabs);
	const closedTabs = useTabsStore(s => s.closedTabs);
	const summaries = useSummaryMap(bot.device, pathOptions);
	const projects = useProjectList(bot.device, online);
	// The host section's own rows and rule (`SidebarDevices` projects these with `sidebarBotProjection`), so a worker
	// drawn here is the one that section left out of its project, and none is drawn nowhere.
	const { chats, children } = useMemo(
		() =>
			botTree(
				bot,
				profileScopedSessions(sessions, projects),
				{ ...botTreeFacts(projects), tabs, closedTabs, summaries },
				pathOptions,
			),
		[bot, sessions, projects, pathOptions, tabs, closedTabs, summaries],
	);
	const home = chats.find(row => sameSessionPath(row.path, bot.home, pathOptions));
	const render = (session: SessionInfo) => {
		const tab = findBotChatTab(tabs, bot, session.path, pathOptions);
		const { selected: active, current } = selectionOf(tab?.id);
		if (sameSessionPath(editingPath, session.path, pathOptions)) return renameField(session, tab?.id);
		return (
			<ListRow
				key={session.path}
				buttonProps={{
					"data-roving-item": `device-session:${bot.device}:${session.path}`,
					tabIndex: -1,
					onKeyDown: event => {
						const anchor = anchorFromMenuKey(event);
						if (anchor) onMenu({ anchor, bot, session });
					},
				}}
				className="omp-sidebar-session-row"
				secondary={
					<SessionRowLine
						head={null}
						age={session.modified && <TimeAgo className="text-(--sc-text-subtle)" iso={session.modified} />}
					/>
				}
				secondaryEnd={
					<SessionRowEnd>
						<SessionRowMenuButton onOpen={anchor => onMenu({ anchor, bot, session })} />
					</SessionRowEnd>
				}
				onClick={() => void openBotChat(bot, session.path, undefined, session.cwd).catch(() => {})}
				rowProps={{
					"data-bot-chat": "side",
					onContextMenu: event => onMenu({ anchor: anchorFromEvent(event), bot, session }),
					"data-active": active,
					"data-current": (active && current) || undefined,
				}}
				selected={active}
				size="sm"
				title={sessionDisplayTitle(session, "") || t("bots.chats.untitled")}
			/>
		);
	};
	return (
		<>
			<BotHomeRow
				bot={bot}
				sidebar
				onMenu={anchor => onMenu({ anchor, bot, session: null })}
				modified={home?.modified}
				selected={selectionOf(findBotChatTab(tabs, bot, bot.home, pathOptions)?.id).selected}
			/>
			{!homeOnly &&
				chats.map(chat => (
					<Fragment key={sameSessionPath(editingPath, chat.path, pathOptions) ? "bot-rename:" : chat.path}>
						{chat !== home && render(chat)}
						{children.has(chat.path) && (
							<div className="pl-3" data-bot-worker-rows={chat.path}>
								{children.get(chat.path)?.map(render)}
							</div>
						)}
					</Fragment>
				))}
		</>
	);
}
