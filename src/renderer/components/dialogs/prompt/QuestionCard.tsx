import { Check, ChevronLeft, MessageCircleQuestion } from "lucide-react";
import { useId, useLayoutEffect, useRef, useState } from "react";
import type { ExtensionAskDialogResult, ExtensionUIRequest } from "../../../../shared/rpc-types";
import { useT } from "../../../lib/i18n";
import { MarkdownRenderer } from "../../../lib/markdown";
import { Button, LinkButton, Tabs } from "../../common";
import { PromptCard, splitTitle, TimeoutFooter } from "./PromptCard";
import PromptSurface, { navigatePrompt } from "./PromptSurface";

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

	// biome-ignore lint/correctness/useExhaustiveDependencies: a new step resets the card body's scroll.
	useLayoutEffect(() => {
		const body = stepTopRef.current?.closest<HTMLElement>("[data-card-body]");
		if (body) body.scrollTop = 0;
		return () => clearTimeout(advanceRef.current);
	}, [step]);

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

	const select = (labels: string[]) => {
		update(step, entry => ({ ...entry, selected: new Set(labels), custom: multi ? entry.custom : "" }));
		if (!multi && !last) {
			clearTimeout(advanceRef.current);
			const from = step;
			advanceRef.current = setTimeout(() => setStep(c => (c === from ? from + 1 : c)), 200);
		}
	};

	const setCustom = (custom: string) => {
		clearTimeout(advanceRef.current);
		update(step, entry =>
			!multi && custom.trim() ? { ...entry, custom, selected: new Set<string>() } : { ...entry, custom },
		);
	};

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
				bodyRef.current?.querySelectorAll<HTMLButtonElement>("[data-choice]")[n - 1]?.click();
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
							stepFromStrip.current = via === "key" && next !== step && Boolean(questions[next]?.options.length);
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
				<div
					className="space-y-2.5"
					key={question.id}
					onKeyDownCapture={event => navigatePrompt(event, step, total, setStep)}
					ref={bodyRef}
				>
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
					{question.options.length > 0 && (
						<PromptSurface
							fromStrip={stepFromStrip}
							kind="ask"
							labelledBy={choicesLabelledBy}
							onSelect={select}
							question={question}
							selected={answer.selected}
						/>
					)}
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
					{(question.formField?.multiline || question.formField?.custom !== false) && (
						<PromptSurface
							kind="custom"
							label={
								question.formField?.multiline || (question.formField && !question.options.length)
									? question.question
									: t("extDialog.ask.customPlaceholder")
							}
							multiline={question.formField?.multiline}
							onChange={setCustom}
							placeholder={question.formField?.multiline ? undefined : t("extDialog.ask.customPlaceholder")}
							value={answer.custom}
						/>
					)}
					{problem?.index === step && <p role="alert">{problem.problem}</p>}
					{question.formField ? null : showNote ? (
						<PromptSurface
							kind="note"
							label={t("extDialog.ask.notePlaceholder")}
							autoFocus={answer.note === ""}
							onChange={note => update(step, entry => ({ ...entry, note }))}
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
