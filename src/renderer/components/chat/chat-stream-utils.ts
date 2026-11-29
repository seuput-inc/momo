/**
 * ChatStream pure helpers: transcript row construction, todo snapshot
 * interleaving, and timeline marker derivation. Extracted verbatim from
 * ChatStream.tsx so the renderer keeps only its UI and state wiring.
 */

import { elementScroll, type VirtualItem, type Virtualizer } from "@tanstack/react-virtual";
import { A2UI_TOOL } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { asyncResultJobs } from "../../../shared/async-results";
import type { AgentMessage, MessageContent } from "../../../shared/rpc-types";
import { messageIdentity } from "../../lib/message-identity";
import { isRenderableMessageText, messageDisplayText, messageText, splitReaction } from "../../lib/messages";
import type { ReadGroupEntry, ReadGroupUsage } from "../../lib/read-group";
import type { TodoSnapshot } from "../../stores/todo";
import { type ToolEntry, toolEntryKey } from "../../stores/tools";
import type { TranscriptDetail } from "../../stores/ui";
import { isCustomMessageCardType } from "./CustomMessageCard";
import { completionFailureCount, deliveredJobCalls, isCompletionMessage, isRestartNotice } from "./completion-events";
import { repeatsAnswer } from "./repeated-answer";
import { parseTodoReminder } from "./todo-reminder";
import { isSilentAbort, isWorkReply, messageTimestampMs, presentNarrationAsAnswer } from "./work/work-turn";
import { skillPromptName } from "./work/work-view";

interface ProcessMeta {
	stepCount: number;
	failedEvents: number;
	toolCallIds: string[];
	toolNames: string[];
	/** Timestamp of stock's empty aborted reply; partial content means the model, not a tool, was cut. */
	stoppedAt?: number;
	/** Todo changes belong to this work run permanently, including after completion. */
	todoSnapshots?: readonly TodoSnapshot[];
	notes?: readonly AgentMessage[];
	/** Skills the `/skill:` prompts (or injected skill prompts) that began this run named; the card lists them as used. */
	skills?: readonly string[];
	/** User turn boundary, including user messages hidden from the rendered transcript. */
	turnStartedAt?: number;
}

type TimelineState = "done" | "running" | "error" | "launch";

export interface TimelineMarkerSeed {
	state: TimelineState;
	timestamp?: number | string;
	toolIds: string[];
}

export interface ConversationAnchor {
	key: string;
	rowIndex: number;
	preview: string;
	/** Short excerpt of the assistant's reply for this turn, shown below the prompt in the rail hover card. */
	replyPreview?: string;
	timestamp?: number | string;
}

const CONVERSATION_PREVIEW_LIMIT = 180;

/** Slack still counted as "the live edge" when deciding whether to follow the tail.
 * A single CSS pixel was brittle: row re-measurement, font loading and fractional
 * scrollTop routinely leave a few pixels under the last row, which read as "the
 * user scrolled away" and stopped all tail following. */
export const LIVE_EDGE_SLACK_PX = 24;

/** True at the live edge, within the tail-following slack. */
export function isTranscriptAtLiveEdge(metrics: {
	scrollHeight: number;
	scrollTop: number;
	clientHeight: number;
}): boolean {
	return metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight < LIVE_EDGE_SLACK_PX;
}

/** Direction of the reader's last viewport gesture: `true` toward the tail, `false`
 * away from it, `null` when the movement was not attributed to a gesture at all (a
 * restored view, a scrollbar press, a touch flick). */
export type GestureTowardTail = boolean | null;

/** Re-engaging the tail is a claim about reader intent, so it takes a gesture toward
 * the tail rather than a viewport that merely happens to sit there. A tail-follow
 * write that slips into the same frame as an upward gesture lands at the live edge;
 * re-pinning from that position clears the gesture latch, every later append then
 * follows the tail again, and the view the reader just took is lost for the rest of
 * the run. Unattributed moves stay unpinned — releasing a drag or a flick at the edge
 * is the gesture that re-engages there. */
export function shouldRePinTranscript(gestureTowardTail: GestureTowardTail, atLiveEdge: boolean): boolean {
	return atLiveEdge && gestureTowardTail === true;
}

/** Puts the transcript at its live edge with one offset write — the only way the
 * follower may move the viewport. Never `scrollToEnd()`: TanStack runs it as an index
 * scroll whose reconcile loop re-targets the bottom on every frame the content grows,
 * for up to five seconds, and no reader gesture cancels it. Mid-stream the tail grows
 * every frame, so the loop is nearly always live, and a wheel-up landing inside it was
 * dragged straight back to the bottom by the next chunk. An offset scroll's reconcile
 * keeps its first target and only settles sub-pixel rounding, so after this write the
 * gesture-vetoed follow paths in ChatStream are the only thing that chases the tail. */
export function scrollTranscriptToTail(
	virtualizer: { scrollToOffset(offset: number): void },
	viewport: { scrollHeight: number; clientHeight: number },
): void {
	virtualizer.scrollToOffset(viewport.scrollHeight - viewport.clientHeight);
}

/** The last offset a transcript write aimed the view at, and that write's place in the sequence of writes. */
interface TranscriptWrite {
	seq: number;
	to: number;
}

let writeSeq = 0;
const lastWrites = new WeakMap<object, TranscriptWrite>();

/**
 * The transcript virtualizer's scroll writer: stock's, then its offset set to where the view now is. The virtualizer
 * learns a written offset only from the next scroll event, and a row measured before it (same frame: the page of
 * older history moving the view down by its height, a hold, a tail follow) was compensated from the old offset: on a
 * phone's fling that is still near the page's top, and the compensation wrote the view back up by the whole page.
 * Its own adjustments (`adjustments` set) already move the offset themselves; a smooth scroll arrives over frames.
 * Every write is remembered (`readerMoved` tells the reader's scrolling from them).
 */
export function transcriptScrollTo<T extends Element>(
	offset: number,
	options: { adjustments?: number; behavior?: ScrollBehavior },
	instance: Virtualizer<T, Element>,
): void {
	elementScroll(offset, options, instance);
	lastWrites.set(instance, { seq: ++writeSeq, to: Math.max(0, offset + (options.adjustments ?? 0)) });
	if (!options.adjustments && options.behavior !== "smooth") instance.scrollOffset = Math.max(0, offset);
}

/** Where a hold left the view: its offset then and the last write it had seen. */
export interface ViewMark {
	seq: number;
	offset: number;
}

export function viewMark<T extends Element>(instance: Virtualizer<T, Element>): ViewMark {
	return { seq: lastWrites.get(instance)?.seq ?? 0, offset: instance.scrollOffset ?? 0 };
}

/**
 * The reader scrolled since `mark`: the view is neither where the hold left it nor where a write since put it. A hold
 * that keeps a row in place (a page of older history, a row that changed under the reader) aims at where that row sat
 * when it began, so past this point it would undo the reader's own scrolling: a phone's fling, which goes on after
 * the finger lifts and so after the gesture that lets go of a hold, was pulled back every frame (296 px a step).
 */
