import { create } from "zustand";
import { codedError, ipcErrorCode } from "../../shared/ipc-error-codes";
import { reportRuntimeError } from "../lib/runtime-errors";
import { focusedTabRpc, type TabRpc } from "../lib/tab-rpc";
import { isSessionReplaced } from "./session-runtime-context";

/** Stock HistoryStorage owns persistence/search. Remote tabs use their omp host's
 * history, never the client's local history. Only local tabs migrate legacy prefs. */
export interface InputHistoryEntry {
	prompt: string;
	ts: number;
	cwd?: string;
	device?: string;
	/** Stock excludes secrets; they remain recallable only during this renderer run. */
	transient?: boolean;
}

export interface InputHistoryContext {
	cwd: string;
	owner: string;
	device?: string;
}

export function workspaceHistory(entries: InputHistoryEntry[], cwd?: string): InputHistoryEntry[] {
	return cwd === undefined ? entries : entries.filter(entry => entry.cwd === cwd);
}

// Stock HistoryStorage.search cannot see transient secret inputs; this filter serves only those renderer-owned drafts.
export function filterHistory(entries: InputHistoryEntry[], query: string, limit = 100): InputHistoryEntry[] {
	const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
	return entries
		.filter(entry => tokens.every(token => entry.prompt.toLowerCase().includes(token)))
		.slice(0, Math.max(0, limit));
}

type Prompt = { prompt: string; cwd?: string };
// Checked by hand: this store is on the first screen, which carries no zod (scripts/check-main-bundle.ts).
function isPrompt(value: unknown): value is Prompt {
	const entry = value as Partial<Prompt> | null;
	return typeof entry?.prompt === "string" && (entry.cwd === undefined || typeof entry.cwd === "string");
}

function stockEntries(data: unknown, device?: string): InputHistoryEntry[] {
	if (!Array.isArray(data)) throw new Error("Unexpected input history");
	return data.map((entry: unknown) => {
		if (!isPrompt(entry) || !("created_at" in entry) || !Number.isFinite(entry.created_at))
			throw new Error("Unexpected input history entry");
		return { prompt: entry.prompt, ts: Number(entry.created_at) * 1000, cwd: entry.cwd, device };
	});
}

// Copy of stock's private `normalizePrompt` (pi-coding-agent session/history-storage.ts),
// the key its UNIQUE(prompt) upsert uses. It runs in the renderer, where stock cannot,
// and must stay exact: a looser key would skip a distinct prompt and the migration
// would then delete it with the legacy prefs copy.
export const promptKey = (prompt: string) =>
	prompt
		.replace(/\r\n?/g, "\n")
		.replace(/[^\S\n]+\n/g, "\n")
		.trim();

/** A refused history command as an Error that keeps its `code` (`remote_offline` while a paired host's link is down). */
function refusal(response: { error: string; code?: string }): Error {
	const code = ipcErrorCode(response);
	return code ? codedError(code, response.error) : new Error(response.error);
}

async function stockHolds(rpc: TabRpc, prompt: string, recent: Set<string>): Promise<boolean> {
	const key = promptKey(prompt);
	if (recent.has(key)) return true;
	const response = await rpc.historySearch(prompt, 1000);
	if (!response.success) throw refusal(response);
	return stockEntries(response.data).some(entry => promptKey(entry.prompt) === key);
}

let migration: Promise<void> | undefined;
async function migratePrefs(rpc: TabRpc): Promise<void> {
	if (migration) return migration;
	migration = (async () => {
		const raw = await window.omp.prefs.get("inputHistory");
		if (!Array.isArray(raw)) return;
		// Stock's add() always stamps "now" and bumps use_count, so recording a prompt stock
		// already holds would lift an old prompt above newer ones. Only missing prompts are
		// recorded; they land newest, which is where the GUI's own ↑ showed them before.
		const recentResponse = await rpc.historyRecent(1000);
		if (!recentResponse.success) throw refusal(recentResponse);
		const recent = new Set(stockEntries(recentResponse.data).map(entry => promptKey(entry.prompt)));
		// Oldest first preserves the legacy newest-first order after stock upserts.
		for (const item of [...raw].reverse()) {
			const entry: Prompt | undefined =
				typeof item === "string" ? { prompt: item } : isPrompt(item) ? item : undefined;
			if (!entry?.prompt.trim() || (await stockHolds(rpc, entry.prompt, recent))) continue;
			const result = await rpc.historyRecord(entry.prompt, entry.cwd);
			if (!result.success) throw refusal(result);
			recent.add(promptKey(entry.prompt));
		}
		// Setting undefined removes the serialized prefs key; no second history copy remains.
		await window.omp.prefs.set("inputHistory", undefined);
	})().finally(() => {
		migration = undefined;
	});
	return migration;
}

interface InputHistoryStore {
	entries: InputHistoryEntry[];
	hydrated: boolean;
	navIndex: number;
	navDraft: string;
	navContext: InputHistoryContext | undefined;
	hydrate: (rpc?: TabRpc, device?: string) => Promise<void>;
	record: (prompt: string, cwd?: string, rpc?: TabRpc, device?: string) => void;
	search: (query: string, limit?: number, cwd?: string, rpc?: TabRpc, device?: string) => Promise<InputHistoryEntry[]>;
	recent: (limit?: number) => InputHistoryEntry[];
	prev: (currentDraft: string, context?: InputHistoryContext) => string | undefined;
	next: (context?: InputHistoryContext) => string | undefined;
	/**
	 * Jump to the entry holding `prompt` (a ⌃R pick) as if ↑ had reached it: the draft is stashed like
	 * ↑ stashes it, so ↓ walks back to it. False when the loaded entries do not hold the prompt.
	 */
	recall: (prompt: string, currentDraft: string, context?: InputHistoryContext) => boolean;
	resetNav: () => void;
}

