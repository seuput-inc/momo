/**
 * A bot chat's questions above its composer (the owner's ask, 9 Dec 2026: questions fold, and open one at a time):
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
import type { Bot } from "../../../shared/bots";
import { useBotsAvailable } from "../../lib/bots-source";
import { idleChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { openBotQuestion, useBotQuestionsUi } from "../../stores/bot-questions";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../../stores/bots";
import { useTabsStore } from "../../stores/tabs";
import { StatusDot } from "../common";
import { useAskDock } from "../dialogs/prompt/ask-dock";
import type { BotQuestionCardProps } from "./BotQuestionCard";
import { type Asking, askingItems } from "./bot-questions";
import { questionLine } from "./items/item-model";
import { useItemsUi } from "./items/item-store";

/** The open card; the folded line holds its place until its chunk is here. */
const card = idleChunk<BotQuestionCardProps>(
	() => import("./BotQuestionCard").then(m => m.BotQuestionCard),
	({ tabId, asks }) => <QuestionBar asks={asks} tabId={tabId} />,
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

/** The bot's questions waiting on the owner in `tabId`'s chat, the ones already answered here left out. */
export function useTabQuestions(tabId: string): Asking[] {
	const bot = useTabBot(tabId);
	const state = useBotsStore(s => s.state);
	const pending = useItemsUi(s => s.pending);
	const items = bot ? listedBotItems(state, bot.device, bot.id) : null;
	return useMemo(() => (items ? askingItems(items, pending, Date.now()) : []), [items, pending]);
}

/** The folded line: the count and the first question, one tap from its card. */
function QuestionBar({ tabId, asks }: { tabId: string; asks: readonly Asking[] }) {
	const t = useT();
	const first = asks[0];
	if (!first) return null;
	return (
		// controls-ok: the folded bar is one whole-line tap target that opens the card, as the phone rail's line is
		<button
			className={cx(
				"mb-2 flex w-full min-w-0 items-center gap-2 rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) py-1.5 ps-3 pe-2 text-left text-sc-sm shadow-(--sc-shadow-sm)",
				"transition-colors duration-(--sc-duration-fast) hover:bg-(--sc-hover) focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-(--sc-focus-ring)",
			)}
			data-bot-questions-bar=""
			onClick={() => openBotQuestion(tabId, first.id)}
			type="button"
		>
			<StatusDot decorative tone="attention" />
			<span className="shrink-0 font-medium text-(--sc-text)">
				{t("bots.needs.title")} <span className="tabular-nums">{asks.length}</span>
			</span>
			<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)" data-bot-questions-bar-line>
				{questionLine(first.question.text) || first.title}
			</span>
			<ChevronUp aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
		</button>
	);
}

/** Mounted once per shown tab, in its runtime (`SessionQuestionsCard`); draws into the tab's composer dock. */
export function BotQuestionsDock({ tabId, hidden = false }: { tabId: string; hidden?: boolean }) {
	const dock = useAskDock();
	const asks = useTabQuestions(tabId);
	const openId = useBotQuestionsUi(s => s.openByTab[tabId] ?? null);
	const focus = useBotQuestionsUi(s => s.focusByTab[tabId] ?? 0);
	const open = openId ? asks.find(item => item.id === openId) : undefined;
	const shown = Boolean(dock) && !hidden && asks.length > 0;
	useEffect(() => {
		// A failed load is tried again as the card opens (`lazyChunk`).
		if (shown) card.preload().catch(() => {});
	}, [shown]);
	if (!dock || !shown) return null;
	return createPortal(
		<div className="min-w-0" data-bot-questions={asks.length}>
			{open ? (
				<card.Component
					asks={asks}
					focus={focus}
					item={open}
					key={`${open.id}:${open.question.id ?? ""}`}
					tabId={tabId}
				/>
			) : (
				<QuestionBar asks={asks} tabId={tabId} />
			)}
		</div>,
		dock,
	);
}