export function readerMoved<T extends Element>(instance: Virtualizer<T, Element>, mark: ViewMark): boolean {
	const write = lastWrites.get(instance);
	const expected = write && write.seq > mark.seq ? write.to : mark.offset;
	return Math.abs((instance.scrollOffset ?? 0) - expected) > 1;
}

/**
 * Which measured rows the transcript compensates (the virtualizer's `shouldAdjustScrollPositionOnItemSizeChange`):
 * stock's rule, a first measurement of a row that starts above the view and a new measurement of a row wholly above
 * it, without stock's exception for a view moving up. That exception left a row above the view that measured again
 * (it mounted again at another height, its card or picture settled) moving the reader's text by its change while
 * they scrolled up: 431 px in one frame of a fling from the tail of a streaming reply. A row the view's top cuts
 * through still grows below the fold untouched, as a streaming reply does.
 */
export function compensateRowsAbove<T extends Element>(
	item: VirtualItem,
	_delta: number,
	instance: Virtualizer<T, Element>,
): boolean {
	const top = (instance.scrollOffset ?? 0) + instance.scrollAdjustments;
	// The size it measured last, as stock reads it: the item's own `size` can still be the estimate.
	const size = instance.itemSizeCache.get(item.key);
	return size === undefined ? item.start < top : item.start + size <= top;
}

/**
 * The rows to render for a virtual range: every row on screen, the overscan rows
 * already mounted, and at most `budget` overscan rows not mounted yet, nearest to
 * the viewport first (above before below at the same distance). `deferred` says
 * overscan rows were held back for a later frame.
 *
 * A history page prepend or one long wheel step brings a whole overscan's worth of
 * finished work cards into range at once, and mounting them all in one commit
 * made a frame of their script, style and layout. On-screen rows never wait.
 */
export function progressiveRange(
	range: { startIndex: number; endIndex: number; overscan: number; count: number },
	keyAt: (index: number) => string,
	mounted: ReadonlySet<string>,
	budget: number,
): { indexes: number[]; deferred: boolean } {
	let admitted = 0;
	let deferred = false;
	const chosen = new Set<number>();
	const consider = (index: number) => {
		if (index < 0 || index >= range.count) return;
		if (mounted.has(keyAt(index))) chosen.add(index);
		else if (admitted < budget) {
			admitted++;
			chosen.add(index);
		} else deferred = true;
	};
	for (let distance = 1; distance <= range.overscan; distance++) {
		consider(range.startIndex - distance);
		consider(range.endIndex + distance);
	}
	const indexes: number[] = [];
	const first = Math.max(0, range.startIndex - range.overscan);
	const last = Math.min(range.count - 1, range.endIndex + range.overscan);
	for (let index = first; index <= last; index++)
		if ((index >= range.startIndex && index <= range.endIndex) || chosen.has(index)) indexes.push(index);
	return { indexes, deferred };
}

/**
 * How far from the end of the transcript a live commit can hand over rows, and
 * the largest growth that still reads as one turn. A wider jump is a hydrate or
 * a page of history arriving.
 */
export const ROW_ENTRANCE_TAIL_ROWS = 6;

export interface MountedTranscriptRow {
	index: number;
	key: string;
}

/** Which mounted transcript a tab shows: `generation` changes when its session does, which remounts it. */
export interface TranscriptIdentity {
	sessionId: string;
	generation: number;
}

/**
 * The transcript for the tab's current session id. A switch to another session is a new transcript.
 * A tab only learning its first id ("" until get_state lands) keeps the one it shows, since nothing in it
 * belonged to another session: on a loaded machine the id lands after the empty transcript's first-run
 * setup is up, and remounting there dropped a provider sign-in in flight.
 */
export function nextTranscriptIdentity(current: TranscriptIdentity, sessionId: string): TranscriptIdentity {
	if (current.sessionId === sessionId) return current;
	return { sessionId, generation: current.sessionId === "" ? current.generation : current.generation + 1 };
}

/** Bookkeeping for which rows have already been treated as arriving content. */
export interface RowEntranceState {
	sessionId: string | undefined;
	rowCount: number;
	seen: Set<string>;
}

export interface RowEntrancePass {
	sessionId: string | undefined;
	/**
	 * Whether this commit grew the transcript out of a live run. Hydration and
	 * pagination replace the message list without announcing an arrival, so a
	 * restored view must never cascade.
	 */
	live: boolean;
	rowKeys: readonly string[];
	mounted: readonly MountedTranscriptRow[];
}

export function createRowEntranceState(sessionId: string | undefined, rowKeys: readonly string[]): RowEntranceState {
	return { sessionId, rowCount: rowKeys.length, seen: new Set(rowKeys) };
}

/**
 * Claim the mounted rows whose content just arrived at the tail.
 *
 * Rows are recycled through the viewport, so mounting is not an arrival: an
 * entrance keyed on mount replays on every scroll, which is what made the
 * transcript's entrance motion unusable. A claim therefore needs a live run, a
 * row set that moved by one turn's worth at most, a slot at the end of the
 * transcript, and a key that has never been mounted before.
 */
export function claimRowEntrances(state: RowEntranceState, pass: RowEntrancePass): string[] {
	const { sessionId, live, rowKeys, mounted } = pass;
	if (state.sessionId !== sessionId) {
		// Switching sessions restores a view; none of it is content arriving.
		state.sessionId = sessionId;
		state.rowCount = rowKeys.length;
		state.seen = new Set(rowKeys);
		return [];
	}
	const jumped = Math.abs(rowKeys.length - state.rowCount) > ROW_ENTRANCE_TAIL_ROWS;
	state.rowCount = rowKeys.length;
	const tailFrom = rowKeys.length - 1 - ROW_ENTRANCE_TAIL_ROWS;
	const admitting = live && !jumped;

	const claims: string[] = [];
	for (const row of mounted) {
		if (state.seen.has(row.key)) continue;
		state.seen.add(row.key);
		if (!admitting || row.index < tailFrom) continue;
		claims.push(row.key);
	}
	return claims;
}

/** A todo reminder and the answer to it that said nothing the answer above did not (`foldRepeatedAnswers`). */
export interface FoldedRepeat {
	reminder: AgentMessage;
	answer: AgentMessage;
}

export type HistoryRow =
	| {
			kind: "message";
			message: AgentMessage;
			reaction?: string;
			/**
			 * A chat row inside a running turn: text a reply wrote beside its tool calls (cut from the message whose calls
			 * the work card above it holds), or a steer the person sent while the run worked. The run goes on after it: the
			 * card above stays the live one until the next reply streams, notes still join the run, and the turn stays one.
			 */
			inRun?: true;
			/** Reminder turns that only repeated this answer: shown as one folded line under it, not as answers. */
			repeats?: FoldedRepeat[];
	  }
	| { kind: "readGroup"; entries: ReadGroupEntry[]; usage?: ReadGroupUsage[] }
	| ({ kind: "process"; messages: AgentMessage[] } & ProcessMeta)
	| { kind: "todoSnapshot"; entry: TodoSnapshot };

/** Virtualized row: finalized history or one of the live streaming rows. */
export type Row =
	| HistoryRow
	| { kind: "streaming"; message: AgentMessage }
	| { kind: "pending" }
	| { kind: "expander"; count: number };
