/**
 * The bot page and the side panel of its Home chat share Items and Settings.
 * On a narrow panel the tabs leave room for the question count on Items.
 */
import { type Bot, itemsNeedingYou } from "../../../shared/bots";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { listedBotItems, useBotsStore } from "../../stores/bots";
import { Tabs } from "../common";
import { type BotPageTab, botPageTab } from "./bot-page";

/** Under 190 px of strip the tabs give up their gap and half their padding to the count. */
const TIGHT_TAB = "@max-[190px]/bot-tabs:px-1!";
const TIGHT_STRIP = "@max-[190px]/bot-tabs:gap-0!";

export function BotTabs({
	bot,
	activeId,
	onChange,
	className,
	...data
}: {
	bot: Pick<Bot, "id" | "device" | "name">;
	/** Null while the panel shows a workspace tool. */
	activeId: BotPageTab | null;
	onChange: (tab: BotPageTab) => void;
	className?: string;
} & { [key: `data-${string}`]: string | boolean | undefined }) {
	const t = useT();
	const openItems = useBotsStore(
		s =>
			itemsNeedingYou(
				listedBotItems(s.state, bot.device, bot.id).filter(item => !item.stale),
				null,
				Date.now(),
			).length,
	);
	const tight = openItems > 0 ? TIGHT_TAB : undefined;
	return (
		<Tabs
			{...data}
			activeId={activeId ?? ""}
			ariaLabel={bot.name}
			className={cx(tight && TIGHT_STRIP, className)}
			onChange={id => onChange(botPageTab(id))}
			tabs={[
				{
					id: "items",
					label: t("bots.pane.items"),
					badge: openItems > 0 ? openItems : undefined,
					className: tight,
				},
				{ id: "settings", label: t("bots.pane.settings"), className: tight },
			]}
			variant="underline"
		/>
	);
}
