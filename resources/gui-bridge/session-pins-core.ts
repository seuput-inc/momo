/**
 * Session pins in omp's pins file (stock session/session-pins.ts).
 *
 * Kept instead of stock `toggleSessionPin`, which flips the stored state: the GUI
 * asks for a state, and assigning it is retry-safe, while load-then-toggle is two
 * steps that race another process. The write is stock's: the same cross-process
 * lock, a 0600 temp file and `replaceFileAtomically`. src/main/bridge-session-pins.test.ts
 * pins it to stock's file format and lock.
 *
 * Dependency-free: the bridge hands it the stock routines it imports inside omp (`session-pins.ts`), the stock helper
 * the installed omp's (`stock-helper/sessions.ts` `sessions.setPinned`, for a chat on another backend).
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";

/** omp's pins file: a JSON array of session ids. */
const PINS_FILENAME = "session-pins.json";

/** The stock routines the write uses: the bridge imports them inside omp; the stock helper loads the installed omp's. */
export interface PinsStock {
	loadPinnedSessionIds(agentDir: string): Promise<Set<string>>;
	replaceFileAtomically(tmpPath: string, filePath: string): Promise<void>;
	getAgentDir(): string;
	withFileLock<T>(filePath: string, run: () => Promise<T>): Promise<T>;
}

/** Pin (`pinned`) or unpin `sessionId`; a no-op when it already is. */
export async function setSessionPinned(
	sessionId: string,
	pinned: boolean,
	givenDir: string | undefined,
	stock: () => Promise<PinsStock>,
): Promise<boolean> {
	const { loadPinnedSessionIds, replaceFileAtomically, getAgentDir, withFileLock } = await stock();
	const agentDir = givenDir ?? getAgentDir();
	const filePath = path.join(agentDir, PINS_FILENAME);
	await fs.mkdir(agentDir, { recursive: true });
	return withFileLock(filePath, async () => {
		const pins = await loadPinnedSessionIds(agentDir);
		if (pins.has(sessionId) === pinned) return pinned;
		if (pinned) pins.add(sessionId);
		else pins.delete(sessionId);
		const tmpPath = `${filePath}.${process.pid}.${crypto.randomUUID()}.tmp`;
		try {
			await fs.writeFile(tmpPath, JSON.stringify([...pins], null, "\t"), { encoding: "utf-8", mode: 0o600 });
			await replaceFileAtomically(tmpPath, filePath);
		} catch (error) {
			await fs.rm(tmpPath, { force: true }).catch(() => {});
			throw error;
		}
		return pinned;
	});
}