function messageKey(message: AgentMessage): string {
	const identity = messageIdentity(message);
	if (identity) return identity;
	const firstTool = messageContent(message).find(block => block.type === "toolCall");
	if (firstTool?.type === "toolCall") return toolEntryKey(firstTool);
	return `${message.role}-${String(message.timestamp ?? "untimed")}`;
}

function transcriptRowBaseKey(row: Row): string {
	switch (row.kind) {
		case "message":
			return `message-${messageKey(row.message)}`;
		case "process":
			// Compact mode may replace one live assistant row with a process row,
			// or split it into process + answer rows. Key the first finalized row
			// by the same assistant identity so the viewport anchor survives both.
			return `message-${messageKey(row.messages[0]!)}`;
		case "readGroup":
			return `read-${row.entries.map(entry => entry.toolKey).join("-")}`;
		case "todoSnapshot":
			return `todo-snapshot-${row.entry.id}`;
		case "streaming":
			// message_start and message_end carry the same assistant identity.
			// Reusing it prevents the virtualizer from replacing one huge measured
			// streaming row with a fresh 72px estimate, briefly clamping scrollTop
			// to the end before the finalized row is measured.
			return `message-${messageKey(row.message)}`;
		case "pending":
			return row.kind;
		case "expander":
			return "pre-compaction-expander";
	}
}

export function buildTranscriptRowKeys(rows: readonly Row[]): string[] {
	const occurrences = new Map<string, number>();
	return rows.map(row => {
		const base = transcriptRowBaseKey(row);
		const occurrence = occurrences.get(base) ?? 0;
		occurrences.set(base, occurrence + 1);
		return occurrence === 0 ? base : `${base}-${occurrence}`;
	});
}

function sameRowField(a: unknown, b: unknown): boolean {
	return (
		Object.is(a, b) ||
		(Array.isArray(a) &&
			Array.isArray(b) &&
			a.length === b.length &&
			a.every((value, index) => Object.is(value, b[index])))
	);
}

/**
 * Rebuilt rows that say exactly what their previous build said (same kind, every
 * field the same value, arrays element for element) keep the previous object, so
 * memoized row components skip them. A history page prepend or a live tail update
 * rebuilds every row while the rows already on screen are unchanged.
 */
export function reuseTranscriptRows<T extends Row>(
	previous: ReadonlyMap<string, T>,
	rows: readonly T[],
	keys: readonly string[],
): T[] {
	return rows.map((row, index) => {
		const earlier = previous.get(keys[index] ?? "");
		if (!earlier || earlier.kind !== row.kind) return row;
		const fields = Object.keys(row);
		if (fields.length !== Object.keys(earlier).length) return row;
		for (const field of fields) if (!sameRowField(Reflect.get(earlier, field), Reflect.get(row, field))) return row;
		return earlier;
	});
}

/** One stable minimap anchor per user-authored turn in the rendered row set. */
export function buildConversationAnchors(rows: readonly Row[], rowKeys: readonly string[]): ConversationAnchor[] {
	const anchors: ConversationAnchor[] = [];
	for (let rowIndex = 0; rowIndex < rows.length; rowIndex++) {
		const row = rows[rowIndex];
		if (row?.kind !== "message" || row.message.role !== "user") continue;
		const replyPreview = findTurnReplyPreview(rows, rowIndex + 1);
		anchors.push({
			key: rowKeys[rowIndex] ?? `conversation-${rowIndex}`,
			rowIndex,
			preview: conversationPreview(messageDisplayText(row.message)),
			...(replyPreview ? { replyPreview } : {}),
			timestamp: row.message.timestamp,
		});
	}
	return anchors;
}

/** First non-empty assistant answer excerpt after a user prompt, stopping before the next user turn. */
function findTurnReplyPreview(rows: readonly Row[], startIndex: number): string | undefined {
	for (let index = startIndex; index < rows.length; index++) {
		const row = rows[index];
		if (!row) continue;
		if (row.kind === "message") {
			if (row.message.role === "user") break;
			if (row.message.role !== "assistant") continue;
			const text = messageDisplayText(row.message);
			if (text.trim()) return conversationPreview(text);
		} else if (row.kind === "process") {
			for (let m = row.messages.length - 1; m >= 0; m--) {
				const candidate = row.messages[m];
				if (candidate?.role !== "assistant") continue;
				const text = messageDisplayText(candidate);
				if (text.trim()) return conversationPreview(text);
			}
		}
	}
	return undefined;
}

function conversationPreview(text: string): string {
	const normalized = text.replace(/\s+/g, " ").trim();
	if (normalized.length <= CONVERSATION_PREVIEW_LIMIT) return normalized;
	return `${normalized.slice(0, CONVERSATION_PREVIEW_LIMIT - 1).trimEnd()}…`;
}

/** Current user turn at or immediately before the reader's row (see `conversationReadingRowIndex`). */
export function findConversationAnchorIndex(anchors: readonly ConversationAnchor[], visibleRowIndex: number): number {
	if (anchors.length === 0) return -1;
	let low = 0;
	let high = anchors.length - 1;
	let match = 0;
	while (low <= high) {
		const middle = Math.floor((low + high) / 2);
		if (anchors[middle]!.rowIndex <= visibleRowIndex) {
			match = middle;
			low = middle + 1;
		} else {
			high = middle - 1;
		}
	}
	return match;
}

/** Transcript row the turn navigator treats as the reader's position: the first
 * row in view, except at the live edge, where it is the last. Trailing turns that
 * are short all fit below an earlier turn's tail, so the top row alone would leave
 * the current turn on an older one while the reader sits on the newest. */
export function conversationReadingRowIndex(
	range: { startIndex: number; endIndex: number },
	viewport: Parameters<typeof isTranscriptAtLiveEdge>[0],
): number {
	return isTranscriptAtLiveEdge(viewport) ? range.endIndex : range.startIndex;
}

/** Stable finalized-row identities used by the virtualizer and regression tests. */
export function buildHistoryRowKeys(rows: readonly HistoryRow[]): string[] {
	return buildTranscriptRowKeys(rows);
}

function messageContent(message: AgentMessage): MessageContent[] {
	if (Array.isArray(message.content)) return message.content;
	if (typeof message.content === "string") return [{ type: "text", text: message.content }];
	return [];
}

function splitMessageReaction(message: AgentMessage): { message: AgentMessage; reaction?: string } {
	if (message.role !== "assistant") return { message };
	if (typeof message.content === "string") {
		const split = splitReaction(message.content);
		return split.emoji ? { message: { ...message, content: split.body }, reaction: split.emoji } : { message };
	}
	if (!Array.isArray(message.content)) return { message };
	const index = message.content.findIndex(block => block.type === "text" && block.text.length > 0);
	const block = message.content[index];
	if (block?.type !== "text") return { message };
	const split = splitReaction(block.text);
	if (!split.emoji) return { message };
	const content = message.content.slice();
	content[index] = { ...block, text: split.body };
	return { message: { ...message, content }, reaction: split.emoji };
}

