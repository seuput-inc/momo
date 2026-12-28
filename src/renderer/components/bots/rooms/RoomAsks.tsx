/**
 * A member's approval or question card, answered in the room: the card its own chat would show, in that chat's runtime,
 * under the member's face and name. One card at a time; the others wait behind it by name.
 */
import { useMemo } from "react";
import type { Bot } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { TabRuntimeProvider } from "../../../lib/tab-runtime-provider";
import { StatusDot } from "../../common";
import { useFirstAsking } from "../../dialogs/ChildAsks";
import { ChildAskCard } from "../../dialogs/ExtensionDialog";
import { AskDock, ForeignPrompt } from "../../dialogs/prompt/ask-dock";
import { BotAvatar } from "../BotAvatar";
import { BotItemQuestions } from "../BotQuestionsDock";

export interface RoomAsk {
	bot: Bot;
	tabId: string;
}

export function RoomAsks({
	asks,
	members,
	roomId,
}: {
	asks: readonly RoomAsk[];
	members: readonly Bot[];
	roomId: string;
}) {
	const t = useT();
	const ids = useMemo(() => asks.map(ask => ask.tabId), [asks]);
	const tabId = useFirstAsking(ids);
	const shown = asks.find(ask => ask.tabId === tabId);
	const dock = `room:${roomId}`;
	const foreign = useMemo(() => ({ dockTabId: dock, from: "" }), [dock]);
	const waiting = asks.filter(ask => ask !== shown);
	const waitingNames = waiting.map(ask => ask.bot.name).join(", ");
	return (
		<div className="empty:hidden" data-bot-room-asks>
			{shown ? (
				<div className="flex flex-col gap-1.5 pt-2" data-bot-room-ask={shown.bot.id}>
					<p className="flex items-center gap-2 text-sc-sm font-medium">
						<BotAvatar bot={shown.bot} mark="needsYou" size={20} />
						<span className="min-w-0 truncate">{t("bots.groups.needsYou", { name: shown.bot.name })}</span>
						{waiting.length > 0 && (
							<span
								className="ml-auto flex min-w-0 max-w-1/2 items-center gap-1 text-sc-xs text-(--sc-text-muted)"
								data-bot-room-waiting
								title={waitingNames}
							>
								<StatusDot decorative tone="attention" />
								<span className="min-w-0 truncate">{waitingNames}</span>
							</span>
						)}
					</p>
					<AskDock id={dock} />
					<ForeignPrompt.Provider value={foreign}>
						<TabRuntimeProvider tabId={shown.tabId}>
							<ChildAskCard />
						</TabRuntimeProvider>
					</ForeignPrompt.Provider>
				</div>
			) : (
				<BotItemQuestions bots={members} group tabId={dock} />
			)}
		</div>
	);
}
