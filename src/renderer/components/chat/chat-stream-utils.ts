/**
 * ChatStream pure helpers: transcript row construction, todo snapshot
 * interleaving, and timeline marker derivation. Extracted verbatim from
 * ChatStream.tsx so the renderer keeps only its UI and state wiring.
 */

import { isSilentMailReceipt, MAIL_CUSTOM_TYPE } from "../../../../resources/gui-bridge/agent-control-contracts";
import { a2uiToolArgs } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { asyncResultJobs } from "../../../shared/async-results";
import type { AgentMessage, MessageContent } from "../../../shared/rpc-types";
import { messageIdentity } from "../../lib/message-identity";
import { isRenderableMessageText, isVisibleMessageBlock, messageText, splitReaction } from "../../lib/messages";
import { promptSkills, skillNames } from "../../lib/prompt-text";
import type { ReadGroupEntry, ReadGroupUsage } from "../../lib/read-group";
import { asRecord } from "../../lib/wire-value";
import type { TodoSnapshot } from "../../stores/todo";
import { type ToolEntry, toolEntryKey } from "../../stores/tools";
import type { TranscriptDetail } from "../../stores/ui";
import { isSettledAnswer, withoutNoReply, withoutNoReplyTail } from "./bots/quiet-turns";
import { completionFailureCount, deliveredJobCalls, isCompletionMessage, isRestartNotice } from "./completion-events";
import { isCustomMessageCardType } from "./custom-message-meta";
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
	routedSkills?: readonly string[];
	/** User turn boundary, including user messages hidden from the rendered transcript. */
	turnStartedAt?: number;
}

type TimelineState = "done" | "running" | "error" | "launch";

export interface TimelineMarkerSeed {
	state: TimelineState;
	timestamp?: number | string;
	toolIds: string[];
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
	/** The tab's stores (its session runtime): another session gets new ones. */
	stores: unknown;
	generation: number;
}

/** The id a Provider CLI conversation has until its first turn names it (the core's `previousPendingId`). */
const PROVISIONAL_ID = /^momo-pending-/;

/**
 * The transcript for the tab's current session. A switch to another session is a new transcript; a remount under the
 * same conversation is a blank frame, a lost scroll position and every row drawn again (#1009), so it keeps the one it
 * shows while:
 * - it only learns its first id ("" until get_state lands): on a loaded machine the id lands after the empty
 *   transcript's first-run setup is up, and remounting there dropped a provider sign-in in flight;
 * - its agent restarts: the id is unknown until the new process answers, and the stores stay the tab's;
 * - a new CLI conversation gets its real id or a provider continues it under a new id.
 */