/**
 * The markdown sources of the last `limit` replies in `messages`, as their rows
 * render them: an older history page's end is what the commit that prepends it
 * mounts first (the rows a refold puts on screen).
 */
export function replyMarkdownTail(messages: readonly AgentMessage[], limit: number): string[] {
	const sources: string[] = [];
	let replies = 0;
	for (let index = messages.length - 1; index >= 0 && replies < limit; index--) {
		const message = messages[index];
		if (message?.role !== "assistant") continue;
		// A reply's text renders as its own row, also beside tool calls (`buildHistoryRows`).
		const texts = messageContent(splitMessageReaction(message).message).flatMap(block =>
			block.type === "text" && isRenderableMessageText(block.text) ? [block.text] : [],
		);
		if (texts.length === 0) continue;
		replies++;
		sources.push(...texts);
	}
	return sources;
}

function messageToolIds(message: AgentMessage): string[] {
	return messageContent(message)
		.filter(block => block.type === "toolCall")
		.map(block => toolEntryKey(block));
}

/** A real narration/reasoning block starts a new visual execution phase. */
function hasProcessNarration(message: AgentMessage): boolean {
	return messageContent(message).some(block => {
		if (block.type === "text") return isRenderableMessageText(block.text);
		if (block.type === "thinking") return isRenderableMessageText(block.thinking);
		return false;
	});
}

/**
 * Keep zero-height/non-display messages out of the virtualizer. Estimating an
 * invisible toolResult row at 128px was the remaining source of blank bands
 * between cards; its content already lives in the matching ToolCard.
 */
export function isVisibleTranscriptMessage(message: AgentMessage): boolean {
	if (message.role === "toolResult") return false;
	// Stock's model-facing developer messages are never shown (TUI ui-helpers renders none); its
	// todo reminder is the one the live card showed, so it stays as that reminder.
	if (message.role === "developer") return parseTodoReminder(message) !== null;
	// Stock's `notify` sends matching output to the agent. The job's outcome arrives separately as an async-result.
	if (message.role === "custom" && message.customType === "async-notify") return false;
	if ((message.role === "custom" || message.role === "hookMessage") && message.display === false) return false;
	if (
		message.role === "user" ||
		message.role === "bashExecution" ||
		message.role === "pythonExecution" ||
		message.role === "branchSummary" ||
		message.role === "compactionSummary" ||
		message.role === "fileMention" ||
		message.role === "custom" ||
		message.role === "hookMessage"
	) {
		return true;
	}
	if (message.errorMessage || message.steering) return true;
	return messageContent(message).some(block => {
		switch (block.type) {
			case "text":
				return isRenderableMessageText(block.text);
			case "thinking":
				return isRenderableMessageText(block.thinking);
			case "toolCall":
			case "image":
				return true;
		}
		return false;
	});
}

/** Whether the in-flight turn owns a real visible row right now. */
export function hasStreamingTranscriptContent(
	message: AgentMessage | null,
	streamingText: string,
	streamingThinking: string,
	liveTools: ReadonlyMap<string, ToolEntry>,
): boolean {
	if (!message) return false;
	if (isRenderableMessageText(streamingText) || isRenderableMessageText(streamingThinking)) return true;
	if (isVisibleTranscriptMessage(message)) return true;
	const streamStart = messageTimestampMs(message);
	for (const entry of liveTools.values()) {
		if ((entry.status === "pending" || entry.status === "running") && entry.startTime >= streamStart) return true;
	}
	return false;
}

function summarizeProcess(messages: AgentMessage[]): ProcessMeta {
	let thinkingCount = 0;
	let failedEvents = 0;
	const toolCallIds: string[] = [];
	const toolNames: string[] = [];
	for (const message of messages) {
		failedEvents += completionFailureCount(message);
		for (const block of messageContent(message)) {
			if (block.type === "thinking" && isRenderableMessageText(block.thinking)) thinkingCount++;
			if (block.type !== "toolCall") continue;
			toolCallIds.push(toolEntryKey(block));
			toolNames.push(block.name);
		}
	}
	return { stepCount: thinkingCount + toolCallIds.length, failedEvents, toolCallIds, toolNames };
}

/**
 * Build finalized transcript rows. Compact mode groups a run's reasoning and
 * tool-call messages into one visual phase while preserving the final answer.
 * A final assistant message containing both thinking and text is split: only
 * the thinking fragment joins the process row.
 */
