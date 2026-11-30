/**
 * The turn rail's anchors (row 118): one per prompt in the rows drawn, its preview and its reply's, and which one the reader is on.
 */
import { messageDisplayText } from "../../../lib/messages";
import type { Row } from "../chat-stream-utils";
import { isTranscriptAtLiveEdge } from "./scroll";

export interface ConversationAnchor {
	key: string;
	rowIndex: number;
	preview: string;
	/** Short excerpt of the assistant's reply for this turn, shown below the prompt in the rail hover card. */
	replyPreview?: string;
	timestamp?: number | string;
}

const CONVERSATION_PREVIEW_LIMIT = 180;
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
