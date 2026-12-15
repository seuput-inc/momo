/**
 * Which session reports (`momo.mail` lines in the transcript) the person opened or closed, by report id. Kept in
 * memory for remounts (virtualized rows, tab switches) and in `sessionStorage` so a reload keeps it; newest
 * `MAIL_OPEN_LIMIT` entries only. A report nobody toggled follows its kind's default (`MailNote`).
 */
import { readEntries, saveSessionHistory, sessionStore } from "./browser-storage";

const STORAGE_KEY = "omp.mailOpen";
export const MAIL_OPEN_LIMIT = 300;

let cache: Map<string, boolean> | null = null;

function isToggle(entry: unknown): entry is [string, boolean] {
	return Array.isArray(entry) && typeof entry[0] === "string" && typeof entry[1] === "boolean";
}

function load(): Map<string, boolean> {
	cache ??= new Map(readEntries(sessionStore(), STORAGE_KEY, isToggle));
	return cache;
}

export function rememberedMailOpen(id: string): boolean | undefined {
	return load().get(id);
}

export function rememberMailOpen(id: string, open: boolean): void {
	const map = load();
	map.delete(id);
	map.set(id, open);
	saveSessionHistory(STORAGE_KEY, map, MAIL_OPEN_LIMIT);
}

export function resetMailOpenForTest(): void {
	cache = null;
}
