import { isQuietResult, NO_REPLY } from "../../../../shared/bots";
import type { AgentMessage, MessageContent } from "../../../../shared/rpc-types";
import { resultDetails } from "../../../lib/format";
import { isRenderableMessageText, messageText } from "../../../lib/messages";
import { parseTodoReminder } from "../todo-reminder";

/**
 * How a finished answer's turn ended, across backends: stock writes `stop`, an ACP agent (Antigravity, Claude Code)
 * `end_turn`, and some leave it unset on a completed message. Never an interruption, a failure or a cut-off.
 */
const ANSWER_ENDS: ReadonlySet<string | undefined> = new Set([undefined, "stop", "end_turn", "endTurn"]);

/** An assistant message that finished without an error, a stop or a steer: its words are the model's own. */
function settledAnswer(message: AgentMessage, ends: ReadonlySet<string | undefined>): boolean {
	return (
		message.role === "assistant" &&
		ends.has(message.stopReason) &&
		!message.errorMessage &&
		!message.cancelled &&
		!message.isError &&
		!message.steering
	);
}

/** Only a completed marker, never a result with NO_REPLY appended or a person's quotation. */
export function quietMarker(message: AgentMessage): boolean {
	if (!settledAnswer(message, ANSWER_ENDS)) return false;
	if (
		Array.isArray(message.content) &&
		!message.content.every(block => block.type === "text" || (block.type === "thinking" && !block.narration))
	)
		return false;
	const text = messageText(message);
	return !text.includes("\n") && isQuietResult(text);
}

const LOOKUPS = ["read", "grep", "find", "ls", "glob"];

/** Keep every unknown operation. A lookup is private bookkeeping only after its matching successful result. */
function quietStart(messages: AgentMessage[], end: number, floor: number): number {
	let start = end;
	while (start > floor) {
		const entry = messages[start - 1];
		if (!entry || entry.errorMessage || entry.cancelled || entry.isError) break;
		if (parseTodoReminder(entry)) {
			start--;
			continue;
		}
		if (entry.role === "custom" && entry.customType === "advisor") {
			const notes = resultDetails(entry)?.notes;
			if (Array.isArray(notes) && notes.length && notes.every(note => note?.severity === "nit")) {
				start--;
				continue;
			}
		}
		if (
			entry.role !== "toolResult" ||
			entry.isError !== false ||
			!entry.toolCallId ||
			!LOOKUPS.includes(entry.toolName ?? "") ||
			start - 2 < floor
		)
			break;
		const request = messages[start - 2];
		if (
			request?.role !== "assistant" ||
			request.stopReason !== "toolUse" ||
			request.errorMessage ||
			!Array.isArray(request.content)
		)
			break;
		const calls = request.content.filter(block => block.type !== "thinking" || block.narration);
		if (
			calls.length !== 1 ||
			calls[0]?.type !== "toolCall" ||
			calls[0].id !== entry.toolCallId ||
			calls[0].name !== entry.toolName
		)
			break;
		start -= 2;
	}
	return start;
}

/** Projection of finalized compact bot history only. Full detail, live pending work and the journal keep their records. */
export function compactBotHistory(messages: AgentMessage[]): AgentMessage[] {
	let kept: AgentMessage[] | undefined;
	let from = 0;
	for (let i = 0; i < messages.length; i++) {
		const message = messages[i];
		if (!message || !quietMarker(message)) continue;
		const end = quietStart(messages, i, from);
		kept ??= [];
		for (; from < end; from++) kept.push(messages[from]);
		from = i + 1;
	}
	if (!kept) return messages;
	for (; from < messages.length; from++) kept.push(messages[from]);
	return kept;
}

/** Also a reply that calls tools: its bare `NO_REPLY` beside the calls is no answer either. */
const WORK_ENDS: ReadonlySet<string | undefined> = new Set([...ANSWER_ENDS, "toolUse", "tool_use"]);

/** A text block that says only `NO_REPLY` (surrounding whitespace aside). */
function bareNoReplyBlock(block: MessageContent): boolean {
	return block.type === "text" && block.text.trim() === NO_REPLY;
}

/** What stays for the reader once the bare `NO_REPLY` blocks are gone: a call, a picture, or words addressed to them. */
function speaks(block: MessageContent): boolean {
	if (block.type === "toolCall" || block.type === "image") return true;
	if (block.type === "text") return isRenderableMessageText(block.text);
	if (block.type === "thinking") return Boolean(block.narration) && isRenderableMessageText(block.thinking);
	return false;
}

/**
 * The message as the transcript draws it without its bare `NO_REPLY`: `null` when nothing for the reader is left
 * (a routine's or background check's silent end, with or without private reasoning), the message minus that text
 * block when it also called tools or said something else (the work card stays), and the same object otherwise.
 * An answer that only mentions NO_REPLY in its words, ends a longer text with it, failed, was stopped or was a
 * person's message keeps it.
 */
export function withoutNoReply(message: AgentMessage): AgentMessage | null {
	if (!settledAnswer(message, WORK_ENDS)) return message;
	const content = message.content;
	if (typeof content === "string") return content.trim() === NO_REPLY ? null : message;
	if (!Array.isArray(content) || !content.some(bareNoReplyBlock)) return message;
	const rest = content.filter(block => !bareNoReplyBlock(block));
	if (!rest.some(speaks)) return null;
	return { ...message, content: rest };
}

/**
 * A finished answer that is the bare line `NO_REPLY` and nothing else (no tool call, error or picture): a routine's or
 * a background check's silent end. Outside a bot chat (whose quiet line `QuietReply` keeps it) it draws no bubble.
 * An answer that only mentions NO_REPLY in its words, or ends a longer answer with it, keeps its bubble.
 */
export function bareNoReply(message: AgentMessage): boolean {
	return withoutNoReply(message) === null;
}

/**
 * The transcript without its bare `NO_REPLY` answers ({@link bareNoReply}) and without the bare `NO_REPLY` text a
 * tool-calling reply wrote beside its calls ({@link withoutNoReply}); the same array when it has none.
 */
export function withoutBareNoReply(messages: AgentMessage[]): AgentMessage[] {
	let kept: AgentMessage[] | undefined;
	for (let index = 0; index < messages.length; index++) {
		const message = messages[index] as AgentMessage;
		const shown = withoutNoReply(message);
		if (shown === message && !kept) continue;
		kept ??= messages.slice(0, index);
		if (shown) kept.push(shown);
	}
	return kept ?? messages;
}

/**
 * Live reply text that is, or is still typing toward, a bare `NO_REPLY` (`NO_`, `NO_REP`…): it draws no streaming
 * row, so the marker never flashes before the finished message drops it.
 */
export function streamingNoReply(text: string): boolean {
	const trimmed = text.trim();
	return trimmed.length >= 3 && NO_REPLY.startsWith(trimmed);
}

/** Live reply text worth a streaming row: renderable, and not a bare `NO_REPLY` on its way ({@link streamingNoReply}). */
export function isLiveReplyText(text: string): boolean {
	return isRenderableMessageText(text) && !streamingNoReply(text);
}
