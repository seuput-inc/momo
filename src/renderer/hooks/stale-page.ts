import type { MessagesPage, RpcResponse } from "../../shared/rpc-types";
import type { MessagesStore } from "../stores/messages";
import type { TabCommand } from "../stores/session-runtime-context";

/**
 * The page before the row `target` once a live commit invalidated the cursor that named it: the tail is read again, then
 * the pages before it back to that row, rather than lose loaded history. Loaded when that happens (`loadOlderTranscript`),
 * outside the phone's first screen.
 */
export async function pageBefore(target: string | undefined, command: TabCommand, limit: number): Promise<RpcResponse> {
	let response = await command({ type: "get_transcript_page", fromEnd: true, limit });
	while (response.success) {
		const page = response.data as MessagesPage;
		if (!page.prevCursor || page.messages.some(message => message.entryId === target)) break;
		response = await command({ type: "get_transcript_page", cursor: page.prevCursor, limit });
	}
	// The page holding the old leading entry may also hold older rows in front of
	// it: prepend that page itself (prependPage drops the rows already loaded).
	// Only when the entry opens its page is the page before it the next one.
	const found = response.success ? (response.data as MessagesPage) : undefined;
	if (found?.prevCursor && found.messages[0]?.entryId === target)
		return command({ type: "get_transcript_page", cursor: found.prevCursor, limit });
	return response;
}

/** Native lanes journal each step before agent_end. A steer can split even one running
 * turn across pages. Otherwise the live prefix survives reconciliation *after* the
 * tail, and its tools have no journal results when the tool store is rebuilt. */
export async function includeLivePrefix(
	command: TabCommand,
	tail: MessagesPage,
	held: MessagesStore,
	limit: number,
): Promise<MessagesPage> {
	const start = held.prevCursor ? held.historyStart : 0;
	if (start === undefined) return tail;
	const boundary = start + held.messages.length;
	if (tail.startIndex === undefined || tail.startIndex <= boundary) return tail;
	const live = new Set(held.liveMessages.flatMap(row => (row.entryId ? [row.entryId] : [])));
	const pages = [tail.messages];
	let page = tail;
	while (page.prevCursor && page.previousEntryId && page.startIndex !== undefined && page.startIndex > boundary) {
		const count = live.size;
		for (const row of page.messages) if (row.entryId) live.delete(row.entryId);
		// Follow only pages of this live run. Never walk unrelated history on a reconnect.
		if (!live.size || (live.size === count && !live.has(page.previousEntryId))) break;
		const response = await command({
			type: "get_transcript_page",
			cursor: page.prevCursor,
			limit: Math.min(limit, page.startIndex - boundary),
		});
		if (!response.success) throw new Error(response.error ?? "Transcript page could not be loaded");
		const older = response.data as MessagesPage;
		if (
			older.startIndex === undefined ||
			older.startIndex < boundary ||
			!older.messages.length ||
			older.startIndex + older.messages.length !== page.startIndex ||
			older.messages.at(-1)?.entryId !== page.previousEntryId
		) {
			// Leave the shown rows intact for the next probe if the journal changed between reads.
			throw new Error("Transcript changed during recovery");
		}
		pages.push(older.messages);
		page = older;
	}
	return page === tail
		? tail
		: {
				...tail,
				messages: pages.reverse().flat(),
				startIndex: page.startIndex,
				prevCursor: page.prevCursor,
				previousEntryId: page.previousEntryId,
			};
}