export function nextTranscriptIdentity(
	current: TranscriptIdentity,
	sessionId: string,
	stores: unknown,
	continuedFromId?: string,
): TranscriptIdentity {
	if (current.stores === stores && (sessionId === "" || sessionId === current.sessionId)) return current;
	const keeps =
		current.sessionId === "" ||
		(current.stores === stores &&
			(current.sessionId === continuedFromId ||
				(PROVISIONAL_ID.test(current.sessionId) && !PROVISIONAL_ID.test(sessionId))));
	return { sessionId, stores, generation: keeps ? current.generation : current.generation + 1 };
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

/** Keep duplicate counts with the finalized keys. A streaming message can share its identity
 * with an earlier row, and successive renders of that message must keep the same suffix. */
export function indexTranscriptRowKeys(rows: readonly Row[]) {
	const occurrences = new Map<string, number>();
	const key = (row: Row, record: boolean) => {
		const base = transcriptRowBaseKey(row);
		const occurrence = occurrences.get(base) ?? 0;
		if (record) occurrences.set(base, occurrence + 1);
		return occurrence === 0 ? base : `${base}-${occurrence}`;
	};
	const keys = rows.map(row => key(row, true));
	return { keys, nextKey: (row: Row) => key(row, false) };
}

export function buildTranscriptRowKeys(rows: readonly Row[]): string[] {
	return indexTranscriptRowKeys(rows).keys;
}

/** Only the streaming row can have a key in common with history. The expander and pending
 * rows are singletons with their own prefixes. None of these change the next frame's counts. */
export function projectTranscriptRows(
	history: readonly HistoryRow[],
	index: ReturnType<typeof indexTranscriptRowKeys>,
	hidden: number,
	streaming: AgentMessage | null,
	pending: boolean,
) {
	const rows: Row[] = history.slice();
	const rowKeys = index.keys.slice();
	if (hidden > 0) {
		const expander: Row = { kind: "expander", count: hidden };
		rows.unshift(expander);
		rowKeys.unshift(index.nextKey(expander));
	}
	if (streaming) {
		const live: Row = { kind: "streaming", message: streaming };
		rows.push(live);
		rowKeys.push(index.nextKey(live));
	}
	if (pending) {
		rows.push({ kind: "pending" });
		rowKeys.push(index.nextKey({ kind: "pending" }));
	}
	return { rows, rowKeys };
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
			block.type === "text" && isVisibleMessageBlock(block) ? [block.text] : [],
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
	return messageContent(message).some(
		block => (block.type === "text" || block.type === "thinking") && isVisibleMessageBlock(block),
	);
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
	if (message.role === "custom" && message.customType === MAIL_CUSTOM_TYPE && isSilentMailReceipt(message.details))
		return false;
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
	// A failed end says so even without an error message: the turn's card reads it as failed.
	if (message.role === "assistant" && message.stopReason === "error") return true;
	return messageContent(message).some(isVisibleMessageBlock);
}

/** A live message owns a row when it has visible content besides its quiet markers. */
export function isVisibleLiveMessage(message: AgentMessage): boolean {
	const shown = withoutNoReply(message);
	return shown !== null && isVisibleTranscriptMessage(shown);
}

/** Whether the in-flight turn owns a real visible row right now. */
export function hasStreamingTranscriptContent(
	message: AgentMessage | null,
	streamingText: string,
	streamingThinking: string,
	streamingTools: ReadonlyMap<string, ToolEntry>,
): boolean {
	if (!message) return false;
	if (isRenderableMessageText(withoutNoReplyTail(streamingText, true)) || isRenderableMessageText(streamingThinking))
		return true;
	return isVisibleLiveMessage(message) || streamingTools.size > 0;
}

/** The thoughts a reader can open in these messages. */
export function countThoughts(messages: readonly AgentMessage[]): number {
	return messages.flatMap(messageContent).filter(block => block.type === "thinking" && isVisibleMessageBlock(block))
		.length;
}

function isWorkerActivity(message: AgentMessage): boolean {
	if (message.role !== "custom" || message.customType !== MAIL_CUSTOM_TYPE) return false;
	const details = asRecord(message.details);
	return (details?.kind === "progress" || details?.kind === "done") && details.from !== "momo" && !details.fromBot;
}

function summarizeProcess(messages: AgentMessage[]): ProcessMeta {
	let failedEvents = 0;
	const toolCallIds: string[] = [];
	const toolNames: string[] = [];
	for (const message of messages) {
		failedEvents += completionFailureCount(message);
		for (const block of messageContent(message)) {
			if (block.type !== "toolCall") continue;
			toolCallIds.push(toolEntryKey(block));
			toolNames.push(block.name);
		}
	}
	return { stepCount: countThoughts(messages) + toolCallIds.length, failedEvents, toolCallIds, toolNames };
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
	return buildTranscriptHistory(messages, detail, preservedProcessStarts).rows;
}

/** A route belongs to the first work block after delivery, including its in-flight first step. */
export function buildTranscriptHistory(
	messages: AgentMessage[],
	detail: TranscriptDetail,
	preservedProcessStarts?: ReadonlySet<string>,
) {
	const rows: HistoryRow[] = [];
	let routedSkills: string[] = [];
	// Agent notices delivered during a run and the run time each one is owned at (the shared run interval decides).
	const duringRunNotes = new Map<AgentMessage, number>();
	// Stock's persisted todo reminders, folded into the run they continued once rows exist.
	const reminders = new Set<AgentMessage>();
	let processMessages: AgentMessage[] = [];
	let activityUntil = 0;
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
			...(routedSkills.length ? { routedSkills } : {}),
		});
		processMessages = [];
		routedSkills = [];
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
		if (detail === "compact") {
			if (incoming.role === "user") {
				if (steersRun) flushProcess();
				routedSkills = promptSkills(messageText(incoming));
			} else if (incoming.role === "custom" && incoming.customType === "momo-routed-skills") {
				routedSkills = skillNames(asRecord(incoming.details)?.names);
				continue;
			}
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
			rows.push({ kind: "message", message, inRun: true });
			inRun = true;
			continue;
		}
		// A worker update between a call and its result belongs to the open timeline. A report
		// after the result can wake a separate run, even if a quiet reply was filtered out.
		if (detail === "compact" && processMessages.length && isWorkerActivity(message)) {
			if (index >= activityUntil) {
				let next = index + 1;
				while (next < messages.length && isWorkerActivity(messages[next])) next++;
				const result = messages[next];
				if (
					result?.role === "toolResult" &&
					result.toolCallId &&
					processMessages.some(entry =>
						messageContent(entry).some(block => block.type === "toolCall" && block.id === result.toolCallId),
					)
				)
					activityUntil = next;
			}
			if (index < activityUntil) {
				processMessages.push(message);
				continue;
			}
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
		// A plain reply can use routed guidance without calling a tool or thinking aloud.
		// Keep the answer in chat and use its identity for the activity-only disclosure.
		if (
			routedSkills.length &&
			message.role === "assistant" &&
			!processMessages.length &&
			!messageContent(message).some(
				block => block.type === "toolCall" || (block.type === "thinking" && isVisibleMessageBlock(block)),
			)
		) {
			processMessages.push({
				role: "assistant",
				timestamp: message.timestamp,
				id: message.id,
				entryId: message.entryId,
				content: [],
			});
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
			const views = message.content.filter(
				block => block.type === "toolCall" && a2uiToolArgs(block.name, block.arguments),
			);
			if (views.length > 0) {
				const work = message.content.filter(block => block.type !== "text" && !views.includes(block));
				if (work.length > 0 || routedSkills.length) processMessages.push({ ...message, content: work });
				flushProcess();
				if (text.some(isVisibleMessageBlock)) {
					rows.push({ kind: "message", message: { ...message, content: text }, inRun: true });
				}
				rows.push({ kind: "message", message: { ...message, content: views }, inRun: true });
				inRun = true;
				continue;
			}
			if (text.some(isVisibleMessageBlock)) {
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

		const thinking = message.content.filter(block => block.type === "thinking" && isVisibleMessageBlock(block));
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
	const history = chargeJobFailures(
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
	return { rows: history, routedSkills };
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
			block => (block.type === "text" || block.type === "thinking") && !isVisibleMessageBlock(block),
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
	/** The final answer after the tools, even when its NO_REPLY is hidden. */
	answer?: AgentMessage;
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
	a.answer === b.answer &&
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
	messages: readonly AgentMessage[],
	previous?: ReadonlyMap<HistoryRow, WorkTurnRow>,
): Map<HistoryRow, WorkTurnRow> {
	// Match by call occurrence, since restored journals may omit timestamps and compact rows omit quiet answers.
	const answers = new Map<string, AgentMessage>();
	let answer: AgentMessage | null | undefined;
	for (let i = messages.length - 1; i >= 0; i--) {
		const message = messages[i];
		if (!message) continue;
		if (message.role === "user" && !message.steering) answer = undefined;
		if (message.role !== "assistant") continue;
		// Only the last assistant message decides. An earlier answer may have been followed by a failed retry.
		if (answer === undefined) {
			// An old journal omits stopReason even on tool requests. Such a call alone proves no successful end.
			const toolRequest = !message.stopReason && messageToolIds(message).length > 0;
			answer = !toolRequest && isSettledAnswer(message) ? message : null;
		}
		if (answer) for (const id of messageToolIds(message)) answers.set(id, answer);
	}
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
				// An error stock's auto-retry answered past is no end of the turn.
				current.failedEnd = current.failedEnd || message.retryRecovery?.status !== "recovered";
			else if (message.role === "assistant" && message.stopReason !== "aborted" && !message.errorMessage)
				// A reply after the error answered the turn: it did not end failed.
				current.failedEnd = false;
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
		const ids = group.rows.flatMap(row => row.toolCallIds);
		const lastId = ids.at(-1);
		const answer = lastId === undefined ? undefined : answers.get(lastId);
		const built: WorkTurn = {
			ids,
			answer,
			stops,
			running: running && group.open,
			failedEnd: group.failedEnd && !answer,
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
