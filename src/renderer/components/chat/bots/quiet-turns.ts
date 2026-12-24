import { isQuietResult, NO_REPLY, quietMarkerStart } from "../../../../shared/bots";
import type { AgentMessage, MessageContent } from "../../../../shared/rpc-types";
import { resultDetails } from "../../../lib/format";
import { isRenderableMessageText } from "../../../lib/messages";
import type { MessagesStore } from "../../../stores/messages";
import { parseTodoReminder } from "../todo-reminder";

/**
 * How a finished answer's turn ended, across backends: stock writes `stop`, an ACP agent (Antigravity, Claude Code)
 * `end_turn` / `endTurn`, and some leave it unset (`undefined`, JSON `null`, or `""`) on a completed message.
 * Never an interruption, a failure or a cut-off.
 */
const ANSWER_ENDS: ReadonlySet<string> = new Set(["stop", "end_turn", "endturn", "completed", "success"]);

/** An assistant message that finished without an error, a stop or a steer: its words are the model's own. */
export function isSettledAnswer(message: AgentMessage, ends: ReadonlySet<string> = ANSWER_ENDS): boolean {
	const reason = message.stopReason;
	const endedNormally = reason == null || reason === "" || ends.has(reason.toLowerCase());
	return (
		message.role === "assistant" &&
		endedNormally &&
		!message.errorMessage &&
		!message.cancelled &&
		!message.isError &&
		!message.steering
	);
}

/** The token so far, after any opening Markdown decoration. */
function markerCore(line: string): string {
	return line.trimStart().replace(/^(?:#+\s*|[-*>]\s+)?[*_`~\s]*/, "");
}

/** Content blocks can bisect a marker, including its Markdown decoration, or split it from its leftover tokens. */
function continuesMarker(left: string, right: string): boolean {
	const marker = quietMarkerStart(left);
	if (marker >= 0 && quietMarkerStart(left + right) === marker) return true;
	const before = left.slice(left.lastIndexOf("\n") + 1);
	if (!before) return false;
	const newline = right.indexOf("\n");
	const after = newline < 0 ? right : right.slice(0, newline);
	if (!after) return !right;
	const line = before + after;
	return isQuietResult(line) || NO_REPLY.startsWith(markerCore(line));
}

/**
 * Remove a suffix of standalone marker lines and their leftover tokens. Keep all original spacing when there is no
 * such suffix.
 */
export function withoutNoReplyTail(text: string, streaming = false): string {
	let rest = text.trimEnd();
	let removed = false;
	while (rest) {
		let start = quietMarkerStart(rest);
		if (start < 0) {
			start = rest.lastIndexOf("\n") + 1;
			const prefix = streaming && !removed && markerCore(rest.slice(start));
			if (!prefix || !NO_REPLY.startsWith(prefix)) break;
		}
		removed = true;
		rest = rest.slice(0, start).trimEnd();
	}
	return removed ? rest : text;
}

/** Block boundaries can separate whole markers or bisect one token. Keep the original blocks and their metadata. */
function replyParts(parts: string[], streaming = false): string[] {
	for (let first = 0; first < parts.length; first++) {
		let end = first;
		let joined = parts[first];
		while (end + 1 < parts.length && continuesMarker(joined, parts[end + 1])) joined += parts[++end];
		const shown = withoutNoReplyTail(joined, streaming && end === parts.length - 1);
		if (shown !== joined) {
			let remaining = shown.length;
			for (let i = first; i <= end; i++) {
				const part = parts[i];
				parts[i] = part.slice(0, remaining);
				remaining = Math.max(0, remaining - part.length);
			}
		}
		first = end;
	}
	return parts;
}

/** Reader-facing text carried by a content block (`text`, or `thinking` flagged as `narration`), else `null`. */
function readerTextOf(block: MessageContent): string | null {
	if (block.type === "text") return block.text;
	if (block.type === "thinking" && block.narration) return block.thinking;
	return null;
}

/** Only a completed marker, never a result with NO_REPLY appended or a person's quotation. */
export function quietMarker(message: AgentMessage): boolean {
	return isSettledAnswer(message) && withoutNoReply(message) === null;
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
		const projected = withoutNoReply(request)?.content;
		if (!Array.isArray(projected)) break;
		const calls = projected.filter(block => block.type !== "thinking" || block.narration);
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
const WORK_ENDS: ReadonlySet<string> = new Set([...ANSWER_ENDS, "tooluse", "tool_use", "tool_calls"]);

/** What stays for the reader once the bare `NO_REPLY` blocks are gone: a call, a picture, or words addressed to them. */
function speaks(block: MessageContent): boolean {
	if (block.type === "toolCall" || block.type === "image") return true;
	if (block.type === "text") return isRenderableMessageText(block.text);
	if (block.type === "thinking") return Boolean(block.narration) && isRenderableMessageText(block.thinking);
	return false;
}

/** Transcript projection only. Keep tool calls, images, real answers and the original journal records. */
export function withoutNoReply(message: AgentMessage): AgentMessage | null {
	if (!isSettledAnswer(message, WORK_ENDS)) return message;
	const content = message.content;
	if (typeof content === "string") {
		const shown = withoutNoReplyTail(content);
		if (shown === content) return message;
		return shown ? { ...message, content: shown } : null;
	}
	if (!Array.isArray(content)) return message;
	const shown = replyParts(content.map(block => readerTextOf(block) ?? ""));
	let kept: MessageContent[] | undefined;
	for (const [index, block] of content.entries()) {
		const original = readerTextOf(block) ?? "";
		const text = shown[index];
		if (text === original) {
			kept?.push(block);
			continue;
		}
		kept ??= content.slice(0, index);
		if (text && block.type === "text") kept.push({ ...block, text });
		if (text && block.type === "thinking") kept.push({ ...block, thinking: text });
	}
	if (!kept) return message;
	return kept.some(speaks) ? { ...message, content: kept } : null;
}

/**
 * A completed marker-only answer has no transcript bubble, including when private reasoning preceded the markers.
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

/** Apply the same projection to a snapshot or deltas, before Markdown parsing and before deciding to draw a row. */
export function streamingReplyText({
	streamingText,
	streamingTextBlocks,
}: Pick<MessagesStore, "streamingText" | "streamingTextBlocks">): string {
	if (!streamingText.includes("N")) return streamingText;
	if (streamingTextBlocks.length < 2) return withoutNoReplyTail(streamingText, true);
	const parts = streamingTextBlocks.map(({ start }, i) =>
		streamingText.slice(start, streamingTextBlocks[i + 1]?.start),
	);
	return replyParts(parts, true).join("");
}

export function hasStreamingReply(state: MessagesStore): boolean {
	return isRenderableMessageText(streamingReplyText(state));
}