export function buildHistoryRows(
	messages: AgentMessage[],
	detail: TranscriptDetail,
	preservedProcessStarts?: ReadonlySet<string>,
): HistoryRow[] {
	const rows: HistoryRow[] = [];
	// Agent notices delivered during a run and the run time each one is owned at (the shared run interval decides).
	const duringRunNotes = new Map<AgentMessage, number>();
	// Stock's persisted todo reminders, folded into the run they continued once rows exist.
	const reminders = new Set<AgentMessage>();
	let processMessages: AgentMessage[] = [];
	// The last visible row is a chat row inside the run (a reply's narration, a steer) and the run goes on.
	let inRun = false;
	let reactionTargetIndex: number | undefined;
	let turnStartedAt: number | undefined;
	// Skill prompts seen since the last run or user prompt: the next work row's leading skills.
	let leadingSkills: string[] = [];
	const flushProcess = () => {
		inRun = false;
		if (processMessages.length === 0) return;
		rows.push({
			kind: "process",
			messages: processMessages,
			...summarizeProcess(processMessages),
			turnStartedAt,
			...(leadingSkills.length ? { skills: leadingSkills } : {}),
		});
		processMessages = [];
		leadingSkills = [];
	};

	for (let index = 0; index < messages.length; index++) {
		const incoming = messages[index];
		if (!incoming) continue;
		// Stock delivers a queued steer as a `steering` user message inside the
		// running loop. It redirects the open run instead of starting a turn.
		const steersRun =
			detail === "compact" &&
			incoming.role === "user" &&
			incoming.steering === true &&
			(processMessages.length > 0 || inRun);
		if (incoming.role === "user" && !steersRun) {
			flushProcess();
			turnStartedAt = messageTimestampMs(incoming);
			leadingSkills = [];
		}
		// Keep an explicitly opened live phase in place when it finalizes.
		if (preservedProcessStarts?.has(`message-${messageKey(incoming)}`)) flushProcess();
		let message = incoming;
		if (message.role === "assistant") {
			// What the reply says to the person as narration thinking is its text, as stock shows it.
			message = presentNarrationAsAnswer(message);
			if (reactionTargetIndex !== undefined) {
				const split = splitMessageReaction(message);
				const target = rows[reactionTargetIndex];
				if (split.reaction && target?.kind === "message" && target.message.role === "user") {
					rows[reactionTargetIndex] = { ...target, reaction: split.reaction };
					message = split.message;
				}
			}
			reactionTargetIndex = undefined;
		}
		// toolResult/display:false/empty-filler messages must not split a process
		// run — they are invisible transport records, not transcript boundaries.
		if (!isVisibleTranscriptMessage(message)) continue;
		// A steer is the person's message in the chat, where the model received it: the card above ends there and the
		// run's next calls start a card under it. The turn goes on (no new `turnStartedAt`).
		if (steersRun) {
			flushProcess();
			rows.push({ kind: "message", message, inRun: true });
			inRun = true;
			continue;
		}
		// A todo reminder is not a phase boundary: the run it restarted continues the same card.
		if (detail === "compact" && parseTodoReminder(message)) {
			rows.push({ kind: "message", message });
			reminders.add(message);
			continue;
		}
		if (
			detail === "compact" &&
			isCustomMessageCardType(message.customType) &&
			(inRun || processMessages.some(entry => messageContent(entry).some(block => block.type === "toolCall")))
		) {
			rows.push({ kind: "message", message });
			duringRunNotes.set(message, messageTimestampMs(message));
			continue;
		}
		if (
			detail !== "compact" ||
			message.role !== "assistant" ||
			message.errorMessage ||
			message.steering ||
			!Array.isArray(message.content)
		) {
			flushProcess();
			const skill = skillPromptName(message);
			if (skill && !leadingSkills.includes(skill)) leadingSkills.push(skill);
			rows.push({ kind: "message", message });
			if (message.role === "user") reactionTargetIndex = rows.length - 1;
			continue;
		}

		const hasToolCall = message.content.some(block => block.type === "toolCall");
		const hasImage = message.content.some(block => block.type === "image");
		if (hasToolCall && !hasImage) {
			// What a reply writes beside its calls is said to the person: it stays in the chat, right under the card that
			// holds this message's calls (where it streamed), and the run's next calls start a card under it. Folded into
			// the card, it showed while streaming and vanished once the calls started (the owner's report, 6 Nov 2026).
			// Under a steer no card is open (`endsOnSteer`; notes and reminders fold into cards afterwards): the answer reads
			// right under the person's message, where it streamed, and this message's calls start the card under the answer
			// (the order the model wrote them in).
			const text = message.content.filter(block => block.type === "text");
			// An `a2ui` call is a view drawn for the person (docs/design/a2ui.md §2): like the reply's text it stays in the
			// chat, its own row under the card holding the message's other steps and under the text, and the run's next
			// calls start a card under it. The card keeps no copy that could answer.
			const views = message.content.filter(block => block.type === "toolCall" && block.name === A2UI_TOOL);
			if (views.length > 0) {
				const work = message.content.filter(block => block.type !== "text" && !views.includes(block));
				if (work.length > 0) processMessages.push({ ...message, content: work });
				flushProcess();
				if (text.some(block => isRenderableMessageText(block.text))) {
					rows.push({ kind: "message", message: { ...message, content: text }, inRun: true });
				}
				rows.push({ kind: "message", message: { ...message, content: views }, inRun: true });
				inRun = true;
				continue;
			}
			if (text.some(block => isRenderableMessageText(block.text))) {
				const work = { ...message, content: message.content.filter(block => block.type !== "text") };
				if (
					processMessages.length === 0 &&
					inRun &&
					endsOnSteer(
						rows,
						row => row.kind === "message" && (reminders.has(row.message) || duringRunNotes.has(row.message)),
					)
				) {
					rows.push({ kind: "message", message: { ...message, content: text }, inRun: true });
					processMessages.push(work);
					inRun = false;
					continue;
				}
				processMessages.push(work);
				flushProcess();
				rows.push({ kind: "message", message: { ...message, content: text }, inRun: true });
				inRun = true;
				continue;
			}
			processMessages.push(message);
			continue;
		}

		const thinking = message.content.filter(
			block => block.type === "thinking" && isRenderableMessageText(block.thinking),
		);
		if (thinking.length > 0) {
			processMessages.push({ ...message, content: thinking });
			const coreMessage: AgentMessage = {
				...message,
				content: message.content.filter(block => block.type !== "thinking"),
			};
			if (isVisibleTranscriptMessage(coreMessage)) {
				flushProcess();
				rows.push({ kind: "message", message: coreMessage });
			}
			continue;
		}

		flushProcess();
		rows.push({ kind: "message", message });
	}
	flushProcess();
	// Stock's empty aborted reply after a tool stop is the run's own end (its content may hold
	// blank text or thinking blocks: "Request was aborted" came with one): the card states
	// it as interrupted, so it never stands outside the card as a second "Stopped" row.
	// A silent abort (stock ending the turn itself, e.g. for a plan proposal) folds the same
	// way but is no stop.
	const stops = new Set<number>();
	for (let index = 0; index < rows.length - 1; index++) {
		const row = rows[index];
		const next = rows[index + 1];
		if (row?.kind === "process" && next?.kind === "message" && isEmptyAbort(next.message)) {
			if (!isSilentAbort(next.message)) rows[index] = { ...row, stoppedAt: messageTimestampMs(next.message) };
			stops.add(index + 1);
		}
	}
	return chargeJobFailures(
		foldJobDeliveries(
			foldTodoReminders(
				foldRepeatedAnswers(
					foldWorkNotes(stops.size ? rows.filter((_, index) => !stops.has(index)) : rows, duringRunNotes),
					reminders,
				),
				reminders,
			),
			messages,
		),
		messages,
	);
}

/**
 * The last chat row is a steer that closed the card above it, so the reply answering it reads above the card of its own
 * calls, live (ChatStream's streaming row) as finalized (`buildHistoryRows`). `skip`: rows that fold into a card later.
 */
export function endsOnSteer(rows: readonly HistoryRow[], skip?: (row: HistoryRow) => boolean): boolean {
	const last = rows.findLast(row => row.kind !== "todoSnapshot" && !skip?.(row));
	return (
		last?.kind === "message" && last.inRun === true && last.message.role === "user" && last.message.steering === true
	);
}

/** Stock's empty aborted reply (its content only blank text or thinking): the end of the run before it. */
function isEmptyAbort(message: AgentMessage): boolean {
	return (
		message.role === "assistant" &&
		message.stopReason === "aborted" &&
		messageContent(message).every(
			block =>
				(block.type === "text" && !isRenderableMessageText(block.text)) ||
				(block.type === "thinking" && !isRenderableMessageText(block.thinking)),
		)
	);
}

interface CallStopsCache {
	messages: readonly AgentMessage[];
	/** The empty aborted replies seen, by timestamp: the only messages that give a call a stop. */
	aborts: string;
	stops: ReadonlyMap<string, number>;
}

/** One cache per session, keyed by its first message: a prepended history page starts it afresh. */
const callStopsCache = new WeakMap<AgentMessage, CallStopsCache>();
const NO_STOPS: ReadonlyMap<string, number> = new Map();

function abortsOf(messages: readonly AgentMessage[], from: number, seen: string): string {
	let aborts = seen;
	for (let index = from; index < messages.length; index++) {
		const message = messages[index];
		if (message && isEmptyAbort(message)) aborts += `${messageTimestampMs(message)},`;
	}
	return aborts;
}

/**
 * Each call's stop, by entry key: the `stoppedAt` of the work row that holds it (`buildHistoryRows`), so a reader of
 * calls outside the transcript (the work board) judges a call the stop cut off as its card does. Only an empty aborted
 * reply gives a call a stop, so the rows are built again only when the session's set of those changes; a list that
 * grew by appended messages is scanned from where it was, and the same map comes back while nothing stopped.
 */
