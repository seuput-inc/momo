/**
 * The close-a-tab rules, shared by ⌘W, File → Close Tab and the sidebar menu.
 *
 * A tab whose run is live dies with its close, so the first ⌘W only arms it
 * (a toast says to press again); a worktree-bound tab detours to the cleanup
 * prompt (plan/20) instead of orphaning the checkout — except one omp's
 * `worktree.onStart` made, whose close applies `worktree.onExit` in main
 * (src/main/worktree-lifecycle.ts, which asks when stock asks); and at the
 * single-tab floor there is no tab left to close, so ⌘W closes the window.
 * A tab whose session holds unsent review notes (`stores/review-notes.ts`) is armed the same way first, so a close
 * never drops them unasked (Orca's `pinned-tab-close-guard.ts` `unsentNotes`); a session's notes come back with it, a
 * tab that never had a session loses them, and its close clears them.
 */

import { type CloseScope, closeScopeKeys } from "../../shared/split-layout";
import { isPageTab, stripItemsOf, usePageTabs } from "../stores/page-tabs";
import { notesOf, notesOwner, useReviewNotesStore } from "../stores/review-notes";
import { useSessionStore } from "../stores/session";
import { type SessionTab, START_TAB, stripTabsOf, tabOwnsUnsavedEdits, useTabsStore } from "../stores/tabs";
import { toast, toastError } from "../stores/toast";
import { useUiStore } from "../stores/ui";
import { translate } from "./i18n";
import { closePageTab, focusStripItem, pageTabUnsaved } from "./strip-tabs";
import { tabSignalPresentation } from "./tab-signal";

/** The ids of the review notes `tab`'s session has not sent. */
function unsentNotes(tab: SessionTab): string[] {
	return notesOf(useReviewNotesStore.getState().notes, notesOwner(tab)).map(note => note.id);
}

/** Foreground knowledge the pool's status pushes lag behind: the active tab's
 *  own stream, which only the renderer sees the instant it starts. */
export interface LiveTabRuntime {
	activeTabId: string | null;
	streaming: boolean;
	compacting: boolean;
}

/** True when closing this tab destroys work, so the close needs a confirmation. */
export function tabNeedsCloseConfirm(tab: SessionTab, live: LiveTabRuntime): boolean {
	const activeRuntime = tab.id === live.activeTabId && (live.streaming || live.compacting);
	return tabSignalPresentation(tab, activeRuntime).running || tab.status === "starting";
}

/** What a close request ended up doing. `"window"` = the last tab, so ⌘W closed
 *  its window instead. */
export type TabCloseOutcome = "closed" | "worktree-prompt" | "armed" | "window" | "nothing";

/**
 * Execute a close the user already committed to (chip ✓, or ⌘W on an armed tab). `rejectIfBusy`: main refuses it if
 * the tab's run started meanwhile (a menu drawn while it was idle), and the tab stays; a worktree tab's cleanup dialog
 * keeps the rule through Keep & close and Delete & close.
 */
export function performTabClose(tab: SessionTab, options?: { rejectIfBusy?: boolean }): TabCloseOutcome {
	const ui = useUiStore.getState();
	ui.cancelCloseTab();
	if (tab.worktree && !tab.worktree.lifecycle) {
		ui.openWorktreeClosePrompt(tab.id, options);
		return "worktree-prompt";
	}
	const drop = tab.sessionId ? [] : unsentNotes(tab);
	void useTabsStore
		.getState()
		.closeTab(tab.id, undefined, { notifyRefusal: true, ...(options?.rejectIfBusy ? { rejectIfBusy: true } : {}) })
		.then(() => {
			if (drop.length > 0 && !useTabsStore.getState().tabs.some(entry => entry.id === tab.id))
				useReviewNotesStore.getState().remove(drop);
		});
	return "closed";
}

/**
 * ⌘W / File → Close Tab: close the active tab under the shared rules. The window closes only at a known single-tab
 * floor: main's tab list applied (`listed`) and no ghost of last launch left. Before that one live tab beside ghosts is
 * a tab whose status push beat the list, not the last tab, so the press goes to the tab (never the window). A page tab
 * on screen (a group's room, a bot's page) closes, one with unsaved edits asks first (`"armed"`), and while one is open the window's only session stays.
 */
