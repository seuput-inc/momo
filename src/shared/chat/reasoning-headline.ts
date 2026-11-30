/**
 * What a reasoning row's headline claims, adapted from Orca's `nativeChatReasoningHeadline`
 * (src/shared/native-chat/transcript/row-content/native-chat-reasoning-row.ts, MIT, see THIRD_PARTY_NOTICES.txt).
 * Momo's change: it reads the block's start and end times instead of Orca's journal lifecycle.
 */
import { formatChatDuration } from "./duration";

export type ReasoningHeadline =
	/** Still arriving: nothing is claimed in the past tense. */
	| { kind: "reasoning" }
	/** Ended, with no span known. */
	| { kind: "thought" }
	| { kind: "thoughtFor"; duration: string };

const time = (value: number | string | undefined): number | null => {
	if (value === undefined) return null;
	const ms = typeof value === "number" ? value : Date.parse(value);
	return Number.isFinite(ms) ? ms : null;
};

export function reasoningHeadline({
	live,
	startTime,
	endTime,
}: {
	/** The block is still streaming. */
	live: boolean;
	startTime?: number | string;
	endTime?: number | string;
}): ReasoningHeadline {
	if (live) return { kind: "reasoning" };
	const start = time(startTime);
	const end = time(endTime);
	if (start === null || end === null || end < start) return { kind: "thought" };
	return { kind: "thoughtFor", duration: formatChatDuration(Math.max(1, (end - start) / 1000)) };
}