export function callStops(messages: readonly AgentMessage[]): ReadonlyMap<string, number> {
	const first = messages[0];
	if (!first) return NO_STOPS;
	const cached = callStopsCache.get(first);
	if (cached?.messages === messages) return cached.stops;
	const length = cached?.messages.length ?? 0;
	const appended = !!cached && messages.length >= length && messages[length - 1] === cached.messages[length - 1];
	const aborts = appended ? abortsOf(messages, length, cached.aborts) : abortsOf(messages, 0, "");
	let stops = cached?.aborts === aborts ? cached.stops : undefined;
	if (!stops) {
		const built = new Map<string, number>();
		if (aborts)
			for (const row of buildHistoryRows([...messages], "compact"))
				if (row.kind === "process" && row.stoppedAt !== undefined)
					for (const key of row.toolCallIds) built.set(key, row.stoppedAt);
		stops = built.size ? built : NO_STOPS;
	}
	callStopsCache.set(first, { messages, aborts, stops });
	return stops;
}

/** One interval model for archived todos and custom notices. */
interface ProcessRun {
	index: number;
	start: number;
	turn: number;
	end: number;
	reply?: number;
}
function processRuns(rows: readonly HistoryRow[]) {
	const runs: ProcessRun[] = [];
	let turn = Number.NEGATIVE_INFINITY;
	for (const [index, row] of rows.entries()) {
		// A steer is part of its run, never a turn boundary.
		if (row.kind === "message" && row.message.role === "user" && !row.inRun) {
			turn = messageTimestampMs(row.message);
			const previous = runs.at(-1);
			if (previous) previous.end = Math.min(previous.end, turn);
		} else if (row.kind === "process") {
			let start = Number.POSITIVE_INFINITY;
			for (const message of row.messages) {
				if (messageContent(message).some(block => block.type === "toolCall")) {
					start = Math.min(start, messageTimestampMs(message));
				}
			}
			if (!Number.isFinite(start) && row.messages[0]) start = messageTimestampMs(row.messages[0]);
			const boundary = row.turnStartedAt ?? turn;
			const previous = runs.at(-1);
			if (previous) previous.end = Math.min(previous.end, previous.turn === boundary ? start : boundary);
			runs.push({ index, start: Math.max(start, boundary), turn: boundary, end: Number.POSITIVE_INFINITY });
		} else if (row.kind === "message" && !row.inRun && isWorkReply(row.message)) {
			const run = runs.at(-1);
			if (run) run.reply ??= messageTimestampMs(row.message);
		}
	}
	return runs;
}

function ownsRun(
	run: ProcessRun,
	timestamp: number,
	duringTurn?: boolean,
	capture?: Pick<TodoSnapshot, "turnStartedAt" | "endedAt">,
) {
	const capturedStart = capture?.turnStartedAt;
	if (capturedStart !== undefined) {
		// Capture provenance, not client receipt/assistant stream-start clocks,
		// bounds this turn. A hidden todo may precede its first visible tool.
		return (
			duringTurn !== false &&
			run.turn <= capturedStart &&
			run.start >= capturedStart &&
			run.start < (capture?.endedAt ?? Number.POSITIVE_INFINITY)
		);
	}
	return (
		duringTurn !== false &&
		timestamp >= run.start &&
		timestamp < run.end &&
		(duringTurn === true || run.reply === undefined || timestamp <= run.reply)
	);
}

function foldWorkNotes(rows: readonly HistoryRow[], duringRunNotes: ReadonlyMap<AgentMessage, number>): HistoryRow[] {
	const runs = processRuns(rows);
	const folded = rows.slice();
	const removed = new Set<number>();
	for (const [index, row] of rows.entries()) {
		const ownedAt = row.kind === "message" ? duringRunNotes.get(row.message) : undefined;
		if (row.kind !== "message" || ownedAt === undefined) continue;
		// Like todo.duringTurn, transcript-order evidence wins over a final
		// reply's stream-start timestamp; finishing must never eject a note.
		const run = runs.findLast(candidate => ownsRun(candidate, ownedAt, true));
		const work = run ? folded[run.index] : undefined;
		if (!run || work?.kind !== "process") continue;
		folded[run.index] = {
			...work,
			failedEvents: work.failedEvents + completionFailureCount(row.message),
			notes: [...(work.notes ?? []), row.message],
		};
		removed.add(index);
	}
	return folded.filter((_, index) => !removed.has(index));
}

/**
 * A reminder turn that adds nothing is not a new answer. Stock's reminder wakes a session that stopped with open items;
 * one that only waits writes "still waiting" again. When the turn after a reminder is text only (no tool call: its
 * rows are the answer, and at most a thinking-only card) and the text is close to an answer above it in the same turn
 * (`repeatsAnswer`), the reminder and its answer fold under that answer as `repeats`. A reminder turn that called a
 * tool, or said something different, stays as it is.
 */
function foldRepeatedAnswers(rows: readonly HistoryRow[], reminders: ReadonlySet<AgentMessage>): HistoryRow[] {
	if (reminders.size === 0) return rows as HistoryRow[];
	const folded = rows.slice();
	const removed = new Set<number>();
	for (const [index, row] of rows.entries()) {
		if (row.kind !== "message" || !reminders.has(row.message)) continue;
		const dropped = [index];
		let at = index + 1;
		while (at < rows.length) {
			const next = rows[at];
			if (
				next?.kind !== "process" ||
				next.messages.some(message => messageContent(message).some(block => block.type === "toolCall"))
			)
				break;
			dropped.push(at++);
		}
		const answer = rows[at];
		if (
			answer?.kind !== "message" ||
			answer.inRun ||
			answer.message.role !== "assistant" ||
			answer.message.errorMessage ||
			answer.message.stopReason === "aborted"
		)
			continue;
		let earlier = index - 1;
		while (earlier >= 0 && (removed.has(earlier) || rows[earlier]?.kind !== "message")) earlier--;
		const above = folded[earlier];
		if (above?.kind !== "message" || above.message.role !== "assistant") continue;
		const said = [above.message, ...(above.repeats ?? []).map(repeat => repeat.answer)].map(messageText);
		const text = messageText(answer.message);
		if (!isRenderableMessageText(text) || !repeatsAnswer(text, said)) continue;
		folded[earlier] = {
			...above,
			repeats: [...(above.repeats ?? []), { reminder: row.message, answer: answer.message }],
		};
		for (const drop of [...dropped, at]) removed.add(drop);
	}
	return folded.filter((_, index) => !removed.has(index));
}

/**
 * Stock persists its todo reminder between a run's stop and the run it restarts; live, the reminder
 * shows inside the running card. It belongs to the next work run of its turn, else the one it
 * followed; with neither (a text-only reply) it stays its own row.
 */
