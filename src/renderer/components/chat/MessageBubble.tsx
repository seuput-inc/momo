import { Archive, FileText, GitBranch, MoreHorizontal, Quote, Terminal } from "lucide-react";
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from "react";
import { memo, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { MAIL_CUSTOM_TYPE } from "../../../../resources/gui-bridge/agent-control-contracts";
import { readClaudeApiRoute } from "../../../../resources/gui-bridge/claude-api-route-core";
import { a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { CI_MESSAGE_TYPE } from "../../../../resources/gui-bridge/modes/ci-watch-contracts";
import { COMPUTER_USE_NOTICE_TYPE } from "../../../../resources/gui-bridge/modes/computer-use-contracts";
import { MEMORY_RECALL_MESSAGE_TYPE } from "../../../../resources/gui-bridge/modes/memory-recall-contracts";
import { extractFileMentions, replaceFileMentions, splitAttachedMentions } from "../../../shared/file-mentions";
import type { AgentMessage, ImageContent, MessageContent, ToolCallContent } from "../../../shared/rpc-types";
import { useShellInput } from "../../hooks/use-shell-mode";
import { AnsiText, hasAnsi } from "../../lib/ansi";
import { idleChunk } from "../../lib/chunk-load";
import { compactionDoneKey, compactionTook } from "../../lib/compaction-action";
import { handToComposer } from "../../lib/composer-handoff";
import { useDisplayPreference } from "../../lib/display-preferences";
import { basename, cx, extractResultImage, formatDuration, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { messageIdentity } from "../../lib/message-identity";
import { forkSessionFromMessageInNewTab, isRenderableMessageText } from "../../lib/messages";
import { extractModelMentions, type ModelMentionChip } from "../../lib/model-mentions";
import { claudeApiKeyLabel, modelProviderGroup } from "../../lib/model-provider-group";
import { PREVIEW_SCROLL_LG } from "../../lib/preview";
import { attachedBlocks } from "../../lib/prompt-media";
import { promptDisplayText, readAgentPrompt, readMailPrefix, withoutLaneWrappers } from "../../lib/prompt-text";
import { useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId, useSessionRuntime } from "../../stores/session-runtime-context";
import { toast, toastError } from "../../stores/toast";
import { toolEntryKey } from "../../stores/tools";
import {
	Badge,
	Button,
	Card,
	Collapse,
	CopyButton,
	DisclosureButton,
	type GalleryImage,
	IconButton,
	InlineNotice,
	MenuButton,
} from "../common";
import { A2uiChatCard } from "../tools/A2uiCard";
import { isAbsoluteChatPath } from "../tools/media/chat-media";
import { ToolImage } from "../tools/media/ToolImage";
import { type RunningIndicator, ToolCard } from "../tools/ToolCard";
import { AgentCommunication } from "./AgentCommunication";
import { ItemNote, isBotMail, QuietReply, useBotChat } from "./bots/bot-card-kind";
import { quietMarker, withoutNoReply } from "./bots/quiet-turns";
import { ChatMarkdown } from "./ChatMarkdown";
import { DividerRow } from "./cards/DividerRow";
import { CustomMessageCard, preloadCustomMessageCard } from "./custom-message-loader";
import { isCustomMessageCardType } from "./custom-message-meta";
import { MailNote, MemoryRecallNote, RecapCard } from "./custom-message-notes";
import { useDisclosure } from "./disclosure-store";
import { stripVisualDirectiveLines } from "./inline-visual-directive";
import { type PromptFile, PromptFiles } from "./PromptFiles";
import { isRestartNote, RestartNote } from "./RestartNote";
import { ReasoningRow, reasoningDisclosureKey } from "./reasoning/ReasoningRow";
import { MessageTimestamp } from "./rows/MessageTimestamp";
import { TurnMeta } from "./rows/TurnMeta";
import { TodoReminderNote } from "./TodoReminderNote";
import { TurnErrorNotice } from "./TurnErrorNotice";
import { parseTodoReminder } from "./todo-reminder";
import type { TurnUsage } from "./turn-usage";
import { readUsage, UsageRow } from "./UsageRow";
import { useFindMatches } from "./viewport/find-query";
import { isSilentAbort } from "./work/work-turn";

export interface MessageBubbleProps {
	message: AgentMessage;
	/** Suppress per-message footer/padding inside an expanded Process group. */
	compact?: boolean;
	/** Off-screen search reads the same text but needs no action controls. */
	indexing?: boolean;
	/** The timeline or process group can own the one animated running state. */
	runningIndicator?: RunningIndicator;
	/** Opening assistant emoji projected onto this user turn. */
	reaction?: string;
	/** The clock reads the same as the message before it: it waits in the action row (hover, focus, a tap) instead. */
	clockRepeats?: boolean;
	/** The transcript's newest reply: its actions stay in view, as Orca's latest response keeps its controls. */
	latestResponse?: boolean;
	/** A row follows that newest reply: its action row keeps the turn's bottom padding under it (`data-actions-followed`). */
	actionsFollowed?: boolean;
	/** This reply ends a finished turn: the model and tokens of the whole turn, drawn under it (`turnUsageRows`). */
	turnUsage?: TurnUsage;
}

/** Stock's own name of a compaction method: an engineer's fact, read behind the card's Details. */
const COMPACTION_METHOD_KEYS: Record<string, string> = {
	remote: "chat.context.compactionMethod.remote",
	soft: "chat.context.compactionMethod.soft",
	handoff: "chat.context.compactionMethod.handoff",
	snapcompact: "chat.context.compactionMethod.snapcompact",
	shake: "chat.context.compactionMethod.shake",
};

/**
 * A file a sentence of the prompt names by its whole path (`@/Users/…/report.pdf`, what the composer inserts for a
 * file outside the project or one it uploaded), read as its name linking to the file; the card under the prompt
 * shows the rest. A relative mention (`@src/a.ts`) already reads well and stays as written.
 */
function mentionLink(path: string): string | null {
	if (!isAbsoluteChatPath(path)) return null;
	const name = basename(path) || path;
	// As a `file:` URL the whole path survives the markdown pipeline (a Windows drive, a space or a parenthesis included).
	const url = encodeURIComponent(path).replace(/[()]/g, c => (c === "(" ? "%28" : "%29"));
	return `[${name.replace(/[\\[\]*_`<>]/g, "\\$&")}](file://${url})`;
}

