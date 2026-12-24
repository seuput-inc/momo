/**
 * The window's page tabs: a bot group's room and a bot's page (its items, chats and settings) as ordinary tabs of the
 * strip, beside the sessions' (`stores/tabs.ts`). They run nothing, so the core and its tab list never hear of them: this
 * store keeps which are open, which view each shows and where they stand among the session tabs, and
 * `lib/page-tab-memory.ts` keeps it over a restart. The one on screen is the ui store's `pageTab`
 * (`destination: "tab"`); the session under it keeps the window's focus and its split.
 *
 * What moves between the two kinds of tab (focus, close, step, reorder) is `lib/strip-tabs.ts`; what keeps them in step
 * with the sessions and the bots is `lib/page-tab-keeper.ts`.
 */
import { create } from "zustand";
import {
	type PageTab,
	type PageTabKind,
	type PageTabMemory,
	pageTabId,
	readPageTabs,
	type StripEntry,
} from "../lib/page-tab-memory";
import { type SessionTab, stripTabsOf, type TabsStore, tabSessionKeys, useTabsStore } from "./tabs";
import { useUiStore } from "./ui";

export type { PageTab, PageTabKind } from "../lib/page-tab-memory";
export { pageTabId } from "../lib/page-tab-memory";

/** One chip of the strip. */
export type StripItem = SessionTab | PageTab;

export const isPageTab = (item: StripItem): item is PageTab => item.kind === "room" || item.kind === "bot";

type PageTabsStore = Pick<PageTabMemory, "tabs" | "order">;

function restored(): PageTabsStore {
	const { tabs, order } = readPageTabs();
	return { tabs, order };
}

export const usePageTabs = create<PageTabsStore>()(() => restored());

export const entryOf = (item: StripItem): StripEntry =>
	isPageTab(item) ? { id: item.id } : { id: item.id, keys: tabSessionKeys(item) };

/**
 * The strip's session tabs with the page tabs in their places: each page tab stands after the nearest tab that was on its
 * left and is still there. A session tab the order does not know yet is new, so it stays where the tab store put it.
 */
export function mergeStrip(
	sessions: readonly SessionTab[],
	pages: readonly PageTab[],
	order: readonly StripEntry[],
): StripItem[] {
	if (pages.length === 0) return [...sessions];
	const tabOf = new Map<string, SessionTab>();
	for (const tab of sessions) for (const key of [tab.id, ...tabSessionKeys(tab)]) tabOf.set(key, tab);
	const left = new Map(pages.map(page => [page.id, page]));
	const after = new Map<SessionTab | null, PageTab[]>();
	let anchor: SessionTab | null = null;
	const place = (page: PageTab) => {
		left.delete(page.id);
		after.set(anchor, [...(after.get(anchor) ?? []), page]);
	};
	for (const entry of order) {
		const page = left.get(entry.id);
		if (page) place(page);
		else anchor = [entry.id, ...(entry.keys ?? [])].map(key => tabOf.get(key)).find(Boolean) ?? anchor;
	}
	anchor = sessions.at(-1) ?? null;
	for (const page of [...left.values()]) place(page);
	return [...(after.get(null) ?? []), ...sessions.flatMap(tab => [tab, ...(after.get(tab) ?? [])])];
}

export function stripItemsOf(
	tabs: Pick<TabsStore, "tabs" | "activeTabId" | "split"> = useTabsStore.getState(),
	pages: PageTabsStore = usePageTabs.getState(),
): StripItem[] {
	return mergeStrip(stripTabsOf(tabs), pages.tabs, pages.order);
}

/** The page tab on screen; null on a session or a destination page. */
export const useShownPageTab = (): string | null => useUiStore(s => (s.destination === "tab" ? s.pageTab : null));

/** Opens the page tab at the strip's right end, or shows the one already open (on `view`, when asked). */
export function openPageTab(kind: PageTabKind, key: string, view?: string): void {
	const id = pageTabId(kind, key);
	const { tabs } = usePageTabs.getState();
	if (!tabs.some(tab => tab.id === id)) {
		const page: PageTab = { id, kind, key, view: view ?? "" };
		usePageTabs.setState({ tabs: [...tabs, page], order: [...stripItemsOf(), page].map(entryOf) });
	} else if (view !== undefined) setPageTabView(id, view);
	useUiStore.getState().showPageTab(id);
}

export function setPageTabView(id: string, view: string): void {
	usePageTabs.setState(state =>
		state.tabs.some(tab => tab.id === id && tab.view !== view)
			? { tabs: state.tabs.map(tab => (tab.id === id ? { ...tab, view } : tab)) }
			: state,
	);
}

/** Forgets the page tab; what the window shows next is `closePageTab`'s (lib/strip-tabs.ts). */
export function dropPageTab(id: string): void {
	usePageTabs.setState(state => ({
		tabs: state.tabs.filter(tab => tab.id !== id),
		order: state.order.filter(entry => entry.id !== id),
	}));
}
