/** The menu of where handed text goes: this session, other open sessions, or a new session. */
import { MessageSquarePlus, MessageSquareText, SquarePen } from "lucide-react";
import { useMemo } from "react";
import type { ComposerTarget } from "../../../lib/composer-handoff";
import { useT } from "../../../lib/i18n";
import { useIsBotTab } from "../../../stores/bots";
import { tabChipLabel, useTabsStore } from "../../../stores/tabs";
import type { ContextMenuItem } from "../../common";

export function useComposerTargetItems(
	currentTabId: string | null,
	pick: (target: ComposerTarget) => void,
): ContextMenuItem[] {
	const t = useT();
	const botChat = useIsBotTab(currentTabId);
	const tabs = useTabsStore(state => state.tabs);
	const others = useMemo(
		() =>
			tabs
				.filter(tab => tab.id !== currentTabId && !tab.ghost)
				.map(tab => ({ tabId: tab.id, label: tabChipLabel(tab, tabs) })),
		[tabs, currentTabId],
	);
	const items: ContextMenuItem[] = [];
	if (currentTabId)
		items.push({
			id: "this",
			label: t("composerTarget.this"),
			icon: SquarePen,
			onSelect: () => pick({ tabId: currentTabId }),
		});
	for (const [index, other] of others.entries()) {
		items.push({
			id: `tab:${other.tabId}`,
			label: other.label,
			icon: MessageSquareText,
			separatorBefore: index === 0 && items.length > 0,
			onSelect: () => pick({ tabId: other.tabId }),
		});
	}
	if (currentTabId && !botChat)
		items.push({
			id: "new",
			label: t("composerTarget.newSession"),
			icon: MessageSquarePlus,
			separatorBefore: true,
			onSelect: () => pick({ newSessionFrom: currentTabId }),
		});
	return items;
}
