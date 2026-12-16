/**
 * Tab lifecycle chores that used to ride on the (removed) tab strip. Session
 * tabs are pooled sidecars navigated from the sidebar; nothing here renders.
 *
 * - A ⌘W-armed close (live run) auto-cancels after `confirmCloseMs`.
 * - The untargeted startup tab is an idle landing surface, not a permanent
 *   tab: once an explicit tab exists it is closed, but only while it is truly
 *   empty — a typed draft, queued input, message or live run makes it real.
 *   The first-chat fallback cleans up layouts saved before the placeholder bit
 *   existed, after SessionIndex confirms that transcript has no content.
 * - A new session nobody wrote to (`unstarted`, no sidebar row) that the person
 *   showed and then left, still empty, is closed: it was never created for them,
 *   and with no row they could not find it again. A tab they never showed (an
 *   agent's background tab waiting for its first prompt) or one a split shows
 *   stays.
 * - The top strip follows the sessions that exist (`stores/tab-strip-sync.ts`): a tab whose session was deleted
 *   elsewhere leaves it, and a second tab of one session closes (or, still at work, stays hidden).
 */

import { useEffect, useMemo, useRef } from "react";
import { splitTabIds } from "../../../shared/split-layout";
import { useSessionList } from "../../hooks/use-session-list";
import { useSwitchingTabs } from "../../hooks/use-session-switch";
import { sessionHasContent } from "../../lib/session-title";
import { tabKeepsWorking } from "../../lib/tab-close";
import { type ComposerStore, useComposerStore } from "../../stores/composer";
import { type MessagesStore, useMessagesStore } from "../../stores/messages";
import { type QueueStore, useQueueStore } from "../../stores/queue";
import { type SessionStore, useSessionStore } from "../../stores/session";
import { sessionRuntimeStore } from "../../stores/session-runtime-context";
import { startTabStripSync } from "../../stores/tab-strip-sync";
import { isStripTab, isTabClosed, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";

/** Auto-cancel window for the armed close confirm (injectable for tests). */
const CONFIRM_CLOSE_MS = 3000;

export function TabHousekeeping({ confirmCloseMs = CONFIRM_CLOSE_MS }: { confirmCloseMs?: number }) {
	const { sessions } = useSessionList("global");
	const tabs = useTabsStore(s => s.tabs);
	const activeTabId = useTabsStore(s => s.activeTabId);
	const closeTab = useTabsStore(s => s.closeTab);
	const liveDraft = useComposerStore(s => s.draft);
	const liveImageCount = useComposerStore(s => s.images.length);
	const liveMessageCount = useSessionStore(s => s.messageCount);
	const liveStreaming = useSessionStore(s => s.isStreaming);
	const liveCompacting = useSessionStore(s => s.isCompacting);
	const liveRenderedMessages = useMessagesStore(s => s.messages.length);
	const liveQueuedMessages = useQueueStore(s => s.steering.length + s.followUp.length);
	const armedCloseTab = useUiStore(s => s.armedCloseTab);
	const switchingTabs = useSwitchingTabs();
	const cancelCloseTab = useUiStore(s => s.cancelCloseTab);
	const pruningPlaceholderRef = useRef<string | null>(null);
	const split = useTabsStore(s => s.split);
	/** Tabs the person has had in front of them this page's life. */
	const shownRef = useRef(new Set<string>());
	if (activeTabId) shownRef.current.add(activeTabId);
	const sessionsById = useMemo(() => new Map(sessions.map(session => [session.id, session])), [sessions]);
	const sessionsByPath = useMemo(() => new Map(sessions.map(session => [session.path, session])), [sessions]);

	useEffect(
		() =>
			startTabStripSync(tabKeepsWorking, () => {
				const session = useSessionStore.getState();
				return {
					activeTabId: useTabsStore.getState().activeTabId,
					streaming: session.isStreaming,
					compacting: session.isCompacting,
				};
			}),
		[],
	);

	useEffect(() => {
		if (!armedCloseTab) return;
		const timer = window.setTimeout(cancelCloseTab, confirmCloseMs);
		return () => window.clearTimeout(timer);
	}, [armedCloseTab, cancelCloseTab, confirmCloseMs]);

	useEffect(() => {
		// Last launch's ghosts are a picture until main's list replaces them: a real start tab whose status push came
		// first is not in company, and closing it on a ghost's account left the window with no tab at all.
		if (tabs.length <= 1 || pruningPlaceholderRef.current || tabs.some(tab => tab.ghost)) return;
		const inSplit = new Set(split ? splitTabIds(split) : []);
		const emptyBehind = (tab: (typeof tabs)[number]) => {
			const session = sessionRuntimeStore<SessionStore>(tab.id, "session")?.getState();
			const messages = sessionRuntimeStore<MessagesStore>(tab.id, "messages")?.getState();
			const queue = sessionRuntimeStore<QueueStore>(tab.id, "queue")?.getState();
			const composer = sessionRuntimeStore<ComposerStore>(tab.id, "composer")?.getState();
			if (!session || !messages || !queue || !composer) return true;
			return (
				!session.isStreaming &&
				!session.isCompacting &&
				session.messageCount === 0 &&
				messages.messages.length === 0 &&
				// A prompt sent while the tab starts: the draft is already empty, the prompt only an optimistic live row the
				// ready gate still holds.
				messages.liveMessages.length === 0 &&
				!composer.sending &&
				composer.restoredQueue.length === 0 &&
				queue.steering.length === 0 &&
				queue.followUp.length === 0 &&
				composer.draft.trim().length === 0 &&
				composer.pictureSlots.length === 0
			);
		};
		const left = tabs.find(
			tab =>
				tab.unstarted === true &&
				!switchingTabs.includes(tab.id) &&
				tab.id !== activeTabId &&
				shownRef.current.has(tab.id) &&
				!inSplit.has(tab.id) &&
				!tab.worktree &&
				!tab.pendingSessionPath &&
				tab.status !== "running" &&
				!tab.compacting &&
				!isTabClosed(tab.id) &&
				emptyBehind(tab),
		);
		const candidate =
			left ??
			tabs.find((tab, index) => {
				const indexedSession =
					(tab.sessionPath ? sessionsByPath.get(tab.sessionPath) : undefined) ??
					(tab.sessionId ? sessionsById.get(tab.sessionId) : undefined);
				const legacyEmptyStartupChat =
					index === 0 &&
					tab.placeholder === undefined &&
					tab.kind === "chat" &&
					indexedSession !== undefined &&
					!sessionHasContent(indexedSession);
				if (tab.placeholder !== true && !legacyEmptyStartupChat) return false;
				if (switchingTabs.includes(tab.id)) return false;
				if (indexedSession && sessionHasContent(indexedSession)) return false;
				if (tab.worktree || tab.pendingSessionPath || tab.status === "running" || tab.compacting) return false;
				// Only a real tab the person opened can replace the start tab. A worker may arrive at any time.
				if (
					!tabs.some(
						other =>
							other.id !== tab.id &&
							!other.placeholder &&
							!isTabClosed(other.id) &&
							isStripTab(other, { activeTabId, split }),
					)
				)
					return false;

				if (tab.id === activeTabId) {
					return (
						!liveStreaming &&
						!liveCompacting &&
						liveMessageCount === 0 &&
						liveRenderedMessages === 0 &&
						liveQueuedMessages === 0 &&
						liveDraft.trim().length === 0 &&
						liveImageCount === 0
					);
				}

				return emptyBehind(tab);
			});
		if (!candidate) return;
		pruningPlaceholderRef.current = candidate.id;
		void closeTab(candidate.id).finally(() => {
			pruningPlaceholderRef.current = null;
		});
	}, [
		activeTabId,
		closeTab,
		liveCompacting,
		liveDraft,
		liveImageCount,
		liveMessageCount,
		liveQueuedMessages,
		liveRenderedMessages,
		liveStreaming,
		sessionsById,
		sessionsByPath,
		tabs,
		switchingTabs,
		split,
	]);

	return null;
}
