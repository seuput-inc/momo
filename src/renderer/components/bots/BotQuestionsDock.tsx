/**
 * A bot chat's or group's item questions above its composer (the owner's ask, 9 Dec 2026: questions fold, and open one at a time):
 *
 * - Folded: one line, `● Needs you N  the first question's line  ⌃`; a tap opens the card on that question.
 * - Open: a card the composer's width, one question at a time: `#n title`, `‹ 1 / N ›` while several wait, Close; the
 *   question in full; its quick replies wrapping to their full words (the recommended one marked); Reply yourself
 *   opening a box in place. An item that asks several questions steps through them one at a time, each with its own
 *   box (`AnswerStep`), and sends them together. An answer goes through the core's `items` command (`sendComment`)
 *   and the card moves to the next item's question, or folds away with the last.
 *
 * The bot Home's Needs you rows open the same card (`openBotQuestion`). Local and paired bots alike: the items come
 * from the bot's own host (`listedBotItems`) and the answer goes back to it. The card yields to a blocking prompt of
 * the chat's own turn, as the connector access card does.
 */
import { ChevronUp } from "lucide-react";
import { useEffect, useMemo } from "react";
import { createPortal } from "react-dom";
import { useShallow } from "zustand/react/shallow";
import type { Bot } from "../../../shared/bots";
import { useBotsAvailable } from "../../lib/bots-source";
import { idleChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useMinuteTick } from "../../lib/now-tick";
import type { AskingItem } from "../../lib/question-inbox";
import { openBotQuestion, showBotQuestion, useBotQuestionsUi } from "../../stores/bot-questions";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../../stores/bots";
import { useTabsStore } from "../../stores/tabs";
import { StatusDot } from "../common";
import { useAskDock } from "../dialogs/prompt/ask-dock";
import type { BotQuestionCardProps } from "./BotQuestionCard";
import { askingItems } from "./bot-questions";
import { isSnoozed, questionLine } from "./items/item-model";
import { itemUiKey, useItemsUi } from "./items/item-store";

/** The open card; the folded line holds its place until its chunk is here. */
const card = idleChunk<BotQuestionCardProps>(
	() => import("./BotQuestionCard").then(m => m.BotQuestionCard),
	props => <QuestionBar {...props} />,
);

/** The bot whose chat `tabId` shows, if any (the rail's `usePaneBot`). */
function useTabBot(tabId: string): Bot | undefined {
	const enabled = useBotsAvailable();
	const tab = useTabsStore(state => state.tabs.find(entry => entry.id === tabId));
	return useBotsStore(state =>
		enabled && tab
			? (botOfSession(state.state.bots, tab.sessionPath, tab.device) ??
				botOfFolder(state.state.bots, tab.cwd, tab.device))
			: undefined,
	);
}

/** Read each bot on its own device. Feed deltas can replace a row in place without changing its list. */
export function useItemQuestions(bots: readonly Bot[]): AskingItem[] {
	const items = useBotsStore(
		useShallow(s => bots.flatMap(bot => listedBotItems(s.state, bot.device, bot.id).filter(item => item.question))),
	);
	const pending = useItemsUi(s => s.pending);
	const minute = useMinuteTick(items.some(item => isSnoozed(item, Date.now())));
	return useMemo(() => askingItems(items, pending, Math.max(minute, Date.now())), [items, pending, minute]);
}

/** The folded line: the count and the first question, one tap from its card. */
function QuestionBar({ tabId, asks, item, member }: Omit<BotQuestionCardProps, "focus">) {
	const t = useT();
	return (
		// controls-ok: the folded bar is one whole-line tap target that opens the card, as the phone rail's line is
		<button
			className={cx(
				"mb-2 flex w-full min-w-0 items-center gap-2 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) py-1.5 ps-3 pe-2 text-left text-sc-sm shadow-(--sc-shadow-sm)",
				"transition-colors duration-(--sc-duration-fast) hover:bg-(--sc-hover) focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-(--sc-focus-ring)",
			)}
			data-bot-questions-bar=""
			onClick={() => openBotQuestion(tabId, itemUiKey(item))}
			type="button"
		>
			<StatusDot decorative tone="attention" />
			<span className="shrink-0 font-medium text-(--sc-text)">
				{t("bots.needs.title")} <span className="tabular-nums">{asks.length}</span>
			</span>
			<span className="flex min-w-0 flex-1 gap-1 text-(--sc-text-muted)" data-bot-questions-bar-line>
				{member && <span className="max-w-1/3 shrink-0 truncate font-medium text-(--sc-text)">{member}</span>}
				<span className="truncate">
					{member && "· "}
					{questionLine(item.question.text) || item.title}
				</span>
			</span>
			<ChevronUp aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
		</button>
	);
}

/** Mounted once per shown tab, in its runtime (`SessionQuestionsCard`); draws into the tab's composer dock. */
export function BotQuestionsDock({ tabId, hidden = false }: { tabId: string; hidden?: boolean }) {
	const dock = useAskDock();
	const bot = useTabBot(tabId);
	return dock && bot && !hidden ? createPortal(<BotItemQuestions bots={[bot]} tabId={tabId} />, dock) : null;
}

/** A group has its own page tab and no session runtime. It draws this directly beside its session prompts. */
export function BotItemQuestions({
	bots,
	tabId,
	group = false,
}: {
	bots: readonly Bot[];
	tabId: string;
	group?: boolean;
}) {
	const asks = useItemQuestions(bots);
	const openId = useBotQuestionsUi(s => s.openByTab[tabId] ?? null);
	const focus = useBotQuestionsUi(s => s.focusByTab[tabId] ?? 0);
	const open = openId ? asks.find(item => itemUiKey(item) === openId) : undefined;
	const shown = asks.length > 0;
	useEffect(() => {
		// Another viewer can settle the open item. Its next question starts folded too.
		if (openId && !open) showBotQuestion(tabId, null);
	}, [openId, open, tabId]);
	useEffect(() => {
		// A failed load is tried again as the card opens (`lazyChunk`).
		if (shown) card.preload().catch(() => {});
	}, [shown]);
	if (!shown) return null;
	const current = open ?? asks[0];
	const member = group ? bots.find(bot => bot.id === current.bot && bot.device === current.device)?.name : undefined;
	return (
		<div className="min-w-0" data-bot-questions={asks.length}>
			{open ? (
				<card.Component
					asks={asks}
					focus={focus}
					item={open}
					key={`${openId}:${open.question.id ?? ""}`}
					member={member}
					tabId={tabId}
				/>
			) : (
				<QuestionBar asks={asks} item={current} member={member} tabId={tabId} />
			)}
		</div>
	);
}