/**
 * An attached picture; one with a `path` is a smaller copy of that file (`lib/prompt-media.ts`). Stock restores a journal's blob references when it loads
 * the session; one that survives (its blob was collected), empty data, or bytes
 * that do not decode show as the unavailable-image chip, never a broken image.
 */
function InlineImage({ image, gallery }: { image: ImageContent; gallery: readonly GalleryImage[] }) {
	const t = useT();
	return (
		<ToolImage
			src={extractResultImage(image)?.src ?? null}
			path={image.path ?? ""}
			reduced={image.path !== undefined}
			label={t("chat.attachedImage")}
			gallery={gallery}
			className="my-1 max-h-48 max-w-64 rounded-(--sc-radius-md) border border-(--sc-line) object-contain"
		/>
	);
}

/** Every decodable picture of one message, in order, so its viewer steps through them. */
function messageGallery(blocks: readonly MessageContent[], alt: string): GalleryImage[] {
	return blocks.flatMap(block => {
		if (block.type !== "image") return [];
		const src = extractResultImage(block)?.src;
		return src ? [{ src, alt, ...(block.path && { path: block.path, reduced: true }) }] : [];
	});
}

/** ToolCard subscribes to the tools store itself, so the tool result lands inline. */
function ToolCardWithResult({ call, runningIndicator }: { call: ToolCallContent; runningIndicator: RunningIndicator }) {
	return (
		<ToolCard
			toolCallId={toolEntryKey(call)}
			toolName={call.name}
			args={call.arguments}
			runningIndicator={runningIndicator}
		/>
	);
}

const FILE_PREVIEW_CHARS = 12_000;

/** Calm hairline card shared by `!`/`$` executions and context summaries. */
const CONTEXT_CARD_CLASS =
	"omp-transcript-content min-w-0 overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line)";

function ExecutionBubble({ message }: { message: AgentMessage }) {
	const t = useT();
	const rpc = useTabRpc();
	const readOnly = useSessionRuntime()?.readOnly;
	// Local placeholder appended by the composer while a `!` bash or `$` eval
	// is in flight (use-composer-submit): Cancel stops it the way stock's Esc
	// does (abortBash / abortEval); the hydrated transcript record replaces it.
	const running = message.running === true;
	const [abortSent, setAbortSent] = useState(false);
	const python = message.role === "pythonExecution";
	const input = python ? message.code : message.command;
	const status = running
		? t("chat.exec.running")
		: message.cancelled
			? t("chat.exec.cancelled")
			: message.exitCode == null
				? t("chat.exec.finished")
				: t("chat.exec.exit", { code: message.exitCode });
	const failed = !running && (message.cancelled || (message.exitCode != null && message.exitCode !== 0));

	return (
		<div className="omp-execution-turn px-6 py-4">
			<div className={CONTEXT_CARD_CLASS}>
				<div className="flex min-h-8 items-center gap-2 border-b border-(--sc-line) px-3 py-1">
					<Terminal aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					<span className="text-sc-sm font-medium text-(--sc-text)">
						{python ? t("chat.exec.python") : t("chat.exec.shell")}
					</span>
					<span className="ml-auto flex items-center gap-2">
						<Badge dot={running} pulse={running} variant={running ? "info" : failed ? "error" : "success"}>
							{status}
						</Badge>
						{running && !readOnly && (
							<Button
								disabled={abortSent}
								onClick={() => {
									setAbortSent(true);
									void (python ? rpc.abortEval() : rpc.abortBash());
								}}
								size="sm"
								variant="ghost"
							>
								{t("common.cancel")}
							</Button>
						)}
					</span>
				</div>
				{input && (
					<pre className="border-b border-(--sc-line) bg-(--sc-surface-elevated) px-3 py-2 font-mono text-sc-sm break-words whitespace-pre-wrap text-(--sc-text)">
						{python ? input : `$ ${input}`}
					</pre>
				)}
				{!running && (
					<pre
						className={cx(
							"px-3 py-2.5 font-mono text-sc-sm break-words whitespace-pre-wrap text-(--sc-text-secondary)",
							PREVIEW_SCROLL_LG,
						)}
					>
						{message.output && hasAnsi(message.output) ? (
							<AnsiText text={message.output} />
						) : (
							message.output || t("chat.exec.noOutput")
						)}
						{message.truncated ? `\n${t("chat.exec.truncated")}` : ""}
					</pre>
				)}
			</div>
		</div>
	);
}

