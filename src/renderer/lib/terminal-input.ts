import type { TerminalSnapshot } from "../../shared/terminal-types";

interface Pending {
	data: string;
	resolve: (sessions: TerminalSnapshot[]) => void;
	reject: (error: unknown) => void;
}

/** The writes still to go, per terminal (`tabId`, PTY id); an entry lives while its writes drain. */
const queues = new Map<string, Pending[]>();

/**
 * Input for one terminal, from every source (typing, the key bar, a paste, a dropped path, a saved command, "Run in
 * terminal"), goes out one write at a time in the order it came: each request sent on its own raced the others, and
 * over the web link a same-tick burst reached the PTY reordered (`clear` → `eclar`). The line is the terminal's, not a
 * screen's: a screen mounted again while a write is in flight queues behind it. The first chunk leaves at once; what
 * arrives meanwhile leaves as one write after it, and each caller hears how its own part went.
 */
export function writeTerminalInput(tabId: string, id: string, data: string): Promise<TerminalSnapshot[]> {
	return new Promise((resolve, reject) => {
		const key = `${tabId}\u0000${id}`;
		const waiting = queues.get(key);
		if (waiting) {
			waiting.push({ data, resolve, reject });
			return;
		}
		const queue = [{ data, resolve, reject }];
		queues.set(key, queue);
		void drain(key, tabId, id, queue);
	});
}

async function drain(key: string, tabId: string, id: string, queue: Pending[]): Promise<void> {
	try {
		while (queue.length > 0) {
			const batch = queue.splice(0);
			try {
				const sessions = await window.omp.terminal.request(tabId, {
					action: "write",
					id,
					data: batch.map(part => part.data).join(""),
				});
				for (const part of batch) part.resolve(sessions);
			} catch (error) {
				for (const part of batch) part.reject(error);
			}
		}
	} finally {
		queues.delete(key);
	}
}
