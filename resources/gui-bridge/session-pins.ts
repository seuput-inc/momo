/**
 * Session pins in omp's pins file, from inside omp: the write of `session-pins-core.ts` with the stock routines this
 * omp imports.
 */
import { type PinsStock, setSessionPinned as setPinned } from "./session-pins-core";

async function bridgeStock(): Promise<PinsStock> {
	const [{ loadPinnedSessionIds }, { replaceFileAtomically }, { getAgentDir, withFileLock }] = await Promise.all([
		import("./omp/pi-coding-agent/session/session-pins"),
		import("./omp/pi-coding-agent/utils/atomic-file"),
		import("./omp/pi-utils"),
	]);
	return { loadPinnedSessionIds, replaceFileAtomically, getAgentDir, withFileLock } as PinsStock;
}

/** Pin (`pinned`) or unpin `sessionId`; a no-op when it already is. */
export function setSessionPinned(sessionId: string, pinned: boolean, givenDir?: string): Promise<boolean> {
	return setPinned(sessionId, pinned, givenDir, bridgeStock);
}