function foldTodoReminders(rows: readonly HistoryRow[], reminders: ReadonlySet<AgentMessage>): HistoryRow[] {
	if (reminders.size === 0) return rows as HistoryRow[];
	const folded = rows.slice();
	const removed = new Set<number>();
	for (const [index, row] of rows.entries()) {
		if (row.kind !== "message" || !reminders.has(row.message)) continue;
		const ownerToward = (step: 1 | -1) => {
			for (let at = index + step; at >= 0 && at < rows.length; at += step) {
				const candidate = rows[at];
				if (candidate?.kind === "process") return at;
				if (candidate?.kind === "message" && candidate.message.role === "user") return -1;
			}
			return -1;
		};
		const next = ownerToward(1);
		const owner = next === -1 ? ownerToward(-1) : next;
		const work = folded[owner];
		if (work?.kind !== "process") continue;
		const notes = work.notes ?? [];
		folded[owner] = { ...work, notes: next === -1 ? [...notes, row.message] : [row.message, ...notes] };
		removed.add(index);
	}
	return folded.filter((_, index) => !removed.has(index));
}

/** The process row whose calls include `callId`. */
function runOfCall(rows: readonly HistoryRow[], callId: string | undefined): number {
	return rows.findIndex(
		row =>
			row.kind === "process" &&
			row.messages.some(message =>
				messageContent(message).some(block => block.type === "toolCall" && block.id === callId),
			),
	);
}

/**
 * Stock delivers a background job's result (async-result) after the run that started it, to wake
 * a follow-up turn. Right below that run's card (the run stopped before it replied) it is the
 * card's own record: it joins the card as a note, where a finished agent's lane already states
 * it. After the run's reply it opens the follow-up and keeps its place, as does a delivery for
 * jobs of several runs.
 */
function foldJobDeliveries(rows: readonly HistoryRow[], messages: readonly AgentMessage[]): HistoryRow[] {
	if (!rows.some(row => row.kind === "message" && asyncResultJobs(row.message).length > 0))
		return rows as HistoryRow[];
	const folded = rows.slice();
	const removed = new Set<number>();
	for (const [index, row] of rows.entries()) {
		if (row.kind !== "message") continue;
		const jobs = asyncResultJobs(row.message);
		const opened = deliveredJobCalls(messages, row.message);
		const owners = new Set(
			jobs.map(job => runOfCall(folded, job.jobId === undefined ? undefined : opened.get(job.jobId))),
		);
		const [owner = -1] = owners;
		// The row right above, past deliveries already folded into the same card.
		let above = index - 1;
		while (removed.has(above)) above--;
		if (jobs.length === 0 || owners.size !== 1 || owner !== above) continue;
		const work = folded[owner];
		if (work?.kind !== "process") continue;
		folded[owner] = {
			...work,
			failedEvents: work.failedEvents + completionFailureCount(row.message),
			notes: [...(work.notes ?? []), row.message],
		};
		removed.add(index);
	}
	return folded.filter((_, index) => !removed.has(index));
}

/**
 * A background job that fails after its run ended is that run's failure: stock's async-result
 * notice arrives later (usually waking a follow-up turn), so the run whose call opened the job
 * (its result's `details.async.jobId`, tools/bash.ts `#buildBackgroundStartResult`) counts it.
 * Job ids come back after every omp restart: the call is the newest to have opened the id
 * before the notice (`deliveredJobCalls`).
 */
function chargeJobFailures(rows: readonly HistoryRow[], messages: readonly AgentMessage[]): HistoryRow[] {
	const failedDeliveries = rows.flatMap(row =>
		row.kind === "message" && asyncResultJobs(row.message).some(job => job.status === "failed" && job.type !== "task")
			? [row.message]
			: [],
	);
	if (failedDeliveries.length === 0) return rows as HistoryRow[];
	const charged = rows.slice();
	for (const delivery of failedDeliveries) {
		const opened = deliveredJobCalls(messages, delivery);
		for (const job of asyncResultJobs(delivery)) {
			if (job.status !== "failed" || job.type === "task") continue;
			const callId = job.jobId === undefined ? undefined : opened.get(job.jobId);
			const owner = runOfCall(charged, callId);
			const work = charged[owner];
			if (callId === undefined || work?.kind !== "process") continue;
			charged[owner] = { ...work, failedEvents: work.failedEvents + 1 };
		}
	}
	return charged;
}

/**
 * Fold changes captured during a run permanently into its process row.
 * Idle edits remain standalone; for older snapshots the final reply closes ownership.
 */
export function mergeTodoSnapshots(rows: readonly HistoryRow[], snapshots: readonly TodoSnapshot[]): HistoryRow[] {
	if (snapshots.length === 0) return rows as HistoryRow[];
	// Decide ownership against the complete transcript, not the row last visited
	// while interleaving: an assistant's timestamp is its stream start, and user
	// turn boundaries can be hidden from the rendered row set.
	const runs = processRuns(rows);
	const folded = rows.slice();
	const standalone: TodoSnapshot[] = [];
	for (const snapshot of snapshots) {
		const run =
			runs.findLast(
				candidate =>
					candidate.start <= snapshot.ts && ownsRun(candidate, snapshot.ts, snapshot.duringTurn, snapshot),
			) ??
			(snapshot.turnStartedAt === undefined
				? undefined
				: runs.find(candidate => ownsRun(candidate, snapshot.ts, snapshot.duringTurn, snapshot)));
		const row = run ? folded[run.index] : undefined;
		if (run && row?.kind === "process") {
			folded[run.index] = { ...row, todoSnapshots: [...(row.todoSnapshots ?? []), snapshot] };
		} else standalone.push(snapshot);
	}
	const out: HistoryRow[] = [];
	let next = 0;
	for (const row of folded) {
		const ts =
			row.kind === "message"
				? messageTimestampMs(row.message)
				: row.kind === "process" && row.messages[0]
					? messageTimestampMs(row.messages[0])
					: undefined;
		while (ts !== undefined && next < standalone.length && standalone[next]!.ts < ts) {
			out.push({ kind: "todoSnapshot", entry: standalone[next++]! });
		}
		out.push(row);
	}
	for (; next < standalone.length; next++) out.push({ kind: "todoSnapshot", entry: standalone[next]! });
	return out;
}

/**
 * Which finalized process row absorbs the running turn's live steps. A chat row inside the run after it (a reply's
 * narration, a steer) keeps it live while that reply's calls run; once the next reply streams (`streamingStarted`),
 * that reply's work starts its own card under the row, as it will finalize.
 */
export function liveWorkTail(
	rows: readonly HistoryRow[],
	isStreaming: boolean,
	streamingStarted: boolean,
): { liveTail: boolean; lastWorkRow: number } {
	let lastWorkRow = rows.length - 1;
	let inRun = false;
	for (; lastWorkRow >= 0; lastWorkRow--) {
		const row = rows[lastWorkRow];
		if (row?.kind === "message" && row.inRun) inRun = true;
		else if (row?.kind !== "todoSnapshot") break;
	}
	const liveTail = isStreaming && rows[lastWorkRow]?.kind === "process" && !(inRun && streamingStarted);
	return { liveTail, lastWorkRow };
}

/** One turn of the transcript as its work cards share it (`useTurnScope`): every call its cards hold and their stops. */
export interface WorkTurn {
	ids: readonly string[];
	stops: ReadonlyMap<string, number>;
	/** The session still runs this turn: none of its failures is a verdict yet. */
	running: boolean;
	/** The turn ended in an error (a failed reply, omp's exit) after its last card. */
	failedEnd: boolean;
}

