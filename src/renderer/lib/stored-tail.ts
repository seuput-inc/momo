/**
 * The newest rows of a stored session, read from its journal without an agent (`sessions.tail`). A command of a tab whose
 * agent still starts waits for that start (stores/tab-ready-gate.ts), a second or more, and so did its transcript when
 * no snapshot knew the session. This read starts with the click instead, beside the open itself.
 *
 * It only fetches: `hooks/session-hydration.ts` decides whether the rows may still be painted when they arrive.
 */
import type { IpcStoredTail } from "../../shared/ipc-types";
import { sameSessionPath, sessionPathOptionsForPlatform } from "../../shared/session-path-match";

/** How long an answer serves the tab its read was started for: the open answers later on a slow link. */
export const TAIL_KEEP_MS = 10_000;
/** Answers are at most 200 KiB each (`sessions/tail.rs`), so these hold at most 1.6 MiB however fast sessions are picked. */
export const TAIL_KEPT = 8;

interface Read {
	answer: Promise<IpcStoredTail | null>;
	/** The answer once it is here, for a reader that cannot wait. */
	rows?: IpcStoredTail;
	timer?: ReturnType<typeof setTimeout>;
}

/** Oldest first. */
const reads = new Map<string, Read>();

const keyOf = (sessionPath: string, device?: string) => `${device ?? ""}\u0000${sessionPath}`;

function forget(key: string): void {
	clearTimeout(reads.get(key)?.timer);
	reads.delete(key);
}

/**
 * The session's newest rows, or null when nothing can be read (no file yet, a host without the method). `botId`: the
 * bot whose chat it is. The host refuses a bot's chat asked for without it, so a refused read is asked again once a tab
 * knows its bot.
 */
export function storedTail(sessionPath: string, device?: string, botId?: string): Promise<IpcStoredTail | null> {
	const key = keyOf(sessionPath, device);
	const running = reads.get(key);
	if (running) return running.answer;
	const read: Read = { answer: fetchTail(sessionPath, device, botId) };
	reads.set(key, read);
	for (const oldest of reads.keys()) {
		if (reads.size <= TAIL_KEPT) break;
		forget(oldest);
	}
	void read.answer.then(answer => {
		if (reads.get(key) !== read) return;
		if (answer) {
			read.rows = answer;
			read.timer = setTimeout(() => forget(key), TAIL_KEEP_MS);
		} else forget(key);
	});
	return read.answer;
}

/**
 * Whether the rows read for `reference` can be those of the session main now names `sessionPath`: false only when the
 * host said they are another conversation's.
 */
export function tailMayBeOf(reference: string, sessionPath: string, device?: string): boolean {
	const rows = reads.get(keyOf(reference, device))?.rows;
	return !rows || isTailOf(rows, { sessionPath });
}

/** The tab closed: nobody waits for its rows. */
export function forgetStoredTail(sessionPath: string, device?: string): void {
	forget(keyOf(sessionPath, device));
}

async function fetchTail(sessionPath: string, device?: string, botId?: string): Promise<IpcStoredTail | null> {
	try {
		// A web page can be newer than the host that answers it.
		const answer = await window.omp.sessions?.tail?.(sessionPath, device, botId);
		return Array.isArray(answer?.sessionPaths) && Array.isArray(answer.messages) && answer.messages.length > 0
			? answer
			: null;
	} catch {
		// Only the early paint is lost: the tab's own read follows and reports its failure.
		return null;
	}
}

/**
 * The rows are those of the session the tab is on. A reference can lead to another conversation than its own (a model
 * switch goes on in a new journal), so the host names the one it read. A tab that knows only the reference it asked by
 * is opened by the same rule.
 */
export function isTailOf(answer: IpcStoredTail, tab: { sessionPath?: string; pendingSessionPath?: string }): boolean {
	if (!tab.sessionPath || tab.sessionPath === tab.pendingSessionPath) return true;
	const options = sessionPathOptionsForPlatform();
	return answer.sessionPaths.some(name => sameSessionPath(name, tab.sessionPath, options));
}

export function resetStoredTailsForTest(): void {
	for (const key of [...reads.keys()]) forget(key);
}

export const storedTailsForTest = (): number => reads.size;
