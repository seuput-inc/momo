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
/** Answers are at most 200 KiB each (`sessions/tail.rs`), so these hold at most 1.6 MiB however fast sessions are picked. */
export const TAIL_KEPT = 8;

interface Read {
	rows: Promise<AgentMessage[] | null>;
	timer?: ReturnType<typeof setTimeout>;
}

/** Oldest first. */
const reads = new Map<string, Read>();

const keyOf = (sessionPath: string, device?: string) => `${device ?? ""}\u0000${sessionPath}`;

function forget(key: string): void {
	clearTimeout(reads.get(key)?.timer);
	reads.delete(key);
}

/** The session's newest rows, or null when nothing can be read (no file yet, a bot's chat, a host without the method). */
export function storedTail(sessionPath: string, device?: string): Promise<AgentMessage[] | null> {
	const key = keyOf(sessionPath, device);
	const running = reads.get(key);
	if (running) return running.rows;
	const read: Read = { rows: fetchTail(sessionPath, device) };
	reads.set(key, read);
	for (const oldest of reads.keys()) {
		if (reads.size <= TAIL_KEPT) break;
		forget(oldest);
	}
	void read.rows.then(rows => {
		if (reads.get(key) !== read) return;
		if (rows) read.timer = setTimeout(() => forget(key), TAIL_KEEP_MS);
		else forget(key);
	});
	return read.rows;
}

/** The tab closed: nobody waits for its rows. */
export function forgetStoredTail(sessionPath: string, device?: string): void {
	forget(keyOf(sessionPath, device));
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
	for (const key of [...reads.keys()]) forget(key);
}

export const storedTailsForTest = (): number => reads.size;
