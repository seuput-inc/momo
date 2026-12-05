import { Check, ChevronLeft, MessageCircleQuestion } from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { ExtensionAskDialogResult, ExtensionUIRequest } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { MarkdownRenderer } from "../../../lib/markdown";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { Badge, Button, ChoiceList, Input, LinkButton, Tabs, TextArea } from "../../common";
import { PromptCard, TimeoutFooter } from "./PromptCard";
import { splitTitle } from "./split-title";

interface AskAnswerState {
	selected: Set<string>;
	custom: string;
	note: string;
}

export type FormProblem = { index: number; problem: string };

/**
 * The ask card, one question at a time like the Claude app: a step strip on
 * top (✓ once answered, click to revisit), numbered options (1–9 pick), a
 * free-text "other" answer and an optional note under each question. Picking
 * a single-select option moves straight to the next question; the last step
 * submits. Single-select mirrors the TUI: picking an option replaces the
 * custom answer, typing one clears the option selection. Non-modal: docked
 * above the composer; Escape inside the card cancels.
 */
export function QuestionCard({
	request,
	remaining,
	onSubmit,
	onCancel,
}: {
	request: Extract<ExtensionUIRequest, { method: "ask" }>;
	remaining: number | null;
	onSubmit: (result: ExtensionAskDialogResult) => void | Promise<void | FormProblem>;
	onCancel: () => void;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const formId = useId();
	const bodyRef = useRef<HTMLDivElement>(null);
	const questions = request.questions;
	const total = questions.length;
	const [step, setStep] = useState(0);
	const advanceRef = useRef<ReturnType<typeof setTimeout>>(undefined);
	useEffect(() => () => clearTimeout(advanceRef.current), []);
	// Each step opens at its top, though the card's body scrolled down the step before (Orca's step height).
	const stepTopRef = useRef<HTMLDivElement>(null);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new step is what resets the body's scroll.
	useLayoutEffect(() => {
		const body = stepTopRef.current?.closest<HTMLElement>("[data-card-body]");
		if (body) body.scrollTop = 0;
	}, [step]);
	const [answers, setAnswers] = useState<AskAnswerState[]>(() =>
		questions.map(({ formField }) => ({
			selected: new Set<string>(formField?.checked),
			custom: formField?.initialText ?? "",
			note: "",
		})),
	);
	const [noteOpen, setNoteOpen] = useState<ReadonlySet<number>>(() => new Set());
	const [problem, setProblem] = useState<FormProblem | null>(null);
	const [submitting, setSubmitting] = useState(false);
	const question = questions[step];
	const answer = answers[step];
	const multi = question?.multi ?? false;
	const last = step === total - 1;
	const isAnswered = (index: number) => {
		const entry = answers[index];
		return entry !== undefined && (entry.selected.size > 0 || entry.custom.trim() !== "");
	};
	const unansweredCount = questions.filter((_question, index) => !isAnswered(index)).length;
	// Stock's ask tool reads an empty answer to a lone single-choice question as
	// "cancelled by the user" and aborts the whole turn: Submit waits for an answer.
	const submitBlocked = submitting || (!question?.formField && last && total === 1 && !multi && !isAnswered(0));

	// Each step opens on its first option, so 1–9 and ↑/↓ work right away; a step the arrows picked on the step
	// strip keeps focus there, so the next arrow moves on.
	const stepFromStrip = useRef(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a step change moves focus.
	useEffect(() => {
		if (stepFromStrip.current) {
			stepFromStrip.current = false;
			return;
		}
		if (tabId && useTabsStore.getState().activeTabId !== tabId) return;
		bodyRef.current?.querySelector<HTMLElement>("[data-choice]")?.focus();
	}, [step, tabId]);

	const update = (index: number, change: (entry: AskAnswerState) => AskAnswerState) =>
		setAnswers(prev => prev.map((entry, at) => (at === index ? change(entry) : entry)));

	const choose = (label: string) => {
		if (multi) {
			update(step, entry => {
				const selected = new Set(entry.selected);
				if (selected.has(label)) selected.delete(label);
				else selected.add(label);
				return { ...entry, selected };
			});
			return;
		}
		// Single-select: picking an option replaces any custom answer, then moves on once the row has shown as chosen
		// (Orca's auto-advance: long enough to see the pick, short enough to read as one motion).
		update(step, entry => ({ ...entry, selected: new Set([label]), custom: "" }));
		if (!last) {
			clearTimeout(advanceRef.current);
			const from = step;
			advanceRef.current = setTimeout(() => setStep(current => (current === from ? from + 1 : current)), 200);
		}
	};

	const setCustom = (custom: string) =>
		update(step, entry =>
			!multi && custom.trim() !== "" ? { ...entry, custom, selected: new Set<string>() } : { ...entry, custom },
		);

	const submit = async () => {
		setSubmitting(true);
		setProblem(null);
		try {
			const result = await onSubmit({
				kind: "submit",
				results: questions.map((item, index) => {
					const entry = answers[index];
					const custom = entry?.custom ?? "";
					const note = entry?.note.trim() ?? "";
					return {
						id: item.id,
						question: item.question,
						options: item.options.map(option => option.label),
						multi: item.multi ?? false,
						selectedOptions: item.options.map(option => option.label).filter(label => entry?.selected.has(label)),
						...((item.formField ? custom : custom.trim()) !== "" ? { customInput: custom } : {}),
						...(note !== "" ? { note: entry?.note ?? "" } : {}),
					};
				}),
			});
			if (result) {
				setStep(result.index);
				setProblem(result);
			}
		} catch (cause) {
			setProblem({ index: step, problem: cause instanceof Error ? cause.message : String(cause) });
		} finally {
			setSubmitting(false);
		}
	};

	if (!question || !answer) return null;
	const questionId = `${request.id}-q${step}`;
	const titleId = `${questionId}-title`;
	const showNote = noteOpen.has(step) || answer.note !== "";
	// Without a header the question's first line is the card's title, so the body draws only the lines after it.
	const { label: title, body: questionBody } = question.header
		? { label: question.header, body: question.question }
		: splitTitle(question.question);
	const choicesLabelledBy = question.header ? questionId : questionBody ? `${titleId} ${questionId}` : titleId;

	const confirm = () => {
		if (submitBlocked) return;
		if (last) void submit();
		else setStep(step + 1);
	};

	// Orca's question keys (use-native-chat-question-keys): ↑/↓ walk the options and then the answer field, wrapping,
	// and leave the field only from its first or last character; ←/→ on an option step to the question before or after.
	const onBodyKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
		if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || isImeKeyEvent(event.nativeEvent)) return;
		const target = event.target instanceof HTMLElement ? event.target : null;
		const body = bodyRef.current;
		if (!target || !body) return;
		const row = target.closest<HTMLElement>("[data-choice]");
		const field = body.querySelector<HTMLInputElement | HTMLTextAreaElement>("[data-ask-answer-field]");
		const inField = field !== null && target === field;
		if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
			if (!row) return;
			const next = step + (event.key === "ArrowRight" ? 1 : -1);
			if (next < 0 || next >= total) return;
			event.preventDefault();
			event.stopPropagation();
			setStep(next);
			return;
		}
		if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
		if (!row && !inField) return;
		const up = event.key === "ArrowUp";
		if (inField) {
			const start = field.selectionStart ?? 0;
			const end = field.selectionEnd ?? start;
			if (start !== end || start !== (up ? 0 : field.value.length)) return;
		}
		const rows = Array.from(body.querySelectorAll<HTMLButtonElement>("[data-choice]")).filter(item => !item.disabled);
		const stops: HTMLElement[] = field ? [...rows, field] : rows;
		if (stops.length === 0) return;
		const current = inField ? stops.length - 1 : rows.indexOf(row as HTMLButtonElement);
		const next = stops[current < 0 ? 0 : (current + (up ? -1 : 1) + stops.length) % stops.length];
		event.preventDefault();
		event.stopPropagation();
		next?.focus();
		if (next === field) field.setSelectionRange?.(field.value.length, field.value.length);
	};

	return (
		<PromptCard
			digitCount={question.options.length}
			footer={
				<>
					<div className="flex min-w-0 items-center gap-2">
						<TimeoutFooter remaining={remaining} />
						{last && unansweredCount > 0 && (
							<span className="text-sc-xs text-(--sc-text-muted)">
								{t("extDialog.ask.unanswered", { count: unansweredCount })}
							</span>
						)}
					</div>
					<div className="ml-auto flex flex-wrap gap-2">
						<Button onClick={() => onSubmit({ kind: "chat" })} size="sm" type="button" variant="ghost">
							{t("extDialog.ask.chat")}
						</Button>
						{step > 0 && (
							<Button icon={<ChevronLeft />} onClick={() => setStep(step - 1)} size="sm" variant="secondary">
								{t("extDialog.ask.back")}
							</Button>
						)}
						<Button disabled={submitBlocked} form={formId} size="sm" type="submit" variant="primary">
							{last ? t("extDialog.submit") : t("extDialog.ask.next")}
						</Button>
					</div>
				</>
			}
			headerAside={
				// Orca's question header: an answered step's ✓, then where in the card this question is, in words.
				total > 1 ? (
					<span className="flex shrink-0 items-center gap-1.5 whitespace-nowrap text-sc-xs font-medium text-(--sc-text-muted) tabular-nums">
						{isAnswered(step) && (
							<Check
								aria-label={t("extDialog.ask.stepAnswered")}
								className="size-(--sc-icon-sm) text-(--sc-success)"
								data-ask-step-answered=""
								role="img"
							/>
						)}
						<span data-ask-step-counter>{t("extDialog.ask.stepOf", { step: step + 1, total })}</span>
					</span>
				) : undefined
			}
			icon={MessageCircleQuestion}
			label={title}
			labelId={titleId}
			// A card of several questions says which one it is on in its name (Orca's question card label).
			regionLabel={
				total > 1
					? t("extDialog.ask.regionStep", { title, step: step + 1, total })
					: t("extDialog.ask.region", { title })
			}
			onConfirm={confirm}
			onCancel={onCancel}
			onDigit={n => {
				const option = question.options[n - 1];
				if (option) choose(option.label);
			}}
		>
			<form
				id={formId}
				ref={stepTopRef as never}
				onSubmit={event => {
					event.preventDefault();
					confirm();
				}}
			>
				{total > 1 && (
					<Tabs
						activeId={String(step)}
						ariaLabel={t("extDialog.ask.steps")}
						className="mb-3"
						data-ask-steps=""
						onChange={(id, via) => {
							const next = Number(id);
							// A click moves on into the question; the arrows keep focus on the strip for the next arrow.
							stepFromStrip.current = via === "key" && next !== step;
							setStep(next);
						}}
						tabs={questions.map((item, index) => {
							const done = isAnswered(index);
							return {
								id: String(index),
								label: item.header || String(index + 1),
								// The strip cuts a long label and shows no question but the current one's.
								tooltip: item.header ? `${item.header} · ${item.question}` : item.question,
								attrs: { "data-ask-step": index },
								leading: done ? (
									<Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-success)" />
								) : undefined,
								trailing: done ? (
									<span className="sr-only">{`, ${t("extDialog.ask.stepAnswered")}`}</span>
								) : undefined,
							};
						})}
						variant="segmented"
					/>
				)}
				<div className="space-y-2.5" key={question.id} onKeyDownCapture={onBodyKeyDown} ref={bodyRef}>
					{question.context && (
						<div className="text-sc-sm" data-ask-context>
							<MarkdownRenderer content={question.context} />
						</div>
					)}
					{(questionBody || multi) && (
						<div className="space-y-1">
							{questionBody && (
								<p
									className="text-sc-md leading-(--sc-leading-normal) font-medium break-keep break-words whitespace-pre-wrap"
									id={questionId}
								>
									{questionBody}
								</p>
							)}
							{multi && <p className="text-sc-md text-(--sc-text-muted)">{t("extDialog.ask.multiHint")}</p>}
						</div>
					)}
					<ChoiceList
						choices={question.options.map((option, index) => ({
							key: option.label,
							label: option.label,
							description: option.description,
							aside:
								question.recommended === index ? (
									<Badge variant="accent">{t("extDialog.ask.recommended")}</Badge>
								) : undefined,
						}))}
						labelledBy={choicesLabelledBy}
						mode={multi ? "multi" : "single"}
						onChoose={choose}
						selected={answer.selected}
					/>
					{question.options
						.filter(option => answer.selected.has(option.label) && option.preview)
						.map(option => (
							<div
								className="rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar) px-3 py-2 text-sc-sm"
								key={`preview:${option.label}`}
							>
								<MarkdownRenderer content={option.preview ?? ""} />
							</div>
						))}
					{question.formField?.multiline ? (
						<TextArea
							aria-label={question.question}
							data-ask-answer-field=""
							onChange={event => setCustom(event.target.value)}
							value={answer.custom}
						/>
					) : question.formField?.custom !== false ? (
						<Input
							aria-label={
								question.formField && !question.options.length
									? question.question
									: t("extDialog.ask.customPlaceholder")
							}
							data-ask-answer-field=""
							onChange={event => setCustom(event.target.value)}
							placeholder={t("extDialog.ask.customPlaceholder")}
							value={answer.custom}
						/>
					) : null}
					{problem?.index === step && <p role="alert">{problem.problem}</p>}
					{question.formField ? null : showNote ? (
						<Input
							aria-label={t("extDialog.ask.notePlaceholder")}
							autoFocus={answer.note === "" && (!tabId || useTabsStore.getState().activeTabId === tabId)}
							controlSize="sm"
							onChange={event => update(step, entry => ({ ...entry, note: event.target.value }))}
							placeholder={t("extDialog.ask.notePlaceholder")}
							value={answer.note}
						/>
					) : (
						<LinkButton
							className="text-sc-xs"
							data-ask-note
							onClick={() => setNoteOpen(prev => new Set(prev).add(step))}
							tone="muted"
						>
							{t("extDialog.ask.addNote")}
						</LinkButton>
					)}
				</div>
			</form>
		</PromptCard>
	);
}
