/**
 * The newest rows of a stored session, read from its journal without an agent (`sessions.tail`). A command of a tab whose
 * agent still starts waits for that start (stores/tab-ready-gate.ts), a second or more, and so did its transcript when
 * no snapshot knew the session. This read starts with the click instead, beside the open itself.
 *
 * It only fetches: `hooks/session-hydration.ts` decides whether the rows may still be painted when they arrive.
 */
import type { AgentMessage } from "../../shared/rpc-types";

/** How long an answer serves the tab its read was started for: the open answers later on a slow link. */
export const TAIL_KEEP_MS = 10_000;

const reads = new Map<string, Promise<AgentMessage[] | null>>();

/** The session's newest rows, or null when nothing can be read (no file yet, a bot's chat, a host without the method). */
export function storedTail(sessionPath: string, device?: string): Promise<AgentMessage[] | null> {
	const key = `${device ?? ""}\u0000${sessionPath}`;
	const running = reads.get(key);
	if (running) return running;
	const read = fetchTail(sessionPath, device);
	reads.set(key, read);
	const forget = () => {
		if (reads.get(key) === read) reads.delete(key);
	};
	void read.then(rows => (rows ? setTimeout(forget, TAIL_KEEP_MS) : forget()), forget);
	return read;
}

async function fetchTail(sessionPath: string, device?: string): Promise<AgentMessage[] | null> {
	try {
		// A web page can be newer than the host that answers it.
		const rows = await window.omp.sessions?.tail?.(sessionPath, device);
		return Array.isArray(rows) && rows.length > 0 ? rows : null;
	} catch {
		// Only the early paint is lost: the tab's own read follows and reports its failure.
		return null;
	}
}

export function resetStoredTailsForTest(): void {
	reads.clear();
}
