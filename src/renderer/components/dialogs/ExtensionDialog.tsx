/**
 * Extension UI dispatcher: renders the oldest pending extension_ui_request as a
 * docked prompt card above the composer, turns `notify` into a toast, enforces
 * timeouts, and renders extension widgets and status lines.
 */

import {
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
	type ReactNode,
	useEffect,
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
import { AnsiText, hasAnsi, parseAnsi } from "../../lib/ansi";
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
import { toast } from "../../stores/toast";
import { approvalHeldBack } from "../autopilot/autopilot-view";
import { Button, Card, ChoiceList, Input, Kbd, TextArea } from "../common";
import { A2uiWaitingRow } from "../tools";
import { ApprovalCard } from "./prompt/ApprovalCard";
import { useAskDock, useBelowEditorDock } from "./prompt/ask-dock";
import { PromptCard, PromptQueueContext, splitTitle, TimeoutFooter, useActiveTabFocus } from "./prompt/PromptCard";
import { type FormProblem, QuestionCard } from "./prompt/QuestionCard";

const NON_DIALOG_METHODS = new Set(["notify", "setStatus", "setWidget", "setTitle", "set_editor_text", "cancel"]);
const TIMED_METHODS = new Set(["select", "confirm", "input", "ask", "form"]);

export const isDialogRequest = (request: Pick<ExtensionUIRequest, "method">) => !NON_DIALOG_METHODS.has(request.method);

function PromptBody({ text, secondary }: { text?: string; secondary?: boolean }) {
	if (!text) return null;
	return (
		<p
			className={cx(
				"mb-2 text-sc-sm break-words whitespace-pre-wrap",
				secondary ? "leading-(--sc-leading-normal) text-(--sc-text-secondary)" : "text-(--sc-text-muted)",
			)}
		>
			{text}
		</p>
	);
}

function PromptCancelFooter(p: {
	remaining?: number | null;
	leading?: ReactNode;
	onCancel: () => void;
	onSubmit?: () => void;
}) {
	const t = useT();
	return (
		<>
			{p.leading}
			{p.remaining !== undefined && <TimeoutFooter remaining={p.remaining} />}
			<div className="ml-auto flex gap-2">
				<Button onClick={p.onCancel} size="sm" variant="ghost">
					{t("common.cancel")}
				</Button>
				{p.onSubmit && (
					<Button onClick={p.onSubmit} size="sm" variant="primary">
						{t("extDialog.submit")}
					</Button>
				)}
			</div>
		</>
	);
}

function WidgetList({ widgets, className }: { widgets: Array<[string, string[]]>; className: string }) {
	if (widgets.length === 0) return null;
	return (
		<div className={className}>
			{widgets.map(([name, lines]) => (
				<div
					aria-label={name}
					className="pointer-events-auto rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-popover) px-3 py-2 shadow-(--sc-shadow-md)"
					key={name}
					role="region"
				>
					<div className="mb-1 text-sc-xs font-medium text-(--sc-text-muted)">{name}</div>
					{lines.map((line, i) => (
						<div
							className="font-mono text-sc-xs leading-snug break-words whitespace-pre-wrap text-(--sc-text)"
							key={i}
						>
							{line === "" ? "\u00A0" : <AnsiText text={line} />}
						</div>
					))}
				</div>
			))}
		</div>
	);
}

// Ponytail can publish its terminal badge under a generic key such as "mode".
function isPonytailStatus(key: string, text: string): boolean {
	if (key.toLowerCase() === "ponytail") return true;
	const prefix = text.slice(0, 256);
	const label = hasAnsi(prefix)
		? parseAnsi(prefix)
				.map(segment => segment.text)
				.join("")
		: prefix;
	return /^[^\p{L}\p{N}]*ponytail\s*:/iu.test(label);
}

function ExtensionSurfaces() {
	const t = useT();
	const above = useAskDock();
	const below = useBelowEditorDock();
	const widgetPanels = useExtensionUiStore(s => s.widgetPanels);
	const placements = useExtensionUiStore(s => s.widgetPlacements);
	const statuses = useExtensionUiStore(s => s.statusWidgets);
	const widgets = Object.entries(widgetPanels).filter(([key]) => key !== NEXT_PROMPT_WIDGET);
	const belowWidgets = below ? widgets.filter(([key]) => placements[key] === "belowEditor") : [];
	const aboveWidgets = below ? widgets.filter(([key]) => placements[key] !== "belowEditor") : widgets;
	const statusTexts = Object.entries(statuses)
		.filter(([key, text]) => !isPonytailStatus(key, text))
		.sort(([a], [b]) => a.localeCompare(b))
		.map(([, text]) => text.replace(/\s+/g, " ").trim())
		.filter(Boolean);
	const aboveSurface = (
		<WidgetList
			className={cx(
				"pointer-events-none flex max-h-[40vh] flex-col gap-1.5 overflow-y-auto",
				above
					? "mb-2"
					: "omp-widget-float fixed bottom-9 left-1/2 z-(--sc-z-widget) w-[min(560px,92vw)] -translate-x-1/2",
			)}
			widgets={aboveWidgets}
		/>
	);
	return (
		<>
			{aboveWidgets.length > 0 && (above ? createPortal(aboveSurface, above) : aboveSurface)}
			{below &&
				createPortal(
					<>
						<WidgetList
							className="mt-2 flex max-h-[30vh] flex-col gap-1.5 overflow-y-auto"
							widgets={belowWidgets}
						/>
						{statusTexts.length > 0 && (
							<div
								aria-label={t("extDialog.status")}
								className="flex min-w-0 items-center gap-1.5 overflow-hidden px-3 pt-1.5 text-sc-xs whitespace-nowrap text-(--sc-text-muted)"
								data-extension-status
								role="group"
							>
								{statusTexts.map((text, i) => (
									<Fragment key={i}>
										{i > 0 && (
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
						)}
					</>,
					below,
				)}
		</>
	);
}

function useCountdown(request: ExtensionUIRequest | null, arrivedAt: number | undefined): number | null {
	const timeout = request && TIMED_METHODS.has(request.method) && "timeout" in request ? request.timeout : undefined;
	const [, setTick] = useState(0);
	useEffect(() => {
		if (timeout === undefined) return;
		const timer = setInterval(() => setTick(v => v + 1), 200);
		return () => clearInterval(timer);
	}, [timeout]);
	return timeout === undefined ? null : Math.max(0, timeout - (Date.now() - (arrivedAt ?? Date.now())));
}

const looksLikeJson = (text: string) => {
	const s = text.trim();
	return (s.startsWith("{") && s.endsWith("}")) || (s.startsWith("[") && s.endsWith("]"));
};

function TextPromptDialog(p: {
	request: Extract<ExtensionUIRequest, { method: "input" | "editor" }>;
	remaining: number | null;
	onValue: (value: string) => void;
	onCancel: () => void;
}) {
	const t = useT();
	const signInHost = useExtensionUiStore(s => s.lastOpenUrlHost);
	const inputRef = useRef<HTMLInputElement>(null);
	const areaRef = useRef<HTMLTextAreaElement>(null);
	const { request } = p;
	const isEditor = request.method === "editor";
	useActiveTabFocus(isEditor ? areaRef : inputRef);

	const oauthPaste = !isEditor && (request.title === OAUTH_PASTE_PROMPT || request.placeholder === OAUTH_PASTE_PROMPT);
	const { label, body } = oauthPaste
		? {
				label: signInHost
					? t("extDialog.oauthPaste.title", { host: signInHost })
					: t("extDialog.oauthPaste.titleUnknown"),
				body: t("extDialog.oauthPaste.hint"),
			}
		: splitTitle(request.title);
	const promptStyle = isEditor && request.promptStyle === true;
	const prefill = isEditor ? (request.prefill ?? "") : "";
	const submit = () => p.onValue((isEditor ? areaRef.current?.value : inputRef.current?.value) ?? "");
	const onKeyDown = (event: ReactKeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) => {
		if (event.key !== "Enter" || isImeKeyEvent(event.nativeEvent)) return;
		if (isEditor && !(event.metaKey || event.ctrlKey || (promptStyle && !event.shiftKey))) return;
		event.preventDefault();
		submit();
	};

	return (
		<PromptCard
			footer={
				<PromptCancelFooter
					leading={
						isEditor && (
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
						)
					}
					onCancel={p.onCancel}
					onSubmit={submit}
					remaining={isEditor || oauthPaste ? undefined : p.remaining}
				/>
			}
			icon={isEditor ? SquarePen : TextCursorInput}
			label={label}
			onCancel={p.onCancel}
		>
			<PromptBody text={body} />
			{isEditor ? (
				<TextArea
					aria-label={label}
					autoGrow
					className="max-h-[min(40vh,24rem)] overflow-y-auto"
					defaultValue={prefill}
					mono={looksLikeJson(prefill)}
					onKeyDown={onKeyDown}
					ref={areaRef}
					rows={promptStyle ? 1 : 4}
					spellCheck={false}
				/>
			) : (
				<Input
					aria-label={oauthPaste ? t("extDialog.oauthPaste.field") : label}
					onKeyDown={onKeyDown}
					placeholder={oauthPaste ? undefined : request.placeholder}
					ref={inputRef}
				/>
			)}
		</PromptCard>
	);
}

function askWireAnswer(item: ExtensionAskDialogResultItem) {
	const note = item.note?.trim() ?? "";
	if (!note) return { id: item.id, selectedOptions: item.selectedOptions, customInput: item.customInput };
	const custom = item.customInput?.trim() ?? "";
	const foldOption = !item.multi && !custom && item.selectedOptions.length > 0;
	const base = foldOption ? (item.selectedOptions[0] ?? "") : custom;
	return {
		id: item.id,
		selectedOptions: foldOption ? [] : item.selectedOptions,
		customInput: base ? `${base} (note: ${note})` : `(note: ${note})`,
	};
}

function NativeFormDialog(p: {
	request: Extract<ExtensionUIRequest, { method: "form" }>;
	remaining: number | null;
	onCancel: () => void;
	onData: (reply: FormDataReply) => Promise<void>;
}) {
	const command = useTabCommand();
	const t = useT();
	const [view, setView] = useState<{ questions: ExtensionAskDialogQuestion[]; context?: string }>();
	const [error, setError] = useState("");
	const [attempt, retry] = useState(0);
	const revision = useRef(0);

	// biome-ignore lint/correctness/useExhaustiveDependencies: retrying requests a fresh projection.
	useEffect(() => {
		const current = ++revision.current;
		void command({ type: "project_ask_form", html: p.request.html })
			.then(res => {
				if (revision.current !== current) return;
				if (!res.success) throw new Error(res.error);
				setView(res.data as { questions: ExtensionAskDialogQuestion[]; context?: string });
			})
			.catch(cause => {
				if (revision.current === current) setError(cause instanceof Error ? cause.message : String(cause));
			});
		return () => void revision.current++;
	}, [command, p.request.html, attempt]);

	const cancel = () => {
		revision.current++;
		p.onCancel();
	};
	const submit = async (result: ExtensionAskDialogResult): Promise<void | FormProblem> => {
		if (result.kind === "chat") return cancel();
		const current = ++revision.current;
		const res = await command({
			type: "project_ask_form",
			html: p.request.html,
			answers: result.results.map(({ id, selectedOptions, customInput }) => ({ id, selectedOptions, customInput })),
		});
		if (current !== revision.current) return;
		if (!res.success) throw new Error(res.error);
		const reply = res.data as FormDataReply | FormProblem;
		if ("problem" in reply) return reply;
		await p.onData(reply);
	};

	if (view?.questions.length) {
		return (
			<QuestionCard
				onCancel={cancel}
				onSubmit={submit}
				remaining={p.remaining}
				request={{ type: "extension_ui_request", method: "ask", id: p.request.id, questions: view.questions }}
			/>
		);
	}
	return (
		<PromptCard icon={MessageCircleQuestion} label={t("workBoard.question")} onCancel={cancel}>
			{view?.context && <MarkdownRenderer content={view.context} />}
			{error && <p role="alert">{error}</p>}
			<TimeoutFooter remaining={p.remaining} />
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
	const t = useT();
	const device = useFocusedTabDevice();
	const sendResponse = useExtensionUiResponder();
	const removeRequest = useExtensionUiStore(s => s.removeRequest);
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
		case "select": {
			const selectReq = request;
			if (isApprovalRequest(request))
				return <ApprovalCard arrivedAt={arrivedAt} onRespond={respond} remaining={remaining} request={request} />;
			const { label, body } = splitTitle(selectReq.title);
			const choose = (value: string) => respond({ value }, true);
			return (
				<PromptCard
					digitCount={selectReq.options.length}
					footer={<PromptCancelFooter onCancel={cancel} remaining={remaining} />}
					icon={ListChecks}
					label={label}
					onCancel={cancel}
					onDigit={n => selectReq.options[n - 1] !== undefined && choose(selectReq.options[n - 1])}
				>
					<PromptBody text={body} />
					<ChoiceList
						choices={selectReq.options.map((option, i) => ({
							key: option,
							label: option,
							description: selectReq.optionDetails?.[i]?.description,
						}))}
						onChoose={choose}
					/>
				</PromptCard>
			);
		}
		case "confirm":
			return (
				<PromptCard
					digitCount={2}
					footer={<PromptCancelFooter onCancel={cancel} remaining={remaining} />}
					icon={ShieldQuestion}
					label={request.title}
					onCancel={cancel}
					onDigit={n => (n === 1 || n === 2) && respond({ confirmed: n === 1 })}
				>
					<PromptBody secondary text={request.message} />
					<ChoiceList
						choices={[
							{ key: "approve", label: t("approval.approve") },
							{ key: "deny", label: t("approval.deny"), tone: "danger" },
						]}
						onChoose={key => respond({ confirmed: key === "approve" })}
					/>
				</PromptCard>
			);
		case "input":
		case "editor":
			return (
				<TextPromptDialog
					key={request.id}
					onCancel={cancel}
					onValue={value =>
						respond(
							{ value },
							request.method === "editor" ||
								(request.title !== OAUTH_PASTE_PROMPT && request.placeholder !== OAUTH_PASTE_PROMPT),
						)
					}
					remaining={remaining}
					request={request}
				/>
			);
		case "form": {
			const a2uiCall = a2uiMarkerToolCallId(request.html);
			return a2uiCall !== undefined ? (
				<A2uiWaitingRow callId={a2uiCall} onSkip={cancel} remaining={remaining} />
			) : (
				<NativeFormDialog
					key={request.id}
					onCancel={cancel}
					onData={data => respond(data, true)}
					remaining={remaining}
					request={request}
				/>
			);
		}
		case "ask":
			return (
				<QuestionCard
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
		case "open_url": {
			const target = openUrlTarget(request, device !== undefined);
			const choose = (key: string) => {
				if (key !== "open") return cancel();
				openExternal(target);
				void respond({ value: "done" });
			};
			return (
				<PromptCard
					icon={ExternalLink}
					key={request.id}
					label={t("extDialog.openUrl.title")}
					onCancel={cancel}
					onDigit={n => (n === 1 || n === 2) && choose(n === 1 ? "open" : "cancel")}
				>
					<PromptBody text={request.instructions} />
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
		default:
			return null;
	}
}

export function ExtensionDialog() {
	const sendResponse = useExtensionUiResponder();
	const tabId = useRuntimeTabId();
	const pending = useExtensionUiStore(s => s.pendingRequests);
	const selected = useExtensionUiStore(s => s.selectedRequestId);
	const arrivals = useExtensionUiStore(s => s.arrivedAt);
	const removeRequest = useExtensionUiStore(s => s.removeRequest);
	const loginRequestIds = useExtensionUiStore(s => s.loginRequestIds);
	const autopilot = useAutopilotStore(isLiveAutopilot);
	const now = useNowTick(autopilot && pending.some(isApprovalRequest));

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
	const request = (selected && dialogs.find(d => d.id === selected)) || dialogs[0] || null;
	const arrivedAt = request ? arrivals[request.id] : undefined;
	const remaining = useCountdown(request, arrivedAt);

	useEffect(() => {
		for (const req of pending) {
			if (Object.hasOwn(loginRequestIds, req.id)) continue;
			if (req.method === "notify") {
				if (!req.message.startsWith("xd://: mounted")) {
					const variant = req.notifyType ?? "info";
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

	useEffect(() => {
		if (!request || remaining === null || remaining > 0) return;
		sendResponse({ type: "extension_ui_response", id: request.id, cancelled: true, timedOut: true });
		removeRequest(request.id);
	}, [request, remaining, removeRequest, sendResponse]);

	return (
		<>
			<ExtensionSurfaces />
			{request && (
				<PromptQueueContext.Provider value={dialogs.length - 1}>
					<ActiveDialog arrivedAt={arrivedAt} key={request.id} remaining={remaining} request={request} />
				</PromptQueueContext.Provider>
			)}
		</>
	);
}

/** A child session's first open card, drawn inside the child's runtime in its opener's ask dock. */
export function ChildAskCard() {
	const pending = useExtensionUiStore(s => s.pendingRequests);
	const arrivals = useExtensionUiStore(s => s.arrivedAt);
	const loginRequestIds = useExtensionUiStore(s => s.loginRequestIds);
	const request = pending.find(req => isDialogRequest(req) && !Object.hasOwn(loginRequestIds, req.id)) ?? null;
	const arrivedAt = request ? arrivals[request.id] : undefined;
	const remaining = useCountdown(request, arrivedAt);
	return request ? <ActiveDialog arrivedAt={arrivedAt} remaining={remaining} request={request} /> : null;
}
