/**
 * A bot chat's pill in the title bar (Orca's `home-chat/BotHomeBanner.tsx`, FK-B13): the bot's face and name, which
 * opens its page; for its home chat the pill says so. Nothing for a chat that is no bot's, or while bots are off.
 * Hidden on a narrow bar, where the session's own title needs the room.
 *
 * In a paired page's bar (`title`) a home chat's pill is the bar's title itself, at every width: the face and the
 * name once, where "Home chat" beside "Momo · Home" said the same thing twice (#72). `useBotBanner` is the one test
 * of that, which the bar reads to leave its own title out.
 */
import type { Bot } from "../../../shared/bots";
import { sameSessionPath } from "../../../shared/session-path-match";
import { botChatHome } from "../../lib/bot-session";
import { useBotsAvailable } from "../../lib/bots-source";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { botOfFolder, botOfSession, useBotsStore } from "../../stores/bots";
import { sessionPathOptionsForDevice } from "../../stores/remote";
import { Button } from "../common";
import { BotAvatar } from "./BotAvatar";
import { openBotPage } from "./bot-page";

interface BotBannerChat {
	cwd: string | null | undefined;
	/** The paired host the tab runs on; absent = this computer. */
	device?: string;
	sessionPath?: string;
}

/** The bot whose chat this is, and whether the chat is its home; nothing for no bot's chat or while bots are off. */
export function useBotBanner({ cwd, device, sessionPath }: BotBannerChat): { bot: Bot; home: boolean } | null {
	const available = useBotsAvailable();
	const pathOptions = sessionPathOptionsForDevice(device);
	// By its registered session first, as the work rail finds it: a tab knows its session before its folder is read.
	const bot: Bot | undefined = useBotsStore(
		s =>
			botOfSession(s.state.bots, sessionPath, device, pathOptions) ??
			botOfFolder(s.state.bots, cwd, device, pathOptions),
	);
	if (!available || !bot) return null;
	return { bot, home: sameSessionPath(sessionPath, botChatHome(bot), pathOptions) };
}

export function BotHomeBanner({
	title = false,
	...chat
}: BotBannerChat & {
	/** The bar has no title of its own for a home chat: the pill is it. */
	title?: boolean;
}) {
	const t = useT();
	const banner = useBotBanner(chat);
	if (!banner) return null;
	const { bot, home } = banner;
	const titled = title && home;
	return (
		<Button
			aria-label={t("bots.banner.open", { name: bot.name })}
			className={cx(
				"gap-1.5 rounded-full px-2",
				titled ? "min-w-0 shrink font-semibold text-(--sc-text)" : "ml-2 hidden shrink-0 min-[720px]:inline-flex",
			)}
			data-bot-banner={home ? "home" : "chat"}
			onClick={() => openBotPage(bot.id, "items", bot.device)}
			size="sm"
			variant="ghost"
		>
			<BotAvatar bot={bot} size={16} />
			<span className={titled ? "truncate text-sc-md" : "max-w-32 truncate"}>
				{home && !titled ? t("bots.banner.home", { name: bot.name }) : bot.name}
			</span>
		</Button>
	);
}
