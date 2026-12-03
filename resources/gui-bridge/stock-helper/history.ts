import { loadOmpModule, ompModuleFile } from "../omp-package";

/** The stock `HistoryStorage` reads the composer's ↑ and ⌃R use, and the write a tab without omp makes. */
interface StockHistory {
	getRecent(limit: number, filter: { cwd?: string }): unknown[];
	search(query: string, limit: number, filter: { cwd?: string }): unknown[];
	add?(prompt: string, cwd?: string, sessionId?: string): Promise<void>;
}

let opened: Promise<StockHistory> | undefined;
/** Stock's process-wide handle on the one history.db every omp on this computer writes (`HistoryStorage.open`). */
function stockHistory(): Promise<StockHistory> {
	opened ??= (async () => {
		// Runtime-selected: the store belongs to the user's resolved omp installation.
		const module = await import(ompModuleFile("pi-coding-agent/session/history-storage"));
		if (typeof module.HistoryStorage?.open !== "function") throw new Error("Installed omp has no HistoryStorage");
		const store = module.HistoryStorage.open() as Partial<StockHistory>;
		if (typeof store.getRecent !== "function" || typeof store.search !== "function")
			throw new Error("Installed omp's HistoryStorage cannot read history");
		return store as StockHistory;
	})().catch(error => {
		opened = undefined;
		throw error;
	});
	return opened;
}

function filter(params: unknown): {
	limit?: number;
	cwd?: string;
	query?: string;
	prompt?: string;
	sessionId?: string;
} {
	if (typeof params !== "object" || params === null) return {};
	const { limit, cwd, query, prompt, sessionId } = params as Record<string, unknown>;
	return {
		...(typeof limit === "number" ? { limit } : {}),
		...(typeof cwd === "string" ? { cwd } : {}),
		...(typeof query === "string" ? { query } : {}),
		...(typeof prompt === "string" ? { prompt } : {}),
		...(typeof sessionId === "string" ? { sessionId } : {}),
	};
}

/** Read-only, sub-millisecond SQLite reads a composer waits on: answered beside the serial queue, never behind a
 * session-list scan. An omp tab's write (`history_record`) stays in its omp (gui-bridge input-history.ts); a tab of
 * another backend (Claude Code, Codex, Antigravity) has no omp and writes through `history.record` here. */
export const UNQUEUED_METHODS: Readonly<Record<string, true>> = { "history.recent": true, "history.search": true };

export const methods: Record<string, (params: unknown) => Promise<unknown>> = {
	"history.recent": async params => {
		const { limit, cwd } = filter(params);
		return (await stockHistory()).getRecent(limit ?? 200, { cwd });
	},
	"history.search": async params => {
		const { limit, cwd, query } = filter(params);
		if (query === undefined) throw new Error("history.search needs a query");
		return (await stockHistory()).search(query, limit ?? 100, { cwd });
	},
	// The same write as the bridge's `history_record`: stock's skip rule (a `/login` code, a `/join` link, an MCP token
	// never reach history.db), then `add`, which resolves once the row is written.
	"history.record": async params => {
		const { prompt, cwd, sessionId } = filter(params);
		if (prompt === undefined) throw new Error("history.record needs a prompt");
		const { shouldSkipHistory } = await loadOmpModule<{ shouldSkipHistory(text: string): boolean }>(
			"pi-coding-agent/modes/controllers/input-controller",
			"shouldSkipHistory",
		);
		const skipped = shouldSkipHistory(prompt);
		if (!skipped) {
			const store = await stockHistory();
			if (typeof store.add !== "function") throw new Error("Installed omp's HistoryStorage cannot write history");
			await store.add(prompt, cwd, sessionId);
		}
		return { skipped };
	},
};
