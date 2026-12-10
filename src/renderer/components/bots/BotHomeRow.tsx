import { House } from "lucide-react";
import type { ReactNode } from "react";
import type { Bot } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { ListRow, TimeAgo } from "../common";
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
}: {
	bot: Bot;
	sidebar?: boolean;
	modified?: string;
	selected?: boolean;
	secondary?: ReactNode;
}) {
	const t = useT();
	return (
		<ListRow
			buttonProps={
				sidebar ? { "data-roving-item": `bot-home:${bot.device ?? ""}:${bot.id}`, tabIndex: -1 } : undefined
			}
			className={sidebar ? "omp-sidebar-session-row" : undefined}
			leading={<BotHomeIcon />}
			meta={modified && <TimeAgo className="text-(--sc-text-subtle)" iso={modified} />}
			rowProps={{ "data-bot-chat": "home", "data-active": selected }}
			secondary={secondary}
			selected={selected}
			size="sm"
			title={<span className="font-semibold">{t("bots.chats.homeOf", { name: bot.name })}</span>}
			onClick={() => void openBotHome(bot).catch(() => {})}
		/>
	);
}