export function closeActiveTab(): TabCloseOutcome {
	if (dismissSelectedTabs()) return "closed";
	const { destination, pageTab } = useUiStore.getState();
	if (destination === "tab" && pageTab !== null) {
		return closePageTab(pageTab) ? "closed" : "armed";
	}
	const { tabs, activeTabId, listed } = useTabsStore.getState();
	if (!activeTabId || !tabs.some(tab => tab.id === activeTabId)) return "nothing";
	const live = tabs.filter(tab => !tab.ghost).length;
	if (live === 0) return "nothing";
	if (live === 1 && listed && !tabs.some(tab => tab.ghost)) {
		if (usePageTabs.getState().tabs.length > 0) return "nothing";
		window.close();
		return "window";
	}
	return closeSessionTab(activeTabId);
}

/** A tab's own close control never closes the window. */
export function closeSessionTab(tabId: string): TabCloseOutcome {
	const { tabs, activeTabId } = useTabsStore.getState();
	const target = tabs.find(tab => tab.id === tabId);
	if (!target) return "nothing";
	if (!target.ghost && tabs.filter(tab => !tab.ghost).length < 2) return "nothing";
	const session = useSessionStore.getState();
	const live: LiveTabRuntime = {
		activeTabId,
		streaming: session.isStreaming,
		compacting: session.isCompacting,
	};
	const ui = useUiStore.getState();
	if (tabNeedsCloseConfirm(target, live) && ui.armedCloseTab?.tabId !== target.id) {
		ui.armCloseTab(target.id);
		toast({ variant: "warning", message: translate("tabs.confirmClose") });
		return "armed";
	}
	const notes = unsentNotes(target).length;
	if (notes > 0 && ui.armedCloseTab?.tabId !== target.id) {
		ui.armCloseTab(target.id);
		toast({
			variant: "warning",
			message: translate(target.sessionId ? "reviewNotes.closeKeeps" : "reviewNotes.closeDrops", { count: notes }),
		});
		return "armed";
	}
	return performTabClose(target);
}

/**
 * Whether closing `tab` would end or drop something still going on in it: a live or starting run, a turn waiting on an
 * answer, the connection or a scheduled retry, a worktree checkout, unsent review notes, or the Files editor's unsaved
 * edits. A new session nobody wrote to has no sidebar row to find it again by, so it never counts: it closes as before.
 */
export function tabKeepsWorking(tab: SessionTab, live: LiveTabRuntime): boolean {
	if (tab.unstarted && !tabNeedsCloseConfirm(tab, live)) return false;
	return (
		tabNeedsCloseConfirm(tab, live) ||
		tab.awaitingInput !== undefined ||
		tab.awaitingConnection === true ||
		tab.resuming === true ||
		tab.scheduledRetry !== undefined ||
		tab.worktree !== undefined ||
		unsentNotes(tab).length > 0 ||
		tabOwnsUnsavedEdits(tab.id)
	);
}

/** Take a snapshot before the first await. Switching away from a closed tab clears the live selection. */
export function dismissSelectedTabs(clicked?: string): boolean {
	const store = useTabsStore.getState();
	const selected = store.stripSelection;
	if (!selected.size || (clicked && !selected.has(clicked))) return false;
	const visible = stripTabsOf(store).filter(tab => !tab.ghost);
	// Leave the focused session last to avoid switching through closing tabs.
	const ids = visible.filter(tab => selected.has(tab.id)).map(tab => tab.id);
	const pages = usePageTabs.getState().tabs.filter(tab => selected.has(tab.id));
	useTabsStore.setState({ stripSelection: new Set() });
	if (ids.length + pages.length < 2) return false;
	for (const page of pages) closePageTab(page.id);
	if (ids.length === 0) return true;
	if (store.activeTabId && selected.has(store.activeTabId)) {
		ids.sort((a, b) => Number(a === store.activeTabId) - Number(b === store.activeTabId));
	}
	void dismissGroup(ids, ids.length === visible.length).catch(error =>
		toastError({ title: translate("tabs.closeFailed"), error }),
	);
	return true;
}

async function dismissGroup(ids: string[], all: boolean) {
	if (all && !(await useTabsStore.getState().openTab(START_TAB))) return;
	for (const id of ids) await dismissStripTab(id, true);
}

/** What the strip's × did: `"hidden"` = the tab left the strip and its session keeps running. */
export type StripTabDismissOutcome = TabCloseOutcome | "hidden";

