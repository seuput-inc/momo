/**
 * A terminal's bell (xterm `onBell`, BEL from the shell) while nobody sees the terminal gives its tab the done mark,
 * the ✓ an unseen finish leaves: no OS notification, no sound. The terminal panel draws only the focused tab's
 * terminals, so "off screen" is the page being hidden (a minimized window, a phone page in the background), or the
 * tab no longer shown when the bell's output is parsed.
 */
import { useTabsStore, visibleTabIds } from "../stores/tabs";

export function bellMarks({ shown, pageHidden }: { shown: boolean; pageHidden: boolean }) {
	return pageHidden || !shown;
}

export function markTabOnBell(tabId: string): void {
	const tabs = useTabsStore.getState();
	const tab = tabs.tabs.find(entry => entry.id === tabId);
	if (!tab) return;
	const marks = bellMarks({
		shown: visibleTabIds(tabs).includes(tabId),
		pageHidden: document.visibilityState === "hidden",
	});
	if (!marks) return;
	tabs.markUnread(tabId);
	// The tab is on screen once the page is back: seeing it there reads the mark, as switching to it would.
	if (visibleTabIds(tabs).includes(tabId)) {
		const read = () => {
			if (document.visibilityState === "hidden") return;
			document.removeEventListener("visibilitychange", read);
			const now = useTabsStore.getState();
			if (visibleTabIds(now).includes(tabId))
				useTabsStore.setState({
					tabs: now.tabs.map(entry => (entry.id === tabId ? { ...entry, unreadDone: false } : entry)),
				});
		};
		document.addEventListener("visibilitychange", read);
	}
}
