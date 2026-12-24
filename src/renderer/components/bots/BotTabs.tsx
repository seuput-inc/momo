/**
 * A bot's tabs, Items (its count of what needs the person; FK-B35), Chats and Settings: one strip for the bot's page
 * (`BotPane`) and the side panel of its chat (`PanelStrip`), so both name and order the same views. The page leaves
 * Chats out (`chats`) for a bot its Home chat button opens a chat of.
 *
 * The strip takes its parent's width: in a row, give it a `min-w-0 flex-1` column so it never pushes its neighbours
 * out. Inside a `@container/bot-tabs` under 190 px wide (the side panel at its narrowest) a count on Items makes the
 * tabs close up, so all three stay in view where the strip would otherwise scroll.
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
	chats = true,
	...data
}: {
	bot: Pick<Bot, "id" | "device" | "name">;
	/** Null while the surface shows something that is none of the three (the panel's Files or terminal). */
	activeId: BotPageTab | null;
	onChange: (tab: BotPageTab) => void;
	className?: string;
	chats?: boolean;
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
	// Without the count the three fit the narrowest panel as they are.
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
				...(chats ? [{ id: "chats", label: t("bots.pane.chats"), className: tight }] : []),
				{ id: "settings", label: t("bots.pane.settings"), className: tight },
			]}
			variant="underline"
		/>
	);
}
