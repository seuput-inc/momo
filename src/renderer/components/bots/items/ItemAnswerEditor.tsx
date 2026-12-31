/**
 * The answers to a bot item's question: its quick replies and a box for the owner's own words. Several questions asked
 * at once show one at a time under a step strip, each with its own box (the owner's ask, 24 Dec 2026). The words the
 * bot put around them show with the first. A step only changes what is drawn: the caller holds every answer.
 */
import { ChevronLeft } from "lucide-react";
import { type KeyboardEvent, type ReactNode, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ITEM_TEXT_MAX, type ItemQuestion } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { Badge, Button, type ButtonProps, ChoiceList, TextArea } from "../../common";
import { StepTabs } from "../../dialogs/prompt/StepTabs";
import { BotFilesScope } from "../rooms/RoomDraftFiles";
import {
	answerProgress,
	answersText,
	answerWords,
	type DecisionAnswer,
	decisionsOf,
	picksOf,
	questionLine,
	togglePick,
	writeAnswer,
	writtenOf,
} from "./item-model";
import { QuestionImages } from "./QuestionImages";
import { shownQuestion } from "./question-images";

interface AnswerFieldsProps {
	question: ItemQuestion;
	/** Whose question it is: its pictures and files are read on that bot's computer, as in the bot's own chat. */
	asker: Pick<ListedItem, "bot" | "device">;
	answers: readonly DecisionAnswer[];
	onChange: (answers: DecisionAnswer[], quickPick: boolean) => void;
	disabled?: boolean;
	/** One question with one answer: its words go in the item page's comment box instead. */
	commentBox?: boolean;
	/** One question answered by its first press (the dock's card): the options act, and the words have their own box. */
	onPick?: (option: string) => void;
}

/** One question of the ask, the one at `step`, with the strip over it when there are several. */
export function AnswerStep({
	question,
	asker,
	answers,
	onChange,
	disabled = false,
	commentBox = false,
	onPick,
	step,
	onStep,
}: AnswerFieldsProps & { step: number; onStep: (step: number) => void }) {
	const t = useT();
	const id = useId();
	const rootRef = useRef<HTMLDivElement>(null);
	const shownStep = useRef(step);
	const decisions = decisionsOf(question);
	const several = decisions.length > 1;
	const decision = decisions[step];
	const showPrompt = !!decision?.question && (several || decision.question !== question.text);
	// Suppress repeated words only. Even a single decision can carry pictures of its own.
	const shown = useMemo(() => shownQuestion(question, step, question.decisions?.[step]), [question, step]);

	// A new step starts at its top with its first control focused; the strip's arrow keys keep the focus they have.
	useLayoutEffect(() => {
		if (shownStep.current === step) return;
		shownStep.current = step;
		const root = rootRef.current;
		const body = root?.closest<HTMLElement>("[data-card-body]");
		if (body) body.scrollTop = 0;
		else root?.scrollIntoView?.({ block: "nearest" });
		if (root?.querySelector("[data-ask-steps]")?.contains(document.activeElement)) return;
		root
			?.querySelector<HTMLElement>("[data-choice]:not(:disabled), textarea:not(:disabled)")
			?.focus({ preventScroll: Boolean(body) });
	}, [step]);

	if (!decision) return null;
	const answer = answers[step] ?? null;
	const change = (value: DecisionAnswer, quickPick = false) =>
		onChange(
			decisions.map((_, index) => (index === step ? value : (answers[index] ?? null))),
			quickPick,
		);
	/** A key pressed in a picture's viewer is not the card's: a digit there would press one of its options. */
	const keepOverlayKeys = (event: KeyboardEvent<HTMLDivElement>) => {
		if (!event.currentTarget.contains(event.target as Node)) event.stopPropagation();
	};
	const labelledBy = showPrompt ? `${id}-${step}` : id;
	return (
		<div className="min-w-0 space-y-2 [overflow-wrap:anywhere]" onKeyDown={keepOverlayKeys} ref={rootRef}>
			{several && (
				<StepTabs
					onStep={onStep}
					step={step}
					steps={decisions.map((entry, index) => ({
						tooltip: questionLine(entry.question),
						answered: answerWords(answers[index] ?? null) !== "",
					}))}
				/>
			)}
			{question.text && step === 0 && (
				<div
					className={onPick ? "text-sc-md leading-relaxed text-(--sc-text)" : "text-sc-sm"}
					data-question-text
					id={id}
				>
					<BotFilesScope bot={asker.bot} device={asker.device}>
						<MarkdownRenderer content={shown.text} />
					</BotFilesScope>
				</div>
			)}
			<div className="space-y-1.5" data-answer-step={step} key={step}>
				{showPrompt && (
					<div className="text-sc-md font-medium" id={labelledBy}>
						<BotFilesScope bot={asker.bot} device={asker.device}>
							<MarkdownRenderer content={shown.prompt} />
						</BotFilesScope>
					</div>
				)}
				{shown.pictures.length > 0 && (
					<BotFilesScope bot={asker.bot} device={asker.device}>
						<QuestionImages pictures={shown.pictures} />
					</BotFilesScope>
				)}
				{decision.options.length > 0 && (
					<ChoiceList
						choices={decision.options.map((option, at) => ({
							key: option,
							label: option,
							disabled,
							primary: decision.recommended === at,
							aside:
								decision.recommended === at ? (
									<Badge data-question-recommended size="xs" variant="muted">
										{t("bots.items.ask.recommended")}
									</Badge>
								) : undefined,
						}))}
						labelledBy={labelledBy}
						mode={onPick ? "action" : decision.multi ? "multi" : "single"}
						onChoose={option => {
							if (onPick) return onPick(option);
							const next = togglePick(decision, answer, option);
							change(next, !several && !decision.multi && next !== null);
						}}
						selected={new Set(picksOf(answer))}
					/>
				)}
				{!onPick && (!commentBox || several || decision.multi) && (
					<TextArea
						aria-describedby={labelledBy}
						autoGrow
						className="max-h-40 w-full"
						disabled={disabled}
						label={t("inbox.writeAnswer")}
						maxLength={ITEM_TEXT_MAX}
						onChange={event => change(writeAnswer(decision, answer, event.target.value))}
						rows={1}
						value={writtenOf(answer)}
					/>
				)}
			</div>
		</div>
	);
}