/** A work row's turn, and whether the row is that turn's last card. */
export interface WorkTurnRow {
	turn: WorkTurn;
	last: boolean;
}

const sameTurn = (a: WorkTurn, b: WorkTurn) =>
	a.running === b.running &&
	a.failedEnd === b.failedEnd &&
	a.ids.length === b.ids.length &&
	a.ids.every((id, index) => b.ids[index] === id) &&
	a.stops.size === b.stops.size &&
	[...a.stops].every(([id, at]) => b.stops.get(id) === at);

/**
 * Each work row's turn: the process rows a prompt's run made (one `turnStartedAt`; a steer joins its run), closed by
 * the next prompt. An error reply after the turn's last card is its error end; one a later card of it follows was
 * retried past. `running`: the session runs its newest turn, unless a prompt after it already started another.
 * `previous`: the last result, whose objects are kept when unchanged so memoized rows skip them.
 */
export function workTurns(
	rows: readonly HistoryRow[],
	running: boolean,
	previous?: ReadonlyMap<HistoryRow, WorkTurnRow>,
): Map<HistoryRow, WorkTurnRow> {
	const groups: { rows: Extract<HistoryRow, { kind: "process" }>[]; failedEnd: boolean; open: boolean }[] = [];
	let current: (typeof groups)[number] | undefined;
	let currentStart: number | undefined;
	for (const row of rows) {
		if (row.kind === "process") {
			if (!current || row.turnStartedAt !== currentStart) {
				current = { rows: [], failedEnd: false, open: false };
				groups.push(current);
				currentStart = row.turnStartedAt;
			}
			current.rows.push(row);
			current.failedEnd = false;
		} else if (row.kind === "message" && current) {
			const { message } = row;
			if (message.role === "user" && !message.steering) current = undefined;
			else if (message.role === "assistant" && (message.stopReason === "error" || isRestartNotice(message)))
				current.failedEnd = true;
		}
	}
	if (current) current.open = true;
	const turns = new Map<HistoryRow, WorkTurnRow>();
	for (const group of groups) {
		const first = group.rows[0];
		if (!first) continue;
		const stops = new Map<string, number>();
		for (const row of group.rows)
			if (row.stoppedAt !== undefined) for (const id of row.toolCallIds) stops.set(id, row.stoppedAt);
		const built: WorkTurn = {
			ids: group.rows.flatMap(row => row.toolCallIds),
			stops,
			running: running && group.open,
			failedEnd: group.failedEnd,
		};
		const before = previous?.get(first)?.turn;
		const turn = before && sameTurn(before, built) ? before : built;
		for (const [index, row] of group.rows.entries()) {
			const last = index === group.rows.length - 1;
			const kept = previous?.get(row);
			turns.set(row, kept && kept.turn === turn && kept.last === last ? kept : { turn, last });
		}
	}
	return turns;
}

/**
 * Map finalized history rows onto semantic timeline phases. Full detail keeps
 * every tool message visible, but punctuation-only continuations share the
 * phase's first marker and timestamp. Tool state is aggregated so a later
 * running/error call still updates that one marker.
 */
export function buildTimelineMarkers(rows: readonly HistoryRow[]): Array<TimelineMarkerSeed | null> {
	const markers: Array<TimelineMarkerSeed | null> = rows.map(() => null);
	let phaseOwner: number | null = null;

	for (let index = 0; index < rows.length; index++) {
		const row = rows[index];
		if (!row) continue;

		if (row.kind === "message" && (row.message.errorMessage || isCompletionMessage(row.message))) {
			phaseOwner = null;
			markers[index] = {
				state: row.message.errorMessage || completionFailureCount(row.message) > 0 ? "error" : "launch",
				timestamp: row.message.timestamp,
				toolIds: messageToolIds(row.message),
			};
			continue;
		}

		let timestamp: number | string | undefined;
		let toolIds: string[] = [];
		let startsPhase = false;
		let state: TimelineState = "done";
		if (row.kind === "process") {
			timestamp = row.messages[0]?.timestamp;
			toolIds = row.toolCallIds;
			startsPhase = true;
			if (row.failedEvents > 0) state = "error";
		} else if (row.kind === "readGroup") {
			timestamp = row.usage?.[0]?.timestamp;
			toolIds = row.entries.map(entry => entry.toolKey);
		} else if (row.kind === "message") {
			timestamp = row.message.timestamp;
			toolIds = messageToolIds(row.message);
			startsPhase = hasProcessNarration(row.message);
		}

		if (toolIds.length === 0 && row.kind !== "process") {
			phaseOwner = null;
			continue;
		}

		if (phaseOwner === null || startsPhase) {
			phaseOwner = index;
			markers[index] = { state, timestamp, toolIds: [...toolIds] };
			continue;
		}

		const owner = markers[phaseOwner];
		if (!owner) continue;
		owner.toolIds.push(...toolIds);
		owner.timestamp ??= timestamp;
	}

	return markers;
}

/**
 * Where the "New" line goes when the person comes back to a session (Orca's unread divider): the key of the first
 * finalized row after the last one they had when they left (`seenKey`, saved with the transcript's view), or null when
 * nothing finalized arrived since, or that row is no longer in the transcript (a reload, a compaction, a page dropped).
 */
export function firstUnseenRowKey(
	rows: readonly Row[],
	rowKeys: readonly string[],
	seenKey: string | undefined,
): string | null {
	if (!seenKey) return null;
	const seen = rowKeys.indexOf(seenKey);
	if (seen < 0) return null;
	const next = rows[seen + 1];
	if (!next || next.kind === "streaming" || next.kind === "pending" || next.kind === "expander") return null;
	return rowKeys[seen + 1] ?? null;
}

/** The key of the transcript's last finalized row: what the person has seen when the transcript closes. */
export function lastFinalizedRowKey(rows: readonly Row[], rowKeys: readonly string[]): string | undefined {
	const index = rows.findLastIndex(
		row => row.kind !== "streaming" && row.kind !== "pending" && row.kind !== "expander",
	);
	return index < 0 ? undefined : rowKeys[index];
}

/**
 * Count finalized conversational rows that arrived after `sinceKey` while the reader was scrolled away from the tail.
 * Ignores live placeholders (`streaming`, `pending`), `expander`, and `todoSnapshot` rows so the unread pill counts
 * only substantive messages or work runs.
 */
export function countUnseenRowsSince(
	rows: readonly Row[],
	rowKeys: readonly string[],
	sinceKey: string | undefined,
): number {
	if (!sinceKey) return 0;
	const seenIndex = rowKeys.indexOf(sinceKey);
	if (seenIndex < 0) return 0;
	let count = 0;
	for (let index = seenIndex + 1; index < rows.length; index++) {
		const row = rows[index];
		if (
			!row ||
			row.kind === "streaming" ||
			row.kind === "pending" ||
			row.kind === "expander" ||
			row.kind === "todoSnapshot"
		) {
			continue;
		}
		count++;
	}
	return count;
}
