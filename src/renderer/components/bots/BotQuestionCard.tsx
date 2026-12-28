/**
 * The open card of a bot chat's questions (`BotQuestionsDock`), in a chunk of its own: the phone's first screen draws
 * at most the folded line, which loads this one.
 */
import { ChevronLeft, ChevronRight, Reply, X } from "lucide-react";
import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import { ITEM_TEXT_MAX } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import type { AskingItem } from "../../lib/question-inbox";
import { showBotQuestion } from "../../stores/bot-questions";
import { CardFrame } from "../chat/cards/CardFrame";
import { Button, IconButton, TextArea } from "../common";
import { BotOwner } from "./BotOwner";
import { nextAfter } from "./bot-questions";
import { heldAnswers, holdAnswers } from "./items/held-answers";
import { AnswerSendButton, AnswerStep, AnswerStepButtons } from "./items/ItemAnswerEditor";
import { answersText, type DecisionAnswer, decisionsOf, questionLine } from "./items/item-model";
import { itemUiKey, sendComment } from "./items/item-store";

export interface BotQuestionCardProps {
	tabId: string;
	item: AskingItem;
	asks: readonly AskingItem[];
	focus: number;
	/** In a group, say which member's item is open. */
	member?: string;
}

export function BotQuestionCard({ tabId, item, asks, focus, member }: BotQuestionCardProps) {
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
	const index = asks.indexOf(item);
	const [step, setStep] = useState(0);
	/** Answers are gathered and sent together; one plain question is answered by its first press instead. */
	const gathering = decisions.length > 1 || decisions.some(decision => decision.multi);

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
	/** An older host may not name its question: an answer could not say what it answers, so none is taken. */
	const answerable = question.id !== undefined;
	const answered = (words: string) => {
		if (question.id === undefined) return;
		const next = nextAfter(asks, key);
		sendComment(item, words, question.id);
		hold(decisions.map(() => null));
		showBotQuestion(tabId, next);
	};
	const sendAnswers = () => {
		const words = answersText(question, answers);
		if (words) answered(words);
	};
	const sendText = () => {
		const words = text.trim();
		if (words) answered(words);
	};
	const close = () => showBotQuestion(tabId, null);
	const page = (offset: number) => {
		const target = asks[index + offset];
		if (target) showBotQuestion(tabId, itemUiKey(target));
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
				if (event.repeat) return;
				if (!gathering) sendText();
				else if (step < decisions.length - 1) setStep(step + 1);
				// Through the button, so Enter keeps to what it allows (too long, just shown).
				else cardRef.current?.querySelector<HTMLButtonElement>("[data-answers-send]:not(:disabled)")?.click();
			}
			return;
		}
		// A held key answers once: the next question's options are not its to press.
		if (event.repeat && /^([1-9]|Enter)$/.test(event.key)) {
			event.preventDefault();
			return;
		}
		if (event.metaKey || event.ctrlKey || event.altKey || !/^[1-9]$/.test(event.key)) return;
		const choice = cardRef.current?.querySelectorAll<HTMLButtonElement>("[data-choice]")[Number(event.key) - 1];
		if (!choice) return;
		event.preventDefault();
		choice.click();
	};

	return (
		<CardFrame
			aria-label={t("inbox.inline.region", { title: questionLine(question.text) || item.title })}
			className="omp-pop-in omp-prompt-card mb-2 outline-none [--sc-pop-origin:bottom_center]"
			data-bot-question-card={item.id}
			data-prompt-card=""
			footer={
				gathering ? (
					<AnswerStepButtons onStep={setStep} step={step} total={decisions.length}>
						{answerable && <AnswerSendButton answers={answers} onSend={sendAnswers} question={question} />}
					</AnswerStepButtons>
				) : writing || !answerable ? undefined : (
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
				)
			}
			heading={
				<span className="text-(--sc-text-muted)" data-bot-question-item>
					{member && (
						<>
							<span className="font-medium text-(--sc-text)">{member}</span>
							{item.device && <BotOwner className="ms-1" device={item.device} />}{" "}
						</>
					)}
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
								onClick={() => page(-1)}
								size="sm"
							/>
							<span className="px-0.5">{t("inbox.inline.count", { index: index + 1, total: asks.length })}</span>
							<IconButton
								data-bot-question-next
								disabled={index >= asks.length - 1}
								icon={<ChevronRight />}
								label={t("inbox.inline.next")}
								onClick={() => page(1)}
								size="sm"
							/>
						</span>
					)}
					<IconButton data-bot-question-close icon={<X />} label={t("common.close")} onClick={close} size="sm" />
				</span>
			}
		>
			<div className="min-w-0 space-y-3 pt-1 [overflow-wrap:anywhere]">
				<AnswerStep
					answers={answers}
					asker={item}
					disabled={!answerable}
					onChange={hold}
					onPick={gathering ? undefined : answered}
					onStep={setStep}
					question={question}
					step={step}
				/>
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