/** One file the prompt mentioned: its path as the row, its content under it once opened. */
function MentionedFile({ file }: { file: NonNullable<AgentMessage["files"]>[number] }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	return (
		<Card className="overflow-hidden" padding="none" surface="1">
			<DisclosureButton
				chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
				className="px-3 py-2 font-mono text-sc-sm text-(--sc-text)"
				onToggle={() => setOpen(value => !value)}
				open={open}
			>
				<span className="min-w-0 break-all">
					{file.path}
					{file.skippedReason ? (
						<span className="font-(family-name:--sc-font-sans) text-(--sc-text-muted)">
							{` — ${file.skippedReason}`}
						</span>
					) : null}
				</span>
			</DisclosureButton>
			<Collapse open={open}>
				<pre
					className={cx(
						"border-t border-(--sc-line) px-3 py-2.5 font-mono text-sc-xs break-words whitespace-pre-wrap text-(--sc-text-secondary)",
						PREVIEW_SCROLL_LG,
					)}
				>
					{file.content.slice(0, FILE_PREVIEW_CHARS)}
					{file.content.length > FILE_PREVIEW_CHARS ? `\n${t("chat.context.previewTruncated")}` : ""}
				</pre>
			</Collapse>
		</Card>
	);
}

/** A prompt longer than this, or of more lines, starts folded (Orca's `native-chat-user-message-fold.ts:1-12`). */
const PROMPT_FOLD_CHARS = 600;
const PROMPT_FOLD_LINES = 8;

/** Decided from the text alone, so the row's first layout is already its folded one. */
export function promptFolds(text: string): boolean {
	return text.length > PROMPT_FOLD_CHARS || text.split("\n").length > PROMPT_FOLD_LINES;
}

/**
 * A long prompt shows its first lines and "Show full message" (Orca's `NativeChatUserMessageFold.tsx`); one the clip
 * already fits (a long line of short words, measured once laid out) draws no button.
 */
function PromptFold({ message, text, children }: { message: AgentMessage; text: string; children: ReactNode }) {
	if (!promptFolds(text)) return <>{children}</>;
	const id = messageIdentity(message);
	return (
		<LongPrompt foldKey={id === undefined ? undefined : `prompt:${id}`} text={text}>
			{children}
		</LongPrompt>
	);
}

function LongPrompt({ foldKey, text, children }: { foldKey?: string; text: string; children: ReactNode }) {
	const t = useT();
	const { open, setOpen } = useDisclosure(foldKey, false);
	const [fits, setFits] = useState(false);
	const clipRef = useRef<HTMLDivElement>(null);
	const clipId = useId();
	// The Find bar's match inside the fold opens it while the bar looks for it (Orca's find query), until the reader
	// folds it again; the toggle says what is drawn either way.
	const found = useFindMatches(clipRef, text);
	const [refolded, setRefolded] = useState(false);
	useEffect(() => {
		if (!found) setRefolded(false);
	}, [found]);
	const openedByFind = found && !refolded;
	const folded = !fits && !open && !openedByFind;
	useLayoutEffect(() => {
		const clip = clipRef.current;
		// Unmeasured (no layout yet) keeps the fold.
		if (folded && clip && clip.scrollHeight > 0) setFits(clip.scrollHeight <= clip.clientHeight);
	}, [folded]);
	return (
		<>
			<div className="omp-prompt-fold" data-prompt-folded={folded ? "" : undefined} id={clipId} ref={clipRef}>
				{children}
			</div>
			{fits ? null : (
				<div className="mt-1 -mb-1 flex justify-end">
					<Button
						aria-controls={clipId}
						aria-expanded={!folded}
						data-prompt-fold-toggle
						onClick={() => {
							setOpen(folded);
							if (openedByFind) setRefolded(true);
						}}
						size="sm"
						variant="ghost"
					>
						{folded ? t("chat.prompt.showFull") : t("chat.prompt.showLess")}
					</Button>
				</div>
			)}
		</>
	);
}

