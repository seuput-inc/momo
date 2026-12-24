import type { MessagesPage, RpcResponse } from "../../shared/rpc-types";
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