/**
 * The top strip's ×: it only takes the tab out of this window's strip. It never stops, closes or deletes a session
 * that is still at work, and asks nothing: such a tab is hidden (`hideTabFromStrip`) and keeps running, and its sidebar
 * row brings it back. An idle tab closes as before (its session stays in the sidebar), with no confirmation.
 * Stopping a run or deleting a session is the sidebar's and the session's own controls' job.
 */
export async function dismissStripTab(tabId: string, group = false): Promise<StripTabDismissOutcome> {
	const store = useTabsStore.getState();
	const { tabs, activeTabId } = store;
	const target = (group ? stripTabsOf(store) : tabs).find(tab => tab.id === tabId);
	if (!target || (group && target.ghost)) return "nothing";
	const session = useSessionStore.getState();
	const live: LiveTabRuntime = { activeTabId, streaming: session.isStreaming, compacting: session.isCompacting };
	if (target.ghost || !tabKeepsWorking(target, live)) {
		if (!target.ghost && tabs.filter(tab => !tab.ghost).length < 2) return "nothing";
		if (!group) return performTabClose(target);
		// Wait for each release and refuse a session that started working during the batch.
		useUiStore.getState().cancelCloseTab();
		await store.closeTab(tabId, undefined, { rejectIfBusy: true, notifyRefusal: true });
		return useTabsStore.getState().tabs.some(tab => tab.id === tabId) ? "nothing" : "closed";
	}
	useUiStore.getState().cancelCloseTab();
	return (await useTabsStore.getState().hideTabFromStrip(tabId)) ? "hidden" : "nothing";
}

/**
 * "Close other tabs": focus `keepId`, then close every other tab that can go
 * without asking. A live run or a worktree checkout needs its own decision, so
 * those tabs stay open; returns how many stayed.
 */
export function closeOtherTabs(keepId: string): Promise<number> {
	return closeTabsInScope(keepId, "others");
}

/**
 * Close the tabs a scope names around `keepId` in the strip's order (Orca's `useTabGroupCloseScopeCommands`): every
 * other one, or those to its left or right. `keepId` takes the focus first. A tab that needs its own decision stays:
 * a live run, a worktree checkout, unsent review notes, the Files editor's unsaved edits (its discard confirm is for one
 * close at a time), a bot's page with unsaved edits of the bot's files. Page tabs go with them; beside a page tab kept alone the window's session stays. Returns how many
 * tabs with a decision of their own stayed.
 */
export async function closeTabsInScope(keepId: string, scope: CloseScope): Promise<number> {
	const store = useTabsStore.getState();
	const items = stripItemsOf(store).filter(item => isPageTab(item) || !item.ghost);
	const keepsPage = items.some(item => item.id === keepId && isPageTab(item));
	if (!keepsPage && !store.tabs.some(tab => tab.id === keepId)) return 0;
	const session = useSessionStore.getState();
	const live: LiveTabRuntime = {
		activeTabId: store.activeTabId,
		streaming: session.isStreaming,
		compacting: session.isCompacting,
	};
	const named = new Set(
		closeScopeKeys(
			items.map(item => item.id),
			keepId,
			scope,
		),
	);
	const others = store.tabs.filter(tab => named.has(tab.id));
	const closable = others.filter(
		tab =>
			!tabNeedsCloseConfirm(tab, live) &&
			!(tab.worktree && !tab.worktree.lifecycle) &&
			unsentNotes(tab).length === 0 &&
			!tabOwnsUnsavedEdits(tab.id),
	);
	if (keepsPage) await focusStripItem(keepId);
	else if (store.activeTabId !== keepId) await store.switchTab(keepId);
	let kept = others.length - closable.length;
	for (const item of items) {
		if (!isPageTab(item) || !named.has(item.id)) continue;
		if (pageTabUnsaved(item.id)) kept++;
		else closePageTab(item.id);
	}
	for (const tab of closable) {
		// A page tab runs nothing: the session under it is the window's, and stays.
		if (keepsPage && tab.id === store.activeTabId) continue;
		// One close can leave the next one dissolving the split that holds the Files editor's unsaved edits.
		if (tabOwnsUnsavedEdits(tab.id)) kept++;
		else await useTabsStore.getState().closeTab(tab.id);
	}
	return kept;
}