function ContextBubble({ message }: { message: AgentMessage }) {
	const t = useT();
	const [expanded, setExpanded] = useState(false);
	const isFiles = message.role === "fileMention";
	const isCompaction = message.role === "compactionSummary";
	const tookMs = useSessionStore(s =>
		isCompaction ? compactionTook(s.compactionRuns, message.timestamp) : undefined,
	);
	const { tokensBefore, tokensAfter } = message;
	const savedPercent =
		tokensBefore && tokensAfter !== undefined && tokensAfter < tokensBefore
			? Math.round((1 - tokensAfter / tokensBefore) * 100)
			: 0;
	// One line in plain words: what was done, how long it took (when this window watched it) and how much it freed.
	const label = isCompaction
		? [
				t(compactionDoneKey(message.method)),
				tookMs === undefined ? null : t("chat.context.took", { duration: formatDuration(tookMs) }),
				savedPercent > 0 ? t("chat.context.smaller", { percent: savedPercent }) : null,
			]
				.filter(Boolean)
				.join(" · ")
		: message.role === "branchSummary"
			? t("chat.context.branchSummary")
			: t("chat.context.referencedFiles");
	const methodKey = message.method ? COMPACTION_METHOD_KEYS[message.method] : undefined;
	const count = (tokens: number) => tokens.toLocaleString(uiLocale());
	const facts = [
		methodKey ? t(methodKey) : message.method,
		tokensBefore !== undefined && tokensAfter !== undefined
			? t("chat.context.tokensFromTo", { before: count(tokensBefore), after: count(tokensAfter) })
			: tokensBefore
				? t("chat.context.tokensFrom", { tokens: count(tokensBefore) })
				: null,
	]
		.filter(Boolean)
		.join(" · ");
	const Icon = isFiles ? FileText : message.role === "branchSummary" ? GitBranch : Archive;

	if (isFiles) {
		return (
			<div className="omp-context-turn px-6 py-3">
				<div className={cx(CONTEXT_CARD_CLASS, "px-3 py-2.5")}>
					<div className="mb-1.5 flex items-center gap-1.5 text-sc-sm font-medium text-(--sc-text-muted)">
						<Icon aria-hidden className="size-(--sc-icon-sm) shrink-0" />
						{label}
					</div>
					<div className="space-y-1.5">
						{(message.files ?? []).map(file => (
							<MentionedFile file={file} key={file.path} />
						))}
					</div>
				</div>
			</div>
		);
	}

	const hasBody =
		message.role === "branchSummary"
			? Boolean(message.summary)
			: Boolean(message.shortSummary || typeof message.warning === "string" || message.summary || facts);

	return (
		<div className="omp-context-turn px-6 py-3">
			<div className="omp-transcript-content flex min-w-0 flex-col gap-2">
				<DividerRow icon={<Icon className="size-(--sc-icon-sm)" />} label={label} />
				{hasBody ? (
					<div className="omp-context-detail">
						{message.role === "branchSummary" ? (
							// The summary is the whole card: stock's branch summary has no short form.
							<div className={PREVIEW_SCROLL_LG}>
								<MarkdownRenderer content={message.summary ?? ""} />
							</div>
						) : (
							<>
								{message.shortSummary && <MarkdownRenderer content={message.shortSummary} />}
								{typeof message.warning === "string" && (
									<InlineNotice live title={message.warning} tone="warning" />
								)}
								{(message.summary || facts) && (
									<>
										<DisclosureButton
											chevronClassName="size-(--sc-icon-sm) text-(--sc-text-subtle)"
											className="-ms-1.5 mt-1 min-h-7 rounded-(--sc-radius-sm) px-1.5 text-sc-sm text-(--sc-text-muted) transition-colors duration-(--sc-duration-instant) hover:bg-(--sc-hover) hover:text-(--sc-text-secondary) aria-expanded:text-(--sc-text-secondary)"
											inline
											onToggle={() => setExpanded(open => !open)}
											open={expanded}
										>
											{t("chat.context.details")}
										</DisclosureButton>
										<Collapse className="flow-root" open={expanded}>
											{facts ? (
												<div className="mt-2 text-sc-xs text-(--sc-text-subtle)" data-compaction-facts>
													{facts}
												</div>
											) : null}
											{message.summary ? (
												<div className={cx("mt-2", PREVIEW_SCROLL_LG)}>
													<MarkdownRenderer content={message.summary} />
												</div>
											) : null}
										</Collapse>
									</>
								)}
							</>
						)}
					</div>
				) : null}
			</div>
		</div>
	);
}

/** Format a message snippet into a Markdown blockquote for the active session's composer. */
function formatMessageQuote(text: string): string {
	const trimmed = text.trim();
	if (!trimmed) return "";
	return `${trimmed
		.split(/\r?\n/)
		.map(line => (line.trim() ? `> ${line}` : ">"))
		.join("\n")}\n\n`;
}

/**
 * Message actions (time, copy, quote, branch). The time shows unless it repeats the message before it; the buttons
 * sit inside a compact hover/focus-revealed hairline tray (opacity + :focus-within, never display:none) with
 * ArrowLeft/ArrowRight/Home/End keyboard roving between actions. Placed by CSS (`.omp-message-actions`) beside a
 * user's bubble or in the action row a turn reserves in its own bottom padding, so revealing them moves nothing.
 */
