/** Reorders the strip's two kinds of tab in one order: the desktop's strip and the tab overview load it, a phone never. */
import { entryOf, isPageTab, mergeStrip, usePageTabs } from "../stores/page-tabs";
import { useTabsStore } from "../stores/tabs";

/** Moves the tabs `ids` before or after the tab `target` of the strip; the session tabs' own order is the core's. */
export async function moveStripItems(ids: ReadonlySet<string>, target: string, after: boolean): Promise<void> {
	const store = useTabsStore.getState();
	// Every tab, those off the strip too, so each keeps its place beside its neighbours (the overview lists them all).
	const pages = usePageTabs.getState();
	const items = mergeStrip(store.tabs, pages.tabs, pages.order);
	const moved = items.filter(item => ids.has(item.id));
	const rest = items.filter(item => !ids.has(item.id));
	const at = items.findIndex(item => item.id === target);
	if (at < 0 || moved.length === 0) return;
	const before = items.slice(0, at + Number(after)).filter(item => !ids.has(item.id)).length;
	const next = [...rest.slice(0, before), ...moved, ...rest.slice(before)];
	const sessions = moved.filter(item => !isPageTab(item)).map(item => item.id);
	if (sessions.length > 0) {
		const index = rest.slice(0, before).filter(item => !isPageTab(item)).length;
		const saved = store.moveTab(sessions, index);
		if (pages.tabs.length > 0) usePageTabs.setState({ order: next.map(entryOf) });
		await saved;
		return;
	}
	usePageTabs.setState({ order: next.map(entryOf) });
}
