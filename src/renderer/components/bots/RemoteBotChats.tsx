/**
 * A paired host's bot's chats under its row in the sidebar's Bots section (orca-bots-remote): its chats are that host's
 * sessions in the bot's folder, which the host's own section leaves out of its projects, as this computer's bot chats
 * leave its projects. Each opens as a tab of the host; the home chat first, the newest after.
 */
import { Fragment } from "react";
import type { Bot } from "../../../shared/bots";
import type { SessionInfo } from "../../../shared/ipc-types";
import { findSessionTab, sameSessionPath, sessionPathOptionsForPlatform } from "../../../shared/session-path-match";
import { useSessionList } from "../../hooks/use-session-list";
import { useT } from "../../lib/i18n";
import { sessionDisplayTitle } from "../../lib/session-title";
import { useHostView } from "../../stores/remote";
import { useProjectList } from "../../stores/sidebar-projects";
import { useTabsStore } from "../../stores/tabs";
import { ListRow, TimeAgo } from "../common";
import type { RowSelectionOf } from "../layout/sidebar/row-selection";
import { BotHomeRow } from "./BotHomeRow";
import { openBotChat } from "./bot-launch";
import { remoteBotTree } from "./bot-view";

export function RemoteBotChats({
	bot,
	selectionOf,
	homeOnly,
}: {
	bot: Bot;
	selectionOf: RowSelectionOf;
	homeOnly: boolean;
}) {
	const t = useT();
	const host = useHostView(bot.device);
	const online = host?.state === "online";
	const pathOptions = sessionPathOptionsForPlatform(host?.platform);
	const { sessions } = useSessionList("global", bot.device, { read: online });
	const tabs = useTabsStore(s => s.tabs);
	const { chats, children } = remoteBotTree(bot, sessions, useProjectList(bot.device, online), pathOptions);
	const home = chats.find(row => sameSessionPath(row.path, bot.home, pathOptions));
	const render = (session: SessionInfo) => {
		const tab = findSessionTab(tabs, session.path, bot.device, pathOptions);
		const { selected: active, current } = selectionOf(tab?.id);
		return (
			<ListRow
				key={session.path}
				buttonProps={{ "data-roving-item": `device-session:${bot.device}:${session.path}`, tabIndex: -1 }}
				className="omp-sidebar-session-row"
				meta={<TimeAgo className="text-(--sc-text-subtle)" iso={session.modified} />}
				onClick={() => void openBotChat(bot, session.path, undefined, session.cwd).catch(() => {})}
				rowProps={{ "data-active": active, "data-current": (active && current) || undefined }}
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
				modified={home?.modified}
				selected={selectionOf(findSessionTab(tabs, bot.home, bot.device, pathOptions)?.id).selected}
			/>
			{!homeOnly &&
				chats.map(chat => (
					<Fragment key={chat.path}>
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
