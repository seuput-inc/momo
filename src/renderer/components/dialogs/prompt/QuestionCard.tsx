import { Check, ChevronLeft, MessageCircleQuestion } from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { ExtensionAskDialogResult, ExtensionUIRequest } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { MarkdownRenderer } from "../../../lib/markdown";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { Badge, Button, ChoiceList, Input, LinkButton, Tabs, TextArea } from "../../common";
import { PromptCard, splitTitle, TimeoutFooter } from "./PromptCard";

interface AskAnswerState {
	selected: Set<string>;
	custom: string;
	note: string;
}

export type FormProblem = { index: number; problem: string };

/** Stepped ask card docked above the composer with 1–9 quick pick, ↑/↓/←/→ navigation, custom text, and optional note. */
export function QuestionCard(p: {
	request: Extract<ExtensionUIRequest, { method: "ask" }>;
	remaining: number | null;
	onSubmit: (result: ExtensionAskDialogResult) => void | Promise<void | FormProblem>;
	onCancel: () => void;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const formId = useId();
	const bodyRef = useRef<HTMLDivElement>(null);
	const stepTopRef = useRef<HTMLFormElement>(null);
	const advanceRef = useRef<ReturnType<typeof setTimeout>>(undefined);
	const stepFromStrip = useRef(false);
	const { questions } = p.request;
	const total = questions.length;
	const [step, setStep] = useState(0);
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

	useEffect(() => () => clearTimeout(advanceRef.current), []);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new step resets the card body's scroll.
	useLayoutEffect(() => {
		const body = stepTopRef.current?.closest<HTMLElement>("[data-card-body]");
		if (body) body.scrollTop = 0;
	}, [step]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: a step change moves focus to its first choice.
	useEffect(() => {
		if (stepFromStrip.current) {
			stepFromStrip.current = false;
			return;
		}
		if (tabId && useTabsStore.getState().activeTabId !== tabId) return;
		bodyRef.current?.querySelector<HTMLElement>("[data-choice]")?.focus();
	}, [step, tabId]);

	const question = questions[step];
	const answer = answers[step];
	const multi = question?.multi ?? false;
	const last = step === total - 1;
	const isAnswered = (i: number) => {
		const e = answers[i];
		return e !== undefined && (e.selected.size > 0 || e.custom.trim() !== "");
	};
	const unansweredCount = questions.filter((_, i) => !isAnswered(i)).length;
	const submitBlocked = submitting || (!question?.formField && last && total === 1 && !multi && !isAnswered(0));

	const update = (i: number, change: (entry: AskAnswerState) => AskAnswerState) =>
		setAnswers(prev => prev.map((entry, at) => (at === i ? change(entry) : entry)));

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
		update(step, entry => ({ ...entry, selected: new Set([label]), custom: "" }));
		if (!last) {
			clearTimeout(advanceRef.current);
			const from = step;
			advanceRef.current = setTimeout(() => setStep(c => (c === from ? from + 1 : c)), 200);
		}
	};

	const setCustom = (custom: string) =>
		update(step, entry =>
			!multi && custom.trim() ? { ...entry, custom, selected: new Set<string>() } : { ...entry, custom },
		);

	const submit = async () => {
		setSubmitting(true);
		setProblem(null);
		try {
			const result = await p.onSubmit({
				kind: "submit",
				results: questions.map((item, i) => {
					const entry = answers[i];
					const custom = entry?.custom ?? "";
					const note = entry?.note.trim() ?? "";
					const labels = item.options.map(o => o.label);
					return {
						id: item.id,
						question: item.question,
						options: labels,
						multi: item.multi ?? false,
						selectedOptions: labels.filter(label => entry?.selected.has(label)),
						...((item.formField ? custom : custom.trim()) ? { customInput: custom } : {}),
						...(note ? { note: entry?.note ?? "" } : {}),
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
	const questionId = `${p.request.id}-q${step}`;
	const titleId = `${questionId}-title`;
	const showNote = noteOpen.has(step) || answer.note !== "";
	const { label: title, body: questionBody } = question.header
		? { label: question.header, body: question.question }
		: splitTitle(question.question);
	const choicesLabelledBy = question.header ? questionId : questionBody ? `${titleId} ${questionId}` : titleId;
	const confirm = () => {
		if (submitBlocked) return;
		if (last) void submit();
		else setStep(step + 1);
	};

	const onBodyKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
		if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || isImeKeyEvent(event.nativeEvent)) return;
		const target = event.target instanceof HTMLElement ? event.target : null;
		const body = bodyRef.current;
		if (!target || !body) return;
		const row = target.closest<HTMLElement>("[data-choice]");
		const field = body.querySelector<HTMLInputElement | HTMLTextAreaElement>("[data-ask-answer-field]");
		const inField = field !== null && target === field;
		if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
			const next = step + (event.key === "ArrowRight" ? 1 : -1);
			if (!row || next < 0 || next >= total) return;
			event.preventDefault();
			event.stopPropagation();
			setStep(next);
			return;
		}
		if ((event.key !== "ArrowDown" && event.key !== "ArrowUp") || (!row && !inField)) return;
		const up = event.key === "ArrowUp";
		if (inField) {
			const start = field.selectionStart ?? 0;
			if (start !== (field.selectionEnd ?? start) || start !== (up ? 0 : field.value.length)) return;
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
						<TimeoutFooter remaining={p.remaining} />
						{last && unansweredCount > 0 && (
							<span className="text-sc-xs text-(--sc-text-muted)">
								{t("extDialog.ask.unanswered", { count: unansweredCount })}
							</span>
						)}
					</div>
					<div className="ml-auto flex flex-wrap gap-2">
						<Button onClick={() => p.onSubmit({ kind: "chat" })} size="sm" type="button" variant="ghost">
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
			onCancel={p.onCancel}
			onConfirm={confirm}
			onDigit={n => {
				const option = question.options[n - 1];
				if (option) choose(option.label);
			}}
			regionLabel={
				total > 1
					? t("extDialog.ask.regionStep", { title, step: step + 1, total })
					: t("extDialog.ask.region", { title })
			}
		>
			<form
				id={formId}
				onSubmit={e => {
					e.preventDefault();
					confirm();
				}}
				ref={stepTopRef}
			>
				{total > 1 && (
					<Tabs
						activeId={String(step)}
						ariaLabel={t("extDialog.ask.steps")}
						className="mb-3"
						data-ask-steps=""
						onChange={(id, via) => {
							const next = Number(id);
							stepFromStrip.current = via === "key" && next !== step;
							setStep(next);
						}}
						tabs={questions.map((item, index) => {
							const done = isAnswered(index);
							return {
								id: String(index),
								label: item.header || String(index + 1),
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
						choices={question.options.map((option, i) => ({
							key: option.label,
							label: option.label,
							description: option.description,
							aside:
								question.recommended === i ? (
									<Badge variant="accent">{t("extDialog.ask.recommended")}</Badge>
								) : undefined,
						}))}
						labelledBy={choicesLabelledBy}
						mode={multi ? "multi" : "single"}
						onChoose={choose}
						selected={answer.selected}
					/>
					{question.options
						.filter(o => answer.selected.has(o.label) && o.preview)
						.map(o => (
							<div
								className="rounded-(--sc-radius-md) border border-(--sc-line) bg-(--sc-surface-sidebar) px-3 py-2 text-sc-sm"
								key={`preview:${o.label}`}
							>
								<MarkdownRenderer content={o.preview ?? ""} />
							</div>
						))}
					{question.formField?.multiline ? (
						<TextArea
							aria-label={question.question}
							data-ask-answer-field=""
							onChange={e => setCustom(e.target.value)}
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
							onChange={e => setCustom(e.target.value)}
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
							onChange={e => update(step, entry => ({ ...entry, note: e.target.value }))}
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
