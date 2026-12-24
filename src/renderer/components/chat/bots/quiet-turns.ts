import { isLeftover, isMarkerDressing, NO_REPLY } from "../../../../shared/bots";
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

/** Whether the text after `seam` starts a paragraph of its own: nothing joins it to the words before. */
function startsApart(text: string, line: number, seam: number, seams: readonly number[]): boolean {
	const left = text.slice(line, seam);
	if (markerStart(text.slice(0, seam), seams) >= 0) return true;
	// A blank at the seam, a quote's or another line mark, an opening `**` or an open code span means one line, cut in two.
	return (
		!/(?:^|[\s\u0085>#-])[*_`~]*$/.test(left) &&
		!/^[\s\u0085]/.test(text.slice(seam)) &&
		left.split("`").length % 2 === 1
	);
}

/** Where the line that a marker at `at` stands alone on starts, or -1. A content block can start one too. */
function markerLine(text: string, at: number, seams: readonly number[]): number {
	const line = text.lastIndexOf("\n", at) + 1;
	if (isMarkerDressing(text.slice(line, at))) return line;
	for (const seam of seams)
		if (seam > line && seam <= at && isMarkerDressing(text.slice(seam, at)))
			return startsApart(text, line, seam, seams) ? seam : -1;
	return -1;
}

/** A block that starts with a letter or a fence can be a paragraph of its own, not the rest of the marker's line. */
const OWN_LINE = /^(?:```|~~~|\p{Alphabetic})/u;

/**
 * Where the marker that ends `text` starts with its dressing, or -1. `isQuietResult` over content blocks, which start
 * at `seams`: they can cut a marker or a word anywhere, or be paragraphs. What follows the marker has to be leftovers
 * read either way, so blocks that say something together are never judged one by one.
 */
function markerStart(text: string, seams: readonly number[], growing = false): number {
	const at = text.lastIndexOf(NO_REPLY);
	if (at < 0) return -1;
	const end = at + NO_REPLY.length;
	if (!isLeftover(text.slice(end), growing)) return -1;
	const cuts = seams.filter(
		seam => seam >= end && OWN_LINE.test(text.slice(seam, seam + 3)) && !/[\s\u0085]/.test(text[seam - 1]),
	);
	if (cuts.length) {
		const lines = [end, ...cuts].map((from, i) => text.slice(from, cuts[i]));
		if (!isLeftover(lines.join("\n"), growing)) return -1;
	}
	return markerLine(text, at, seams);
}

/** Where a marker that is still being written starts, or -1. */
function partialMarkerStart(text: string, seams: readonly number[]): number {
	for (let length = NO_REPLY.length - 1; length > 0; length--)
		if (text.endsWith(NO_REPLY.slice(0, length))) {
			const start = markerLine(text, text.length - length, seams);
			if (start >= 0) return start;
		}
	return -1;
}

/** The text before a suffix of marker lines and their leftovers. The same text when there is no such suffix. */
function withoutMarkers(text: string, seams: readonly number[], streaming: boolean): string {
	let rest = text.trimEnd();
	let removed = false;
	while (rest) {
		const live = streaming && !removed;
		let start = markerStart(rest, seams, live);
		if (start < 0 && live) start = partialMarkerStart(rest, seams);
		if (start < 0) break;
		removed = true;
		rest = rest.slice(0, start).trimEnd();
	}
	return removed ? rest : text;
}

/** Remove a suffix of standalone marker lines and their leftovers. Keep all original spacing without such a suffix. */
export function withoutNoReplyTail(text: string, streaming = false): string {
	return withoutMarkers(text, [], streaming);
}

/**
 * The reader's text of each content block (`index` in the message) without the markers that end it. Blocks next to each
 * other are one text. A call, a picture or private reasoning between two blocks ends it.
 */
function replyParts(blocks: readonly { index: number; text: string }[], streaming = false): string[] {
	const shown: string[] = [];
	for (let first = 0; first < blocks.length; ) {
		let end = first + 1;
		while (end < blocks.length && blocks[end].index === blocks[end - 1].index + 1) end++;
		const seams: number[] = [];
		let text = "";
		for (const block of blocks.slice(first, end)) {
			if (text) seams.push(text.length);
			text += block.text;
		}
		const kept = withoutMarkers(text, seams, streaming && end === blocks.length).length;
		let at = 0;
		for (const block of blocks.slice(first, end)) {
			shown.push(block.text.slice(0, Math.max(0, kept - at)));
			at += block.text.length;
		}
		first = end;
	}
	return shown;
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
	const read = content.flatMap((block, index) => {
		const text = readerTextOf(block);
		return text === null ? [] : [{ index, text }];
	});
	const parts = replyParts(read);
	const shown = new Map(read.map(({ index }, i) => [index, parts[i]]));
	let kept: MessageContent[] | undefined;
	for (const [index, block] of content.entries()) {
		const text = shown.get(index);
		if (text === undefined || text === readerTextOf(block)) {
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
	const blocks = streamingTextBlocks.map(({ index, start }, i) => ({
		index,
		text: streamingText.slice(start, streamingTextBlocks[i + 1]?.start),
	}));
	return replyParts(blocks, true).join("");
}

export function hasStreamingReply(state: MessagesStore): boolean {
	return isRenderableMessageText(streamingReplyText(state));
}