/** Back and Next under the steps; `children` (the send button) takes Next's place on the last. */
export function AnswerStepButtons({
	step,
	total,
	onStep,
	children,
}: {
	step: number;
	total: number;
	onStep: (step: number) => void;
	children?: ReactNode;
}) {
	const t = useT();
	const last = step >= total - 1;
	if (last && step === 0 && !children) return null;
	return (
		<div className="flex flex-wrap items-center gap-2">
			{step > 0 && (
				<Button
					data-answer-back
					icon={<ChevronLeft />}
					onClick={() => onStep(step - 1)}
					size="sm"
					variant="secondary"
				>
					{t("extDialog.ask.back")}
				</Button>
			)}
			<div className="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-2">
				{last ? (
					children
				) : (
					<Button
						data-answer-next
						onClick={() => onStep(step + 1)}
						size="sm"
						variant={children ? "primary" : "secondary"}
					>
						{t("extDialog.ask.next")}
					</Button>
				)}
			</div>
		</div>
	);
}

/** A press this soon (ms) after the button took another's place was meant for that one. */
const SETTLE_MS = 500;

/** A send button that appears where another was: the second press of a double click there never sends. */
export function SettledButton({ onClick, ...rest }: Omit<ButtonProps, "onClick"> & { onClick: () => void }) {
	const shownAt = useRef(0);
	useLayoutEffect(() => {
		shownAt.current = performance.now();
	}, []);
	return (
		<Button
			{...rest}
			onClick={() => {
				if (performance.now() - shownAt.current >= SETTLE_MS) onClick();
			}}
		/>
	);
}

/** How many of an ask's several questions have an answer ("1/3"); nothing for one question. */
export function AnswerProgress({ question, answers }: { question: ItemQuestion; answers: readonly DecisionAnswer[] }) {
	const t = useT();
	const { count, total } = answerProgress(question, answers);
	if (total < 2) return null;
	return (
		<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-muted)" data-answer-progress>
			<span aria-hidden>{`${count}/${total}`}</span>
			<span className="sr-only">{t("bots.items.ask.progress", { count, total })}</span>
		</span>
	);
}

/** Sends every answered question in one comment, and says how many when some are still open. */
export function AnswerSendButton({
	question,
	answers,
	busy = false,
	onSend,
}: {
	question: ItemQuestion;
	answers: readonly DecisionAnswer[];
	busy?: boolean;
	onSend: () => void;
}) {
	const t = useT();
	const { count, total } = answerProgress(question, answers);
	const tooLong = (answersText(question, answers)?.length ?? 0) > ITEM_TEXT_MAX;
	return (
		<>
			{tooLong && (
				<p className="text-sc-sm text-(--sc-danger)" role="alert">
					{t("inbox.result.tooLong", { limit: ITEM_TEXT_MAX })}
				</p>
			)}
			<SettledButton
				data-answers-send
				disabled={count === 0 || tooLong}
				loading={busy}
				onClick={onSend}
				size="sm"
				variant="primary"
			>
				{count > 0 && count < total ? t("bots.items.ask.sendSome", { count, total }) : t("bots.items.ask.send")}
			</SettledButton>
		</>
	);
}

/** The item page (the bot page's Items tab and the side panel) and the inbox edit the same answers. */
export function ItemAnswerEditor({ submit, ...fields }: AnswerFieldsProps & { submit?: ReactNode }) {
	const [step, setStep] = useState(0);
	return (
		<div className="min-w-0 space-y-3">
			<AnswerStep {...fields} onStep={setStep} step={step} />
			<AnswerStepButtons onStep={setStep} step={step} total={decisionsOf(fields.question).length}>
				{submit}
			</AnswerStepButtons>
		</div>
	);
}
