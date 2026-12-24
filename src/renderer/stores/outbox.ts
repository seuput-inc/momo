/**
 * What a person sent to a session while the link to the computer running it was down (a paired phone's page, a
 * desktop tab on a paired host): kept here, shown in the composer as "will send when connected", and delivered by
 * lib/outbox-delivery.ts once the link is back. Kept in `localStorage`, so it outlives a reload and a browser that
 * killed the page in the background; every window and page of this origin shares the one list (`storage` events).
 *
 * An item is keyed by the session it was sent to (`outboxSession`), not the tab: a computer that restarted gives its
 * tabs new ids. Its `id` is the host's delivery key (`deliveryId`), so a try whose answer was lost and the next one
 * reach omp once.
 */
import { create } from "zustand";
import type { ExtensionUIRequest, ExtensionUIResponse, ImageContent } from "../../shared/rpc-types";
import { storedList } from "./stored-list";

export type OutboxSend =
	| {
			kind: "message";
			/** As the model gets it (paste markers and emoticons expanded). */
			text: string;
			images: ImageContent[];
	  }
	| {
			kind: "answer";
			/** The tab whose omp asked: a question belongs to that process. */
			tabId: string;
			response: ExtensionUIResponse;
			/** The card, put back if the person takes the answer back. */
			request?: ExtensionUIRequest;
			/** What the person answered, in words. */
			summary: string;
	  };

export type OutboxState =
	/** Waiting for the link. */
	| "held"
	/** On its way. */
	| "sending"
	/** The computer refused it (`error`): it waits for the person (try again, edit, or cancel), and so does what follows. */
	| "failed";

export interface OutboxItem {
	id: string;
	session: string;
	at: number;
	state: OutboxState;
	send: OutboxSend;
	/** A try went out on the link and may have arrived: its answer was lost. */
	tried?: true;
	/** An answer's reads of the computer's open questions that did not list its question (lib/outbox-delivery.ts). */
	misses?: number;
	error?: string;
}

interface OutboxStore {
	items: OutboxItem[];
	/** False once a write did not fit in the browser's storage: what waits would not outlive a reload. */
	saved: boolean;
	hold: (item: OutboxItem) => void;
	patch: (id: string, change: Partial<Pick<OutboxItem, "state" | "tried" | "error" | "misses">>) => void;
	/** Where the full picture behind the copy at `at` of a waiting message was kept. */
	nameOriginal: (id: string, at: number, path: string) => void;
	drop: (id: string) => void;
	/** Read the list again (another window or page changed it). */
	reload: () => void;
	reset: () => void;
}

const STORAGE_KEY = "omp.outbox.v1";

/** The session an item goes to: the computer that runs it and the session's id (the tab's while it has none). */
export function outboxSession(tab: { id: string; device?: string; sessionId?: string }): string {
	return `${tab.device ?? ""}|${tab.sessionId ? `s:${tab.sessionId}` : `t:${tab.id}`}`;
}

function isItem(value: unknown): value is OutboxItem {
	if (typeof value !== "object" || value === null) return false;
	const item = value as Partial<OutboxItem>;
	return (
		typeof item.id === "string" &&
		typeof item.session === "string" &&
		typeof item.at === "number" &&
		typeof item.send === "object" &&
		item.send !== null &&
		(item.send.kind === "message" || item.send.kind === "answer")
	);
}

const persistence = storedList(STORAGE_KEY, isItem);

/** A try cut off by a reload or a closed page was on its way: it is held again, and may have arrived. */
function settled(items: OutboxItem[]): OutboxItem[] {
	return items.map(item => (item.state === "sending" ? { ...item, state: "held", tried: true } : item));
}

export const useOutboxStore = create<OutboxStore>()((set, get) => {
	// What the last failed save (a full store) left in this window alone: items the store never had, and its own
	// newer version of items it does have (null: dropped here).
	let neverStored: OutboxItem[] = [];
	let changedHere = new Map<string, OutboxItem | null>();
	/** The stored list, which another window may have changed, with what only this window holds. */
	const merged = (stored: OutboxItem[]) => [
		...stored.flatMap(item => (changedHere.has(item.id) ? (changedHere.get(item.id) ?? []) : item)),
		...neverStored,
	];
	/** Apply `change` to the list and keep it; what cannot be stored stays in this window. */
	const write = (change: (items: OutboxItem[]) => OutboxItem[]) => {
		const stored = persistence.read();
		const next = change(stored ? merged(stored) : get().items);
		const saved = persistence.write(next);
		neverStored = [];
		changedHere = new Map();
		if (!saved) {
			const inStore = new Set(stored?.map(item => item.id));
			neverStored = next.filter(item => !inStore.has(item.id));
			for (const item of stored ?? []) {
				const mine = next.find(entry => entry.id === item.id) ?? null;
				if (mine !== item) changedHere.set(item.id, mine);
			}
		}
		set({ items: next, saved });
	};
	return {
		items: settled(persistence.read() ?? []),
		saved: true,
		hold: item => write(items => [...items.filter(entry => entry.id !== item.id), item]),
		patch: (id, change) =>
			write(items =>
				items.map(item => {
					if (item.id !== id) return item;
					const next = { ...item, ...change };
					if (change.error === undefined && "error" in change) delete next.error;
					return next;
				}),
			),
		nameOriginal: (id, at, path) =>
			write(items =>
				items.map(item => {
					if (item.id !== id || item.send.kind !== "message") return item;
					const images = item.send.images.map((image, index) => (index === at ? { ...image, path } : image));
					return { ...item, send: { ...item.send, images } };
				}),
			),
		drop: id => write(items => items.filter(item => item.id !== id)),
		reload: () => {
			const stored = persistence.read();
			if (stored) set({ items: merged(stored) });
		},
		reset: () => {
			neverStored = [];
			changedHere = new Map();
			set({ items: [], saved: true });
		},
	};
});

persistence.onChange(() => useOutboxStore.getState().reload());

/** The items waiting for one session, oldest first. */
export function outboxFor(items: readonly OutboxItem[], session: string): OutboxItem[] {
	return items.filter(item => item.session === session).sort((a, b) => a.at - b.at);
}

/** This page holds an answer to `requestId` of `tabId`'s omp: its card stays closed when the request is read again. */
export function answerHeld(tabId: string, requestId: string): boolean {
	return useOutboxStore
		.getState()
		.items.some(
			item => item.send.kind === "answer" && item.send.tabId === tabId && item.send.response.id === requestId,
		);
}
