import type { TranscriptView } from "../../../stores/session";

/**
 * The view a mounted transcript is showing now, read by a transcript that mounts for the same tab and session
 * while the first is still on screen (a split moves the pane to a new parent: the new instance renders before
 * the old one's cleanup saves its view). Without it the new instance restores the view saved when the tab was
 * last left, and the reader lands somewhere they were not.
 */
const live = new Map<string, () => TranscriptView>();

const keyOf = (tabId: string | null | undefined, sessionId: string | undefined) =>
	`${tabId ?? ""}\u0000${sessionId ?? ""}`;

/** Registers `read` as the live view of this tab's session; the returned function lets it go if still its own. */
export function registerLiveView(
	tabId: string | null | undefined,
	sessionId: string | undefined,
	read: () => TranscriptView,
): () => void {
	const key = keyOf(tabId, sessionId);
	live.set(key, read);
	return () => {
		if (live.get(key) === read) live.delete(key);
	};
}

/** The view a mounted transcript of this tab's session shows now, if one is mounted. */
export function liveView(tabId: string | null | undefined, sessionId: string | undefined): TranscriptView | undefined {
	return live.get(keyOf(tabId, sessionId))?.();
}