export const useInputHistoryStore = create<InputHistoryStore>()((set, get) => ({
	entries: [],
	hydrated: false,
	navIndex: -1,
	navDraft: "",
	navContext: undefined,
	hydrate: async (rpc = focusedTabRpc(), device) => {
		try {
			if (device === undefined) await migratePrefs(rpc);
			const response = await rpc.historyRecent(200);
			// The tab closed or changed sessions while this read was in flight: its new runtime reads again.
			if (isSessionReplaced(response)) return;
			if (!response.success) throw refusal(response);
			const incoming = stockEntries(response.data, device);
			set(state => ({
				entries: [
					...state.entries.filter(entry => entry.device !== device || entry.transient),
					...incoming.filter(
						entry =>
							!state.entries.some(old => old.device === device && old.transient && old.prompt === entry.prompt),
					),
				].sort((a, b) => b.ts - a.ts),
				hydrated: true,
			}));
		} catch (error) {
			// Background: loading recall entries is never something the user asked for, so a
			// failure must not interrupt with "Command failed"; the next ready/send retries it. A paired
			// device that went offline reconnects on its own and the tab's next ready reads again.
			if (ipcErrorCode(error) === "remote_offline") return;
			reportRuntimeError("background-task", error, { details: { task: "history_recent" } });
		}
	},
	record: (prompt, cwd, rpc = focusedTabRpc(), device) => {
		const trimmed = prompt.trim();
		if (!trimmed) return;
		const entry: InputHistoryEntry = { prompt: trimmed, ts: Date.now(), cwd, device, transient: true };
		set(state => ({
			entries: [entry, ...state.entries.filter(old => old.device !== device || old.prompt !== trimmed)],
			navIndex: -1,
			navDraft: "",
			navContext: undefined,
		}));
		void rpc
			.historyRecord(trimmed, cwd)
			.then(response => {
				// The prompt was sent; the tab's runtime was replaced before the write's answer came back.
				if (isSessionReplaced(response)) return;
				if (!response.success) throw refusal(response);
				const { skipped } = (response.data ?? {}) as { skipped?: unknown };
				if (typeof skipped !== "boolean") throw new Error("Unexpected input history answer");
				if (!skipped) {
					set(state => ({
						entries: state.entries.map(old => (old === entry ? { ...old, transient: false } : old)),
					}));
					return get().hydrate(rpc, device);
				}
			})
			// The prompt itself was sent. A history write that fails keeps the entry in memory
			// (transient, still recallable) and is logged instead of toasted; a device that went offline is no fault
			// of the write (the link reconnects on its own), so it is not logged.
			.catch(error => {
				if (ipcErrorCode(error) === "remote_offline") return;
				reportRuntimeError("background-task", error, { details: { task: "history_record" } });
			});
	},
	search: async (query, limit = 100, cwd, rpc = focusedTabRpc(), device) => {
		const response = await (query.trim() ? rpc.historySearch(query, limit, cwd) : rpc.historyRecent(limit, cwd));
		if (!response.success) throw refusal(response);
		const transient = filterHistory(
			workspaceHistory(
				get().entries.filter(entry => entry.device === device && entry.transient),
				cwd,
			),
			query,
			limit,
		);
		const stored = stockEntries(response.data, device).filter(
			entry => !transient.some(old => old.prompt === entry.prompt),
		);
		return [...transient, ...stored].sort((a, b) => b.ts - a.ts).slice(0, limit);
	},
	recent: (limit = 100) => get().entries.slice(0, limit),
	prev: (currentDraft, context) => {
		const state = get();
		const entries = workspaceHistory(
			state.entries.filter(entry => entry.device === context?.device),
			context?.cwd,
		);
		const sameContext =
			state.navContext?.owner === context?.owner &&
			state.navContext?.cwd === context?.cwd &&
			state.navContext?.device === context?.device;
		const navIndex = sameContext ? state.navIndex : -1;
		const navDraft = sameContext ? state.navDraft : "";
		if (entries.length === 0) return undefined;
		const nextIndex = navIndex + 1;
		if (nextIndex >= entries.length) return undefined;
		set({ navIndex: nextIndex, navDraft: navIndex === -1 ? currentDraft : navDraft, navContext: context });
		return entries[nextIndex].prompt;
	},
	next: context => {
		const { entries: allEntries, navIndex, navDraft, navContext } = get();
		if (
			navContext?.owner !== context?.owner ||
			navContext?.cwd !== context?.cwd ||
			navContext?.device !== context?.device
		)
			return undefined;
		const entries = workspaceHistory(
			allEntries.filter(entry => entry.device === context?.device),
			context?.cwd,
		);
		if (navIndex === -1) return undefined;
		const nextIndex = navIndex - 1;
		if (nextIndex === -1) {
			set({ navIndex: -1, navDraft: "" });
			return navDraft;
		}
		set({ navIndex: nextIndex });
		return entries[nextIndex]?.prompt;
	},
	recall: (prompt, currentDraft, context) => {
		const state = get();
		const index = workspaceHistory(
			state.entries.filter(entry => entry.device === context?.device),
			context?.cwd,
		).findIndex(entry => entry.prompt === prompt);
		if (index === -1) return false;
		const browsing =
			state.navIndex !== -1 &&
			state.navContext?.owner === context?.owner &&
			state.navContext?.cwd === context?.cwd &&
			state.navContext?.device === context?.device;
		set({ navIndex: index, navDraft: browsing ? state.navDraft : currentDraft, navContext: context });
		return true;
	},
	resetNav: () => {
		if (get().navIndex !== -1 || get().navContext !== undefined)
			set({ navIndex: -1, navDraft: "", navContext: undefined });
	},
}));
