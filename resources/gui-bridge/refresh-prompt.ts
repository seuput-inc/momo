/**
 * Explicit directory and instruction edits must reach the very next turn. A
 * proposeHeadRefresh on newer omp can defer the change while the cache is warm.
 */
export function refreshPrompt(
	session: { forceHeadFold(): Promise<void> } | { refreshBaseSystemPrompt(): Promise<void> },
) {
	return "forceHeadFold" in session ? session.forceHeadFold() : session.refreshBaseSystemPrompt();
}
