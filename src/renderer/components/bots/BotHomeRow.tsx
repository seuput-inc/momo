import { House } from "lucide-react";
import type { ReactNode } from "react";
import type { Bot } from "../../../shared/bots";
import { sameSessionPath } from "../../../shared/session-path-match";
import { replacementChat } from "../../lib/bot-session";
import { useT } from "../../lib/i18n";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { anchorFromEvent, anchorFromMenuKey, type ContextMenuAnchor, ListRow, TimeAgo } from "../common";
import { SessionRowMenuButton } from "../layout/sidebar/use-bot-chat-menu";
import { openBotHome } from "./bot-launch";

export function BotHomeIcon() {
	return <House aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />;
}

/** Home is an action on the owning bot even before its session appears in a viewer's index. */
export function BotHomeRow({
	bot,
	sidebar,
	modified,
	selected,
	secondary,
	onMenu,
}: {
	bot: Bot;
	sidebar?: boolean;
	modified?: string;
	selected?: boolean;
	secondary?: ReactNode;
	/** Opens the row's menu at a right click, or under the row at the context-menu key or Shift+F10. */
	onMenu?: (anchor: ContextMenuAnchor) => void;
}) {
	const t = useT();
	const options = sessionPathOptionsForDevice(bot.device);
	const hasPrevious =
		bot.sessionAliases &&
		Object.keys(bot.sessionAliases).some(path =>
			sameSessionPath(replacementChat(bot, path, options), bot.home, options),
		);
	return (
		<ListRow
			actions={onMenu && hasPrevious && <SessionRowMenuButton onOpen={onMenu} />}
			actionsOnHover
			buttonProps={{
				...(sidebar ? { "data-roving-item": `bot-home:${bot.device ?? ""}:${bot.id}`, tabIndex: -1 } : {}),
				...(onMenu
					? {
							onKeyDown: event => {
								const anchor = anchorFromMenuKey(event);
								if (anchor) onMenu(anchor);
							},
						}
					: {}),
			}}
			className={sidebar ? "omp-sidebar-session-row" : undefined}
			leading={<BotHomeIcon />}
			meta={modified && <TimeAgo className="text-(--sc-text-subtle)" iso={modified} />}
			rowProps={{
				"data-bot-chat": "home",
				"data-active": selected,
				...(onMenu ? { onContextMenu: event => onMenu(anchorFromEvent(event)) } : {}),
			}}
			secondary={secondary}
			selected={selected}
			size="sm"
			title={<span className="font-semibold">{t("bots.chats.homeOf", { name: bot.name })}</span>}
			onClick={() => void openBotHome(bot).catch(() => {})}
		/>
	);
}
