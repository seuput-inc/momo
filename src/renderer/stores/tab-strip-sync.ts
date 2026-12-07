/**
 * Keeps the top tab strip in step with the sessions that exist:
 *
 * - A tab whose session went away (deleted in another window or on a paired host, merged and removed by an agent, gone
 *   from that computer's list) leaves the strip on its own. Its session file must have been in a verified list of its
 *   computer before (`live`, every source answered) and be missing from one now, for a short grace, so a session not
 *   indexed yet, a list that failed or a tab switching sessions never counts.
 * - Two tabs of one window that show the same session (`tabSessionKeys`) never both stay: the strip already shows one
 *   chip (`stripTabsOf`), and the extra idle tab closes here. One still at work is only hidden, never stopped.
 *
 * Deletions this window makes itself close their tab first (`closeDeletedSession`); this is what catches the rest.
 */
import { normalizeSessionPathKey } from "../../shared/session-path-match";
import type { LiveTabRuntime } from "../lib/tab-close";
import { type SessionListState, sessionListFeed } from "./session-list";
import {
	duplicateSessionTabs,
	isTabClosed,
	type SessionTab,
	type TabsStore,
	tabOwnsUnsavedEdits,
	useTabsStore,
} from "./tabs";

/** How long a session must stay missing from its computer's verified list before its tab goes. */
export const VANISHED_GRACE_MS = 1500;

/** One computer's session list as this check reads it: only a verified, answered list says what does not exist. */
export interface SessionFeedView {
	verified: boolean;
	paths: ReadonlySet<string>;
}

export function sessionFeedView(
	state: Pick<SessionListState, "live" | "error" | "isLoading" | "sessions">,
): SessionFeedView {
	return {
		verified: state.live && state.error === null && !state.isLoading,
		paths: new Set(state.sessions.map(session => normalizeSessionPathKey(session.path))),
	};
}

function sessionKeyOf(tab: Pick<SessionTab, "device" | "sessionPath">): string | null {
	return tab.sessionPath ? `${tab.device ?? ""}\0${normalizeSessionPathKey(tab.sessionPath)}` : null;
}

/**
 * Remembers which tab's session each computer's list has shown, and names the tabs whose session such a list no
 * longer holds. `observe` is fed the window's tabs and each computer's list (`""` = this one) on every change.
 */
export function createVanishedSessionTracker() {
	/** tab id → the session key a verified list showed for it. */
	const seen = new Map<string, string>();
	const observe = (tabs: readonly SessionTab[], feeds: ReadonlyMap<string, SessionFeedView>): string[] => {
		const vanished: string[] = [];
		const ids = new Set<string>();
		for (const tab of tabs) {
			ids.add(tab.id);
			const key = sessionKeyOf(tab);
			// A tab that moved to another session starts over: what a list showed of its old one says nothing now.
			if (seen.has(tab.id) && seen.get(tab.id) !== key) seen.delete(tab.id);
			if (!key || tab.ghost || tab.pendingSessionPath || !tab.sessionPath) continue;
			const feed = feeds.get(tab.device ?? "");
			if (!feed?.verified) continue;
			if (feed.paths.has(normalizeSessionPathKey(tab.sessionPath))) seen.set(tab.id, key);
			else if (seen.get(tab.id) === key) vanished.push(tab.id);
		}
		for (const id of seen.keys()) if (!ids.has(id)) seen.delete(id);
		return vanished;
	};
	return { observe, forget: (tabId: string) => seen.delete(tabId) };
}

/**
 * The extra tabs of a session another tab of the window shows, that can close outright: not focused or split, not a
 * ghost, and not at work (`keepsWorking`). Those still at work stay hidden behind the strip's one chip.
 */
export function closableDuplicateTabs(
	state: Pick<TabsStore, "tabs" | "activeTabId" | "split">,
	keepsWorking: (tab: SessionTab) => boolean,
): SessionTab[] {
	return duplicateSessionTabs(state)
		.map(entry => entry.tab)
		.filter(tab => !tab.ghost && !isTabClosed(tab.id) && tab.id !== state.activeTabId && !keepsWorking(tab));
}

/**
 * Take a tab whose session is gone off the strip: close it, or (still busy, or holding the Files editor's unsaved
 * edits, whose discard prompt nobody asked for) hide it, never stop it. True once the tab is closed.
 */
