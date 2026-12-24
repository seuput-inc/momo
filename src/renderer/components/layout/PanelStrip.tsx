/**
 * The strip on the head's line of a docked panel beside a bot's chat (its Items, Chats and Settings, `BotTabs`) or a bot group's
 * room (Items and Members). It travels with the views (`PanelViews`): a phone, whose panel names its views in the bar
 * under the thumb, never draws it.
 */
import type { Bot } from "../../../shared/bots";
import { useInspectorNeedsYou } from "../../hooks/use-chat-inspector";
import { useT } from "../../lib/i18n";
import { type InspectorTab, type PanelView, useUiStore } from "../../stores/ui";
import { BotTabs } from "../bots/BotTabs";
import type { BotPageTab } from "../bots/bot-page";
import { Tabs } from "../common";

const BOT_VIEWS = { items: "bot-home", chats: "bot-chats", settings: "bot-settings" } satisfies Record<
	BotPageTab,
	InspectorTab
>;

export interface PanelStripProps {
	/** The bot whose chat the panel follows; undefined beside a group's room. */
	bot: Bot | undefined;
	panelTab: PanelView;
}

export function PanelStrip({ bot, panelTab }: PanelStripProps) {
	const t = useT();
	const setPanelTab = useUiStore(s => s.setPanelTab);
	const needsYou = useInspectorNeedsYou();
	if (bot) {
		const shown = (Object.keys(BOT_VIEWS) as BotPageTab[]).find(tab => BOT_VIEWS[tab] === panelTab);
		return (
			<BotTabs
				activeId={shown ?? null}
				bot={bot}
				className="border-b-0!"
				onChange={tab => setPanelTab(BOT_VIEWS[tab])}
			/>
		);
	}
	return (
		<Tabs
			activeId={panelTab}
			ariaLabel={t("panel.primaryViews")}
			className="border-b-0!"
			onChange={id => setPanelTab(id as InspectorTab)}
			tabs={[
				{ id: "room-items", label: t("bots.pane.items"), badge: needsYou || undefined },
				{ id: "room-members", label: t("bots.groups.members") },
			]}
			variant="underline"
		/>
	);
}
