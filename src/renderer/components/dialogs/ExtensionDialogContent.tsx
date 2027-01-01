import {
	ExternalLink,
	ListChecks,
	MessageCircleQuestion,
	ShieldQuestion,
	SquarePen,
	TextCursorInput,
} from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useEffect, useRef, useState } from "react";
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
import { lazyChunk } from "../../lib/chunk-load";
import { errorDetail } from "../../lib/error-detail";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { MarkdownRenderer } from "../../lib/markdown";
import { openExternal } from "../../lib/open-external";
import { isApprovalRequest, openUrlTarget, useExtensionUiStore } from "../../stores/extension-ui";
import { useFocusedTabDevice } from "../../stores/remote";
import { useTabCommand } from "../../stores/session-runtime-context";
import { Button, Card, ChoiceList, Kbd, TextArea } from "../common";
import { A2uiWaitingRow } from "../tools/A2uiCard";
import type { ActiveDialogProps } from "./ExtensionDialog";
import { ApprovalCard } from "./prompt/ApprovalCard";
import { PromptCard, splitTitle, TimeoutFooter, useActiveTabFocus } from "./prompt/PromptCard";
import type { FormProblem } from "./prompt/QuestionCard";

const PromptSurface = lazyChunk(() => import("./prompt/PromptSurface"));
const MomoConfirm = lazyChunk(() => import("./MomoConfirm"));
const QuestionCard = lazyChunk(() => import("./prompt/QuestionCard").then(m => ({ default: m.QuestionCard })));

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
	const [input, setInput] = useState("");
	const areaRef = useRef<HTMLTextAreaElement>(null);
	const { request } = p;
	const isEditor = request.method === "editor";
	useActiveTabFocus(areaRef);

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
	const submit = () => p.onValue(isEditor ? (areaRef.current?.value ?? "") : input);
	const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement | HTMLTextAreaElement>) => {
		if (event.key !== "Enter" || isImeKeyEvent(event.nativeEvent)) return;
		if (isEditor && !(event.metaKey || event.ctrlKey || (promptStyle && !event.shiftKey))) return;
		event.preventDefault();
		if (event.target instanceof HTMLElement && event.target.matches("input, textarea")) {
			p.onValue((event.target as HTMLInputElement | HTMLTextAreaElement).value);
		}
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
				<div onKeyDown={onKeyDown}>
					<PromptSurface
						autoFocus
						kind="input"
						label={oauthPaste ? t("extDialog.oauthPaste.field") : label}
						placeholder={oauthPaste ? undefined : request.placeholder}
						onChange={setInput}
						value={input}
					/>
				</div>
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
				if (revision.current === current) setError(errorDetail(cause));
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
					onClick={() => void submit({ kind: "submit", results: [] }).catch(cause => setError(errorDetail(cause)))}
				>
					{t("extDialog.submit")}
				</Button>
			)}
			<Button onClick={cancel}>{t("common.cancel")}</Button>
		</PromptCard>
	);
}

export default function DialogContent({ request, remaining, arrivedAt }: ActiveDialogProps) {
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
		case "select":
		case "confirm": {
			const prompt = request;
			if (isApprovalRequest(request))
				return <ApprovalCard arrivedAt={arrivedAt} onRespond={respond} remaining={remaining} request={request} />;
			const confirm = prompt.method === "confirm";
			const { label, body } = confirm ? { label: prompt.title, body: prompt.message } : splitTitle(prompt.title);
			const choose = (index: number) => {
				if (confirm) {
					if (index === 0 || index === 1) void respond({ confirmed: index === 0 });
				} else {
					const value = prompt.options[index];
					if (value !== undefined) void respond({ value }, true);
				}
			};
			const footer = <PromptCancelFooter onCancel={cancel} remaining={remaining} />;
			const generic = (
				<PromptCard
					digitCount={confirm ? 2 : prompt.options.length}
					footer={footer}
					icon={confirm ? ShieldQuestion : ListChecks}
					label={label}
					onCancel={cancel}
					onDigit={n => choose(n - 1)}
				>
					<PromptBody secondary={confirm} text={body} />
					<PromptSurface kind="choices" onPick={choose} request={prompt} />
				</PromptCard>
			);
			return confirm && label.startsWith(AGENT_CARD_PREFIX) && prompt.message.startsWith("{") ? (
				<MomoConfirm title={label} message={prompt.message} footer={footer} onCancel={cancel} onChoose={choose}>
					{generic}
				</MomoConfirm>
			) : (
				generic
			);
		}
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
				<A2uiWaitingRow callId={a2uiCall} request={request} remaining={remaining} />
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