function MessageActions({
	className,
	copyText,
	onQuote,
	onBranch,
	branchDisabled,
	timestamp,
	clockRepeats,
	latest = false,
}: {
	className: string;
	/** The newest reply's row: shown without hover (Orca's latest response). */
	latest?: boolean;
	/** The message's text, built when the user copies it. */
	copyText: () => string;
	/** Quotes this message into the active composer. */
	onQuote?: () => void;
	onBranch?: () => void;
	branchDisabled: boolean;
	timestamp: number | string | undefined;
	clockRepeats: boolean;
}) {
	const t = useT();
	// On touch a tap reveals this row (sticky :hover / :focus-within), and the next scroll-stop tap can land in
	// it: Quote and Branch wait in the ⋯ menu there, never directly under a tap.
	const touch = useShellInput() === "touch";
	const handleToolbarKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
		const buttons = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
		if (buttons.length < 2) return;
		const current = buttons.indexOf(event.target as HTMLButtonElement);
		if (current < 0) return;
		event.preventDefault();
		const next =
			event.key === "Home"
				? 0
				: event.key === "End"
					? buttons.length - 1
					: (current + (event.key === "ArrowRight" ? 1 : -1) + buttons.length) % buttons.length;
		buttons[next]?.focus();
	};
	const touchMenuItems = [
		...(onQuote
			? [
					{
						id: "quote",
						label: t("addToChat.label"),
						icon: Quote,
						onSelect: onQuote,
					},
				]
			: []),
		...(onBranch
			? [
					{
						id: "branch",
						label: t("chat.branchFromHere"),
						icon: GitBranch,
						disabled: branchDisabled,
						onSelect: onBranch,
					},
				]
			: []),
	];
	return (
		// select-none: a selection through the turn copies the message, never its clock.
		<div className={cx("omp-message-actions", className)} data-latest-response={latest || undefined}>
			<MessageTimestamp repeats={clockRepeats} value={timestamp} />
			<div
				aria-label={t("chat.transcript.label")}
				className="omp-message-actions-tray"
				onKeyDown={handleToolbarKeyDown}
				role="toolbar"
			>
				<CopyButton label={t("chat.copyMessage")} text={copyText} />
				{touch ? (
					touchMenuItems.length > 0 ? (
						<MenuButton
							align="end"
							icon={<MoreHorizontal />}
							items={touchMenuItems}
							label={t("panel.more")}
							size="sm"
						/>
					) : null
				) : (
					<>
						{onQuote && <IconButton icon={<Quote />} label={t("addToChat.label")} onClick={onQuote} size="sm" />}
						{onBranch && (
							<IconButton
								className="disabled:cursor-wait"
								disabled={branchDisabled}
								icon={<GitBranch />}
								label={t("chat.branchFromHere")}
								onClick={onBranch}
								size="sm"
							/>
						)}
					</>
				)}
			</div>
		</div>
	);
}

// The CI result and the computer-use notice are rare status lines: their own chunk, off the phone's first screen
// (scripts/check-main-bundle.ts), loaded in the first idle moment. Before it, a line of the event row's own height
// holds their place, so nothing under them moves.
const eventLinePlace = () => <div aria-hidden className="min-h-8" />;
const ciLine = idleChunk(() => import("./CiNote").then(module => module.CiNote), eventLinePlace);
const skillReview = idleChunk(
	() => import("./SkillReviewNote").then(module => module.SkillReviewNote),
	() => null,
);
const computerUseLine = idleChunk(
	() => import("./ComputerUseNote").then(module => module.ComputerUseNote),
	eventLinePlace,
);

/** Prepare every status line and dedicated card before drawing a complete stored transcript. */
export function preloadStatusLines(): Promise<unknown> {
	return Promise.all([ciLine.preload(), computerUseLine.preload(), preloadCustomMessageCard()]);
}

/**
 * Whether a message's own row draws its action row, and so its clock: a prompt, a reply with something besides tool
 * calls (or its failure), a generic extension message. A card, a note, a tool-only reply and a message that renders
 * nothing draw none. MessageBubble decides its chrome by it; the transcript compares clocks only among rows that draw one.
 */
export function drawsMessageActions(message: AgentMessage): boolean {
	switch (message.role) {
		case "bashExecution":
		case "pythonExecution":
		case "branchSummary":
		case "compactionSummary":
		case "fileMention":
		case "toolResult":
		case "developer":
			return false;
		case "custom":
		case "hookMessage":
			return !(
				message.display === false ||
				isRestartNote(message.customType) ||
				message.customType === "recap" ||
				message.customType === MAIL_CUSTOM_TYPE ||
				message.customType === MEMORY_RECALL_MESSAGE_TYPE ||
				message.customType === COMPUTER_USE_NOTICE_TYPE ||
				message.customType === CI_MESSAGE_TYPE ||
				isCustomMessageCardType(message.customType) ||
				parseTodoReminder(message) !== null
			);
	}
	if (parseTodoReminder(message)) return false;
	if (message.role === "user") return true;
	const shown = withoutNoReply(message);
	if (!shown) return false;
	const isAssistant = shown.role === "assistant";
	const silentAbort = isAssistant && isSilentAbort(shown);
	const failure =
		(Boolean(shown.errorMessage) && !silentAbort) ||
		(isAssistant && !silentAbort && (shown.stopReason === "aborted" || shown.stopReason === "error"));
	const content: MessageContent[] = Array.isArray(shown.content)
		? shown.content
		: typeof shown.content === "string"
			? [{ type: "text", text: shown.content }]
			: [];
	const drawsMore = content.some(block =>
		block.type === "text"
			? isRenderableMessageText(block.text)
			: block.type === "thinking"
				? isRenderableMessageText(block.thinking)
				: block.type === "image",
	);
	return drawsMore || failure || Boolean(message.steering);
}

/**
 * One finalized message. User messages are a compact soft bubble on the
 * right; assistant messages are content-first (no bubble) and render text,
 * thinking, images, and tool rows. Standalone toolResult messages are folded
 * into their matching row through the tools store.
 */
