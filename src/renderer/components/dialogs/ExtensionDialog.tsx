/**
 * Extension UI dispatcher: renders the oldest pending extension_ui_request
 * as a non-modal card docked above the composer (select / confirm / input /
 * editor / open_url / ask), routes tool-approval selects to ApprovalDialog,
 * turns `notify` into a toast, and enforces request timeouts with a visible
 * countdown. Stock answers one dialog at a time; the rest wait in the queue
 * and the card says how many follow.
 *
 * `setStatus` / `setWidget` / `setTitle` are captured by the extension-ui
 * store: widgets render above or under the input box by their placement,
 * status texts as one line under it (where stock's TUI status line sits), and
 * the title per tab through the window title. `set_editor_text` / `cancel`
 * are consumed here or by the store and never render.
 */

import {
	Check,
	ChevronLeft,
	ExternalLink,
	ListChecks,
	MessageCircleQuestion,
	ShieldQuestion,
	SquarePen,
	TextCursorInput,
} from "lucide-react";
import {
	Fragment,
	type KeyboardEvent as ReactKeyboardEvent,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { createPortal } from "react-dom";
import { OAUTH_PASTE_PROMPT } from "../../../../resources/gui-bridge/extensions/oauth-contracts";
import { a2uiMarkerToolCallId } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { AGENT_CARD_PREFIX } from "../../../shared/agent-control";
import type {
	ExtensionAskDialogQuestion,
	ExtensionAskDialogResult,
	ExtensionAskDialogResultItem,
	ExtensionUIRequest,
	FormDataReply,
} from "../../../shared/rpc-types";
import { useExtensionUiResponder } from "../../hooks/use-extension-ui";
import { AnsiText } from "../../lib/ansi";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { MarkdownRenderer } from "../../lib/markdown";
import { NEXT_PROMPT_WIDGET } from "../../lib/next-prompt";
import { useNowTick } from "../../lib/now-tick";
import { openExternal } from "../../lib/open-external";
import { isLiveAutopilot, useAutopilotStore } from "../../stores/autopilot";
import { isApprovalRequest, openUrlTarget, useExtensionUiStore } from "../../stores/extension-ui";
import { useFocusedTabDevice } from "../../stores/remote";
import { useRuntimeTabId, useTabCommand } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { approvalHeldBack } from "../autopilot/autopilot-view";
import { Badge, Button, Card, ChoiceList, Input, Kbd, LinkButton, Tabs, TextArea } from "../common";
import { A2uiWaitingRow } from "../tools";
import { ApprovalDialog } from "./ApprovalDialog";
import { useAskDock, useBelowEditorDock } from "./ask-dock";
import { PromptCard, PromptQueueContext, TimeoutFooter } from "./PromptCard";

/** Requests handled elsewhere (store/router) — never rendered as dialogs. */
const NON_DIALOG_METHODS = new Set(["notify", "setStatus", "setWidget", "setTitle", "set_editor_text", "cancel"]);

/** A request the person answers on a card (not a notice, a widget or an editor fill). */
export function isDialogRequest(request: Pick<ExtensionUIRequest, "method">): boolean {
	return !NON_DIALOG_METHODS.has(request.method);
}

function WidgetPanel({ name, lines }: { name: string; lines: string[] }) {
	return (
		<div
			aria-label={name}
			className="pointer-events-auto rounded-(--sc-radius-lg) border border-(--sc-border-subtle) bg-(--sc-elevated) px-3 py-2 shadow-(--sc-shadow-md)"
			role="region"
		>
			<div className="mb-1 text-sc-xs font-medium text-(--sc-text-muted)">{name}</div>
			{lines.map((line, index) => (
				<div
					className="font-mono text-sc-xs leading-snug break-words whitespace-pre-wrap text-(--sc-text)"
					key={index}
				>
					{line === "" ? "\u00A0" : <AnsiText text={line} />}
				</div>
			))}
		</div>
	);
}

/**
 * Stock's status line (pi-coding-agent modes/view-model/status-line `hookStatuses`): every `setStatus`
 * text, ordered by key, on one row joined by dots, with runs of whitespace
 * collapsed like stock's `sanitizeStatusText`. SGR colors stay (AnsiText).
 */
function ExtensionStatusLine({ statuses }: { statuses: Record<string, string> }) {
	const t = useT();
	const texts = Object.keys(statuses)
		.sort((a, b) => a.localeCompare(b))
		.map(key => (statuses[key] ?? "").replace(/\s+/g, " ").trim())
		.filter(text => text !== "");
	if (texts.length === 0) return null;
	return (
		<div
			aria-label={t("extDialog.status")}
			className="flex min-w-0 items-center gap-1.5 overflow-hidden px-3 pt-1.5 text-sc-xs whitespace-nowrap text-(--sc-text-muted)"
			data-extension-status
			role="group"
		>
			{texts.map((text, index) => (
				<Fragment key={index}>
					{index > 0 && (
						<span aria-hidden className="text-(--sc-text-subtle)">
							·
						</span>
					)}
					<span className="min-w-0 truncate">
						<AnsiText text={text} />
					</span>
				</Fragment>
			))}
		</div>
	);
}

/**
 * Extension-pushed widgets and status texts, where stock's TUI draws them:
 * above-editor widgets in the dock above the composer, below-editor widgets
 * and the status line under the input box. The `next-prompt` widget is the
 * composer's placeholder (InputArea), not a panel. Without a mounted composer
 * (Settings open) widgets float at the bottom and the status line waits.
 */
function ExtensionSurfaces() {
	const above = useAskDock();
	const below = useBelowEditorDock();
	const widgetPanels = useExtensionUiStore(state => state.widgetPanels);
	const placements = useExtensionUiStore(state => state.widgetPlacements);
	const statuses = useExtensionUiStore(state => state.statusWidgets);
	const widgets = Object.entries(widgetPanels).filter(([key]) => key !== NEXT_PROMPT_WIDGET);
	const belowWidgets = below ? widgets.filter(([key]) => placements[key] === "belowEditor") : [];
	const aboveWidgets = below ? widgets.filter(([key]) => placements[key] !== "belowEditor") : widgets;
	const aboveSurface =
		aboveWidgets.length === 0 ? null : (
			<div
				className={cx(
					"pointer-events-none flex max-h-[40vh] flex-col gap-1.5 overflow-y-auto",
					above ? "mb-2" : "omp-widget-float fixed bottom-9 left-1/2 z-40 w-[min(560px,92vw)] -translate-x-1/2",
				)}
			>
				{aboveWidgets.map(([key, lines]) => (
					<WidgetPanel key={key} lines={lines} name={key} />
				))}
			</div>
		);
	const belowSurface = below
		? createPortal(
				<>
					{belowWidgets.length > 0 && (
						<div className="mt-2 flex max-h-[30vh] flex-col gap-1.5 overflow-y-auto">
							{belowWidgets.map(([key, lines]) => (
								<WidgetPanel key={key} lines={lines} name={key} />
							))}
						</div>
					)}
					<ExtensionStatusLine statuses={statuses} />
				</>,
				below,
			)
		: null;
	return (
		<>
			{aboveSurface && above ? createPortal(aboveSurface, above) : aboveSurface}
			{belowSurface}
		</>
	);
}

/**
 * Milliseconds left before stock gives up on the request. Stock starts the
 * timer when it sends the request, so the countdown runs from its arrival,
 * not from when the card got its turn on screen.
 */
function useCountdown(request: ExtensionUIRequest | null, arrivedAt: number | undefined): number | null {
	const timeout =
		request &&
		(request.method === "select" ||
			request.method === "confirm" ||
			request.method === "input" ||
			request.method === "ask" ||
			request.method === "form")
			? request.timeout
			: undefined;
	const [, setTick] = useState(0);
	useEffect(() => {
		if (timeout === undefined) return;
		const timer = setInterval(() => setTick(v => v + 1), 200);
		return () => clearInterval(timer);
	}, [timeout]);
	// Derived per request at render: a state-held countdown leaked the previous
	// request's last value (0 ms) into the next commit, whose auto-cancel effect
	// then answered the new request as timed out.
	if (timeout === undefined) return null;
	return Math.max(0, timeout - (Date.now() - (arrivedAt ?? Date.now())));
}

/** First line names the prompt; any following lines are its body. */
function splitTitle(title: string): { label: string; body: string } {
	const [first = "", ...rest] = title.split("\n");
	return { label: first.trim(), body: rest.join("\n").trim() };
}

function SelectDialog({
	request,
	remaining,
	onValue,
	onCancel,
}: {
	request: Extract<ExtensionUIRequest, { method: "select" }>;
	remaining: number | null;
	onValue: (value: string) => void;
	onCancel: () => void;
}) {
	const t = useT();
	const { label, body } = splitTitle(request.title);
	return (
		<PromptCard
			digitCount={request.options.length}
			footer={
				<>
					<TimeoutFooter remaining={remaining} />
					<Button className="ml-auto" onClick={onCancel} size="sm" variant="ghost">
						{t("common.cancel")}
					</Button>
				</>
			}
			icon={ListChecks}
			label={label}
			onCancel={onCancel}
			onDigit={n => {
				const option = request.options[n - 1];
				if (option !== undefined) onValue(option);
			}}
		>
			{body && <p className="mb-2 text-sc-sm break-words whitespace-pre-wrap text-(--sc-text-muted)">{body}</p>}
			<ChoiceList
				choices={request.options.map((option, index) => ({
					key: option,
					label: option,
					description: request.optionDetails?.[index]?.description,
				}))}
				onChoose={onValue}
			/>
		</PromptCard>
	);
}

function ConfirmDialog({
	request,
	remaining,
	onConfirm,
	onCancel,
}: {
	request: Extract<ExtensionUIRequest, { method: "confirm" }>;
	remaining: number | null;
	onConfirm: (confirmed: boolean) => void;
	onCancel: () => void;
}) {
	const t = useT();
	return (
		<PromptCard
			digitCount={2}
			footer={
				<>
					<TimeoutFooter remaining={remaining} />
					<Button className="ml-auto" onClick={onCancel} size="sm" variant="ghost">
						{t("common.cancel")}
					</Button>
				</>
			}
			icon={ShieldQuestion}
			label={request.title}
			onCancel={onCancel}
			onDigit={n => {
				if (n === 1) onConfirm(true);
				else if (n === 2) onConfirm(false);
			}}
		>
			{request.message && (
				<p className="mb-2 text-sc-sm leading-(--sc-leading-normal) break-words whitespace-pre-wrap text-(--sc-text-secondary)">
					{request.message}
				</p>
			)}
			<ChoiceList
				choices={[
					{ key: "approve", label: t("approval.approve") },
					{ key: "deny", label: t("approval.deny"), tone: "danger" },
				]}
				onChoose={key => onConfirm(key === "approve")}
			/>
		</PromptCard>
	);
}

/** Single-line answer: Enter submits, Escape cancels. Focus starts in the field. */
function InputDialog({
	request,
	remaining,
	onValue,
	onCancel,
}: {
	request: Extract<ExtensionUIRequest, { method: "input" }>;
	remaining: number | null;
	onValue: (value: string) => void;
	onCancel: () => void;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const signInHost = useExtensionUiStore(state => state.lastOpenUrlHost);
	const fieldRef = useRef<HTMLInputElement>(null);
	// Stock's code paste beside an OAuth callback, outside the login panel (an
	// MCP server's sign-in passes it as the placeholder): a sign-in step in the
	// UI language, an optional fallback for when the browser cannot reach omp,
	// so no countdown.
	const oauthPaste = request.title === OAUTH_PASTE_PROMPT || request.placeholder === OAUTH_PASTE_PROMPT;
	const { label, body } = oauthPaste
		? {
				label: signInHost
					? t("extDialog.oauthPaste.title", { host: signInHost })
					: t("extDialog.oauthPaste.titleUnknown"),
				body: t("extDialog.oauthPaste.hint"),
			}
		: splitTitle(request.title);
	useEffect(() => {
		if (tabId && useTabsStore.getState().activeTabId !== tabId) return;
		fieldRef.current?.focus();
	}, [tabId]);
	const submit = () => onValue(fieldRef.current?.value ?? "");
	const onKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
		if (event.key !== "Enter" || isImeKeyEvent(event.nativeEvent)) return;
		event.preventDefault();
		submit();
	};
	return (
		<PromptCard
			footer={
				<>
					{!oauthPaste && <TimeoutFooter remaining={remaining} />}
					<div className="ml-auto flex gap-2">
						<Button onClick={onCancel} size="sm" variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button onClick={submit} size="sm" variant="primary">
							{t("extDialog.submit")}
						</Button>
					</div>
				</>
			}
			icon={TextCursorInput}
			label={label}
			onCancel={onCancel}
		>
			{body && <p className="mb-2 text-sc-sm break-words whitespace-pre-wrap text-(--sc-text-muted)">{body}</p>}
			<Input
				aria-label={oauthPaste ? t("extDialog.oauthPaste.field") : label}
				onKeyDown={onKeyDown}
				placeholder={oauthPaste ? undefined : request.placeholder}
				ref={fieldRef}
			/>
		</PromptCard>
	);
}

interface AskAnswerState {
	selected: Set<string>;
	custom: string;
	note: string;
}

type FormProblem = { index: number; problem: string };

/**
 * The ask card, one question at a time like the Claude app: a step strip on
 * top (✓ once answered, click to revisit), numbered options (1–9 pick), a
 * free-text "other" answer and an optional note under each question. Picking
 * a single-select option moves straight to the next question; the last step
 * submits. Single-select mirrors the TUI: picking an option replaces the
 * custom answer, typing one clears the option selection. Non-modal: docked
 * above the composer; Escape inside the card cancels.
 */
function AskDialog({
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
				total > 1 ? (
					<span
						className="rounded-full border border-(--sc-border-subtle) bg-(--sc-elevated) px-2 py-0.5 font-mono text-sc-xs text-(--sc-text-muted) tabular-nums"
						data-ask-step-counter
					>
						{step + 1} / {total}
					</span>
				) : undefined
			}
			icon={MessageCircleQuestion}
			label={title}
			labelId={titleId}
			regionLabel={t("extDialog.ask.region", { title })}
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
								leading: done ? <Check aria-hidden className="size-3 text-(--sc-success)" /> : undefined,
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
							{multi && <p className="text-sc-xs text-(--sc-text-muted)">{t("extDialog.ask.multiHint")}</p>}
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
								className="rounded-(--sc-radius-md) border border-(--sc-divider) bg-(--sc-surface-1) px-3 py-2 text-sc-sm"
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

function looksLikeJson(text: string): boolean {
	const trimmed = text.trim();
	return (trimmed.startsWith("{") && trimmed.endsWith("}")) || (trimmed.startsWith("[") && trimmed.endsWith("]"));
}

/**
 * Multi-line answer: Cmd/Ctrl+Enter submits, Enter adds a newline, Escape
 * cancels. With `promptStyle` (stock's one-line prompt editor, pi-coding-agent
 * ui/overlays/panels/hook-dialogs.tsx) Enter submits and Shift+Enter adds the newline; Cmd/Ctrl+Enter
 * still submits.
 */
function EditorDialog({
	request,
	onValue,
	onCancel,
}: {
	request: Extract<ExtensionUIRequest, { method: "editor" }>;
	onValue: (value: string) => void;
	onCancel: () => void;
}) {
	const t = useT();
	const tabId = useRuntimeTabId();
	const fieldRef = useRef<HTMLTextAreaElement>(null);
	const prefill = request.prefill ?? "";
	const promptStyle = request.promptStyle === true;
	const { label, body } = splitTitle(request.title);
	useEffect(() => {
		if (tabId && useTabsStore.getState().activeTabId !== tabId) return;
		fieldRef.current?.focus();
	}, [tabId]);
	const submit = () => onValue(fieldRef.current?.value ?? "");
	const onKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>) => {
		if (event.key !== "Enter" || isImeKeyEvent(event.nativeEvent)) return;
		const submits = event.metaKey || event.ctrlKey || (promptStyle && !event.shiftKey);
		if (!submits) return;
		event.preventDefault();
		submit();
	};
	return (
		<PromptCard
			footer={
				<>
					<span className="flex items-center gap-3 text-sc-xs text-(--sc-text-muted)">
						<span className="flex items-center gap-1.5">
							<Kbd shortcut={promptStyle ? "↵" : "⌘↵"} />
							{t("extDialog.editor.hintSubmit")}
						</span>
						<span className="flex items-center gap-1.5">
							<Kbd shortcut={promptStyle ? "⇧↵" : "↵"} />
							{t("extDialog.editor.hintNewline")}
						</span>
					</span>
					<div className="ml-auto flex gap-2">
						<Button onClick={onCancel} size="sm" variant="ghost">
							{t("common.cancel")}
						</Button>
						<Button onClick={submit} size="sm" variant="primary">
							{t("extDialog.submit")}
						</Button>
					</div>
				</>
			}
			icon={SquarePen}
			label={label}
			onCancel={onCancel}
		>
			{body && <p className="mb-2 text-sc-sm break-words whitespace-pre-wrap text-(--sc-text-muted)">{body}</p>}
			<TextArea
				aria-label={label}
				autoGrow
				className="max-h-[min(40vh,24rem)] overflow-y-auto"
				defaultValue={prefill}
				mono={looksLikeJson(prefill)}
				onKeyDown={onKeyDown}
				ref={fieldRef}
				rows={promptStyle ? 1 : 4}
				spellCheck={false}
			/>
		</PromptCard>
	);
}

/** A link the extension wants opened: 1 opens it in the browser and answers "done", 2 cancels. */
function OpenUrlDialog({
	request,
	onDone,
	onCancel,
}: {
	request: Extract<ExtensionUIRequest, { method: "open_url" }>;
	onDone: () => void;
	onCancel: () => void;
}) {
	const t = useT();
	const device = useFocusedTabDevice();
	const target = openUrlTarget(request, device !== undefined);
	const choose = (key: string) => {
		if (key !== "open") {
			onCancel();
			return;
		}
		openExternal(target);
		onDone();
	};
	return (
		<PromptCard
			icon={ExternalLink}
			label={t("extDialog.openUrl.title")}
			onCancel={onCancel}
			onDigit={n => {
				if (n === 1) choose("open");
				else if (n === 2) choose("cancel");
			}}
		>
			{request.instructions && (
				<p className="mb-2 text-sc-sm break-words whitespace-pre-wrap text-(--sc-text-muted)">
					{request.instructions}
				</p>
			)}
			<Card
				className="mb-2 font-mono text-sc-sm break-all text-(--sc-text-secondary) select-text"
				padding="sm"
				surface="2"
			>
				{target}
			</Card>
			<ChoiceList
				choices={[
					{ key: "open", label: t("extDialog.openUrl.open") },
					{ key: "cancel", label: t("common.cancel") },
				]}
				onChoose={choose}
			/>
		</PromptCard>
	);
}

/**
 * One `ask` answer as the rpc wire carries it. The wire has only
 * `selectedOptions` and `customInput` (stock rpc-mode `parseAskDialogResponse`),
 * so a note rides in `customInput`, worded like stock's own ask result
 * (`formatQuestionResult`'s ` (note: …)` suffix). Stock rejects a
 * single-select answer that carries both an option and text, so there the
 * picked option moves into the text with the note.
 */
function askWireAnswer(item: ExtensionAskDialogResultItem): {
	id: string;
	selectedOptions: string[];
	customInput?: string;
} {
	const note = item.note?.trim() ?? "";
	if (note === "") return { id: item.id, selectedOptions: item.selectedOptions, customInput: item.customInput };
	const custom = item.customInput?.trim() ?? "";
	const foldOption = !item.multi && custom === "" && item.selectedOptions.length > 0;
	const base = foldOption ? (item.selectedOptions[0] ?? "") : custom;
	return {
		id: item.id,
		selectedOptions: foldOption ? [] : item.selectedOptions,
		customInput: base === "" ? `(note: ${note})` : `${base} (note: ${note})`,
	};
}

interface FormView {
	questions: ExtensionAskDialogQuestion[];
	context?: string;
}

/** Stock parses and validates on the tab that owns the form. Projection never opens a second dialog. */
function NativeFormDialog({
	request,
	remaining,
	onCancel,
	onData,
}: {
	request: Extract<ExtensionUIRequest, { method: "form" }>;
	remaining: number | null;
	onCancel: () => void;
	onData: (reply: FormDataReply) => Promise<void>;
}) {
	const command = useTabCommand();
	const t = useT();
	const [view, setView] = useState<FormView>();
	const [error, setError] = useState("");
	const [attempt, retry] = useState(0);
	const revision = useRef(0);
	// biome-ignore lint/correctness/useExhaustiveDependencies: retrying the same form must request a fresh projection.
	useEffect(() => {
		const current = ++revision.current;
		void command({ type: "project_ask_form", html: request.html })
			.then(response => {
				if (revision.current !== current) return;
				if (!response.success) throw new Error(response.error);
				setView(response.data as FormView);
			})
			.catch(cause => {
				if (revision.current === current) setError(cause instanceof Error ? cause.message : String(cause));
			});
		return () => {
			revision.current++;
		};
	}, [command, request.html, attempt]);
	const cancel = () => {
		revision.current++;
		onCancel();
	};
	const submit = async (result: ExtensionAskDialogResult): Promise<void | FormProblem> => {
		if (result.kind === "chat") return cancel();
		const current = ++revision.current;
		const response = await command({
			type: "project_ask_form",
			html: request.html,
			answers: result.results.map(({ id, selectedOptions, customInput }) => ({ id, selectedOptions, customInput })),
		});
		if (current !== revision.current) return;
		if (!response.success) throw new Error(response.error);
		const reply = response.data as FormDataReply | FormProblem;
		if ("problem" in reply) return reply;
		await onData(reply);
	};
	if (view?.questions.length) {
		return (
			<AskDialog
				request={{ type: "extension_ui_request", method: "ask", id: request.id, questions: view.questions }}
				remaining={remaining}
				onSubmit={submit}
				onCancel={cancel}
			/>
		);
	}
	return (
		<PromptCard label={t("workBoard.question")} icon={MessageCircleQuestion} onCancel={cancel}>
			{view?.context && <MarkdownRenderer content={view.context} />}
			{error && <p role="alert">{error}</p>}
			<TimeoutFooter remaining={remaining} />
			{error && (
				<Button
					onClick={() => {
						setError("");
						retry(n => n + 1);
					}}
				>
					{t("common.retry")}
				</Button>
			)}
			{view && (
				<Button
					onClick={() => void submit({ kind: "submit", results: [] }).catch(cause => setError(String(cause)))}
				>
					{t("extDialog.submit")}
				</Button>
			)}
			<Button onClick={cancel}>{t("common.cancel")}</Button>
		</PromptCard>
	);
}

function ActiveDialog({
	request,
	remaining,
	arrivedAt,
}: {
	request: ExtensionUIRequest;
	remaining: number | null;
	arrivedAt: number | undefined;
}) {
	const sendResponse = useExtensionUiResponder();
	const removeRequest = useExtensionUiStore(state => state.removeRequest);
	const sending = useRef<string | null>(null);

	const respond = async (
		response:
			| { value: string }
			| { confirmed: boolean }
			| { answers: Array<{ id: string; selectedOptions: string[]; customInput?: string }> }
			| FormDataReply
			| { cancelled: true },
		submitted = false,
	) => {
		// The card stays until main handed the answer on: a paired host's tab with its link down refuses it.
		if (sending.current === request.id) return;
		sending.current = request.id;
		const title =
			request.method === "ask" ? request.questions?.[0]?.question : "title" in request ? request.title : undefined;
		const workSubmit = submitted && !(typeof title === "string" && title.startsWith(AGENT_CARD_PREFIX));
		const delivered = await sendResponse({ type: "extension_ui_response", id: request.id, ...response }, workSubmit);
		if (delivered) removeRequest(request.id);
		else if (sending.current === request.id) sending.current = null;
	};
	const cancel = () => respond({ cancelled: true });

	switch (request.method) {
		case "select":
			return isApprovalRequest(request) ? (
				<ApprovalDialog arrivedAt={arrivedAt} onRespond={respond} remaining={remaining} request={request} />
			) : (
				<SelectDialog
					onCancel={cancel}
					onValue={value => respond({ value }, true)}
					remaining={remaining}
					request={request}
				/>
			);
		case "confirm":
			return (
				<ConfirmDialog
					onCancel={cancel}
					onConfirm={confirmed => respond({ confirmed })}
					remaining={remaining}
					request={request}
				/>
			);
		case "input":
			return (
				// Keyed: consecutive input requests must not inherit the previous
				// request's typed draft.
				<InputDialog
					key={request.id}
					onCancel={cancel}
					onValue={value =>
						respond({ value }, request.title !== OAUTH_PASTE_PROMPT && request.placeholder !== OAUTH_PASTE_PROMPT)
					}
					remaining={remaining}
					request={request}
				/>
			);
		case "form": {
			// An `a2ui` call's form: its card in the chat answers it (docs/design/a2ui.md §2), the dock only says where.
			const a2uiCall = a2uiMarkerToolCallId(request.html);
			if (a2uiCall !== undefined) {
				return <A2uiWaitingRow callId={a2uiCall} onSkip={cancel} remaining={remaining} />;
			}
			return (
				<NativeFormDialog
					key={request.id}
					request={request}
					remaining={remaining}
					onData={data => respond(data, true)}
					onCancel={cancel}
				/>
			);
		}
		case "ask":
			// Upstream's opt-in protocol (enabled via set_ask_dialog at session
			// start): same dialog, but the wire wants one `answers` entry per
			// question. "Chat instead" has no answers shape — report it as a cancel.
			return (
				<AskDialog
					key={request.id}
					onCancel={cancel}
					onSubmit={result =>
						respond(
							result.kind === "submit" ? { answers: result.results.map(askWireAnswer) } : { cancelled: true },
							result.kind === "submit",
						)
					}
					remaining={remaining}
					request={request}
				/>
			);
		case "editor":
			return (
				<EditorDialog
					key={request.id}
					onCancel={cancel}
					onValue={value => respond({ value }, true)}
					request={request}
				/>
			);
		case "open_url":
			// Keyed: each link gets a fresh card, so focus lands on it again.
			return (
				<OpenUrlDialog
					key={request.id}
					onCancel={cancel}
					onDone={() => respond({ value: "done" })}
					request={request}
				/>
			);
		default:
			return null;
	}
}

export function ExtensionDialog() {
	const sendResponse = useExtensionUiResponder();
	const tabId = useRuntimeTabId();
	const pending = useExtensionUiStore(state => state.pendingRequests);
	const selected = useExtensionUiStore(state => state.selectedRequestId);
	const arrivals = useExtensionUiStore(state => state.arrivedAt);
	const removeRequest = useExtensionUiStore(state => state.removeRequest);
	const loginRequestIds = useExtensionUiStore(state => state.loginRequestIds);
	// An Autopilot tab's approvals are answered by main's approver: the card would only flash, so it waits out a grace period.
	const autopilot = useAutopilotStore(isLiveAutopilot);
	const holding = autopilot && pending.some(req => isApprovalRequest(req));
	const now = useNowTick(holding);

	// A sign-in's own requests render in its login panel, never as a card here.
	const dialogs = useMemo(
		() =>
			pending.filter(
				req =>
					!NON_DIALOG_METHODS.has(req.method) &&
					!Object.hasOwn(loginRequestIds, req.id) &&
					!(autopilot && isApprovalRequest(req) && approvalHeldBack(arrivals[req.id], now)),
			),
		[pending, loginRequestIds, autopilot, arrivals, now],
	);
	const request = (selected && dialogs.find(dialog => dialog.id === selected)) || dialogs[0] || null;
	const arrivedAt = request ? arrivals[request.id] : undefined;
	const remaining = useCountdown(request, arrivedAt);

	// Consume non-dialog requests in place. Editor mutations must target real
	// GUI surfaces directly; dispatching listenerless events drops them.
	useEffect(() => {
		for (const req of pending) {
			// The inline sign-in panel shows its own progress notices.
			if (Object.hasOwn(loginRequestIds, req.id)) continue;
			if (req.method === "notify") {
				// Suppress xdev mount notifications — they are startup-time
				// informational messages that don't need user attention.
				if (!req.message.startsWith("xd://: mounted")) {
					const variant = req.notifyType ?? "info";
					// Stock's TUI keeps an error in the transcript; here it stays until dismissed.
					toast({
						variant,
						message: req.message,
						durationMs: variant === "error" ? Number.POSITIVE_INFINITY : 6000,
					});
				}
				removeRequest(req.id);
			} else if (req.method === "set_editor_text") {
				window.dispatchEvent(
					new CustomEvent("omp:fill-composer", {
						detail: { text: req.text, images: req.images, prepend: req.prepend, tabId },
					}),
				);
				removeRequest(req.id);
			} else if (NON_DIALOG_METHODS.has(req.method)) {
				removeRequest(req.id);
			}
		}
	}, [pending, removeRequest, tabId, loginRequestIds]);

	// Timeout: auto-cancel with timedOut marker.
	useEffect(() => {
		if (!request || remaining === null || remaining > 0) return;
		sendResponse({
			type: "extension_ui_response",
			id: request.id,
			cancelled: true,
			timedOut: true,
		});
		removeRequest(request.id);
	}, [request, remaining, removeRequest, sendResponse]);

	return (
		<>
			<ExtensionSurfaces />
			{request && (
				<PromptQueueContext.Provider value={dialogs.length - 1}>
					<ActiveDialog key={request.id} arrivedAt={arrivedAt} remaining={remaining} request={request} />
				</PromptQueueContext.Provider>
			)}
		</>
	);
}

/**
 * A child session's first open card, drawn inside the child's runtime and (through `ForeignPrompt`) in its opener's
 * ask dock, so the person answers it without leaving the opener (Orca's worker approvals, FC40). Only the card: the
 * child's notices, widgets and timeouts stay its own dialog's, which runs whenever its tab is on screen.
 */
export function ChildAskCard() {
	const pending = useExtensionUiStore(state => state.pendingRequests);
	const arrivals = useExtensionUiStore(state => state.arrivedAt);
	const loginRequestIds = useExtensionUiStore(state => state.loginRequestIds);
	const request = pending.find(req => isDialogRequest(req) && !Object.hasOwn(loginRequestIds, req.id)) ?? null;
	const arrivedAt = request ? arrivals[request.id] : undefined;
	const remaining = useCountdown(request, arrivedAt);
	return request ? <ActiveDialog arrivedAt={arrivedAt} remaining={remaining} request={request} /> : null;
}
