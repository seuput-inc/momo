/**
 * The window's page tabs as they are kept over a restart: a bot group's room and a bot's page stand in the tab strip
 * beside the sessions (`stores/page-tabs.ts`), and nothing in the core knows of them. Device-local, one entry per window
 * slot as the tab snapshot is. The ui store reads it for its first frame, so this module imports no store.
 */

export type PageTabKind = "room" | "bot";

export interface PageTab {
	/** `<kind>:<key>`, safe as a DOM attribute. */
	id: string;
	kind: PageTabKind;
	/** The group's or the bot's `pageKey`: its id, with the paired computer it is on. */
	key: string;
	/** Which of its views a bot's page shows: `items`, `chats` or `settings`. A room has one. */
	view: string;
}

/** One place of the strip: a page tab's id, or a session tab by its id and the session it holds (ids change over a restart). */
export interface StripEntry {
	id: string;
	keys?: string[];
}

export interface PageTabMemory {
	tabs: PageTab[];
	/** The page tab on screen; null while a session is. */
	active: string | null;
	order: StripEntry[];
}

const STORAGE_KEY = "omp.pageTabs";
const LIMIT = 60;

/** Main's `?slot=`, the creation order of the windows: a relaunch restores them in that order. */
export function windowSlot(): string {
	try {
		return new URLSearchParams(window.location.search).get("slot") ?? "0";
	} catch {
		return "0";
	}
}

/** A group or a bot by its id and the paired computer it is on (none: this one). */
export const pageKey = (id: string, device?: string): string => (device ? `${device}\0${id}` : id);

export const pageTabId = (kind: PageTabKind, key: string): string => `${kind}:${encodeURIComponent(key)}`;

const strings = (value: unknown): string[] =>
	Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : [];

export function readPageTabs(): PageTabMemory {
	const none: PageTabMemory = { tabs: [], active: null, order: [] };
	try {
		const raw = typeof localStorage === "undefined" ? null : localStorage.getItem(`${STORAGE_KEY}:${windowSlot()}`);
		if (!raw) return none;
		const saved = JSON.parse(raw) as Partial<Record<keyof PageTabMemory, unknown>>;
		const tabs = (Array.isArray(saved.tabs) ? (saved.tabs as Partial<PageTab>[]) : []).flatMap(tab =>
			(tab?.kind === "room" || tab?.kind === "bot") && typeof tab.key === "string" && tab.key
				? [
						{
							id: pageTabId(tab.kind, tab.key),
							kind: tab.kind,
							key: tab.key,
							view: typeof tab.view === "string" ? tab.view : "",
						},
					]
				: [],
		);
		const order = (Array.isArray(saved.order) ? (saved.order as Partial<StripEntry>[]) : []).flatMap(entry =>
			typeof entry?.id === "string" ? [{ id: entry.id, keys: strings(entry.keys) }] : [],
		);
		return {
			tabs: tabs.slice(0, LIMIT),
			active: tabs.find(tab => tab.id === saved.active)?.id ?? null,
			order: order.slice(0, LIMIT * 2),
		};
	} catch {
		return none;
	}
}

export function writePageTabs(memory: PageTabMemory): void {
	try {
		const key = `${STORAGE_KEY}:${windowSlot()}`;
		if (memory.tabs.length === 0) localStorage.removeItem(key);
		else localStorage.setItem(key, JSON.stringify(memory));
	} catch {
		// A full or refused storage keeps the tabs for this page only.
	}
}