export const MessageBubble = memo(function MessageBubble({
	message,
	compact = false,
	indexing = false,
	reaction,
	clockRepeats = false,
	latestResponse = false,
	actionsFollowed = false,
	turnUsage,
	runningIndicator = "spinner",
}: MessageBubbleProps) {
	const t = useT();
	const showTokenUsage = useDisplayPreference("showTokenUsage");
	const rpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const readOnly = useSessionRuntime()?.readOnly;
	const [branching, setBranching] = useState(false);
	const switchPending = useSessionStore(state => state.switchPending !== null);
	const botChat = useBotChat(tabId);
	if (message.role === "bashExecution" || message.role === "pythonExecution") {
		return <ExecutionBubble message={message} />;
	}
	if (message.role === "branchSummary" || message.role === "compactionSummary" || message.role === "fileMention") {
		return <ContextBubble message={message} />;
	}
	if (message.role === "custom" || message.role === "hookMessage") {
		if (message.display === false) return null;
		if (isRestartNote(message.customType)) return <RestartNote message={message} />;
		if (message.customType === "recap") return <RecapCard message={message} />;
		if (message.customType === MAIL_CUSTOM_TYPE)
			return isBotMail(message) || botChat ? <ItemNote message={message} /> : <MailNote message={message} />;
		if (message.customType === MEMORY_RECALL_MESSAGE_TYPE) return <MemoryRecallNote message={message} />;
		if (message.customType === COMPUTER_USE_NOTICE_TYPE) return <computerUseLine.Component message={message} />;
		if (message.customType === CI_MESSAGE_TYPE) return <ciLine.Component message={message} />;
		// Dedicated cards for the TUI customType set; unknown types fall through
		// to the generic label + content bubble below.
		if (isCustomMessageCardType(message.customType)) {
			// Cards inside a work run live in its notes (WorkNotes); here they stand alone.
			return <CustomMessageCard message={message} />;
		}
	}
	if (message.role === "toolResult") return null;
	// A reminder no work run owns: the same line the live card showed, never stock's prompt text.
	const reminder = parseTodoReminder(message);
	if (reminder)
		return (
			<div className="omp-todo-reminder ps-(--sc-editorial-inset) pe-(--sc-editorial-edge)">
				<ul className="omp-transcript-content omp-work-notes-list" aria-label={t("todoPanel.reminder")}>
					<li className="omp-work-notes-item">
						<TodoReminderNote message={message} reminder={reminder} />
					</li>
				</ul>
			</div>
		);
	// Stock's other developer messages (plan-mode, checkpoint, auto-continue prompts) are for the model only.
	if (message.role === "developer") return null;
	// Defense-in-depth: any bare NO_REPLY that bypassed ChatStream (ProcessGroup/StepGroups, SubagentTranscript, remote
	// views) draws nothing, while keeping any tool calls or other words beside it.
	const shown = withoutNoReply(message);
	if (!shown) return null;

	const isUser = message.role === "user";
	const sent: MessageContent[] = Array.isArray(shown.content)
		? shown.content
		: typeof shown.content === "string"
			? [{ type: "text", text: shown.content }]
			: [];
	const raw = isUser ? attachedBlocks(sent) : sent;
	// A transcript read back from another backend's stored conversation holds what its lane sent around the owner's
	// words (the bot note after them, a worker contract ahead): the bubble shows the words alone (#252).
	const content: MessageContent[] =
		isUser && raw.some(block => block.type === "text" && withoutLaneWrappers(block.text) !== block.text)
			? raw.flatMap((block): MessageContent[] => {
					if (block.type !== "text") return [block];
					const text = withoutLaneWrappers(block.text);
					return text === block.text ? [block] : text.trim() ? [{ ...block, text }] : [];
				})
			: raw;
	const first = content[0];
	const mail = isUser && first?.type === "text" ? readMailPrefix(first.text) : null;
	if (mail) {
		const remaining = mail.rest ? [{ type: "text" as const, text: mail.rest }, ...content.slice(1)] : [];
		const gallery = messageGallery(content, t("chat.attachedImage"));
		return (
			<>
				<AgentCommunication
					id={mail.id ?? `mail:${message.timestamp}:${mail.from}`}
					from={mail.from}
					session={mail.session}
					kind={mail.kind}
					text={mail.body}
				>
					<MarkdownRenderer content={mail.body} />
					{!mail.rest &&
						content
							.slice(1)
							.map((part, i) =>
								part.type === "image" ? (
									<InlineImage key={i} gallery={gallery} image={part} />
								) : part.type === "text" ? (
									<MarkdownRenderer key={i} content={part.text} />
								) : null,
							)}
				</AgentCommunication>
				{remaining.length > 0 && <MessageBubble indexing={indexing} message={{ ...message, content: remaining }} />}
			</>
		);
	}
	const isAssistant = message.role === "assistant";
	const isSteering = Boolean(message.steering);
	// Stock renders nothing for a silent abort (pi-coding-agent session/transcript/transcript-render-helpers.ts):
	// no "Stopped", no error.
	const silentAbort = isAssistant && isSilentAbort(message);
	const stopped = isAssistant && !silentAbort && message.stopReason === "aborted";
	const timestamp = message.timestamp;
	// User delegations (`^provider/model`, persisted as <model …/> tags) render
	// as atomic chips; the raw tags/selectors are stripped from the body text.
	// Computed inline (no hook) because this component early-returns above.
	// A message another session's agent sent arrives wrapped (`parseAgentMessage`): show its body and who sent it.
	const agentMessages = isUser
		? content.map(block => (block.type === "text" ? readAgentPrompt(block.text) : null))
		: [];
	const agentSent = agentMessages.find(agent => agent !== null) ?? null;
	const userMentions = (() => {
		if (!isUser) return { chips: [] as ModelMentionChip[], blocks: content, files: [] as PromptFile[], foldText: "" };
		const chips: ModelMentionChip[] = [];
		const files: PromptFile[] = [];
		const body: string[] = [];
		const blocks = content.map((block, index) => {
			if (block.type !== "text") return block;
			const extracted = extractModelMentions(agentMessages[index]?.body ?? block.text);
			chips.push(...extracted.chips);
			// Files the prompt attached show as cards under it; a line that only named them leaves the text.
			const attached = splitAttachedMentions(extracted.body);
			// File cards sit outside the fold. Their paths must not fold a short or empty prompt.
			if (attached.text) body.push(attached.text);
			const inText = new Set(extractFileMentions(attached.text));
			for (const path of attached.paths)
				if (!files.some(file => file.path === path)) files.push({ path, inText: inText.has(path) });
			return { ...block, text: replaceFileMentions(attached.text, mentionLink) };
		});
		return { chips, blocks, files, foldText: body.join("\n\n") };
	})();
	const userGallery = isUser ? messageGallery(content, t("chat.attachedImage")) : [];
	const customLabel =
		message.role === "custom" || message.role === "hookMessage"
			? (message.customType ?? t("chat.extensionMessage"))
			: null;

	const messageText = () =>
		content
			.filter((block): block is Extract<MessageContent, { type: "text" }> => block.type === "text")
			.map(block => (isUser ? promptDisplayText(block.text) : stripVisualDirectiveLines(block.text)))
			.filter(Boolean)
			.join("\n\n");

	const handleBranch = async () => {
		if (branching || switchPending) return;
		setBranching(true);
		try {
			const result = await forkSessionFromMessageInNewTab(message, rpc, tabId);
			if (result === "saved") toast({ variant: "warning", message: t("chat.branchSaved") });
		} catch (cause) {
			toastError({ title: t("sessionTree.forkFailed"), error: cause });
		} finally {
			setBranching(false);
		}
	};

	const onBranch = readOnly || botChat ? undefined : () => void handleBranch();

	const handleQuote = () => {
		const quote = formatMessageQuote(messageText());
		if (!quote || !tabId) return;
		void handToComposer({ tabId }, { text: quote, mode: "append" }).catch(() =>
			toast({ variant: "error", message: t("composerTarget.failed") }),
		);
	};

	const hasQuoteText = content.some(block => block.type === "text" && isRenderableMessageText(block.text));

	if (botChat && !stopped && quietMarker(message)) return <QuietReply text={messageText()} />;

	if (isUser) {
		const prompt = (
			<div className={agentSent ? "group min-w-0" : "omp-user-turn group flex justify-end px-6 py-2.5"}>
				<div
					className={
						agentSent
							? "relative min-w-0"
							: "omp-user-bubble relative min-w-0 rounded-(--sc-radius-xl) px-3.5 py-2.5 text-sc-lg text-(--sc-text)"
					}
				>
					{reaction ? (
						<span
							aria-label={reaction}
							className="omp-user-reaction absolute -top-3 -left-3 flex size-7 items-center justify-center rounded-full border border-(--sc-line) bg-(--sc-surface-popover) text-sc-md shadow-(--sc-shadow-sm)"
							role="img"
						>
							{reaction}
						</span>
					) : null}
					{(isSteering || message.promptFrom || message.fromOtherViewer || userMentions.chips.length > 0) && (
						<div className="mb-1.5 flex flex-wrap items-center gap-1.5">
							{isSteering && <Badge variant="info">{t("chat.steering")}</Badge>}
							{(message.promptFrom || message.fromOtherViewer) && (
								<span data-prompt-from className="text-sc-xs text-(--sc-text-muted)">
									{t("chat.promptFrom", { device: message.promptFrom ?? t("chat.promptFromOtherDevice") })}
								</span>
							)}
							{userMentions.chips.map((chip, chipIndex) => {
								const name = chip.name ?? chip.selector ?? (chip.agent ? `@${chip.agent}` : "");
								return (
									<span key={chipIndex} title={t("chat.delegatedTo", { name })}>
										<Badge variant="accent">{name}</Badge>
									</span>
								);
							})}
						</div>
					)}
					<PromptFold message={message} text={agentSent ? "" : userMentions.foldText}>
						{userMentions.blocks.map((block, i) => {
							if (block.type === "text") {
								if (block.text.trim() === "") return null;
								return (
									<div key={i} className="omp-user-text">
										<MarkdownRenderer content={block.text} userText />
									</div>
								);
							}
							if (block.type === "image") {
								return <InlineImage key={i} gallery={userGallery} image={block} />;
							}
							return null;
						})}
					</PromptFold>
					<PromptFiles files={userMentions.files} />
				</div>
				{!indexing && (
					<MessageActions
						branchDisabled={branching || switchPending}
						clockRepeats={clockRepeats}
						className="omp-user-actions"
						copyText={messageText}
						onBranch={onBranch}
						onQuote={hasQuoteText && tabId ? handleQuote : undefined}
						timestamp={timestamp}
					/>
				)}
			</div>
		);
		return agentSent ? (
			<AgentCommunication
				id={`agent:${agentSent.session || agentSent.from}:${message.timestamp}`}
				from={agentSent.from}
				session={agentSent.session}
				kind="message"
				text={agentSent.body}
			>
				{prompt}
			</AgentCommunication>
		) : (
			prompt
		);
	}

	// Assistant / system: render block by block.
	const blocks: ReactNode[] = [];
	const replyGallery = messageGallery(content, t("chat.attachedImage"));
	let thoughts = 0;
	for (const block of content) {
		switch (block.type) {
			case "text": {
				if (isRenderableMessageText(block.text)) {
					blocks.push(<ChatMarkdown key={blocks.length} content={block.text} />);
				}
				break;
			}
			case "thinking": {
				if (isRenderableMessageText(block.thinking)) {
					blocks.push(
						<ReasoningRow
							disclosureKey={reasoningDisclosureKey(message.timestamp, thoughts++)}
							key={blocks.length}
							text={block.thinking}
						/>,
					);
				}
				break;
			}
			case "toolCall": {
				blocks.push(
					a2uiToolArgs(block.name, block.arguments) ? (
						<A2uiChatCard
							block={block}
							key={toolEntryKey(block)}
							live={!readOnly}
							toolCallId={toolEntryKey(block)}
						/>
					) : (
						<ToolCardWithResult key={toolEntryKey(block)} call={block} runningIndicator={runningIndicator} />
					),
				);
				break;
			}
			case "image": {
				blocks.push(<InlineImage key={blocks.length} gallery={replyGallery} image={block} />);
				break;
			}
		}
	}
	const failure =
		(Boolean(message.errorMessage) && !silentAbort) || stopped || (isAssistant && message.stopReason === "error");
	if (blocks.length === 0 && !failure && !customLabel && !isSteering) return null;

	// Tool-only messages and messages nested inside an expanded Process group
	// carry no message actions: tool-only copy would be empty, and the Process
	// disclosure owns the grouped chrome and branch point.
	const compactChrome = indexing || compact || !drawsMessageActions(message);
	const route = readClaudeApiRoute(message.claudeApiRoute);

	return (
		<div
			className={cx(
				"group relative flex px-6",
				!compactChrome && "omp-assistant-turn",
				compactChrome && "omp-assistant-turn--compact",
				compactChrome ? "py-1.5" : "py-3",
			)}
			data-actions-followed={(!compactChrome && latestResponse && actionsFollowed) || undefined}
		>
			<div className="omp-transcript-content min-w-0">
				{customLabel && <div className="mb-1.5 text-sc-xs font-medium text-(--sc-text-muted)">{customLabel}</div>}
				{isSteering && (
					<div className="mb-2">
						<Badge variant="info">{t("chat.steeringResponse")}</Badge>
					</div>
				)}
				{blocks}
				{failure && (
					<TurnErrorNotice
						claudeRoute={route?.provider === message.provider ? route : undefined}
						errorMessage={message.errorMessage}
						stopReason={message.stopReason}
						timestamp={message.timestamp}
					/>
				)}
				{isAssistant &&
					!route?.refusal &&
					typeof message.provider === "string" &&
					(route?.provider === message.provider ||
						(!failure && message.stopReason !== "error" && message.stopReason !== "aborted")) &&
					modelProviderGroup(message.provider) === "anthropic-api-key" && (
						<div data-claude-key-used={message.provider} className="mt-1 text-sc-xs text-(--sc-text-subtle)">
							{t("chat.claudeApi.used", { key: claudeApiKeyLabel(message.provider, undefined, t) })}
							{route?.provider === message.provider &&
								route.skipped.map(({ provider, reason }) => (
									<span key={provider} className="ml-2">
										{t("chat.claudeApi.skipped", {
											key: claudeApiKeyLabel(provider, undefined, t),
											reason: t(`chat.claudeApi.${reason}`),
										})}
									</span>
								))}
						</div>
					)}
				<UsageRow message={message} />
				{/* Nothing is said twice: where the detailed row above is on and has this reply's figures, it is the line. */}
				{turnUsage && !compactChrome && !(showTokenUsage && readUsage(message)) && <TurnMeta usage={turnUsage} />}
				{latestResponse && !compactChrome && !readOnly && !switchPending && !failure && tabId && (
					<skillReview.Component key={messageIdentity(message)} tabId={tabId} />
				)}
			</div>
			{!compactChrome && (
				<MessageActions
					branchDisabled={branching || switchPending}
					clockRepeats={clockRepeats}
					className="omp-assistant-actions"
					copyText={messageText}
					latest={latestResponse}
					onBranch={isAssistant ? onBranch : undefined}
					onQuote={hasQuoteText && tabId ? handleQuote : undefined}
					timestamp={timestamp}
				/>
			)}
		</div>
	);
});