async function dropVanishedTab(tab: SessionTab): Promise<boolean> {
	if (!tabOwnsUnsavedEdits(tab.id)) {
		const closed = await useTabsStore
			.getState()
			.closeDeletedSession(tab.sessionPath ?? "", tab.id, { rejectIfBusy: true });
		if (closed) return true;
	}
	if (useTabsStore.getState().tabs.some(entry => entry.id === tab.id && !entry.stripHidden))
		await useTabsStore.getState().hideTabFromStrip(tab.id);
	return !useTabsStore.getState().tabs.some(entry => entry.id === tab.id);
}

/**
 * Run the sync for this window until the returned stop: reads every computer's session list a tab of the window is
 * on, and the tab store. `keepsWorking` is `tabKeepsWorking` (lib/tab-close), passed in to keep this module free of
 * the close rules' imports.
 */
export function startTabStripSync(
	keepsWorking: (tab: SessionTab, live: LiveTabRuntime) => boolean,
	runtime: () => LiveTabRuntime,
	graceMs = VANISHED_GRACE_MS,
): () => void {
	const tracker = createVanishedSessionTracker();
	const timers = new Map<string, ReturnType<typeof setTimeout>>();
	const unsubscribers = new Map<string, () => void>();
	let stopped = false;
	let closingDuplicates = false;

	const feedsNow = (): Map<string, SessionFeedView> => {
		const views = new Map<string, SessionFeedView>();
		for (const device of devicesOf(useTabsStore.getState().tabs))
			views.set(device, sessionFeedView(sessionListFeed("global", device || undefined).store.getState()));
		return views;
	};

	const watchFeeds = () => {
		const devices = devicesOf(useTabsStore.getState().tabs);
		for (const device of devices) {
			if (unsubscribers.has(device)) continue;
			unsubscribers.set(device, sessionListFeed("global", device || undefined).store.subscribe(check));
		}
		for (const [device, stop] of unsubscribers)
			if (!devices.has(device)) {
				stop();
				unsubscribers.delete(device);
			}
	};

	const closeDuplicates = async () => {
		if (closingDuplicates) return;
		const live = runtime();
		const extra = closableDuplicateTabs(useTabsStore.getState(), tab => keepsWorking(tab, live));
		if (extra.length === 0) return;
		closingDuplicates = true;
		try {
			for (const tab of extra) {
				if (stopped) return;
				// Read again: the tab may have been focused, closed or started a run meanwhile.
				const now = useTabsStore.getState();
				const again = closableDuplicateTabs(now, entry => keepsWorking(entry, runtime()));
				if (!again.some(entry => entry.id === tab.id)) continue;
				await now.closeTab(tab.id);
			}
		} finally {
			closingDuplicates = false;
		}
	};

	function check(): void {
		if (stopped) return;
		watchFeeds();
		const { tabs } = useTabsStore.getState();
		// Last launch's ghosts are only a picture until main's list arrives.
		if (tabs.some(tab => tab.ghost)) return;
		const vanished = new Set(tracker.observe(tabs, feedsNow()));
		for (const [id, timer] of timers)
			if (!vanished.has(id)) {
				clearTimeout(timer);
				timers.delete(id);
			}
		for (const id of vanished) {
			if (timers.has(id)) continue;
			timers.set(
				id,
				setTimeout(() => {
					timers.delete(id);
					if (stopped) return;
					const still = tracker.observe(useTabsStore.getState().tabs, feedsNow());
					const tab = useTabsStore.getState().tabs.find(entry => entry.id === id);
					if (!tab || !still.includes(id) || isTabClosed(id)) return;
					// A tab only hidden stays tracked: once its run ends, the next look closes it.
					void dropVanishedTab(tab).then(closed => {
						if (closed) tracker.forget(id);
					});
				}, graceMs),
			);
		}
		void closeDuplicates();
	}

	const stopTabs = useTabsStore.subscribe((state, previous) => {
		if (state.tabs !== previous.tabs || state.activeTabId !== previous.activeTabId || state.split !== previous.split)
			check();
	});
	check();
	return () => {
		stopped = true;
		stopTabs();
		for (const stop of unsubscribers.values()) stop();
		for (const timer of timers.values()) clearTimeout(timer);
	};
}

function devicesOf(tabs: readonly SessionTab[]): Set<string> {
	return new Set(["", ...tabs.flatMap(tab => (tab.device ? [tab.device] : []))]);
}
