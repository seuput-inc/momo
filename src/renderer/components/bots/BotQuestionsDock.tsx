/**
 * A bot chat's questions above its composer (the owner's ask, 9 Dec 2026: questions fold, and open one at a time):
 *
 * - Folded: one line, `● Needs you N  the first question's line  ⌃`; a tap opens the card on that question.
 * - Open: a card the composer's width, one question at a time: `#n title`, `‹ 1 / N ›` while several wait, Close; the
 *   question in full; its quick replies wrapping to their full words (the recommended one marked); Reply yourself
 *   opening a box in place. An answer goes through the core's `items` command (`sendComment`) and the card moves to
 *   the next question, or folds away with the last.
 *
 * The bot Home's Needs you rows open the same card (`openBotQuestion`). Local and paired bots alike: the items come
 * from the bot's own host (`listedBotItems`) and the answer goes back to it. The card yields to a blocking prompt of
 * the chat's own turn, as the connector access card does.
 */
import { ChevronLeft, ChevronRight, ChevronUp, Reply, X } from "lucide-react";
import { type KeyboardEvent, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { type Bot, ITEM_TEXT_MAX } from "../../../shared/bots";
import { useBotsAvailable } from "../../lib/bots-source";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { MarkdownRenderer } from "../../lib/markdown";
import { openBotQuestion, showBotQuestion, useBotQuestionsUi } from "../../stores/bot-questions";
import { botOfFolder, botOfSession, listedBotItems, useBotsStore } from "../../stores/bots";
import { useTabsStore } from "../../stores/tabs";
import { CardFrame } from "../chat/cards/CardFrame";
import { Badge, Button, ChoiceList, IconButton, StatusDot, TextArea } from "../common";
import { useAskDock } from "../dialogs/prompt/ask-dock";
import { askingItems, nextAfter } from "./bot-questions";
import { answersText, type DecisionAnswer, decisionsOf, questionLine } from "./items/item-model";
import { heldAnswers, holdAnswers, itemUiKey, sendComment, useItemsUi } from "./items/item-store";

type Asking = ReturnType<typeof askingItems>[number];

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

function QuestionCard({
	tabId,
	item,
	asks,
	focus,
}: {
	tabId: string;
	item: Asking;
	asks: readonly Asking[];
	focus: number;
}) {
	const t = useT();
	const question = item.question;
	const decisions = decisionsOf(question);
	const qid = question.id ?? 0;
	const key = itemUiKey(item);
	const [answers, setAnswers] = useState<DecisionAnswer[]>(() => heldAnswers(key, qid, decisions));
	const [writing, setWriting] = useState(false);
	const [text, setText] = useState("");
	const cardRef = useRef<HTMLDivElement>(null);
	const textRef = useRef<HTMLTextAreaElement>(null);
	const index = asks.findIndex(entry => entry.id === item.id);
	const several = decisions.length > 1;
	const picking = several || decisions.some(decision => decision.multi);
	const picked = answers.filter(answer => (Array.isArray(answer) ? answer.length > 0 : Boolean(answer))).length;

	useEffect(() => {
		if (focus === 0) return;
		const frame = requestAnimationFrame(() => {
			const card = cardRef.current;
			card?.scrollIntoView?.({ block: "nearest" });
			(card?.querySelector<HTMLElement>("button[data-choice]:not(:disabled)") ?? card)?.focus();
		});
		return () => cancelAnimationFrame(frame);
	}, [focus]);
	useEffect(() => {
		if (writing) textRef.current?.focus();
	}, [writing]);

	const hold = (next: DecisionAnswer[]) => {
		setAnswers(next);
		holdAnswers(key, qid, next);
	};
	const answered = (words: string) => {
		const next = nextAfter(asks, item.id);
		sendComment(item, words, question.id);
		hold(decisions.map(() => null));
		showBotQuestion(tabId, next);
	};
	const sendPicks = () => {
		const words = answersText(question, answers);
		if (words) answered(words);
	};
	const sendText = () => {
		const words = text.trim();
		if (words) answered(words);
	};
	const choose = (at: number, option: string) => {
		const decision = decisions[at];
		if (!decision) return;
		if (!picking) {
			answered(option);
			return;
		}
		const current = answers[at];
		const picks = Array.isArray(current) ? current : [];
		const nextPicks = picks.includes(option)
			? picks.filter(pick => pick !== option)
			: decision.multi
				? [...picks, option]
				: [option];
		const next = [...answers];
		next[at] = nextPicks.length ? nextPicks : null;
		hold(next);
	};
	const close = () => showBotQuestion(tabId, null);
	const step = (offset: number) => {
		const target = asks[index + offset];
		if (target) showBotQuestion(tabId, target.id);
	};
	const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
		if (isImeKeyEvent(event.nativeEvent)) return;
		if (event.key === "Escape") {
			event.preventDefault();
			event.stopPropagation();
			if (writing) setWriting(false);
			else close();
			return;
		}
		const target = event.target;
		if (target instanceof HTMLElement && target.matches("textarea, input")) {
			if (event.key === "Enter" && !event.shiftKey && !event.altKey) {
				event.preventDefault();
				sendText();
			}
			return;
		}
		if (picking || event.metaKey || event.ctrlKey || event.altKey || !/^[1-9]$/.test(event.key)) return;
		const option = decisions[0]?.options[Number(event.key) - 1];
		if (!option) return;
		event.preventDefault();
		answered(option);
	};

	return (
		<CardFrame
			aria-label={t("inbox.inline.region", { title: questionLine(question.text) || item.title })}
			className="omp-pop-in omp-prompt-card mb-2 outline-none [--sc-pop-origin:bottom_center]"
			data-bot-question-card={item.id}
			data-prompt-card=""
			footer={
				<div className="flex flex-wrap items-center gap-2" data-bot-question-footer>
					{!writing && (
						<Button
							className="-ml-1.5 text-(--sc-text-muted)"
							data-bot-question-reply=""
							icon={<Reply />}
							onClick={() => setWriting(true)}
							size="sm"
							variant="ghost"
						>
							{t("bots.inspector.reply")}
						</Button>
					)}
					{picking && !writing && (
						<Button
							className="ml-auto"
							data-bot-question-send=""
							disabled={picked === 0}
							onClick={sendPicks}
							size="sm"
							variant="primary"
						>
							{picked > 0 && picked < decisions.length
								? t("bots.items.ask.sendSome", { count: picked, total: decisions.length })
								: t("bots.items.ask.send")}
						</Button>
					)}
				</div>
			}
			heading={
				<span className="text-(--sc-text-muted)" data-bot-question-item>
					<span className="tabular-nums text-(--sc-text-subtle)">#{item.number}</span> {item.title}
				</span>
			}
			onKeyDown={onKeyDown}
			ref={cardRef}
			role="region"
			tabIndex={-1}
			trailing={
				<span className="flex shrink-0 items-center gap-0.5">
					{asks.length > 1 && (
						<span
							className="inline-flex items-center gap-0.5 text-sc-xs tabular-nums text-(--sc-text-muted)"
							data-bot-question-pager
						>
							<IconButton
								data-bot-question-prev
								disabled={index <= 0}
								icon={<ChevronLeft />}
								label={t("inbox.inline.previous")}
								onClick={() => step(-1)}
								size="sm"
							/>
							<span className="px-0.5">{t("inbox.inline.count", { index: index + 1, total: asks.length })}</span>
							<IconButton
								data-bot-question-next
								disabled={index >= asks.length - 1}
								icon={<ChevronRight />}
								label={t("inbox.inline.next")}
								onClick={() => step(1)}
								size="sm"
							/>
						</span>
					)}
					<IconButton data-bot-question-close icon={<X />} label={t("common.close")} onClick={close} size="sm" />
				</span>
			}
		>
			<div className="min-w-0 space-y-3 pt-1 [overflow-wrap:anywhere]">
				{question.text && (
					<div className="text-sc-md leading-relaxed text-(--sc-text)" data-bot-question-text>
						<MarkdownRenderer content={question.text} />
					</div>
				)}
				{decisions.map((decision, at) => {
					const answer = answers[at];
					const picks = Array.isArray(answer) ? answer : [];
					const prompt = decision.question && (several || decision.question !== question.text);
					return (
						<div
							className="space-y-1.5 not-first:border-t not-first:border-(--sc-line) not-first:pt-2"
							key={`${at}-${decision.question}`}
						>
							{prompt && (
								<div className="text-sc-sm font-medium">
									<MarkdownRenderer content={decision.question} />
								</div>
							)}
							{decision.options.length > 0 && (
								<div className="-mx-2" data-bot-question-choices>
									<ChoiceList
										choices={decision.options.map((option, n) => ({
											key: option,
											label: option,
											primary: decision.recommended === n,
											aside:
												decision.recommended === n ? (
													<Badge data-bot-question-recommended size="xs" variant="muted">
														{t("bots.items.ask.recommended")}
													</Badge>
												) : undefined,
										}))}
										mode={picking ? (decision.multi ? "multi" : "single") : "action"}
										onChoose={option => choose(at, option)}
										selected={picking ? new Set(picks) : undefined}
									/>
								</div>
							)}
						</div>
					);
				})}
				{writing && (
					<div className="space-y-2" data-bot-question-write>
						<TextArea
							aria-label={t("inbox.writeAnswer")}
							autoGrow
							className="max-h-40"
							maxLength={ITEM_TEXT_MAX}
							onChange={event => setText(event.target.value)}
							ref={textRef}
							rows={2}
							value={text}
						/>
						<div className="flex justify-end gap-1.5">
							<Button onClick={() => setWriting(false)} size="sm" variant="ghost">
								{t("common.cancel")}
							</Button>
							<Button
								data-bot-question-send-text=""
								disabled={!text.trim()}
								onClick={sendText}
								size="sm"
								variant="primary"
							>
								{t("inbox.inline.send")}
							</Button>
						</div>
					</div>
				)}
			</div>
		</CardFrame>
	);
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
	if (!dock || hidden || asks.length === 0) return null;
	return createPortal(
		<div className="min-w-0" data-bot-questions={asks.length}>
			{open ? (
				<QuestionCard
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
