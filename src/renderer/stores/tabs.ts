/**
 * Session tabs: in-window multi-session parallelism. Each tab owns a sidecar
 * in the main-process pool; every tab keeps running in the background while
 * exactly one is attached to this window's stores.
 *
 * Renderer-side pieces:
 * - The tab list (title/cwd/status/unreadDone) fed by GET_TABS boot
 *   reconciliation plus the light TAB_STATUS channel (fires for EVERY tab,
 *   unlike the full event channels which only forward the active tab's).
 * - Each tab owns a persistent renderer runtime. The visible panes read those
 *   runtimes directly; focus only chooses the target for window-global actions
 *   and never moves session state between tabs.
 *
 * Wire shapes (IpcTabInfo / IpcTabStatusPayload / IpcSpawnTabPayload) and the
 * main-process pool live in the main slice — this store only consumes
 * window.omp.tabs.* and window.omp.events.onTabStatus.
 */
import {
	asSplitLayout,
	type CloseScope,
	closeScopeKeys,
	findSplitLeaf,
	forgetSplitTab,
	leafKey,
	MAX_SPLIT_LEAVES,
	mapSplitLeaves,
	type PaneView,
	placeSplitLeaf,
	readRememberedSplits,
	rememberSplit,
	type SplitLayout,
	type SplitLeaf,
	type SplitNode,
	type SplitPlacement,
	type SplitView,
	splitForPlacement,
	splitLeaves,
	splitTabIds,
	updateSplitRatio,
	viewAfterPick,
	WINDOW_SINGLE_VIEWS,
	withoutSplitTab,
} from "../../shared/split-layout";

export type { PaneView, SplitAxis, SplitLayout, SplitPlacement } from "../../shared/split-layout";

import { useEffect } from "react";
import { create, type StoreApi } from "zustand";
import type { AgentCloseOutcome, AgentControlViewEvent } from "../../shared/agent-control";
import type { BotDeletedSession } from "../../shared/bots";
import type {
	AutoCloseTurn,
	IpcAgentBackendId,
	IpcCutOff,
	IpcOpenExtensionRequest,
	IpcRetrySaga,
	IpcScheduledRetry,
	IpcShownElsewhere,
	IpcSignIn,
	IpcSignInRelay,
	IpcSpawnTabPayload,
	IpcSpawnTabResult,
	IpcTabInfo,
	IpcTabRunOutcome,
	IpcTabStatusPayload,
	IpcTabWorktree,
	SessionInfo,
	SessionKind,
	TabStatus,
} from "../../shared/ipc-types";
import { concreteModelId, legacyModelAlias } from "../../shared/model-restore";
import { isNativeSessionId, isNonFileSessionKey } from "../../shared/native-session";
import { isAgentBranch, pathBaseName } from "../../shared/project-origin";
import {
	BLOCKING_UI_METHODS,
	type ExtensionUIRequest,
	type RpcResponse,
	type RpcSessionState,
} from "../../shared/rpc-types";
import { normalizeSessionPathKey, sameSessionPath } from "../../shared/session-path-match";
import { failureOf } from "../../shared/session-summary";
import { attachTabSession, hydrateTabSession, resetRetryPending, supersedeTabHydration } from "../hooks/use-rpc-events";
import { maxSplitPanes } from "../hooks/use-shell-mode";
import { botFolderNames } from "../lib/bot-folder-name";
import { basename } from "../lib/format";
import { translate } from "../lib/i18n";
import { sameValue } from "../lib/same-value";
import {
	sessionDisplayParts,
	sessionDisplayTitle,
	sessionTitleParts,
	shownSessionName,
	type TitleParts,
} from "../lib/session-title";
import { storedTail } from "../lib/stored-tail";
import { useTabHistoryStore } from "../lib/tab-history";
import {
	acceptsActiveTabEvents,
	beginTabRoute,
	openingTab,
	reconcileTabRoute,
	resetTabRoute,
	settleTabRoute,
} from "../lib/tab-routing";
import { isSessionHeld } from "../lib/tab-signal";
import { flushTabSnapshot, limitTabs, readTabSnapshot, rememberTabs, tabSnapshotEntry } from "../lib/tab-snapshot";
import { readUnreadMarks, restoredUnread, writeUnreadMarks } from "../lib/unread-marks";
import { webRuntime } from "../web/runtime";
import { botOfFolder, useBotsStore } from "./bots";
import {
	type ComposerImage,
	type ComposerStore,
	offsetPictureReferences,
	prependToDraft,
	useComposerStore,
} from "./composer";
import { type AwaitedInput, awaitedInput, type ExtensionUiStore } from "./extension-ui";
import { useForkHandoffStore } from "./fork-handoff";
import type { MessagesStore } from "./messages";
import { useNextPromptStore } from "./next-prompt";
import { answerHeld } from "./outbox";
import type { QueueStore } from "./queue";
import { sessionPathOptionsForDevice } from "./remote";
import { type SessionStore, useSessionStore } from "./session";
import {
	releaseSessionRuntime,
	type SessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
	setFocusedSessionRuntime,
	useRuntimeTabId,
} from "./session-runtime-context";
import { installTabLookup, installTabReadyGate, READY_WAIT_CAP_MS } from "./tab-ready-gate";
import { ensureTabRuntime, replaceTabRuntime } from "./tab-runtime";
import { toast, toastError } from "./toast";
import { CLOSED_FILE_VIEW, useUiStore } from "./ui";

export interface SessionTab {
	id: string;
	cwd: string;
	status: TabStatus;
	/** Automatic transcript compaction is in flight in this tab's sidecar. */
	compacting?: boolean;
	/** Immutable session kind, fixed when this tab's sidecar was spawned. */
	kind: SessionKind;
	/** Execution backend bound to this tab; absent defaults to stock OMP. */
	backend?: IpcAgentBackendId;
	agentControlReview?: true;
	accountId?: string;
	modelId?: string;
	/** For display while waiting for an older host's catalog. Never a model id or snapshot field. */
	modelAlias?: "default";
	subProvider?: string;
	/** The core's resume handle for this tab's session (`IpcTabInfo.resumeHandle`): Reopen Closed Tab hands it back. */
	resumeHandle?: unknown;
	/** Untargeted startup tab that may be replaced while still truly empty. */
	placeholder?: boolean;
	/** A new session with no run yet (`IpcTabInfo.unstarted`): it has no sidebar row until its first run. */
	unstarted?: boolean;
	/**
	 * Git-worktree binding (plan/20), immutable from spawn. Drives the chip's
	 * GitBranch marker, the untitled label (worktree name over the hash-suffixed
	 * basename), and the close-time cleanup prompt.
	 */
	worktree?: IpcTabWorktree;
	/** Paired host deviceId the tab's omp runs on (immutable from spawn); absent = this device. */
	device?: string;
	/** Session title when known (session_info_update via TAB_STATUS). */
	title?: string;
	/**
	 * The automatic title beside a title the person set (`SessionInfo.autoTitle`'s rule), from TAB_STATUS. Undefined: the
	 * tab's omp has not said (a paired device that just reconnected), so the listed row's stands in; null: it said none.
	 */
	autoTitle?: string | null;
	/** What another session's agent opened the tab for (main's `task`); stands in for the title until there is one. */
	task?: string;
	/** The tab whose agent opened this one with `momo_session_open` (main's `openedBy`); the sidebar nests it there. */
	openedBy?: string;
	/** That opener's session file, which finds it again after a relaunch gave every tab a new id. */
	openedBySession?: string;
	openedByDevice?: string;
	/**
	 * An agent or a rule opened the tab, not the person (main's `agentOpened`): a join's view of a session held elsewhere
	 * has no opener, yet it is an agent's background tab all the same.
	 */
	agentOpened?: true;
	/** How its last finished turn ended (main's `lastRun`); what tells a finished opened session from a merely open one. */
	lastRun?: IpcTabRunOutcome;
	/** Main-owned transcript identity, available even before session_info_update. */
	sessionPath?: string;
	sessionId?: string;
	/** The core's original registration, for matching a ghost saved before CLI promotion. */
	previousPendingId?: string;
	/** The provider moved this live conversation to a new id while keeping its transcript. */
	continuedFromId?: string;
	/** A run completed while this tab was in the background. */
	unreadDone: boolean;
	/** Session to open once this tab's sidecar first reports ready (the
	 * open-session-in-new-tab flow — the sidecar starts on a fresh session and
	 * must be switched over before its transcript hydrates). */
	pendingSessionPath?: string;
	/** What the tab's session blocks on: a tool approval, or any other answer (ask, confirm, …). */
	awaitingInput?: AwaitedInput;
	/** The tab's turn waits for the internet connection and continues by itself once it is back (main's turn-resume). */
	awaitingConnection?: boolean;
	/** `status` is `error` only because another omp still holds the session: a wait that ends by itself, not a failure. */
	sessionHeld?: true;
	/** The tab waits for an account: no omp runs, so nothing that asks its omp (jobs, ports, opened sessions) is read. */
	needsAccount?: boolean;
	/** `status` is `starting` and the tab waits its turn in its computer's start queue (main's `queued`). */
	queued?: true;
	/** A relaunch continues the tab's interrupted work and its turn has not started yet (main's turn-resume). */
	resuming?: boolean;
	/** The tab's cut-off turn waits for the person's Continue or Dismiss (main's turn-resume): why it did not go on. */
	cutOff?: IpcCutOff;
	/** `status` is `running` only for stock's background work after the turn ended (main's `settling`). */
	settling?: true;
	/** While `running`: when its turn started (main's `runningSince`); the clock of a session another one opened. */
	runningSince?: number;
	/** The tab's failed turn retries by itself at `at` (main's turn-resume schedule); the error card counts it down. */
	scheduledRetry?: IpcScheduledRetry;
	/** While `running`: stock's auto-retry saga the turn is in (main's `retrySaga`); hydration seeds the retry row from it. */
	retrySaga?: IpcRetrySaga;
	/** Another window owns this tab and this one views it (multi-viewer); closing it here only leaves it. */
	shared?: true;
	/** Authoritative bot id when main acquired this tab as a dedicated bot chat lane. */
	botChatId?: string;
	/** How many windows besides the owner show this tab; absent when none does. Main's list is the authority. */
	viewerCount?: number;
	/**
	 * True after an explicit open, false for a runtime discovered through background activity alone.
	 * Older layouts have no flag and use the opener recorded by the pool.
	 */
	stripVisible?: boolean;
	/**
	 * The person took the tab off the top strip with its × while its session keeps running (`hideTabFromStrip`): the
	 * sidecar stays, the sidebar row opens it again, and any explicit focus or split brings it back to the strip.
	 */
	stripHidden?: true;
	/**
	 * A tab of the last run, painted from the tab snapshot until `tabs.list` answers (lib/tab-snapshot.ts): its id is
	 * the old one, nothing runs behind it. The list adopts it into the real tab of the same session or drops it.
	 */
	ghost?: true;
	/**
	 * A `ghost` this window made itself: the session the person just picked, shown from the click on while main opens it
	 * (`showOpening`). Its first status or the answer makes it the real tab; no tab list drops it.
	 */
	opening?: true;
	/**
	 * The catalog reference (`momo-journal:…`, `momo-live:…`, a native id) the tab was opened by. Main names the session by
	 * its own name from the first status on, while the row the person picked keeps the reference until the next list.
	 */
	openedAs?: string;
}

/**
 * Whether `tab` was opened by another agent/session or by a rule, not the person: it has an opener (`openedBy` /
 * `openedBySession`), or main says an agent or a rule opened it (`agentOpened`: a join's view, a woken or revived
 * session, a paired host's kept tab adopted on link-up), which no opener says (#162).
 */
export function isAgentOpenedTab(tab: Pick<IpcTabInfo, "openedBy" | "openedBySession" | "agentOpened">): boolean {
	return Boolean(tab.openedBy || tab.openedBySession || tab.agentOpened);
}

/**
 * Membership in the pool alone does not put a tab in this window's strip.
 */
export function isStripTab(
	tab: Pick<SessionTab, "id" | "openedBy" | "openedBySession" | "agentOpened" | "stripVisible" | "stripHidden">,
	state: Pick<TabsStore, "activeTabId" | "split">,
): boolean {
	if (tab.stripHidden || tab.stripVisible === false) return false;
	if (tab.id === state.activeTabId) return true;
	if (state.split && splitTabIds(state.split).includes(tab.id)) return true;
	return tab.stripVisible ?? !isAgentOpenedTab(tab);
}

/** `tab` back on the strip: an explicit focus, split or open of it undoes a × that only hid it. */
function revealedTab(tab: SessionTab): SessionTab {
	const { stripHidden: _hidden, ...shown } = tab;
	return { ...shown, stripVisible: true };
}

/** One chip can represent several live copies. Dismissing it must not expose a copy behind it. */
function dismissSessionCopies(state: TabsStore, target: SessionTab) {
	const keys = new Set(tabSessionKeys(target));
	const inView = visibleTabIds(state);
	let rememberedSplits = state.rememberedSplits;
	const tabs = state.tabs.map(entry => {
		if (entry.id !== target.id && (!keys.size || !tabSessionKeys(entry).some(key => keys.has(key)))) return entry;
		if (inView.includes(entry.id)) return entry;
		rememberedSplits = forgetSplitTab(rememberedSplits, entry.id);
		const { stripVisible: _visible, ...hidden } = entry;
		return { ...hidden, stripHidden: true as const };
	});
	return { tabs, rememberedSplits };
}

/** Keep the positions of surviving tabs. Only ids new to this window take their order from the list. */
function inTabOrder<T>(
	previous: readonly SessionTab[],
	current: readonly T[],
	idOf: (tab: T) => string,
	adopted?: ReadonlyMap<string, string>,
): T[] {
	const remaining = new Map(current.map(tab => [idOf(tab), tab]));
	const result: T[] = [];
	for (const tabBefore of previous) {
		const id = adopted?.get(tabBefore.id) ?? tabBefore.id;
		const tab = remaining.get(id);
		if (tab !== undefined) {
			result.push(tab);
			remaining.delete(id);
		}
	}
	return [...result, ...remaining.values()];
}

/** Native sessions reopen by id. A light status can carry it before the list supplies sessionPath. */
export function tabSessionPath(tab: Pick<SessionTab, "sessionPath" | "sessionId" | "pendingSessionPath">) {
	return (
		tab.sessionPath ??
		tab.pendingSessionPath ??
		(tab.sessionId && isNativeSessionId(tab.sessionId) ? tab.sessionId : undefined)
	);
}

function openSessionTab(tabs: readonly SessionTab[], path: string, device?: string) {
	const options = sessionPathOptionsForDevice(device);
	return tabs.find(
		tab =>
			(!tab.ghost || tab.opening) &&
			tab.device === device &&
			(sameSessionPath(tabSessionPath(tab), path, options) || tab.openedAs === path),
	);
}

/**
 * The session a tab holds, by every identity it carries (the normalized session file and the session id, each on its
 * computer); empty for a tab with no session yet. Two tabs sharing any key show the same session.
 */
export function tabSessionKeys(
	tab: Pick<SessionTab, "sessionPath" | "sessionId" | "pendingSessionPath" | "device">,
): string[] {
	const device = tab.device ?? "";
	const keys: string[] = [];
	const path = tabSessionPath(tab);
	if (path) keys.push(`${device}\0path\0${normalizeSessionPathKey(path, sessionPathOptionsForDevice(tab.device))}`);
	if (tab.sessionId) keys.push(`${device}\0id\0${tab.sessionId}`);
	return keys;
}

/**
 * The tabs that show a session another tab of this window shows too, each beside the one that stands for it: the
 * focused or split one first, then one on the strip, then another live one, then a ghost.
 */
export function duplicateSessionTabs(
	state: Pick<TabsStore, "tabs" | "activeTabId" | "split">,
): Array<{ tab: SessionTab; keeper: SessionTab }> {
	const inView = new Set(state.split ? splitTabIds(state.split) : []);
	if (state.activeTabId) inView.add(state.activeTabId);
	// Preference applies only to choosing the representative. Never sort the strip by focus.
	const visible: SessionTab[] = [];
	const onStrip: SessionTab[] = [];
	const background: SessionTab[] = [];
	const ghosts: SessionTab[] = [];
	for (const tab of state.tabs) {
		if (inView.has(tab.id)) visible.push(tab);
		else if (tab.ghost) ghosts.push(tab);
		else if (isStripTab(tab, state)) onStrip.push(tab);
		else background.push(tab);
	}
	const keeperOf = new Map<string, SessionTab>();
	const duplicates: Array<{ tab: SessionTab; keeper: SessionTab }> = [];
	for (const tab of [...visible, ...onStrip, ...background, ...ghosts]) {
		const keys = tabSessionKeys(tab);
		const keeper = keys.map(key => keeperOf.get(key)).find(found => found !== undefined);
		if (keeper) {
			duplicates.push({ tab, keeper });
			continue;
		}
		for (const key of keys) keeperOf.set(key, tab);
	}
	return duplicates;
}

/** Tabs currently shown in the desktop top tab strip, in strip order: one chip per session. */
export function stripTabsOf(state: Pick<TabsStore, "tabs" | "activeTabId" | "split">): SessionTab[] {
	const shown = state.tabs.filter(tab => isStripTab(tab, state));
	const duplicates = duplicateSessionTabs({ ...state, tabs: shown });
	if (duplicates.length === 0) return shown;
	// Focus chooses which copy answers for the session. The first slot for that session stays put.
	const copies = new Map(duplicates.map(({ tab, keeper }) => [tab, keeper]));
	return [...new Set(shown.map(tab => copies.get(tab) ?? tab))];
}

/** The tabs of the last run as ghosts, their first-frame state; null on a first start. */
function ghostTabs(): { tabs: SessionTab[]; activeTabId: string | null } | null {
	const snapshot = readTabSnapshot();
	if (!snapshot) return null;
	const tabs = snapshot.tabs.map(
		(entry): SessionTab => ({ ...entry, status: "starting", unreadDone: false, ghost: true }),
	);
	return { tabs, activeTabId: snapshot.activeTabId };
}

/** A push may have the id while only the list has the path. Combine the two just for matching. */
function takeGhost(ghosts: SessionTab[], listed: IpcTabInfo, pushed?: SessionTab): SessionTab | undefined {
	if (!ghosts.length) return undefined;
	const info = {
		sessionPath: pushed?.sessionPath ?? listed.sessionPath ?? undefined,
		sessionId: pushed?.sessionId ?? listed.sessionId,
		device: pushed?.device ?? listed.device,
		botChatId: pushed?.botChatId ?? listed.botChatId,
	};
	const path = tabSessionPath(info);
	const options = sessionPathOptionsForDevice(info.device);
	const previous = pushed?.previousPendingId ?? listed.previousPendingId;
	let index = ghosts.findIndex(ghost => {
		if (ghost.device !== info.device) return false;
		if (previous && previous === tabSessionPath(ghost)) return true;
		if (sameSessionPath(tabSessionPath(ghost), path, options)) return true;
		return !(info.sessionPath && ghost.sessionPath) && !!info.sessionId && info.sessionId === ghost.sessionId;
	});
	// A worker waiting for its first session file must never take a user's blank tab and draft.
	if (index < 0 && !info.sessionPath && !info.sessionId) {
		const worker = isAgentOpenedTab(listed) || !!(pushed && isAgentOpenedTab(pushed));
		index = ghosts.findIndex(
			ghost =>
				!ghost.sessionPath &&
				!ghost.sessionId &&
				ghost.device === info.device &&
				isAgentOpenedTab(ghost) === worker &&
				ghost.botChatId === info.botChatId,
		);
	}
	return index === -1 ? undefined : ghosts.splice(index, 1)[0];
}

/** What the user typed into a ghost goes to the real tab that replaces it; what the real tab already holds wins. */
function carryGhostComposer(ghostId: string, tabId: string): void {
	const from = sessionRuntimeStore<ComposerStore>(ghostId, "composer")?.getState();
	const to = sessionRuntimeStore<ComposerStore>(tabId, "composer");
	if (!from || !to) return;
	const held = to.getState();
	if (from.draft !== "" && held.draft === "") held.setDraft(from.draft);
	if (from.files.length && !held.files.length) held.setFiles(from.files);
	if (from.pictureSlots.length > 0 && held.pictureSlots.length === 0) held.setPictureSlots(from.pictureSlots);
}

// Focus routing is window-global. Serialize changes so rapid tab clicks cannot
// resolve out of order and leave main targeting the wrong sidecar.
let switchVersion = 0;
/** Changes to the panes that leave the focused tab as it is: they call no route of a switch off. */
let layoutVersion = 0;
/** Everything the window did to its own view so far. */
const viewVersion = () => switchVersion + layoutVersion;
/** The newest `viewVersion` main has answered a route for: until it is the window's, main's lists show an older view. */
let routedVersion = 0;
/** The person's own picks of a tab: what main brings forward for an older one gives way (`applyTabList`). */
let picks = 0;
let turningItself = false;
/** How many picks the person made so far: a session on screen that changed with no new one is the window's own turn. */
export const tabPicks = (): number => picks;
function countPick(): void {
	if (!turningItself) picks += 1;
}
/** What the window turns to by itself (a closed tab's neighbour, a finished open) is no pick of the person's. */
function unpicked<T>(turn: () => T): T {
	const before = turningItself;
	turningItself = true;
	try {
		return turn();
	} finally {
		turningItself = before;
	}
}
/** A session on its way in (`SessionTab.opening`), by the id its tab is shown under. */
interface Opening {
	/** The tab the person came from: a refused or cancelled open gives the window back to it. */
	from: string | null;
	/** The person's newest pick when the window opened it by itself (`unpicked`): a later one stays on screen. */
	after?: number;
	/** The person closed the tab before main answered: what main opened closes too. */
	cancelled: boolean;
	/** The session, as `tabSessionKeys` names it. */
	key?: string;
	/** The open itself; a second pick of the session joins it. */
	done?: Promise<string | null>;
}
const openings = new Map<string, Opening>();
/** Coalesce another pick of the same tab while its route is in flight. A failed route remains retryable. */
let pendingPick: { id: string } | null = null;
/** A web window's empty start tab is being opened (see `reconcileTabs`). */
let openingStartTab = false;
let routingChain: Promise<void> = Promise.resolve();
let ratioFlushTimer: ReturnType<typeof setTimeout> | null = null;
/**
 * Tabs the user closed in this window. Late IPC frames for these ids must be
 * dropped outright — withSessionRuntime would otherwise fall back to the
 * FOCUSED runtime and pollute a live session, and ensureTabRuntime would
 * resurrect a ghost runtime with no store cleanup path. An explicit reattach
 * to a shared tab can bring back the owner's id after a fresh list confirms it.
 * Each closed tab's id with who let go of it: `person`, or the newest pick (`picks`) when it went by itself on screen
 * (a paired host refused it), -1 when it went off screen.
 */
const closedTabIds = new Map<string, "person" | number>();
/** A frame of a tab closed this many tabs ago is long delivered. */
export const CLOSED_TAB_IDS_KEPT = 1000;

function noteTabClosed(id: string, byPerson = false): void {
	const known = closedTabIds.get(id);
	closedTabIds.delete(id);
	closedTabIds.set(id, byPerson ? "person" : (known ?? (useTabsStore.getState().activeTabId === id ? picks : -1)));
	const [oldest] = closedTabIds.keys();
	if (closedTabIds.size > CLOSED_TAB_IDS_KEPT && oldest !== undefined) closedTabIds.delete(oldest);
}

export function isTabClosed(tabId: string): boolean {
	return closedTabIds.has(tabId);
}

/**
 * Why this window keeps tab `id` when asked to close it, or null when it closes it: a window keeps its last tab, a
 * tab it does not hold (a ghost is a picture of last time's tab), and a tab whose Files editor holds unsaved edits.
 * The one guard of the person's close and an agent's (`applyAgentView`, which tells the agent which it was).
 */
const liveTabCount = (tabs: readonly SessionTab[]) => tabs.filter(entry => !entry.ghost).length;

/** A session still on its way in is on screen: no start tab takes its place. When it does not open, `abandonOpening` finds one. */
const showsOpening = ({ tabs, activeTabId }: Pick<TabsStore, "tabs" | "activeTabId">) =>
	tabs.some(tab => tab.id === activeTabId && tab.opening);

export function closeRefusal(
	state: { tabs: readonly SessionTab[] },
	id: string,
): Exclude<AgentCloseOutcome, "closing" | "in-use"> | null {
	if (liveTabCount(state.tabs) <= 1) return "last-tab";
	const tab = state.tabs.find(entry => entry.id === id);
	if (!tab || tab.ghost) return "not-here";
	return tabOwnsUnsavedEdits(id) ? "unsaved-edits" : null;
}

/** Shared view-exit transition when a tab closes or leaves the strip. */
function leaveTabView(get: () => TabsStore, id: string): Promise<void | boolean> | undefined {
	const current = get();
	if (current.split && splitTabIds(current.split).includes(id))
		return get().removePanes(
			splitLeaves(current.split)
				.filter(leaf => leaf.tabId === id)
				.map(leafKey),
		);
	if (id !== current.activeTabId) return undefined;
	const open = new Set(
		stripTabsOf(current)
			.filter(tab => !tab.ghost && tab.id !== id)
			.map(tab => tab.id),
	);
	// Never promote a hidden runtime through the history fallback when the last visible session closes.
	if (!open.size) return unpicked(() => get().openTab(START_TAB)).then(opened => opened !== null);
	const idx = current.tabs.findIndex(tab => tab.id === id);
	const next =
		useTabHistoryStore.getState().mru.find(tabId => open.has(tabId)) ??
		current.tabs.slice(idx + 1).find(tab => open.has(tab.id))?.id ??
		[...current.tabs.slice(0, idx)].reverse().find(tab => open.has(tab.id))?.id;
	return next ? unpicked(() => get().switchTab(next)) : undefined;
}

/**
 * Closing `tabId` would drop the Files editor's unsaved edits: they are its files, the editor is a pane of its view,
 * or the editor is another tab's pane in a split (on screen or remembered) that closing this tab dissolves.
 */
export function tabOwnsUnsavedEdits(tabId: string): boolean {
	const ui = useUiStore.getState();
	if (!ui.fileEditDirty) return false;
	if (ui.fileEditTabId === tabId) return true;
	const state = useTabsStore.getState();
	return dropsDirtyFiles(state, {
		split: state.split ? withoutSplitTab(state.split, tabId) : null,
		rememberedSplits: forgetSplitTab(state.rememberedSplits, tabId),
	});
}

/** TAB_STATUS pushes applied in this window so far, and the count when each tab's latest one was applied. */
let statusPushes = 0;
const lastStatusPush = new Map<string, number>();

/**
 * A tab left this window: its runtime goes, and so does its push count (only a tab list read about a tab here asks for
 * it), so a long-lived window keeps no entry per tab it ever had.
 */
function forgetTabRuntime(id: string): void {
	releaseSessionRuntime(id);
	lastStatusPush.delete(id);
}

/** Tests: the tabs whose latest status push this window still counts. */
export function statusPushTabsForTest(): string[] {
	return [...lastStatusPush.keys()];
}

/** Keep the instant of the read with its answer. A close or attach checks
 * membership in this exact list, independently of whether the next route works. */
interface TabListSnapshot {
	listed: IpcTabInfo[];
	pushesBefore: number;
	/** The window's own view (`viewVersion`) main knew when it was asked; -1 while it had not heard of the newest one. */
	selection?: number;
}

async function readTabList(): Promise<TabListSnapshot | null> {
	const pushesBefore = statusPushes;
	const version = viewVersion();
	const selection = routedVersion === version ? version : -1;
	const listed = await window.omp.tabs.list().catch(() => null);
	return listed && { listed, pushesBefore, selection };
}

/** A viewer may have left before. Only a fresh list confirming shared membership can reopen that tab id. */
async function readAttachment(tabId: string): Promise<TabListSnapshot | null> {
	const rejoining = isTabClosed(tabId);
	const snapshot = await readTabList();
	const attached = snapshot?.listed.find(info => info.tabId === tabId);
	if (!attached) return null;
	if (rejoining && attached.shared) closedTabIds.delete(tabId);
	return snapshot;
}

// Keep a second drag behind the first save, including a retry if the pool acquired another tab in between.
let orderSaves = Promise.resolve();
function saveTabOrder(tabs: SessionTab[]): Promise<void> {
	orderSaves = orderSaves
		.then(async () => {
			const ids = tabs.filter(tab => !tab.ghost).map(tab => tab.id);
			if (await window.omp.tabs.reorder(ids)) return;
			// Main requires every owned id exactly once. A fresh list supplies membership only, never an older order.
			const snapshot = await readTabList();
			if (snapshot) {
				const current = inTabOrder(tabs, snapshot.listed, info => info.tabId).map(info => info.tabId);
				if (current.length && (current.length !== ids.length || current.some((id, i) => id !== ids[i]))) {
					if (await window.omp.tabs.reorder(current)) return;
				}
			}
			throw new Error("tab order refused");
		})
		.catch(error => {
			toastError({ title: translate("tabs.reorderFailed"), error });
		});
	return orderSaves;
}

/** An ordinary reconciliation retains unlisted tabs in case a spawn raced
 * the read. A close needs the actual membership from the host instead. */
async function confirmTabGone(id: string, undo?: { tab: SessionTab; index: number }): Promise<boolean> {
	const snapshot = await readTabList();
	if (snapshot && !snapshot.listed.some(info => info.tabId === id)) return true;
	closedTabIds.delete(id);
	// Undo an optimistic close before reconciling so the still-live tab keeps its slot and draft.
	if (undo) {
		useTabsStore.setState(current => {
			const tabs = [...current.tabs];
			if (!tabs.some(tab => tab.id === id)) tabs.splice(undo.index, 0, undo.tab);
			return { tabs, closedTabs: withoutClosedSession(current.closedTabs, undo.tab) };
		});
	}
	if (snapshot) await useTabsStore.getState().reconcileTabs({ snapshot });
	return false;
}

/** Whether main holds remembered splits (it only learns the list through `setView`). */
let mainRemembersSplits = false;

function routeTabView(focusedTabId: string, visibleTabIds: string[], split?: SplitLayout | null): Promise<boolean> {
	const version = viewVersion();
	const request = routingChain.then(async () => {
		// Read when the call runs: a ratio flush or a queued switch carries the latest list.
		const remembered = useTabsStore.getState().rememberedSplits;
		if (visibleTabIds.length === 1 && !split && remembered.length === 0 && !mainRemembersSplits) {
			return window.omp.tabs.setActive(focusedTabId);
		}
		const routed = await window.omp.tabs.setView(focusedTabId, visibleTabIds, split ?? undefined, remembered);
		if (routed) mainRemembersSplits = remembered.length > 0;
		return routed;
	});
	const answered = () => {
		routedVersion = Math.max(routedVersion, version);
	};
	routingChain = request.then(answered, answered);
	return request;
}

/** Tell main of a change to the panes the window already shows. One main refuses or fails gives way to main's own view. */
async function routePanes(focusedTabId: string, visible: string[], split: SplitLayout | null): Promise<void> {
	if (!(await routeTabView(focusedTabId, visible, split).catch(() => false)))
		await useTabsStore.getState().reconcileTabs();
}

/** The window's split holds a pane of `view` (on screen or remembered): the Files editor and Preview live there. */
export function paneViewLeaf(
	state: { split: SplitNode | null; rememberedSplits: readonly SplitLayout[] },
	view: PaneView,
	tabId?: string,
): SplitLeaf | undefined {
	return [state.split, ...state.rememberedSplits]
		.flatMap(split => (split ? splitLeaves(split) : []))
		.find(leaf => leaf.view === view && (tabId === undefined || leaf.tabId === tabId));
}

/**
 * The pane in focus: `paneFocus` while it is a pane of the split on screen and of the focused tab, else that tab's chat
 * pane, else its first pane (a tab laid out by a view alone), else the focused tab.
 */
export function focusedPaneKey(state: Pick<TabsStore, "activeTabId" | "split" | "paneFocus">): string | null {
	const active = state.activeTabId;
	if (!active || !state.split) return active;
	const own = splitLeaves(state.split).filter(leaf => leaf.tabId === active);
	if (state.paneFocus && own.some(leaf => leafKey(leaf) === state.paneFocus)) return state.paneFocus;
	const pane = own.find(leaf => !leaf.view) ?? own[0];
	return pane ? leafKey(pane) : active;
}

/** The Files editor's pane leaves the window between `before` and `after` while it holds unsaved edits. */
function dropsDirtyFiles(
	before: { split: SplitNode | null; rememberedSplits: readonly SplitLayout[] },
	after: { split: SplitNode | null; rememberedSplits: readonly SplitLayout[] },
): boolean {
	const files = paneViewLeaf(before, "files");
	if (!files || !useUiStore.getState().fileEditDirty) return false;
	return paneViewLeaf(after, "files", files.tabId) === undefined;
}

/** `splits` with the leaves `keys` taken out (a split left with one pane dissolves and goes). */
function withoutRememberedLeaves(splits: readonly SplitLayout[], keys: ReadonlySet<string>): SplitLayout[] {
	return splits.flatMap(split => {
		if (!splitLeaves(split).some(leaf => keys.has(leafKey(leaf)))) return [split];
		const rest = asSplitLayout(mapSplitLeaves(split, leaf => (keys.has(leafKey(leaf)) ? null : leaf)));
		return rest ? [rest] : [];
	});
}

/**
 * The leaves `keys` would take out of `split` as drawn after it (a split left with one pane dissolves: that pane is
 * what the window then shows), and whether the Files editor's unsaved edits go with them.
 */
function panesAfterRemoval(
	split: SplitLayout,
	keys: ReadonlySet<string>,
): { remaining: SplitNode | null; removed: SplitLeaf[] } {
	const remaining = mapSplitLeaves(split, leaf => (keys.has(leafKey(leaf)) ? null : leaf));
	const kept = new Set(remaining && !("tabId" in remaining) ? splitLeaves(remaining).map(leafKey) : []);
	return { remaining, removed: splitLeaves(split).filter(leaf => !kept.has(leafKey(leaf))) };
}

/** Whether `tabId` waits for an account: no omp runs behind it, so a read of it can only fail ("Sidecar not connected"). */
export function tabAwaitsAccount(tabId: string): boolean {
	return useTabsStore.getState().tabs.find(tab => tab.id === tabId)?.needsAccount === true;
}

/** `tabAwaitsAccount` for a surface, the active tab when `tabId` is null: a read it makes waits on this turning false. */
export function useTabAwaitsAccount(tabId: string | null | undefined): boolean {
	return useTabsStore(state => state.tabs.find(tab => tab.id === (tabId ?? state.activeTabId))?.needsAccount === true);
}

export function visibleTabIds(state: Pick<TabsStore, "activeTabId" | "split">): string[] {
	if (state.split) return splitTabIds(state.split);
	return state.activeTabId ? [state.activeTabId] : [];
}

/**
 * A session field only proves a session change once both sides know it. Another name of the same conversation is no
 * change: its runtime would be rebuilt, and the rows on screen would go and come back (#1009). The core says which
 * provisional id a new CLI conversation had (`previousPendingId`), which conversation a provider continued
 * (`continuedFromId`), and names a tab opened by a catalog reference itself.
 */
function tabSessionChanged(previous: SessionTab | undefined, info: IpcTabStatusPayload): boolean {
	if (!previous) return false;
	const { sessionId, sessionPath } = previous;
	const previousName = info.previousPendingId ?? info.continuedFromId;
	if (sessionId !== undefined && info.sessionId !== undefined && sessionId !== info.sessionId)
		return previousName !== sessionId;
	if (sessionPath === undefined || info.sessionPath === undefined || sessionPath === info.sessionPath) return false;
	if (previousName === sessionPath) return false;
	// The core lets a file go for a moment (a restart) and still names the session. Another account goes on in a new file.
	if (info.sessionPath === null)
		return sessionId === undefined || sessionId !== info.sessionId || previous.accountId !== info.accountId;
	if (sameSessionPath(sessionPath, info.sessionPath, sessionPathOptionsForDevice(previous.device))) return false;
	if (sessionId !== undefined || sessionPath !== previous.openedAs) return true;
	// The reference led on to another conversation than the one whose rows were read for it (a model switch).
	const read = sessionRuntime(previous.id)?.readAs;
	const options = sessionPathOptionsForDevice(read?.device);
	return read !== undefined && !read.sessionPaths.some(name => sameSessionPath(name, info.sessionPath, options));
}

/** What a tab list (GET_TABS, TAB_LIST_CHANGED) says about who else shows a tab; absent = nobody. */
function viewerFields(info: IpcTabInfo): Pick<SessionTab, "shared" | "viewerCount"> {
	return { shared: info.shared, viewerCount: info.viewerCount };
}

/**
 * The tab's banner reason (its session store's `sidecarError`) from main's listing of it (TAB_STATUS, GET_TABS): the one
 * route to every tab's banner, shown or not. Why its omp failed, exited or restarts, as the omp or its paired host said
 * it, or the stderr tail of an omp still starting slowly (`slow`); dropped once the tab comes back up (`previous`: the
 * status it had). Written only when it changed, so a push about anything else (a title, a task) never brings back a
 * banner the person closed.
 */
function applyTabFailure(session: { getState(): SessionStore }, info: IpcTabInfo, previous: string | undefined): void {
	const state = session.getState();
	const failure = failureOf(info);
	const slow = info.status === "starting" && info.slow === true;
	const needsAccount = tabNeedsAccount(info);
	if (!failure && !slow && !needsAccount) {
		if ((previous !== undefined && failureOf({ status: previous })) || state.sidecarSlow || state.sidecarNeedsAccount)
			state.clearSidecarError();
		return;
	}
	const reason = needsAccount
		? null
		: slow
			? (info.message ?? "")
			: (failure?.message ?? translate("events.sidecarProcessFailed"));
	const restart = failure?.restart ?? null;
	const held = isSessionHeld(info);
	if (
		state.sidecarNeedsAccount === needsAccount &&
		state.sidecarError === reason &&
		state.sidecarHeld === held &&
		state.sidecarSlow === slow &&
		state.sidecarRestart?.attempt === restart?.attempt &&
		state.sidecarRestart?.maxAttempts === restart?.maxAttempts
	)
		return;
	state.setSidecarError(reason, restart, held, slow, needsAccount);
}

function tabNeedsAccount(info: IpcTabInfo): boolean {
	return info.needsAccount === true || info.message === "needs_account";
}

/** The tab's automatic title: what a push says (null clears), else the previous one while the same session keeps its title. */
function projectAutoTitle(info: IpcTabStatusPayload, previous: SessionTab | undefined, sessionChanged: boolean) {
	if (info.autoTitle !== undefined) return info.autoTitle;
	return sessionChanged || info.title === null ? undefined : previous?.autoTitle;
}

/**
 * Project a main-process tab snapshot (GET_TABS entry or TAB_STATUS push) over
 * the renderer's previous entry, keeping local flags (unreadDone,
 * pendingSessionPath). A session change drops what belonged to the old session.
 */
function projectSessionTab(
	info: IpcTabStatusPayload,
	previous: SessionTab | undefined,
	sessionChanged: boolean,
	completedInBackground: boolean,
): SessionTab {
	const incoming = concreteModelId(info.modelId);
	const keepModel = !incoming && !sessionChanged && info.accountId && info.accountId === previous?.accountId;
	const modelId = keepModel ? previous.modelId : incoming;
	return {
		id: info.tabId,
		cwd: info.cwd || previous?.cwd || "",
		status: info.status,
		compacting: info.compacting ?? previous?.compacting ?? false,
		kind: info.kind ?? previous?.kind ?? "agent",
		accountId: info.accountId,
		modelId,
		modelAlias: modelId
			? undefined
			: (legacyModelAlias(info.modelId) ?? (keepModel ? previous.modelAlias : undefined)),
		subProvider: keepModel ? previous.subProvider : info.subProvider,
		...(info.backend !== undefined
			? { backend: info.backend }
			: previous?.backend !== undefined
				? { backend: previous.backend }
				: {}),
		...(info.agentControlReview === true ? { agentControlReview: true as const } : {}),
		// The core sends the handle it holds on every snapshot; a backend switch drops it there, so none is kept here.
		resumeHandle: info.resumeHandle,
		placeholder: info.placeholder ?? previous?.placeholder,
		unstarted: info.unstarted === true,
		worktree: info.worktree ?? previous?.worktree,
		device: info.device ?? previous?.device,
		title: info.title === undefined ? (sessionChanged ? undefined : previous?.title) : (info.title ?? undefined),
		autoTitle: projectAutoTitle(info, previous, sessionChanged),
		task: info.task ?? previous?.task,
		openedBy: info.openedBy ?? previous?.openedBy,
		openedBySession: info.openedBySession ?? previous?.openedBySession,
		openedByDevice: info.openedBySession !== undefined ? info.openedByDevice : previous?.openedByDevice,
		// Main never takes it back: once an agent's, the tab stays off the strip until the person shows it.
		...(info.agentOpened === true || previous?.agentOpened ? { agentOpened: true as const } : {}),
		lastRun: sessionChanged || info.status === "running" ? undefined : (info.lastRun ?? previous?.lastRun),
		sessionPath: info.sessionPath === undefined ? previous?.sessionPath : (info.sessionPath ?? undefined),
		sessionId: info.sessionId ?? (sessionChanged ? undefined : previous?.sessionId),
		previousPendingId: info.previousPendingId,
		continuedFromId: info.continuedFromId,
		unreadDone: sessionChanged ? false : completedInBackground || (previous?.unreadDone ?? false),
		pendingSessionPath:
			info.status === "running" || (sessionChanged && previous?.sessionId)
				? undefined
				: previous?.pendingSessionPath,
		awaitingInput: sessionChanged ? undefined : previous?.awaitingInput,
		...(info.awaitingConnection === true ? { awaitingConnection: true } : {}),
		...(isSessionHeld(info) ? { sessionHeld: true as const } : {}),
		...(tabNeedsAccount(info) ? { needsAccount: true } : {}),
		...(info.status === "starting" && info.queued === true ? { queued: true as const } : {}),
		...(info.resuming === true ? { resuming: true } : {}),
		...(info.cutOff ? { cutOff: info.cutOff } : {}),
		...(info.settling === true ? { settling: true as const } : {}),
		...(info.status === "running" && info.runningSince !== undefined ? { runningSince: info.runningSince } : {}),
		...(info.scheduledRetry ? { scheduledRetry: info.scheduledRetry } : {}),
		...(info.status === "running" && info.retrySaga ? { retrySaga: info.retrySaga } : {}),
		// A status push carries no viewer fields: only a tab list (GET_TABS, TAB_LIST_CHANGED) states them.
		...(previous?.shared ? { shared: true as const } : {}),
		...(info.botChatId !== undefined
			? { botChatId: info.botChatId }
			: previous?.botChatId !== undefined
				? { botChatId: previous.botChatId }
				: {}),
		...(previous?.viewerCount === undefined ? {} : { viewerCount: previous.viewerCount }),
		...(previous?.stripVisible === undefined ? {} : { stripVisible: previous.stripVisible }),
		...(previous?.stripHidden ? { stripHidden: true as const } : {}),
		...(previous?.openedAs && !sessionChanged ? { openedAs: previous.openedAs } : {}),
	};
}

/**
 * The retry row main's saga calls for: the row the tab's own `auto_retry_start` set while it is the same attempt (its
 * countdown runs on this renderer's clock), else the attempt as main reports it; null once no saga is open.
 */
export function sagaRetryInfo(
	saga: IpcRetrySaga | undefined,
	shown: SessionStore["retryInfo"],
): SessionStore["retryInfo"] {
	if (!saga) return null;
	return shown?.attempt === saga.attempt ? shown : { ...saga };
}

function applyTabRun(session: StoreApi<SessionStore>, info: IpcTabInfo): void {
	const state = session.getState();
	const running = info.status === "running";
	const isStreaming = running && !info.settling;
	if (!running) resetRetryPending(info.tabId);
	session.setState({
		status: info.status === "running" ? "ready" : info.status,
		cwd: info.cwd,
		isStreaming,
		runStatusVersion: state.runStatusVersion + 1,
		...(isStreaming ? {} : { awaitingModelSince: null }),
		retryInfo: running ? sagaRetryInfo(info.retrySaga, state.retryInfo) : null,
		isCompacting: info.compacting ?? state.isCompacting,
		...(info.compacting ? {} : { compactionInfo: null }),
	});
}

/**
 * A saved tab can become ready before its route, or while another tab is shown.
 * Consume its pending path once, whichever of focus and ready arrives last.
 */
async function attachVisibleTab(tabId: string, fresh = false): Promise<void> {
	const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
	const sessionPath = tab?.pendingSessionPath;
	if (!sessionPath || tab.status !== "ready") return fresh ? hydrateTabSession(tabId) : attachTabSession(tabId);
	useTabsStore.setState(current => ({
		tabs: current.tabs.map(entry => (entry.id === tabId ? { ...entry, pendingSessionPath: undefined } : entry)),
	}));
	// A catalog ref or CLI id is resolved by the host. Never give it to stock switch_session.
	if (tab.shared || isNonFileSessionKey(sessionPath)) return attachTabSession(tabId);
	const runtime = ensureTabRuntime(tabId);
	const read = async () => {
		const probe = await runtime.command({ type: "get_state", brief: true });
		if (!probe.success || !probe.data) throw probe;
		return probe.data as RpcSessionState;
	};
	try {
		// Retry just the read once. A blind switch after a lost response would
		// abort a session already resumed via --session.
		const state = await read().catch(error => {
			if (isTabClosed(tabId) || sessionRuntime(tabId) !== runtime) throw error;
			return read();
		});
		const live = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
		if (!live || isTabClosed(tabId) || sessionRuntime(tabId) !== runtime) return;
		const backend = state.backend ?? live.backend;
		if (
			(backend && backend.kind !== "omp") ||
			live.status !== "ready" ||
			state.isStreaming ||
			state.isCompacting ||
			sameSessionPath(state.sessionFile, sessionPath)
		)
			return attachTabSession(tabId);
		const response = await runtime.command({ type: "switch_session", sessionPath });
		if (!response.success) throw response;
	} catch (error) {
		if (isTabClosed(tabId) || sessionRuntime(tabId) !== runtime) return;
		useTabsStore.setState(current => ({
			tabs: current.tabs.map(entry =>
				entry.id === tabId && entry.status === "ready" && !entry.pendingSessionPath
					? { ...entry, pendingSessionPath: sessionPath }
					: entry,
			),
		}));
		toastError({ title: translate("sidebar.openFailed"), error });
		return;
	}
	// Never join a transcript read started before the switch.
	await hydrateTabSession(tabId);
}

/**
 * Hand window focus to `id` with `view` (`view.split` null = single view,
 * `view.remembered` = the splits kept off screen) and route main's
 * views to match. The previously focused pane leaves the foreground role, so
 * its overlays and live voice must not linger (voice control RPCs route to the
 * newly focused pane's sidecar).
 */
async function focusTab(
	previousTabId: string | null,
	id: string,
	view: SplitView,
	tabs: SessionTab[],
	refresh = false,
): Promise<void> {
	const shown = showTab(previousTabId, id, view, tabs);
	await routeShownTab(id, view.split, shown, refresh);
}

/** A focus the window made: the pick it belongs to, and the live voice it ended. */
interface ShownTab {
	version: number;
	stopLive: Promise<RpcResponse> | null;
}

/** The part of a focus the person sees, in the frame of the pick: main hears of it from `routeShownTab`. */
function showTab(previousTabId: string | null, id: string, view: SplitView, tabs: SessionTab[]): ShownTab {
	const version = ++switchVersion;
	beginTabRoute(previousTabId, id);
	const ui = useUiStore.getState();
	const stopLive = ui.liveOpen ? window.omp.rpc.liveStop() : null;
	ui.closeSessionOverlays();
	useForkHandoffStore.getState().closeHandoffDialog();
	useTabsStore.setState({ activeTabId: id, split: view.split, rememberedSplits: view.remembered, tabs });
	setFocusedSessionRuntime(id);
	return { version, stopLive };
}

/** Point main at the tab the window shows, then read what it missed. A newer pick takes over at any point. */
async function routeShownTab(
	id: string,
	split: SplitLayout | null,
	{ version, stopLive }: ShownTab,
	refresh = false,
): Promise<void> {
	try {
		if (stopLive) {
			const stopped = await stopLive;
			if (version !== switchVersion) return;
			if (!stopped.success) {
				toastError({ title: translate("tabs.switchFailed"), error: stopped });
			}
		}
		const routed = await routeTabView(id, split ? splitTabIds(split) : [id], split);
		if (!routed) throw new Error(`Tab ${id} is no longer available`);
	} catch (error) {
		// A tab this window let go meanwhile (main closed it: a paired host refused it, and its window hears why with
		// the tab list) has nothing to re-converge.
		if (version !== switchVersion || isTabClosed(id)) return;
		// Main closed it before this window heard so: its answer to the route can come before the tab list that says
		// why (a paired host's refusal, 7 Nov 2026). Gone from main's list, it leaves here too, with no toast.
		const snapshot = await readTabList();
		if (version !== switchVersion || isTabClosed(id)) return;
		if (snapshot && !snapshot.listed.some(info => info.tabId === id)) {
			noteTabClosed(id);
			useTabsStore.setState(state => ({ tabs: state.tabs.filter(tab => tab.id !== id) }));
			forgetTabRuntime(id);
			await useTabsStore.getState().reconcileTabs({ snapshot });
			return;
		}
		// Routing never re-pointed: main still forwards the PREVIOUS tab's
		// events, so hydrating here would pull that sidecar's session into
		// this tab's restored stores. Surface the failure and re-converge
		// from GET_TABS — reconcile also retries SET_ACTIVE_TAB for the
		// renderer's pick, re-pointing routing when the failure was
		// transient — instead of silently diverging.
		toastError({ title: translate("tabs.switchFailed"), error });
		const converged = await useTabsStore.getState().reconcileTabs({ snapshot: snapshot ?? undefined });
		if (version !== switchVersion) return;
		if (converged && useTabsStore.getState().activeTabId === id) await attachVisibleTab(id);
		return;
	}
	if (version !== switchVersion) return;
	settleTabRoute(id);
	// A queued shortcut can switch again synchronously when this route settles.
	if (version !== switchVersion) return;
	// A freshly spawned sidecar can become ready on the light TAB_STATUS
	// channel before SET_ACTIVE_TAB wires its full status channel. In that
	// case no ready event will replay after routing, so hydrate from the
	// tab's latest status here. A still-starting sidecar will deliver its
	// normal full ready event after the route is attached.
	const routedTab = useTabsStore.getState().tabs.find(tab => tab.id === id);
	if (routedTab?.status === "ready" || routedTab?.status === "running") {
		sessionRuntimeStore<SessionStore>(id, "session")?.getState().setStatus("ready", routedTab.cwd);
		await attachVisibleTab(id, refresh);
	}
}

/** Shaped like the core's own tab ids (`snowflake`), which takes it as the tab's (`Pool::page_tab_id`). */
function newTabId(): string {
	return Array.from(crypto.getRandomValues(new Uint8Array(8)), byte => byte.toString(16).padStart(2, "0")).join("");
}

/** Tabs this page opens for itself, not for the person: the session an account's sign-in runs in. */
const offStripIds = new Set<string>();

/**
 * An id for a tab this page opens behind what the person looks at (`IpcSpawnTabPayload.background`). It is known before
 * the spawn, whose first status push can beat its answer: on a paired page a pushed tab is one the person opened, and
 * an empty start tab gives way to it (`TabHousekeeping`), which took Settings off the screen mid sign-in.
 */
export function offStripTabId(): string {
	const id = newTabId();
	offStripIds.add(id);
	return id;
}

/** Show `tab`, which main does not know yet, alone. Only this window's half of a focus: the answer routes it. */
function showUnrouted(tab: SessionTab): void {
	const before = useTabsStore.getState();
	const tabs = before.tabs.some(entry => entry.id === tab.id) ? before.tabs : [...before.tabs, tab];
	const outgoing = useSessionStore.getState().isStreaming ? before.activeTabId : null;
	void showTab(
		before.activeTabId,
		tab.id,
		viewAfterPick({ split: before.split, remembered: before.rememberedSplits }, tab.id),
		tabsAfterFocus({ ...before, tabs }, tab.id, outgoing),
	).stopLive?.catch(() => undefined);
}

/** What was typed into a session that then did not open waits for its next opening. */
const unopenedDrafts = new Map<string, Pick<ComposerStore, "draft" | "files" | "pictureSlots">>();
const UNOPENED_DRAFTS_KEPT = 8;

function keepUnopenedDraft(tab: SessionTab): void {
	const composer = sessionRuntimeStore<ComposerStore>(tab.id, "composer")?.getState();
	const key = tabSessionKeys(tab)[0];
	if (!key || !composer || !(composer.draft || composer.files.length || composer.pictureSlots.length)) return;
	const { draft, files, pictureSlots } = composer;
	unopenedDrafts.set(key, { draft, files, pictureSlots });
	const [oldest] = unopenedDrafts.keys();
	if (unopenedDrafts.size > UNOPENED_DRAFTS_KEPT && oldest !== undefined) unopenedDrafts.delete(oldest);
}

function giveUnopenedDraft(tab: SessionTab): void {
	const key = tabSessionKeys(tab)[0] ?? "";
	const kept = unopenedDrafts.get(key);
	const composer = sessionRuntimeStore<ComposerStore>(tab.id, "composer")?.getState();
	if (!kept || !composer) return;
	unopenedDrafts.delete(key);
	composer.setDraft(kept.draft);
	composer.setFiles(kept.files);
	composer.setPictureSlots(kept.pictureSlots);
}

/** Take a tab main never got (or gave another id) out of the window. */
function dropOpening(id: string): void {
	noteTabClosed(id);
	useTabsStore.setState(state => ({
		tabs: state.tabs.filter(tab => tab.id !== id),
		...(state.activeTabId === id ? { activeTabId: null } : {}),
	}));
	forgetTabRuntime(id);
}

/** The session does not open after all: the window goes back to where the person came from, unless they moved on. */
async function abandonOpening(id: string): Promise<void> {
	const { activeTabId, tabs, switchTab } = useTabsStore.getState();
	const tab = tabs.find(entry => entry.id === id);
	if (!tab?.opening) return;
	keepUnopenedDraft(tab);
	const from = openings.get(id)?.from;
	if (activeTabId !== id || !from) return dropOpening(id);
	if (tabs.some(entry => entry.id === from && !entry.stripHidden)) {
		const back = unpicked(() => switchTab(from));
		dropOpening(id);
		return back;
	}
	await leaveTabView(useTabsStore.getState, id);
	dropOpening(id);
}

/** Main shows the session as `tabId`, a tab of its own: that one takes over from the picture, with what was typed. */
async function handOpeningTo(id: string, tabId: string): Promise<void> {
	const { activeTabId, tabs, switchTab } = useTabsStore.getState();
	if (!tabs.some(tab => tab.id === id && tab.opening)) return;
	ensureTabRuntime(tabId);
	carryGhostComposer(id, tabId);
	const shown = activeTabId === id ? unpicked(() => switchTab(tabId)) : undefined;
	dropOpening(id);
	await shown;
}

/**
 * The person closed the tab before main had it: what this open made there goes too. A tab this window already held
 * (`tabId` null, or a view it had) stays as it is, and so does one the person turned to meanwhile.
 */
async function letGo(result: IpcSpawnTabResult | null): Promise<null> {
	if (!result?.tabId || (result.attached && !result.joined)) return null;
	if (visibleTabIds(useTabsStore.getState()).includes(result.tabId)) return null;
	dropOpening(result.tabId);
	await window.omp.tabs.close(result.tabId).catch(() => undefined);
	return null;
}

/**
 * Ask main for the tab `openTab` was called for and bring it on screen. `shownAs`: the tab this window already shows the
 * session under. Main takes that id; a host from before it did answers with one of its own, and an owner with its tab.
 * Returns the tab's id, or null when nothing opened.
 */
async function openInMain(
	args: OpenTabArgs | undefined,
	cwd: string,
	shownAs: string | undefined,
	opening: Opening,
): Promise<string | null> {
	const { getState: get, setState: set } = useTabsStore;
	const device = args?.device;
	const kind = args?.kind ?? "agent";
	let result: IpcSpawnTabResult | null;
	try {
		result =
			args?.localBot !== undefined
				? args.botHome || !args.sessionPath
					? await window.omp.tabs.openBotChat(args.localBot, null, "home", shownAs)
					: await window.omp.tabs.openBotChat(args.localBot, args.sessionPath, undefined, shownAs)
				: await window.omp.tabs.spawn({
						// Work and chat tabs run in the default workspace main picks.
						cwd: args?.work || kind === "chat" ? undefined : cwd || undefined,
						sessionPath: args?.sessionPath,
						...(args?.botHome ? { botHome: args.botHome } : {}),
						kind,
						...(args?.work ? { defaultWorkspace: true } : {}),
						...(args?.placeholder ? { placeholder: true } : {}),
						...(args?.restoreSaved ? { restoreSaved: true } : {}),
						// Main resumes on the handle only with its backend (`spawnTabForWindow`).
						backend: args?.backend,
						resumeHandle: args?.resumeHandle,
						worktree: args?.worktree,
						...(device === undefined ? {} : { device }),
						...(shownAs ? { tabId: shownAs } : {}),
					});
	} catch (error) {
		if (!opening.cancelled) toastError({ title: translate("tabs.newFailed"), error });
		return null;
	}
	if (opening.cancelled) return letGo(result);
	if (!result) {
		toast({ variant: "error", message: translate("tabs.newFailed") });
		return null;
	}
	if (result.refusal && result.refusal !== "owned") {
		const { showTabOpenRefusal } = await import("./tab-open-refusal");
		showTabOpenRefusal(result, args?.sessionPath, device, args?.restoreSaved);
		return null;
	}
	// F-OWN belt guard: the session file is already attached to a tab, so
	// main refused the double-attach. Owner lives in THIS window → switch
	// to it (a tab main holds for this window that the list here does not
	// show yet, e.g. one a relaunch restored while a web page loaded, is read
	// in first); a foreign window's tab → focus that window (main focuses the
	// owner window for an owned sessionPath instead of spawning).
	if (result.tabId === null) {
		const ownerTabId = result.ownerTabId ?? null;
		const known = () => ownerTabId !== null && get().tabs.some(tab => tab.id === ownerTabId);
		if (ownerTabId && !known()) await get().reconcileTabs();
		if (ownerTabId && known()) {
			if (shownAs) {
				await handOpeningTo(shownAs, ownerTabId);
				return ownerTabId;
			}
			if (ownerTabId === get().activeTabId) useUiStore.getState().closeDestination();
			await unpicked(() => get().switchTab(ownerTabId));
			return ownerTabId;
		}
		// A web page has no other window to bring forward: its "open in a new window" opens a tab here again,
		// which main refuses again, without end.
		if (args?.localBot !== undefined) return null;
		if (args?.sessionPath && !webRuntime()) {
			try {
				await window.omp.sessions.openInNewWindow({
					sessionPath: args.sessionPath,
					...(device === undefined ? {} : { device }),
				});
			} catch {
				// Best-effort focus — the owner window may be mid-teardown.
			}
		}
		return ownerTabId;
	}
	const { tabId } = result;
	if (result.attached) {
		// Keep the owner's session identity, never switch it to the caller's catalog reference.
		const snapshot = await readAttachment(tabId);
		if (opening.cancelled) return letGo(result);
		if (!snapshot) {
			toast({ variant: "error", message: translate("tabs.newFailed") });
			return null;
		}
		await get().reconcileTabs({ snapshot });
		if (opening.cancelled) return letGo(result);
		if (isTabClosed(tabId) || !get().tabs.some(tab => tab.id === tabId && !tab.ghost)) return null;
		// The person went on to another tab meanwhile: the newest pick stays on screen.
		if (shownAs && tabId !== shownAs) {
			await handOpeningTo(shownAs, tabId);
			return tabId;
		}
		if (shownAs && get().activeTabId !== tabId) return tabId;
		await unpicked(() => get().switchTab(tabId));
		return get().activeTabId === tabId ? tabId : null;
	}
	// This window already let the tab go while main answered (the start tab gave way to a real tab the list pushed
	// ahead of this answer): it is gone, not a tab to re-add and switch to.
	if (isTabClosed(tabId)) return null;
	ensureTabRuntime(tabId);
	const resolvedCwd = result.cwd ?? cwd;
	const sessionPath = result.sessionPath ?? args?.sessionPath;
	// A new session in a folder makes that folder a project of the sidebar (a worktree: its project), so it
	// stays listed after the session goes. A reopened session's folder is listed already, or was removed.
	if (resolvedCwd && startsProjectSession(args) && !args?.placeholder)
		void window.omp.sidebarProjects?.command({ action: "add", path: resolvedCwd }, device).catch(() => undefined);
	const picture = get().tabs.find(tab => tab.id === shownAs && tab.opening);
	// Main went on to another session than the one expected (a reset home chat): none of the shown rows are its.
	if (
		picture &&
		!args?.sessionPath &&
		!sameSessionPath(picture.sessionPath, result.sessionPath, sessionPathOptionsForDevice(device))
	) {
		replaceTabRuntime(picture.id);
		if (get().activeTabId === picture.id) setFocusedSessionRuntime(picture.id);
	}
	const moved = shownAs !== undefined && shownAs !== tabId;
	if (moved) carryGhostComposer(shownAs, tabId);
	set(state => {
		const existing = state.tabs.find(tab => tab.id === tabId && !tab.opening);
		if (existing) {
			// The starting push may have arrived before the host named Home in its reply.
			// Fill only an empty identity, never replace a newer session or queue a switch.
			if (
				args?.botHome &&
				result.sessionPath &&
				existing.status === "starting" &&
				!existing.sessionId &&
				!tabSessionPath(existing)
			) {
				return {
					tabs: state.tabs.map(tab =>
						tab === existing ? { ...tab, sessionPath: result.sessionPath, unstarted: false } : tab,
					),
				};
			}
			if (
				args?.localBot !== undefined ||
				!args?.sessionPath ||
				existing.status === "running" ||
				(existing.sessionPath && isNonFileSessionKey(args.sessionPath)) ||
				existing.pendingSessionPath === args.sessionPath
			)
				return state;
			return {
				tabs: state.tabs.map(tab =>
					tab.id === tabId ? { ...tab, sessionPath: args.sessionPath, pendingSessionPath: args.sessionPath } : tab,
				),
			};
		}
		const tab: SessionTab = {
			id: tabId,
			cwd: resolvedCwd,
			status: "starting",
			kind,
			placeholder: args?.placeholder === true,
			unstarted: !sessionPath,
			worktree: args?.worktree,
			device,
			unreadDone: false,
			sessionPath,
			pendingSessionPath: args?.localBot === undefined ? args?.sessionPath : undefined,
		};
		const shown = state.tabs.find(entry => entry.id === shownAs);
		if (!shown) return { tabs: [...state.tabs, tab] };
		// The tab on screen becomes the real one where it stands.
		const { ghost: _ghost, opening: _opening, ...kept } = shown;
		return {
			tabs: state.tabs.map(entry => (entry === shown ? { ...kept, ...tab } : entry)),
			...(state.activeTabId === shownAs ? { activeTabId: tabId } : {}),
		};
	});
	if (moved) {
		if (get().activeTabId === tabId) setFocusedSessionRuntime(tabId);
		else if (get().activeTabId === shownAs) await handOpeningTo(shownAs, tabId);
		dropOpening(shownAs);
	}
	if (shownAs) {
		// The person went on to another tab meanwhile: the newest pick stays on screen, and this one is routed when picked.
		const { activeTabId, split } = get();
		if (activeTabId !== tabId) return args?.localBot === undefined ? tabId : null;
		if (!acceptsActiveTabEvents()) {
			beginTabRoute(activeTabId, tabId);
			await routeShownTab(tabId, split, { version: ++switchVersion, stopLive: null });
		}
	} else {
		// A start tab the window opened by itself gives way to what the person picked while main made it.
		const { activeTabId } = get();
		const overtaken = opening.after !== undefined && opening.after !== picks;
		if (!overtaken || !activeTabId || activeTabId === opening.from) await unpicked(() => get().switchTab(tabId));
	}
	if (isTabClosed(tabId)) return null;
	return args?.localBot === undefined || get().activeTabId === tabId ? tabId : null;
}

/** The listed row fields a tab's name reads: its stored title and first prompt, and the automatic title. */
type TabRow = Pick<SessionInfo, "title" | "autoTitle"> &
	Partial<Pick<SessionInfo, "firstMessage">> & { homeName?: string };

/** A tab's row in the list its computer keeps (`useTabListRows`), when it has one. */
export type TabRowOf = (tab: SessionTab) => TabRow | undefined;

/**
 * The name a listed row gives an untitled tab, as the sidebar and the focused tab show it: "" when it gives none.
 * A bot's home chat is `<bot name> Home chat` in the tab strip: two bots' home chats open side by side stay told apart.
 */
function listedName(row: TabRow | undefined): string {
	if (row?.homeName) return translate("bots.chats.homeOf", { name: row.homeName });
	if (!row?.title?.trim() && !row?.firstMessage?.trim()) return "";
	return sessionDisplayTitle({ title: row.title, firstMessage: row.firstMessage ?? "" }, "");
}

/**
 * Chip label for the tab strip (F-HYDRATE): session title when known, else
 * the listed row's stored title or first prompt (what the sidebar and the focused tab show for a session with no
 * automatic title yet), else its bot name or the cwd basename (both empty → the localized "New session"). Identical
 * UNTITLED labels disambiguate with a short index suffix ("gui #2") — the
 * common same-cwd parallel-tabs case. Titled tabs are never suffixed: an
 * explicit title is itself the disambiguator, and the suffix disappears as
 * soon as a title arrives.
 */
export function tabChipLabel(tab: SessionTab, tabs: readonly SessionTab[], rowOf?: TabRowOf): string {
	const row = rowOf?.(tab);
	if (row?.homeName) return listedName(row);
	if (tab.title) return shownSessionName(tab.title);
	if (tab.task) return shownSessionName(tab.task);
	const listed = listedName(row);
	if (listed) return listed;
	const nameOfBot = botFolderNames(useBotsStore.getState().state.bots);
	// `||` everywhere: empty-string titles (never-generated auto-title slot) fall through like null. A worktree
	// tab that is a parallel child reads as its project and kind (`acme-web · Parallel work`):
	// the cwd basename is the hash-suffixed dir (gui-<name>-<hash7>), unreadable, and the worktree name is a date
	// or a random slug. Untitled chats are global: their internal process cwd must never masquerade as a
	// selected workspace in the tab strip.
	const untitledBase = (entry: SessionTab) => {
		if (entry.kind === "chat") return translate("sidebar.newSession");
		const worktree = entry.worktree;
		if (worktree && isAgentBranch(worktree.branch))
			return `${nameOfBot(worktree.baseCwd, entry.device) ?? pathBaseName(worktree.baseCwd)} · ${translate("project.worktree.agent")}`;
		return (
			worktree?.name || nameOfBot(entry.cwd, entry.device) || basename(entry.cwd) || translate("sidebar.newSession")
		);
	};
	const named = (entry: SessionTab) => Boolean(entry.title || entry.task) || listedName(rowOf?.(entry)) !== "";
	const base = untitledBase(tab);
	let occurrence = 0;
	for (const entry of tabs) {
		if (named(entry)) continue;
		if (untitledBase(entry) !== base) continue;
		occurrence += 1;
		if (entry.id === tab.id) break;
	}
	return occurrence > 1 ? `${base} #${occurrence}` : base;
}

/** One title contract for every surface representing a session tab. */
export function tabDisplayTitle(
	tab: SessionTab,
	tabs: readonly SessionTab[],
	indexedSession: Pick<SessionInfo, "title" | "firstMessage"> | undefined,
	untitled: string,
): string {
	return indexedSession ? sessionDisplayTitle(indexedSession, untitled) : tabChipLabel(tab, tabs);
}

/**
 * The automatic title a tab shows: its own report (null: none), else, while it has not reported, the listed row's
 * (this computer's list for a local tab, the host's for a paired device's) when that row holds the tab's title.
 */
export function tabAutoTitle(tab: SessionTab, listed?: Pick<SessionInfo, "title" | "autoTitle">): string | undefined {
	if (tab.autoTitle !== undefined) return tab.autoTitle ?? undefined;
	const shown = shownSessionName(tab.title ?? "");
	return listed && shown && shownSessionName(listed.title ?? "") === shown ? listed.autoTitle : undefined;
}

/**
 * `tabChipLabel` as parts: the tab's own title with its automatic title beside it. Untitled and task names stand
 * alone. `rowOf` finds a tab's row in the list its computer keeps.
 */
export function tabChipParts(tab: SessionTab, tabs: readonly SessionTab[], rowOf?: TabRowOf): TitleParts {
	const label = tabChipLabel(tab, tabs, rowOf);
	return !rowOf?.(tab)?.homeName && shownSessionName(tab.title ?? "")
		? sessionTitleParts(label, tabAutoTitle(tab, rowOf?.(tab)))
		: { title: label };
}

/**
 * `tabDisplayParts` as parts. An indexed row names the session (this computer's, for a local tab); the tab's own
 * report of the automatic title outranks the row's. A paired host's tab has no indexed row: it shows its own title,
 * with `listed` (the host's row for it) standing in until the tab reports the automatic one.
 */
export function tabDisplayParts(
	tab: SessionTab,
	tabs: readonly SessionTab[],
	indexedSession: Pick<SessionInfo, "title" | "firstMessage" | "autoTitle"> | undefined,
	untitled: string,
	rowOf?: TabRowOf,
): TitleParts {
	if (rowOf?.(tab)?.homeName) return tabChipParts(tab, tabs, rowOf);
	return indexedSession
		? sessionDisplayParts(
				{
					...indexedSession,
					autoTitle: tab.autoTitle === undefined ? indexedSession.autoTitle : (tab.autoTitle ?? undefined),
				},
				untitled,
			)
		: tabChipParts(tab, tabs, rowOf);
}

function usePaneTab<T>(select: (tab: SessionTab | undefined) => T): T {
	const tabId = useRuntimeTabId();
	return useTabsStore(state => select(state.tabs.find(tab => tab.id === (tabId ?? state.activeTabId))));
}

/**
 * Kind of the window's active tab ("agent" default). The single read point
 * for the chat tab's no-project chrome (title, placeholder, empty state) —
 * components never re-derive kind from session state, argv, or the file.
 */
export function useActiveTabKind(): SessionKind {
	return usePaneTab(tab => tab?.kind ?? "agent");
}

/** The calling pane's tab id while its turn waits for the internet connection (main continues it once it is back); null otherwise. */
export function useAwaitingConnection(): string | null {
	return usePaneTab(tab => (tab?.awaitingConnection === true ? tab.id : null));
}

/** The calling pane's tab id while a relaunch continues it and its turn has not started yet; null otherwise. */
export function useResuming(): string | null {
	return usePaneTab(tab => (tab?.resuming === true ? tab.id : null));
}

/** The calling pane's tab id and why its cut-off turn waits for the person's Continue; null when it does not. */
export function useCutOff(): { tabId: string; cutOff: IpcCutOff } | null {
	const tab = usePaneTab(tab => tab);
	return tab?.cutOff ? { tabId: tab.id, cutOff: tab.cutOff } : null;
}

/** The calling pane's tab id and its scheduled retry (main re-sends the failed turn at `at`); null when none is armed. */
export function useScheduledRetry(): (IpcScheduledRetry & { tabId: string }) | null {
	const tab = usePaneTab(tab => tab);
	return tab?.scheduledRetry ? { tabId: tab.id, ...tab.scheduledRetry } : null;
}

/** A closed tab whose saved session can be opened again (⌥⌘T). */
export interface ClosedTab {
	sessionPath: string;
	cwd: string;
	kind: SessionKind;
	/** The backend and resume handle it ran on: a non-OMP session reopens on its own conversation (or Antigravity journal). */
	backend?: IpcAgentBackendId;
	resumeHandle?: unknown;
	device?: string;
	title?: string;
}

/** Closed tabs remembered for reopening, oldest dropped first. */
const CLOSED_TAB_LIMIT = 20;

function withoutClosedSession(history: ClosedTab[], tab: Pick<SessionTab, "device" | "sessionPath">) {
	return history.filter(entry => entry.device !== tab.device || !sameSessionPath(entry.sessionPath, tab.sessionPath));
}

/** The empty start tab a window's last closed tab gives way to (`openTab` only reads it). */
export const START_TAB = { work: true, placeholder: true } as const;

/** What `openTab` opens; nothing: another tab in the focused one's folder. */
export interface OpenTabArgs {
	cwd?: string;
	sessionPath?: string;
	/** Bots UI only. Calls a separate host IPC with just this registry key and the requested path. */
	localBot?: string;
	botHome?: IpcSpawnTabPayload["botHome"];
	/** The session the open is expected to lead to when only main can say (`botHome`): shown until it does. */
	expects?: string;
	kind?: SessionKind;
	/** Full agent in the GUI-owned default Work workspace. */
	work?: boolean;
	worktree?: IpcTabWorktree;
	/** Paired host deviceId to run on; absent = this device. Without `cwd`,
	 * only a tab on the same device lends its folder. */
	device?: string;
	/** The empty start tab (`SessionTab.placeholder`): no session until its first message. */
	placeholder?: boolean;
	/** The session's folder is gone and disk care saved it: restore that worktree, then open the session there. */
	restoreSaved?: boolean;
	/** Reopen Closed Tab: the backend and resume handle the closed tab ran on (`ClosedTab`). */
	backend?: IpcAgentBackendId;
	resumeHandle?: unknown;
}

function startsProjectSession(args: OpenTabArgs | undefined): boolean {
	return args?.kind !== "chat" && !args?.work && !args?.sessionPath && !args?.botHome && args?.localBot === undefined;
}

export interface TabsStore {
	tabs: SessionTab[];
	activeTabId: string | null;
	/** Deprecated compatibility field for older test/setup call sites. Runtime state is no longer bundled. */
	bundles: Map<unknown, unknown>;
	split: SplitLayout | null;
	/**
	 * The pane of the split the person last worked in (`leafKey`): the focused tab's chat or one of its views. Only
	 * this window's; it never reaches main. `focusedPaneKey` reads it against the split on screen.
	 */
	paneFocus: string | null;
	/**
	 * Splits remembered but off screen: their sessions are shown alone or in
	 * another split right now. A session is in at most one. Picking one of
	 * their sessions (sidebar, ⌘-number, overview, ⌃⇥, picker) brings the split
	 * back as it was; closing a tab drops it from its split.
	 */
	rememberedSplits: SplitLayout[];
	/**
	 * Main's tab list has been applied (a `reconcileTabs` answered): until then the strip is last launch's ghosts, or
	 * nothing, so a folder only one of this window's tabs names is not known yet (the sidebar's fold pruning waits).
	 */
	listed: boolean;
	/** Boot reconciliation with the main-process pool: the window's initial
	 * sidecar arrives as tab 0 and must never be duplicated — entries merge by
	 * id, preserving local flags (unreadDone, pendingSessionPath). Entries the
	 * list doesn't name survive (a spawn reply raced it) unless `resync`: a web
	 * page catching up after it missed pushes (web/resync-page.ts) takes the
	 * host's list as the whole truth, since a restarted host gave its tabs new
	 * ids, and reads the subagent roster of every hidden tab that runs or still
	 * counts a live subagent again (its starts and ends went by unheard). */
	reconcileTabs: (options?: { resync?: boolean; snapshot?: TabListSnapshot }) => Promise<boolean>;
	/** Spawn a new background tab (same cwd unless given) and switch to it.
	 * Returns the tabId, or null when the tab cannot be opened. `kind` is immutable once
	 * the tab's sidecar is spawned ("agent" default; "chat" = a conversation
	 * outside any project, run in the GUI's default workspace).
	 * `worktree` binds the tab to a git worktree created by a prior
	 * worktree_create RPC (cwd must be the worktree path). */
	openTab: (args?: OpenTabArgs) => Promise<string | null>;
	/**
	 * Focus this tab (the pick rules live in `viewAfterPick`): a pane of the
	 * visible split just takes focus; a member of a remembered split restores
	 * that split; any other session leaves the split and shows alone.
	 */
	switchTab: (id: string) => Promise<void>;
	/** Drop a session beside the pane `targetKey` (a tab id is its chat pane; default: the pane in focus). */
	splitTab: (id: string, placement: SplitPlacement, targetKey?: string) => Promise<void>;
	/**
	 * Lay `tabId`'s `view` (default: the focused tab's) out as a pane beside `targetKey` (default: the pane in focus).
	 * A pane already showing it moves there; the window's one Files editor or Preview leaves its other pane. Moving
	 * the Files editor to another tab while it holds unsaved edits asks first.
	 */
	openPaneView: (view: PaneView, placement: SplitPlacement, tabId?: string, targetKey?: string) => Promise<void>;
	/** Move the pane `key` beside `targetKey` (a drag of its header): the same pane, never a new one. */
	movePane: (key: string, targetKey: string, placement: SplitPlacement) => Promise<void>;
	/**
	 * Focus the pane `key` (its tab takes the window's focus). A pane of a split remembered off screen brings that split
	 * back first ("Go to pane" on the side panel's pointer to it).
	 */
	focusPane: (key: string) => Promise<void>;
	/**
	 * The Files editor's pane, in a split remembered off screen, comes back to the side panel (a file opened from
	 * another session): the pane leaves that split, the file just opened stays. Its edits were discarded already.
	 */
	releaseFilesPane: () => Promise<void>;
	unsplit: (keepTabId?: string) => Promise<void>;
	/** Take the pane `key` out of the split (a tab id is its chat pane). */
	removePane: (key: string) => Promise<void>;
	/**
	 * Take panes out of the split on screen or a remembered one. The Files editor's unsaved edits ask first
	 * (`holdUntilDiscard`): nothing is taken until the person discards them. A session whose last pane goes leaves the
	 * split and keeps running in its tab.
	 */
	removePanes: (keys: readonly string[]) => Promise<void>;
	/** Close-scope commands on a pane (Orca's `useTabGroupCloseScopeCommands`): the other panes, or those before or after. */
	closePanes: (key: string, scope: CloseScope) => Promise<void>;
	setSplitRatio: (ratio: number, path?: readonly ("first" | "second")[]) => void;
	/** Close a tab (keeps ≥1). Closing the active tab activates its neighbor first. */
	closeTab: (
		id: string,
		expectedTurn?: AutoCloseTurn,
		options?: { rejectIfBusy?: boolean; notifyRefusal?: boolean },
	) => Promise<void>;
	/**
	 * The top strip's ×: take the tab off the strip and out of the view while its session keeps running (no stop, no
	 * close prompt). The window moves to another strip tab first; false when there is none to move to, or the view could
	 * not let it go (the Files editor's unsaved edits ask first). A later focus, split or open brings it back.
	 */
	hideTabFromStrip: (id: string) => Promise<boolean>;
	/**
	 * `sessionPath` is being deleted: `tabId`, the tab showing it, closes as `closeTab` closes it (the
	 * window's last tab gives way to the empty start tab first), and the closed-tab history forgets the
	 * session. False when the tab stayed (its unsaved Files edits ask first, or it became busy/compacting
	 * when `rejectIfBusy` is set), so nothing may be deleted.
	 */
	closeDeletedSession: (
		sessionPath: string,
		tabId: string | undefined,
		options?: { rejectIfBusy?: boolean; alreadyClosedOnHost?: boolean },
	) => Promise<boolean>;
	/**
	 * Prune the open/ghost/remembered tabs of exactly the chats a completed bot delete removed (core's confirmed
	 * `deleted` list, by tab id or session path; never by folder).
	 */
	pruneDeletedBotTabs: (bot: { id: string; device?: string; deleted: readonly BotDeletedSession[] }) => Promise<void>;
	/** Merge a TAB_STATUS push: upsert the entry, stamp unreadDone when a
	 * background run settles (running → ready while not active). */
	applyTabStatus: (payload: IpcTabStatusPayload) => void;
	/**
	 * Give a tab the done mark (`unreadDone`) as if it finished unseen: the session row's "Mark as unread" and a
	 * terminal's bell while it was off screen (`lib/terminal-bell.ts`). The next pick of the tab clears it.
	 */
	markUnread: (tabId: string) => void;
	/**
	 * Apply main's tab list for this window (GET_TABS, TAB_LIST_CHANGED): a tab another window now shows
	 * (or stopped showing) changes `viewerCount`, a tab a viewer window was attached to appears, and one its
	 * owner closed leaves. `closed`: this window's own tabs main closed because their session was deleted
	 * from elsewhere (another window, a paired device), or because another tab already shows it (`shown`);
	 * each goes as `closeDeletedSession` closes it. `shown`: the window switches to its tab that shows the
	 * session, or says on which device the session is open. Otherwise it never touches this window's own
	 * tabs' order or the view.
	 */
	applyTabList: (list: readonly IpcTabInfo[], closed?: readonly string[], shown?: IpcShownElsewhere) => Promise<void>;
	/**
	 * An agent's view request (`AGENT_CONTROL_VIEW`): focus the tab like a sidebar pick, split it beside the
	 * focused pane like the row menu, or close it (main already got the person's approval). Waits for the
	 * tab when main has only just spawned it; a tab that never shows up is ignored.
	 */
	applyAgentView: (event: AgentControlViewEvent) => Promise<void>;
	/** Saved sessions of closed tabs, most recent last (unsaved sessions have nothing to reopen). */
	closedTabs: ClosedTab[];
	/** Only this window's desktop strip. Independent of the session receiving input. */
	stripSelection: ReadonlySet<string>;
	/** Reopen the most recently closed tab's session where it ran. The entry stays when the
	 * reopen fails, so the user can retry. Returns the tab id, or null. */
	reopenClosedTab: () => Promise<string | null>;
	/** Insert tabs in their current order at a 0-based index after removing them; main keeps the order for ⌘1…⌘9 and the saved layout. */
	moveTab: (id: string | readonly string[], toIndex: number) => Promise<void>;
	reset: () => void;
}

function tabsAfterFocus(before: TabsStore, id: string, outgoingStreaming?: string | null): SessionTab[] {
	const tabs = before.tabs.map((tab): SessionTab => {
		if (tab.id === id) return { ...revealedTab(tab), unreadDone: false };
		return tab.id === outgoingStreaming ? { ...tab, status: "running" } : tab;
	});
	// A worker may have started before other tabs opened. Its first showing adds a chip at the right edge.
	// A running tab hidden with × already had a place and keeps it when the person returns.
	const index = before.tabs.findIndex(tab => tab.id === id);
	const target = before.tabs[index];
	if (
		target &&
		!target.stripHidden &&
		!isStripTab(target, before) &&
		tabs.slice(index + 1).some(tab => isStripTab(tab, before))
	) {
		tabs.push(...tabs.splice(index, 1));
		void saveTabOrder(tabs);
	}
	return tabs;
}

const restored = ghostTabs();

export const useTabsStore = create<TabsStore>()((set, get) => ({
	tabs: restored?.tabs ?? [],
	activeTabId: restored?.activeTabId ?? null,
	bundles: new Map(),
	split: null,
	paneFocus: null,
	rememberedSplits: [],
	listed: false,

	reconcileTabs: async options => {
		// Keep the first frame's slots across the await. A push with the same id replaces its ghost in place.
		const initial = get();
		const firstFrame = initial.listed ? [] : (restored?.tabs ?? initial.tabs.filter(tab => tab.ghost));
		const before = options?.resync
			? new Map(
					get().tabs.map(tab => {
						const runtime = sessionRuntime(tab.id);
						return [
							tab.id,
							{
								tab,
								runtime,
								eventVersion: sessionRuntimeStore<SessionStore>(tab.id, "session")?.getState().eventVersion,
								queue: runtime?.stores.get("queue")?.getState(),
								composer: runtime?.stores.get("composer")?.getState(),
								extensionUi: runtime?.stores.get("extensionUi")?.getState(),
							},
						] as const;
					}),
				)
			: null;
		// A tab whose status push lands while the list is asked is newer than its listing: main pushes every change of
		// a tab in order, so the answer, read before that push or after it, is never fresher than the pushes that follow.
		const snapshot = options?.snapshot ?? (await readTabList());
		if (!snapshot) {
			// Bridge down — the tab strip simply stays as it is and TAB_STATUS
			// pushes rebuild it.
			return false;
		}
		const { listed, pushesBefore } = snapshot;
		const listedById = before ? new Map(listed.map(info => [info.tabId, info])) : null;
		const cannotReconcile =
			before &&
			get().tabs.some(tab => {
				if (tab.opening) return false;
				const prior = before.get(tab.id);
				const runtime = sessionRuntime(tab.id);
				const composer = sessionRuntimeStore<ComposerStore>(tab.id, "composer")?.getState();
				const queue = sessionRuntimeStore<QueueStore>(tab.id, "queue")?.getState();
				const ui = sessionRuntimeStore<ExtensionUiStore>(tab.id, "extensionUi")?.getState();
				const info = listedById?.get(tab.id);
				const hasPending =
					(!info || tabSessionChanged(tab, info)) &&
					(Boolean(
						composer?.draft ||
							composer?.files.length ||
							composer?.pictureSlots.length ||
							composer?.sending ||
							composer?.restoredQueue.length ||
							composer?.editingQueued ||
							queue?.steering.length ||
							queue?.followUp.length,
					) ||
						ui?.pendingRequests.some(request => BLOCKING_UI_METHODS[request.method] === true));
				return (
					hasPending ||
					!prior ||
					prior.tab !== tab ||
					prior.runtime !== runtime ||
					prior.queue !== runtime?.stores.get("queue")?.getState() ||
					prior.composer !== runtime?.stores.get("composer")?.getState() ||
					prior.extensionUi !== runtime?.stores.get("extensionUi")?.getState()
				);
			});
		if (cannotReconcile) return false;
		const list = listed.filter(info => !isTabClosed(info.tabId));
		const pushedSince = new Set(
			list.filter(info => (lastStatusPush.get(info.tabId) ?? 0) > pushesBefore).map(info => info.tabId),
		);
		const resync = options?.resync === true;
		if (resync) {
			// Outside set(): dropping a runtime fires the focus listeners synchronously (see applyTabStatus).
			const keep = new Set(list.map(info => info.tabId));
			const gone = get().tabs.filter(tab => !keep.has(tab.id) && !tab.ghost);
			if (gone.length > 0) {
				set(state => ({ tabs: state.tabs.filter(tab => keep.has(tab.id) || tab.opening) }));
				for (const tab of gone) forgetTabRuntime(tab.id);
			}
		}
		// A paired web window starts with no tab (the host makes none for it, unlike a desktop window): without one the
		// page would show a header and a spinner forever. It gets the same empty start tab a desktop window opens
		// (no session until its first message), in the host's default workspace.
		if (webRuntime() && list.length === 0 && get().tabs.every(tab => tab.ghost && !tab.opening) && !openingStartTab) {
			openingStartTab = true;
			try {
				await unpicked(() => get().openTab(START_TAB));
			} finally {
				openingStartTab = false;
			}
			set({ listed: true });
			return true;
		}
		// A web page keeps its own done marks across reloads (lib/unread-marks.ts); the desktop's live in memory.
		const savedMarks = webRuntime() ? readUnreadMarks() : null;
		/** Tabs whose done mark came back from the page's storage: another window or page may have seen them since. */
		const restoredMarks = new Set<string>();
		// A session on its way in is no picture of the last run: its own open settles it.
		const ghosts = get().tabs.filter(tab => tab.ghost && !tab.opening);
		const runReadings: IpcTabInfo[] = [];
		const priorFailures = new Map<string, TabStatus>();
		set(state => {
			const leftovers = new Map(state.tabs.filter(tab => !tab.ghost || tab.opening).map(tab => [tab.id, tab]));
			// A reload can reuse a tab id. Reserve those matches before assigning blanks in list order,
			// including when a status push has already replaced a ghost with its live tab.
			const savedTabs = state.listed ? [] : firstFrame;
			const listedIds = new Set(list.map(info => info.tabId));
			const exact = new Map(savedTabs.filter(tab => listedIds.has(tab.id)).map(tab => [tab.id, tab]));
			const unclaimed = ghosts.filter(tab => !exact.has(tab.id));
			const adopted = new Map<string, string>();
			const desktop = !webRuntime();
			const merged: SessionTab[] = list.map(info => {
				let existing = leftovers.get(info.tabId);
				leftovers.delete(info.tabId);
				const newRuntime = existing === undefined;
				const ghost = exact.get(info.tabId) ?? takeGhost(unclaimed, info, existing);
				if (ghost) adopted.set(ghost.id, info.tabId);
				if (!existing) {
					existing = ghost;
				} else if (!state.listed && existing.stripVisible === false) {
					// A push alone is provisional. The first list restores ordinary tabs even when the
					// snapshot was stale or belonged to a different window in this slot.
					existing = {
						...existing,
						stripVisible: ghost?.stripVisible ?? (isAgentOpenedTab(info) ? false : undefined),
						stripHidden: ghost?.stripHidden,
					};
				}
				if (existing && pushedSince.has(info.tabId)) {
					return { ...existing, ...viewerFields(info) };
				}
				const sessionChanged = tabSessionChanged(existing, info);
				if (existing && failureOf(existing)) priorFailures.set(info.tabId, existing.status);
				if (sessionChanged) {
					replaceTabRuntime(info.tabId, info);
				}
				if (
					newRuntime ||
					sessionChanged ||
					(priorFailures.has(info.tabId) && !failureOf(info)) ||
					(resync &&
						before?.get(info.tabId)?.eventVersion ===
							sessionRuntimeStore<SessionStore>(info.tabId, "session")?.getState().eventVersion)
				)
					runReadings.push(info);
				ensureTabRuntime(info.tabId);
				const tab: SessionTab = {
					...projectSessionTab(info, existing, sessionChanged, false),
					...viewerFields(info),
					// Runtime discovery is not a request to show a tab. An explicit open or show follows separately.
					...(!existing && ((desktop && state.listed) || offStripIds.has(info.tabId))
						? { stripVisible: false }
						: {}),
				};
				const unread =
					savedMarks !== null &&
					existing === undefined &&
					!info.active &&
					!info.visible &&
					restoredUnread(savedMarks, info.tabId, info.status === "running");
				if (unread) restoredMarks.add(info.tabId);
				return unread ? { ...tab, unreadDone: true } : tab;
			});
			// Both the pushed and the listed paths carry first-frame input into the surviving runtime.
			for (const [ghostId, tabId] of adopted) {
				if (ghostId === tabId) continue;
				ensureTabRuntime(tabId);
				carryGhostComposer(ghostId, tabId);
			}
			// Only matched slots contribute to the initial order. Uncached tabs follow in core order.
			// Later lists refresh the tabs in place, including when a drag raced an older answer.
			const unlisted = [...leftovers.values()];
			const current = [...merged, ...(resync ? unlisted.filter(tab => tab.opening) : unlisted)];
			const tabs = inTabOrder(state.listed ? state.tabs : savedTabs, current, tab => tab.id, adopted);
			// A stale active id or split must not undo × or reveal a runtime found by a background refresh.
			const eligible = new Set(
				tabs.filter(tab => !tab.stripHidden && tab.stripVisible !== false).map(tab => tab.id),
			);
			// What the person picked since main wrote this list is not in it: the window's own selection and layout hold.
			const picked = state.tabs.find(tab => tab.id === state.activeTabId);
			const ahead =
				picked !== undefined &&
				eligible.has(picked.id) &&
				(picked.opening === true ||
					(!picked.ghost && snapshot.selection !== undefined && snapshot.selection !== viewVersion()));
			const mainActiveTabId = list.find(info => info.active && eligible.has(info.tabId))?.tabId;
			// A ghost's selection is the snapshot's, written after a quiet moment (a quit right after a pick leaves the
			// one before it): main's restored layout wins; it holds only when main names no active tab.
			const wantedActive =
				picked?.ghost && !ahead && mainActiveTabId
					? mainActiveTabId
					: (state.activeTabId && adopted.get(state.activeTabId)) || state.activeTabId;
			let activeTabId =
				wantedActive && eligible.has(wantedActive)
					? wantedActive
					: (mainActiveTabId ??
						tabs.find(tab => eligible.has(tab.id) && (tab.stripVisible || !isAgentOpenedTab(tab)))?.id ??
						null);
			const mainVisible = list.filter(info => info.visible).map(info => info.tabId);
			// Main's split can still name a tab it is closing; only one whose panes are all known holds.
			const restoredSplit = ahead
				? null
				: (list.find(info => info.split && splitTabIds(info.split).every(id => eligible.has(id)))?.split ?? null);
			const split =
				restoredSplit ??
				(state.split &&
				// Two panes of one tab are visible to main as the tab alone too: without a split of its own it has neither.
				(ahead || list.some(info => info.split)) &&
				splitTabIds(state.split).every(id => eligible.has(id) && (ahead || mainVisible.includes(id)))
					? state.split
					: null);
			if (split) {
				const panes = splitTabIds(split);
				if (!activeTabId || !panes.includes(activeTabId)) {
					activeTabId = mainActiveTabId && panes.includes(mainActiveTabId) ? mainActiveTabId : (panes[0] ?? null);
				}
			}
			// A start tab may have been pruned while every surviving tab was hidden. Keep one usable
			// desktop tab, preferring the core's selection even if the snapshot hid that session.
			if (!activeTabId && desktop && list.length)
				activeTabId = list.find(info => info.active)?.tabId ?? list[0]!.tabId;
			// Main's remembered splits win; without any, what this window already
			// remembers stays (a failed route converges here), minus closed tabs.
			const claimed = new Set(visibleTabIds({ activeTabId, split }));
			const tabsWithVisibility = tabs.map(tab => {
				if (tab.id === activeTabId && !eligible.has(tab.id)) return revealedTab(tab);
				if (tab.stripHidden || tab.stripVisible !== undefined) return tab;
				// Pin the restored membership before later pushes can add or omit opener metadata.
				return { ...tab, stripVisible: claimed.has(tab.id) || !isAgentOpenedTab(tab) };
			});
			const fromMain = list.flatMap(info => (info.rememberedSplit ? [info.rememberedSplit] : []));
			const rememberedSplits = readRememberedSplits(
				fromMain.length > 0 && !ahead ? fromMain : state.rememberedSplits,
				id => (eligible.has(id) ? id : null),
				claimed,
			);
			mainRemembersSplits = fromMain.length > 0;
			return { tabs: tabsWithVisibility, activeTabId, split, rememberedSplits, listed: true };
		});
		// A ghost is gone by now, adopted or not: its runtime (the seeded transcript) goes with it.
		for (const ghost of ghosts) if (!get().tabs.some(tab => tab.id === ghost.id)) forgetTabRuntime(ghost.id);
		// A mark the person read elsewhere since (a desktop window, another page) does not come back with the page.
		if (restoredMarks.size > 0)
			void window.omp?.tabs
				?.seenSinceRun?.()
				.then(seen => {
					const read = new Set(seen.filter(id => restoredMarks.has(id)));
					if (read.size === 0) return;
					set(state => ({
						tabs: state.tabs.map(tab => (read.has(tab.id) ? { ...tab, unreadDone: false } : tab)),
					}));
				})
				.catch(() => undefined);
		// A new runtime missed its first status. On reconnect existing runtimes may have missed the turn's end too.
		for (const info of runReadings) {
			const session = sessionRuntimeStore<SessionStore>(info.tabId, "session");
			if (session) applyTabRun(session, info);
		}
		// Every tab's banner reason comes with the list too: a failure can come before any subscription exists (omp
		// missing or too old at launch), or while the tab was not shown.
		for (const info of list) {
			const session = sessionRuntimeStore<SessionStore>(info.tabId, "session");
			if (session && !pushedSince.has(info.tabId)) applyTabFailure(session, info, priorFailures.get(info.tabId));
		}
		for (const tab of get().tabs) watchTabAwaitingInput(tab.id);
		const activeTabId = get().activeTabId;
		setFocusedSessionRuntime(activeTabId);
		if (activeTabId && !get().tabs.some(tab => tab.id === activeTabId && tab.opening)) {
			// A switch that begins while this route is in flight (⌘T during the boot reconcile, or a tab list push that
			// raced openTab) owns the route state from then on: reconciling it here with this older pick made the
			// switch's settle see another selection and leave every shortcut refused for good.
			const version = switchVersion;
			try {
				const routed = await routeTabView(activeTabId, visibleTabIds(get()), get().split);
				if (version === switchVersion) reconcileTabRoute(activeTabId, routed);
				return routed;
			} catch {
				if (version === switchVersion) reconcileTabRoute(activeTabId, false);
				return false;
			}
		}
		return true;
	},

	openTab: args => {
		countPick();
		const device = args?.device;
		const sessionPath = args?.sessionPath ?? args?.expects;
		// A session this window already shows gets its tab back, never a second one beside it (one chip per session).
		if (args && sessionPath && !args.restoreSaved) {
			const state = get();
			const shownTab =
				openSessionTab(stripTabsOf(state), sessionPath, device) ?? openSessionTab(state.tabs, sessionPath, device);
			// Main alone tells a bot's tab from another view of its chat, but the pick that is still opening is the same pick.
			const joins = shownTab?.opening ? openings.get(shownTab.id)?.done : undefined;
			if (shownTab && (joins || (args.sessionPath && args.localBot === undefined && !args.botHome)))
				return openingTab(
					(async () => {
						if (shownTab.id === get().activeTabId) useUiStore.getState().closeDestination();
						await get().switchTab(shownTab.id);
						return joins ?? shownTab.id;
					})(),
				);
		}
		// The focused tab's folder only means something on its own device.
		const activeTab = get().tabs.find(tab => tab.id === get().activeTabId);
		const inheritCwd = activeTab?.device === device;
		const runtimeCwd = sessionRuntimeStore<SessionStore>(get().activeTabId, "session")?.getState().cwd;
		// A `worktree.onStart` worktree belongs to its tab's session: a new tab
		// starts from the checkout it was forked from (and gets its own worktree).
		const lifecycleSource = activeTab?.worktree?.lifecycle ? activeTab.worktree.baseCwd : undefined;
		let cwd =
			args?.cwd ??
			(inheritCwd ? lifecycleSource || runtimeCwd || activeTab?.cwd || useSessionStore.getState().cwd : "");
		if (startsProjectSession(args)) {
			const options = sessionPathOptionsForDevice(device);
			const botTab =
				inheritCwd && activeTab?.botChatId && (!args?.cwd || sameSessionPath(cwd, activeTab.cwd, options));
			if (botTab || botOfFolder(useBotsStore.getState().state.bots, cwd, device, options)) {
				if (args?.cwd) {
					toast({ variant: "warning", message: translate("bots.homeOnly") });
					return Promise.resolve(null);
				}
				// Omitting cwd alone lets the host inherit the bot folder again. New Tab opens in Work.
				args = { ...args, work: true };
				cwd = "";
			}
		}
		// A stored session shows in the frame of the pick, with the rows its journal has. Main answers later: up to
		// seconds on a busy computer or a slow link, with nothing on screen until then (#1009).
		const id = sessionPath && !args?.restoreSaved ? newTabId() : undefined;
		const key = sessionPath && tabSessionKeys({ sessionPath, device })[0];
		const opening: Opening = {
			from: get().activeTabId,
			cancelled: false,
			key,
			...(turningItself ? { after: picks } : {}),
		};
		// Closed and picked again before main answered: the first answer closes what it made, so main is asked after it.
		const calledOff = [...openings.values()].findLast(other => other.cancelled && key && other.key === key)?.done;
		if (args && id && sessionPath) {
			// Its last rows are read beside the open: the tab paints them while its agent starts (session-hydration.ts).
			if (args.localBot === undefined && !args.botHome) void storedTail(sessionPath, device);
			openings.set(id, opening);
			ensureTabRuntime(id);
			const tab: SessionTab = {
				id,
				cwd: args.cwd ?? "",
				status: "starting",
				kind: args.kind ?? "agent",
				worktree: args.worktree,
				device,
				unreadDone: false,
				sessionPath,
				pendingSessionPath: args.localBot === undefined ? args.sessionPath : undefined,
				stripVisible: true,
				ghost: true,
				opening: true,
				...(args.sessionPath && isNonFileSessionKey(sessionPath) ? { openedAs: sessionPath } : {}),
			};
			giveUnopenedDraft(tab);
			showUnrouted(tab);
		}
		const done = (async () => {
			try {
				if (calledOff) await calledOff.catch(() => null);
				return opening.cancelled ? null : await openInMain(args, cwd, id, opening);
			} finally {
				// Whatever ended it, no picture stays behind.
				if (id) {
					await abandonOpening(id);
					openings.delete(id);
				}
			}
		})();
		opening.done = done;
		// Commands given until it settles belong to the tab it opens (lib/tab-routing.ts `waitForActiveTab`).
		return openingTab(done);
	},

	switchTab: async id => {
		countPick();
		const before = get();
		if (id === before.activeTabId && (acceptsActiveTabEvents() || pendingPick?.id === id)) {
			const current = before.tabs.find(tab => tab.id === id);
			if (current && (current.stripHidden || !current.stripVisible)) {
				set(state => ({
					tabs: state.tabs.map(tab => (tab.id === id ? revealedTab(tab) : tab)),
				}));
			}
			if (current?.pendingSessionPath && current.status === "ready" && !current.ghost && !isTabClosed(id))
				await attachVisibleTab(id);
			return;
		}
		const target = before.tabs.find(tab => tab.id === id);
		// Main routes a session on its way in once it has it: until then only this window turns to it.
		if (target?.opening && id !== before.activeTabId) return showUnrouted(target);
		// A ghost is only a picture of last time's tab: main does not know it yet.
		if (!target || target.ghost) return;
		ensureTabRuntime(id);
		// Show the tab's retained runtime immediately. A run outside the visible panes may have
		// advanced without events, so start its fresh read only after this one route attaches.
		const refresh =
			!visibleTabIds(before).includes(id) &&
			(target.status === "running" ||
				sessionRuntimeStore<SessionStore>(id, "session")?.getState().isStreaming === true);
		const outgoingStreaming = useSessionStore.getState().isStreaming;
		const pick = { id };
		pendingPick = pick;
		try {
			await focusTab(
				before.activeTabId,
				id,
				viewAfterPick({ split: before.split, remembered: before.rememberedSplits }, id),
				tabsAfterFocus(before, id, outgoingStreaming ? before.activeTabId : null),
				refresh,
			);
		} finally {
			if (pendingPick === pick) pendingPick = null;
		}
	},

	splitTab: async (id, placement, targetKey) => {
		countPick();
		const state = get();
		const activeTabId = state.activeTabId;
		// The row menu's Split right/below and an agent's split go beside the pane in focus.
		const target = targetKey ?? focusedPaneKey(state);
		if (!activeTabId || !target || id === target || !state.tabs.some(tab => tab.id === id)) return;
		// Main cannot lay out a tab it is still opening.
		if (state.tabs.some(tab => tab.opening && (tab.id === id || tab.id === activeTabId))) return;
		if (state.split && splitTabIds(state.split).includes(id)) return;
		if (state.split ? !findSplitLeaf(state.split, target) : target !== activeTabId) return;
		ensureTabRuntime(id);
		// No cap on a desktop window (the room decides how many panes it draws); a landscape tablet's two, and a
		// record's bound, replace the pane under the drop instead.
		const full = state.split ? splitLeaves(state.split).length >= Math.min(maxSplitPanes(), MAX_SPLIT_LEAVES) : false;
		const split = state.split
			? asSplitLayout(
					mapSplitLeaves(state.split, leaf =>
						leafKey(leaf) !== target ? leaf : full ? { tabId: id } : splitForPlacement(leaf, id, placement),
					),
				)!
			: splitForPlacement(target, id, placement);
		// The dropped session joins this split, so it leaves the one it was remembered in (its Files pane's unsaved edits
		// ask first).
		const remembered = forgetSplitTab(state.rememberedSplits, id);
		if (dropsDirtyFiles(state, { split, rememberedSplits: remembered })) {
			useUiStore.getState().holdUntilDiscard(() => get().splitTab(id, placement, targetKey));
			return;
		}
		set({ paneFocus: id });
		await focusTab(activeTabId, id, { split, remembered }, tabsAfterFocus(state, id));
	},

	openPaneView: async (view, placement, tabId, targetKey) => {
		const state = get();
		const owner = tabId ?? state.activeTabId;
		if (!owner || !state.activeTabId || !state.tabs.some(tab => tab.id === owner && !tab.ghost)) return;
		const leaf: SplitLeaf = { tabId: owner, view };
		const key = leafKey(leaf);
		const target = targetKey ?? focusedPaneKey(state) ?? state.activeTabId;
		if (target === key) return;
		// The Files editor's draft lives in its pane: handing that pane to another tab would drop unsaved edits.
		const ui = useUiStore.getState();
		const files = view === "files" ? paneViewLeaf(state, "files") : undefined;
		if (view === "files" && ui.fileEditDirty && files?.tabId !== owner) {
			// The editor (in the side panel, or another tab's pane) would be drawn anew: its edits ask first.
			ui.holdUntilDiscard(() => get().openPaneView(view, placement, tabId, targetKey));
			return;
		}
		if (view === "files" && !files && owner !== state.activeTabId) useUiStore.setState(CLOSED_FILE_VIEW);
		const single = WINDOW_SINGLE_VIEWS.has(view);
		// One Files editor and one Preview per window: a remembered split gives its pane up.
		const remembered = single
			? state.rememberedSplits.flatMap(split => {
					const rest = asSplitLayout(
						mapSplitLeaves(split, candidate => (candidate.view === view ? null : candidate)),
					);
					return rest ? [rest] : [];
				})
			: state.rememberedSplits;
		let split: SplitLayout;
		if (state.split) {
			if (!findSplitLeaf(state.split, target)) return;
			if (splitLeaves(state.split).length >= MAX_SPLIT_LEAVES && !findSplitLeaf(state.split, key)) return;
			const placed = placeSplitLeaf(state.split, target, leaf, placement);
			const shaped = asSplitLayout(placed);
			if (!shaped || placed === state.split) return;
			split = shaped;
		} else {
			if (target !== state.activeTabId) return;
			split = splitForPlacement(target, leaf, placement);
		}
		// The view's owner joins this split, so it leaves the one it was remembered in.
		const next = { split, remembered: forgetSplitTab(remembered, owner) };
		if (dropsDirtyFiles(state, { split, rememberedSplits: next.remembered })) {
			ui.holdUntilDiscard(() => get().openPaneView(view, placement, tabId, targetKey));
			return;
		}
		set({ paneFocus: key });
		if (owner !== state.activeTabId) {
			ensureTabRuntime(owner);
			await focusTab(state.activeTabId, owner, next, tabsAfterFocus(state, owner));
			return;
		}
		layoutVersion += 1;
		set({ split, rememberedSplits: next.remembered });
		await routePanes(owner, splitTabIds(split), split);
	},

	movePane: async (key, targetKey, placement) => {
		const state = get();
		if (!state.split || key === targetKey) return;
		const leaf = findSplitLeaf(state.split, key);
		if (!leaf) return;
		const split = asSplitLayout(placeSplitLeaf(state.split, targetKey, leaf, placement));
		if (!split || split === state.split) return;
		layoutVersion += 1;
		set({ split, paneFocus: key });
		if (leaf.tabId !== state.activeTabId) {
			await get().switchTab(leaf.tabId);
			return;
		}
		await routePanes(leaf.tabId, splitTabIds(split), split);
	},

	focusPane: async key => {
		const state = get();
		const leaf = state.split ? findSplitLeaf(state.split, key) : undefined;
		if (leaf) {
			set({ paneFocus: key });
			if (leaf.tabId !== state.activeTabId) await get().switchTab(leaf.tabId);
			return;
		}
		const home = state.rememberedSplits.find(split => findSplitLeaf(split, key));
		const kept = home && findSplitLeaf(home, key);
		if (!home || !kept) return;
		set({ paneFocus: key });
		// A pick of the pane's tab brings its remembered split back (`viewAfterPick`); the focused tab's own one comes
		// back the same way, the split on screen remembered in its place.
		if (kept.tabId !== state.activeTabId) {
			await get().switchTab(kept.tabId);
			return;
		}
		const rest = state.rememberedSplits.filter(split => split !== home);
		await focusTab(
			state.activeTabId,
			kept.tabId,
			{ split: home, remembered: state.split ? rememberSplit(rest, state.split) : rest },
			state.tabs,
		);
	},

	releaseFilesPane: async () => {
		const state = get();
		const files = paneViewLeaf({ split: null, rememberedSplits: state.rememberedSplits }, "files");
		if (!files || !state.activeTabId) return;
		layoutVersion += 1;
		set({ rememberedSplits: withoutRememberedLeaves(state.rememberedSplits, new Set([leafKey(files)])) });
		await routePanes(state.activeTabId, visibleTabIds(state), state.split);
	},

	removePane: key => get().removePanes([key]),

	removePanes: async keys => {
		const state = get();
		const fallback = state.activeTabId;
		if (!fallback) return;
		// Panes of a split remembered off screen (the side panel's "Show in side panel" on a pane it points to).
		const offScreen = new Set(keys.filter(key => state.rememberedSplits.some(split => findSplitLeaf(split, key))));
		const rememberedSplits =
			offScreen.size > 0 ? withoutRememberedLeaves(state.rememberedSplits, offScreen) : state.rememberedSplits;
		const taken = new Set(keys.filter(key => state.split && findSplitLeaf(state.split, key)));
		if (taken.size === 0 && offScreen.size === 0) return;
		// Every pane on screen closed: the focused tab is shown alone.
		const { remaining, removed } =
			state.split && taken.size > 0
				? panesAfterRemoval(state.split, taken)
				: { remaining: state.split, removed: [] };
		const shown: SplitNode = remaining ?? { tabId: fallback };
		const split = asSplitLayout(shown);
		if (dropsDirtyFiles(state, { split, rememberedSplits })) {
			useUiStore.getState().holdUntilDiscard(() => get().removePanes(keys));
			return;
		}
		const ids = split ? splitTabIds(split) : [(shown as SplitLeaf).tabId];
		const focused = ids.includes(fallback) ? fallback : ids[0]!;
		const files = [
			...removed,
			...state.rememberedSplits.flatMap(splitLeaves).filter(leaf => offScreen.has(leafKey(leaf))),
		].find(leaf => leaf.view === "files");
		// The Files editor goes back to the side panel, where it shows the focused tab's files.
		if (files && files.tabId !== focused && !paneViewLeaf({ split, rememberedSplits }, "files"))
			useUiStore.setState(CLOSED_FILE_VIEW);
		// A list asked before this still holds the panes that go: it brings none of them back.
		layoutVersion += 1;
		set({
			split,
			rememberedSplits,
			paneFocus: split && state.paneFocus && findSplitLeaf(split, state.paneFocus) ? state.paneFocus : null,
		});
		if (focused !== state.activeTabId) {
			await get().switchTab(focused);
			return;
		}
		try {
			const routed = await routeTabView(focused, ids, split);
			if (!routed) throw new Error(`Tab ${focused} is no longer available`);
		} catch (error) {
			// The window already shows the smaller split; take main's view back so
			// the pane's tab is not left in no pane.
			toastError({ title: translate("tabs.switchFailed"), error });
			await get().reconcileTabs();
		}
	},

	closePanes: async (key, scope) => {
		const { split } = get();
		if (!split) return;
		const keys = closeScopeKeys(splitLeaves(split).map(leafKey), key, scope);
		if (keys.length > 0) await get().removePanes(keys);
	},

	markUnread: tabId => {
		if (!get().tabs.some(tab => tab.id === tabId && !tab.unreadDone)) return;
		set(state => ({ tabs: state.tabs.map(tab => (tab.id === tabId ? { ...tab, unreadDone: true } : tab)) }));
	},

	unsplit: async keepTabId => {
		const state = get();
		const tabId = keepTabId && state.tabs.some(tab => tab.id === keepTabId) ? keepTabId : state.activeTabId;
		if (!tabId) return;
		const ui = useUiStore.getState();
		const files = state.split ? splitLeaves(state.split).find(leaf => leaf.view === "files") : undefined;
		if (files && ui.fileEditDirty) {
			// Exit split view drops the Files pane with the rest: its unsaved edits ask first.
			ui.holdUntilDiscard(() => get().unsplit(keepTabId));
			return;
		}
		if (
			files &&
			files.tabId !== tabId &&
			!paneViewLeaf({ split: null, rememberedSplits: state.rememberedSplits }, "files")
		)
			useUiStore.setState(CLOSED_FILE_VIEW);
		const version = ++switchVersion;
		if (state.activeTabId !== tabId) beginTabRoute(state.activeTabId, tabId);
		set({ split: null, paneFocus: null, activeTabId: tabId });
		setFocusedSessionRuntime(tabId);
		try {
			const routed = await routeTabView(tabId, [tabId]);
			if (!routed) throw new Error(`Tab ${tabId} is no longer available`);
			if (version !== switchVersion) return;
			if (state.activeTabId !== tabId) settleTabRoute(tabId);
		} catch (error) {
			if (version !== switchVersion) return;
			toastError({ title: translate("tabs.switchFailed"), error });
			await get().reconcileTabs();
		}
	},

	setSplitRatio: (ratio, path = []) => {
		const state = get();
		if (!state.split || !state.activeTabId) return;
		const split = updateSplitRatio(state.split, path, ratio);
		layoutVersion += 1;
		set({ split });
		// Debounce: keyboard stepping fires per keystroke and each routed view
		// change lands in main's layout persistence. Main only needs the settled
		// geometry, so flush the latest ratio after a short quiet window.
		if (ratioFlushTimer) clearTimeout(ratioFlushTimer);
		ratioFlushTimer = setTimeout(() => {
			ratioFlushTimer = null;
			const current = get();
			if (!current.split || !current.activeTabId) return;
			// A failed read of main's view (the window closing) leaves it to the next reconcile.
			void routePanes(current.activeTabId, splitTabIds(current.split), current.split).catch(() => undefined);
		}, 250);
	},

	closeTab: async (id, expectedTurn, options) => {
		const state = get();
		const opening = state.tabs.some(tab => tab.id === id && tab.opening) ? openings.get(id) : undefined;
		if (opening) {
			opening.cancelled = true;
			noteTabClosed(id, true);
			return abandonOpening(id);
		}
		const refusal = closeRefusal(state, id);
		// Unsaved Files edits belong to this tab: closing it would drop them, so the editor's discard confirm asks first
		// and the side panel closes the tab once the user agrees. Ensure the Files editor is visible so the dialog shows.
		if (refusal === "unsaved-edits") {
			const ui = useUiStore.getState();
			ui.holdTabClose(id);
			if (ui.filesPaneTabId === null && (!ui.panelVisible || ui.panelTab !== "files")) {
				useUiStore.setState({ panelVisible: true, panelTab: "files" });
			}
			return;
		}
		if (refusal === "not-here") {
			const target = state.tabs.find(entry => entry.id === id);
			if (target?.ghost && state.tabs.length > 1) {
				set(current => ({
					tabs: current.tabs.filter(entry => entry.id !== id),
					rememberedSplits: forgetSplitTab(current.rememberedSplits, id),
				}));
				forgetTabRuntime(id);
				await get().reconcileTabs({ resync: true });
				return;
			}
			if (options?.notifyRefusal) {
				await get().reconcileTabs();
				const refreshed = get();
				if (refreshed.tabs.some(entry => entry.id === id) && closeRefusal(refreshed, id) === null) {
					await get().closeTab(id, expectedTurn, { ...options, notifyRefusal: false });
					return;
				}
				if (refreshed.tabs.some(entry => entry.id === id)) {
					toast({ variant: "info", message: translate("tabs.cannotClose") });
				}
			}
			return;
		}
		if (refusal === "last-tab") {
			if (options?.notifyRefusal) {
				toast({ variant: "info", message: translate("tabs.cannotCloseLastTab") });
			}
			return;
		}
		const rejectIfBusy = options?.rejectIfBusy === true;
		const leaveView = () => leaveTabView(get, id);
		const closed = state.tabs.find(tab => tab.id === id);
		let keptSlot = false;
		const forget = () => {
			set(current => {
				const target = current.tabs.find(tab => tab.id === id) ?? closed;
				const tabs = current.tabs.filter(tab => tab.id !== id);
				// When cleanup releases the first of two copies, its chip was already showing the keeper here.
				if (target && isStripTab(target, current) && tabSessionKeys(target).length) {
					const keeper = duplicateSessionTabs(current).find(entry => entry.tab === target)?.keeper;
					const index = current.tabs.indexOf(target);
					if (keeper && isStripTab(keeper, current) && index >= 0 && tabs.indexOf(keeper) > index) {
						tabs.splice(tabs.indexOf(keeper), 1);
						tabs.splice(index, 0, keeper);
						keptSlot = true;
					}
				}
				const closedTabs = target?.sessionPath
					? [
							...withoutClosedSession(current.closedTabs, target),
							{
								sessionPath: target.sessionPath,
								cwd: target.cwd,
								kind: target.kind,
								backend: target.backend,
								resumeHandle: target.resumeHandle,
								...(target.device === undefined ? {} : { device: target.device }),
								...(target.title ? { title: target.title } : {}),
							},
						].slice(-CLOSED_TAB_LIMIT)
					: current.closedTabs;
				return {
					tabs,
					rememberedSplits: forgetSplitTab(current.rememberedSplits, id),
					closedTabs,
				};
			});
			noteTabClosed(id, true);
		};
		if (!rejectIfBusy) {
			const held = useUiStore.getState().pendingFileSwitch;
			const leaving = leaveView();
			if (leaving && (await leaving) === false) return;
			// Leaving the view waited on the Files editor's unsaved edits (they went unsaved meanwhile): the tab stays,
			// and "Discard" closes it.
			const holding = useUiStore.getState().pendingFileSwitch;
			if (holding !== null && holding !== held) {
				useUiStore.getState().holdTabClose(id);
				return;
			}
			if (expectedTurn === undefined) forget();
		}
		let failure: unknown = null;
		let refused = false;
		try {
			const released = rejectIfBusy
				? await window.omp.tabs.close(id, expectedTurn, { rejectIfBusy: true })
				: expectedTurn !== undefined
					? await window.omp.tabs.close(id, expectedTurn)
					: await window.omp.tabs.close(id);
			if (!released) {
				if (rejectIfBusy || expectedTurn !== undefined) refused = true;
				else failure = new Error(`Tab ${id} was not released`);
			}
		} catch (error) {
			failure = error;
		}
		if (refused || failure !== null) {
			if (expectedTurn !== undefined && !rejectIfBusy && failure === null) return;
			const undo =
				!rejectIfBusy && expectedTurn === undefined && closed
					? { tab: closed, index: state.tabs.indexOf(closed) }
					: undefined;
			if (!(await confirmTabGone(id, undo))) {
				if (failure !== null) toastError({ title: translate("tabs.closeFailed"), error: failure });
				return;
			}
			noteTabClosed(id);
		}
		if (rejectIfBusy) {
			const leaving = leaveView();
			if (leaving) await leaving;
		}
		if (rejectIfBusy || expectedTurn !== undefined) forget();
		if (closed && duplicateSessionTabs(state).some(({ keeper }) => keeper === closed))
			set(current => dismissSessionCopies(current, closed));
		forgetTabRuntime(id);
		if (keptSlot) await saveTabOrder(get().tabs);
		// A failed removePane left main's split in view; its next list no longer names this tab.
		const { split } = get();
		if (split && splitTabIds(split).includes(id)) await get().reconcileTabs();
	},

	hideTabFromStrip: async id => {
		const state = get();
		const tab = state.tabs.find(entry => entry.id === id);
		if (tab?.opening) {
			await get().closeTab(id);
			return true;
		}
		if (!tab || tab.ghost) return false;
		if (!stripTabsOf(state).some(entry => entry.id !== id && !entry.ghost)) return false;
		// A split pane leaves the split first; the window then moves off it if it still has the focus.
		for (let step = 0; step < 2; step++) {
			const leaving = leaveTabView(get, id);
			if (!leaving) break;
			await leaving;
		}
		const now = get();
		if (now.activeTabId === id || (now.split && splitTabIds(now.split).includes(id))) return false;
		if (!now.tabs.some(entry => entry.id === id)) return true;
		set(current => dismissSessionCopies(current, tab));
		return true;
	},

	closeDeletedSession: async (sessionPath, tabId, options) => {
		const tab = tabId ? get().tabs.find(entry => entry.id === tabId) : undefined;
		const rejectIfBusy = options?.rejectIfBusy ?? true;
		const alreadyClosedOnHost = options?.alreadyClosedOnHost === true;
		const dropTab = (id: string) => {
			set(now => ({
				tabs: now.tabs.filter(entry => entry.id !== id),
				rememberedSplits: forgetSplitTab(now.rememberedSplits, id),
			}));
			forgetTabRuntime(id);
		};
		if (tab) {
			if (rejectIfBusy && (tab.status === "running" || tab.compacting === true)) return false;
			if (tab.opening) {
				await get().closeTab(tab.id);
			} else if (tab.ghost) {
				if (rejectIfBusy) return false;
				noteTabClosed(tab.id);
				dropTab(tab.id);
				if (get().tabs.length === 0) await unpicked(() => get().openTab(START_TAB)).catch(() => null);
			} else if (tabOwnsUnsavedEdits(tab.id)) {
				useUiStore.getState().holdTabClose(tab.id);
				return false;
			} else if (alreadyClosedOnHost) {
				noteTabClosed(tab.id);
				if (
					liveTabCount(get().tabs) <= 1 &&
					!showsOpening(get()) &&
					(await unpicked(() => get().openTab(START_TAB))) === null
				) {
					closedTabIds.delete(tab.id);
					return false;
				}
				await leaveTabView(get, tab.id);
				dropTab(tab.id);
			} else if (rejectIfBusy && liveTabCount(get().tabs) <= 1) {
				// Last-tab delete with busy guard: confirm host release BEFORE inserting the empty start placeholder.
				let released = false;
				let failure: unknown = null;
				try {
					released = await window.omp.tabs.close(tab.id, undefined, { rejectIfBusy: true });
				} catch (error) {
					failure = error;
				}
				if (!released && !(await confirmTabGone(tab.id))) {
					if (failure !== null) toastError({ title: translate("tabs.closeFailed"), error: failure });
					return false;
				}
				noteTabClosed(tab.id, true);
				dropTab(tab.id);
				let spawnError: unknown = null;
				const openReplacement = () =>
					unpicked(() => get().openTab(START_TAB)).catch((error: unknown) => {
						spawnError ??= error;
						return null;
					});
				if (!showsOpening(get()) && (await openReplacement()) === null) {
					await get().reconcileTabs();
					if (get().tabs.length === 0 && (await openReplacement()) === null && get().tabs.length === 0) {
						toastError({
							title: translate("tabs.newFailed"),
							error: spawnError ?? new Error("Failed to open replacement tab"),
						});
						return false;
					}
				}
			} else {
				noteTabClosed(tab.id);
				if (liveTabCount(get().tabs) <= 1 && (await get().openTab(START_TAB)) === null) {
					closedTabIds.delete(tab.id);
					return false;
				}
				await get().closeTab(tab.id, undefined, rejectIfBusy ? { rejectIfBusy: true } : undefined);
				if (get().tabs.some(entry => entry.id === tab.id)) {
					closedTabIds.delete(tab.id);
					return false;
				}
			}
		}
		// The same path on another computer is another session (without a tab, the path's on any).
		set(current => ({
			closedTabs: current.closedTabs.filter(
				entry => entry.sessionPath !== sessionPath || (tab && entry.device !== tab.device),
			),
		}));
		return true;
	},

	pruneDeletedBotTabs: async bot => {
		const { pruneDeletedBotTabs: prune } = await import("./bot-tab-prune");
		await prune(get, set, bot);
	},

	closedTabs: [],
	stripSelection: new Set(),

	reopenClosedTab: async () => {
		const entry = get().closedTabs.at(-1);
		if (!entry) {
			toast({ variant: "info", message: translate("tabs.reopenNone") });
			return null;
		}
		// Its session, kind, device, backend and resume handle, as it ran.
		const tabId = await get().openTab({ ...entry, cwd: entry.cwd || undefined });
		if (tabId === null) return null;
		set(current => ({ closedTabs: withoutClosedSession(current.closedTabs, entry) }));
		return tabId;
	},

	moveTab: async (id, toIndex) => {
		const previous = get().tabs;
		const ids = new Set(typeof id === "string" ? [id] : id);
		const moved = previous.filter(tab => ids.has(tab.id));
		if (!moved.length || moved.length !== ids.size) return;
		const tabs = previous.filter(tab => !ids.has(tab.id));
		tabs.splice(Math.max(0, toIndex), 0, ...moved);
		if (tabs.every((tab, i) => tab === previous[i])) return;
		set({ tabs });
		await saveTabOrder(tabs);
	},

	applyTabStatus: payload => {
		if (isTabClosed(payload.tabId)) return;
		statusPushes += 1;
		lastStatusPush.set(payload.tabId, statusPushes);
		const state = get();
		const active = state.activeTabId === payload.tabId;
		const previous = state.tabs.find(tab => tab.id === payload.tabId);
		if (payload.status === "starting" || payload.status === "restarting") {
			ensureTabRuntime(payload.tabId).recovering = true;
			supersedeTabHydration(payload.tabId);
		}
		const sessionChanged = tabSessionChanged(previous, payload);
		// Rebuild the runtime OUTSIDE the set() updater (deleteSessionRuntime
		// synchronously fires focus listeners), and immediately re-point focus at
		// the fresh runtime — otherwise static store access falls through to the
		// module-level default stores until the next switch/reconcile.
		if (sessionChanged) {
			replaceTabRuntime(payload.tabId, payload);
			if (active) setFocusedSessionRuntime(payload.tabId);
		}
		// A background tab's run settled → done badge until the user visits.
		const completedInBackground =
			!visibleTabIds(state).includes(payload.tabId) && previous?.status === "running" && payload.status === "ready";
		set(current => {
			const index = current.tabs.findIndex(tab => tab.id === payload.tabId);
			// A session an agent opened that finished well is its opener's news (the done report): no ✓ for the person.
			const openerNews =
				(payload.openedBy ?? previous?.openedBy) !== undefined && payload.lastRun?.stopReason !== "error";
			const next = projectSessionTab(payload, previous, sessionChanged, completedInBackground && !openerNews);
			if (index === -1) {
				const shown = webRuntime() && !offStripIds.has(payload.tabId);
				return { tabs: [...current.tabs, shown ? next : { ...next, stripVisible: false }] };
			}
			// Main pushes every tab's status on any change of its own, most of which this window does not show: a push
			// that leaves the tab as it was publishes nothing, so the strip, the sidebar and every other reader of the tab
			// list do not render again for it.
			if (sameValue(current.tabs[index], next)) return current;
			const tabs = [...current.tabs];
			tabs[index] = next;
			return { tabs };
		});
		watchTabAwaitingInput(payload.tabId);
		const session = sessionRuntimeStore<SessionStore>(payload.tabId, "session");
		const target = session ?? (active ? useSessionStore : null);
		if (target) {
			applyTabRun(target, payload);
			applyTabFailure(target, payload, previous?.status);
		} else if (payload.status !== "running") resetRetryPending(payload.tabId);
		if (sessionChanged && (payload.status === "ready" || payload.status === "running")) {
			void attachTabSession(payload.tabId);
		}
	},

	applyTabList: async (list, closed, shown) => {
		const before = get();
		const asked = picks;
		// Tabs this window let go of before main said why: the person closed one, or its route found it gone.
		const letGoBefore = (closed ?? []).flatMap(id => closedTabIds.get(id) ?? []);
		const calledOff = letGoBefore.includes("person");
		const wentByItself = letGoBefore.length > 0 && !calledOff;
		const movedOn = wentByItself && letGoBefore.some(pick => pick !== picks);
		for (const id of closed ?? []) {
			const tab = get().tabs.find(entry => entry.id === id);
			if (tab && !tab.shared)
				await get().closeDeletedSession(tab.sessionPath ?? "", id, {
					rejectIfBusy: false,
					alreadyClosedOnHost: true,
				});
			// Main closed it before this window listed it (a paired host refused a tab `openTab` is still adding): the
			// open finds it gone instead of adding a tab main no longer has.
			else if (!tab) noteTabClosed(id);
		}
		const known = new Map(get().tabs.map(tab => [tab.id, tab]));
		const unseen = list.some(info => !known.has(info.tabId) && !isTabClosed(info.tabId));
		if (unseen) {
			await get().reconcileTabs();
		} else {
			const byId = new Map(list.map(info => [info.tabId, info]));
			set(state => {
				let changed = false;
				const tabs = state.tabs.map(tab => {
					const info = byId.get(tab.id);
					if (!info) return tab;
					const next = { ...tab, ...viewerFields(info) };
					if (!info.shared) delete next.shared;
					if (info.viewerCount === undefined) delete next.viewerCount;
					if (next.shared === tab.shared && next.viewerCount === tab.viewerCount) return tab;
					changed = true;
					return next;
				});
				return changed ? { tabs } : state;
			});
		}
		// A tab another window owned and closed is gone for this viewer too.
		const listed = new Set(list.map(info => info.tabId));
		for (const tab of get().tabs) {
			if (!tab.shared || listed.has(tab.id) || !known.has(tab.id)) continue;
			if (liveTabCount(get().tabs) <= 1)
				await get().closeDeletedSession(tab.sessionPath ?? "", tab.id, {
					rejectIfBusy: false,
					alreadyClosedOnHost: true,
				});
			else await get().closeTab(tab.id);
		}
		if (!shown) return;
		if ("tabId" in shown) {
			const { tabId } = shown;
			if (!get().tabs.some(tab => tab.id === tabId)) {
				const snapshot = await readAttachment(tabId);
				if (!snapshot) return;
				await get().reconcileTabs({ snapshot });
			}
			const { activeTabId, tabs } = get();
			const holder = tabs.find(tab => tab.id === tabId);
			const active = tabs.find(tab => tab.id === activeTabId);
			const inStrip = before.tabs.some(tab => closed?.includes(tab.id));
			// An older host closed it under an id of its own: this window may show the session as a picture still opening.
			const picture = tabs.find(
				tab => tab.opening && holder && openSessionTab([holder], tabSessionPath(tab) ?? "", tab.device),
			);
			const waits =
				!closed?.length ||
				closed.includes(before.activeTabId ?? "") ||
				(!inStrip && !calledOff && !movedOn && (picture ? picture === active : !active?.opening));
			if (picks === asked && waits) {
				useUiStore.getState().closeDestination();
				await unpicked(() => get().switchTab(tabId));
			} else if (inStrip || wentByItself)
				// The person went on to another tab: this one takes the closed one's place in the strip only.
				set(state => ({ tabs: state.tabs.map(tab => (tab.id === tabId ? revealedTab(tab) : tab)) }));
			// Nobody waits for it: the person closed the tab it stands for before main knew who holds the session.
			else if (calledOff && shown.joined) await letGo({ tabId });
			return;
		}
		(await import("./tab-open-refusal")).showOpenElsewhere(shown);
	},

	applyAgentView: async ({ tabId, how, auto, closeId, expectedTurn }) => {
		// Main announces a tab it just spawned (TAB_LIST_CHANGED) and then asks to show it; the list may not
		// have been applied yet, so an unknown tab is reconciled first. Still unknown afterwards: nothing to show.
		if (!get().tabs.some(tab => tab.id === tabId)) await get().reconcileTabs();
		const known = get().tabs.some(tab => tab.id === tabId);
		const here = known && !isTabClosed(tabId);
		if (how === "close")
			return (await import("../lib/agent-close")).closeForAgent({ tabId, auto, closeId, expectedTurn }, here);
		if (!here) return;
		useUiStore.getState().closeDestination();
		if (how === "focus" || visibleTabIds(get()).includes(tabId)) {
			await get().switchTab(tabId);
			return;
		}
		await get().splitTab(tabId, how === "split-right" ? "right" : "bottom");
	},

	reset: () => {
		switchVersion += 1;
		routedVersion = viewVersion();
		pendingPick = null;
		openings.clear();
		unopenedDrafts.clear();
		if (ratioFlushTimer) {
			clearTimeout(ratioFlushTimer);
			ratioFlushTimer = null;
		}
		for (const tab of get().tabs) forgetTabRuntime(tab.id);
		lastStatusPush.clear();
		closedTabIds.clear();
		setFocusedSessionRuntime(null);
		resetTabRoute();
		mainRemembersSplits = false;
		set({
			tabs: [],
			activeTabId: null,
			bundles: new Map(),
			split: null,
			paneFocus: null,
			rememberedSplits: [],
			closedTabs: [],
			stripSelection: new Set(),
			listed: false,
		});
	},
}));

// The restored active tab is the focused runtime from the first render on (its seeded transcript renders in it).
if (restored?.activeTabId) setFocusedSessionRuntime(restored.activeTabId);

// The strip as of now is the next start's first frame (lib/tab-snapshot.ts); ghosts are never written back.
useTabsStore.subscribe(state => {
	if (state.tabs.length === 0 || state.tabs.some(tab => tab.ghost)) return;
	rememberTabs(() => {
		const { tabs, activeTabId } = useTabsStore.getState();
		if (tabs.some(tab => tab.ghost)) return null;
		return { tabs: limitTabs(tabs.map(tabSnapshotEntry)), activeTabId };
	});
});

// A command for a tab whose omp is still starting waits for it (tab-runtime.ts): a new session's composer works at
// once and the first message leaves when the omp is ready. A tab that is gone, failed or exited releases it too;
// the command then fails the way it always did, and the composer restores the draft.
installTabLookup(tabId => useTabsStore.getState().tabs.find(tab => tab.id === tabId));
installTabReadyGate(tabId => {
	// A tab waiting for another omp to let go of its session opens it by itself, then starts: its commands wait too.
	const starting = () => {
		const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
		return tab !== undefined && (tab.status === "starting" || isSessionHeld(tab));
	};
	if (!starting()) return null;
	return new Promise<void>(resolve => {
		const release = () => {
			clearTimeout(cap);
			off();
			resolve();
		};
		const off = useTabsStore.subscribe(() => {
			if (!starting()) release();
		});
		const cap = setTimeout(release, READY_WAIT_CAP_MS);
	});
});

// A run starting in any tab — background ones included, whose agent_start never
// reaches the renderer — makes that session's remembered suggestion stale. It lives
// here, not in stores/next-prompt.ts, which use-rpc-events (imported by this file) loads.
// Only an idle tab starting to run is a new run: a paired host's tab coming back from a
// lost link (starting → running) still runs the turn its suggestion was made after.
useTabsStore.subscribe((next, previous) => {
	if (next.tabs === previous.tabs) return;
	for (const tab of next.tabs) {
		if (tab.status !== "running") continue;
		if (previous.tabs.find(prior => prior.id === tab.id)?.status !== "ready") continue;
		useNextPromptStore.getState().clear(tab.sessionPath, tab.sessionId);
	}
});

// A web page's own done marks and running tabs, kept for the next load (lib/unread-marks.ts).
useTabsStore.subscribe((next, previous) => {
	if (next.tabs === previous.tabs || !webRuntime()) return;
	writeUnreadMarks({
		unread: next.tabs.filter(tab => tab.unreadDone).map(tab => tab.id),
		running: next.tabs.filter(tab => tab.status === "running").map(tab => tab.id),
	});
});

// A tab other windows show too: its messages store claims a local echo only by its own text, because
// another viewer's prompt can be delivered first (stores/messages.ts). A replaced runtime starts unshared,
// so every change of the list re-states the flag for every tab.
useTabsStore.subscribe((next, previous) => {
	if (next.tabs === previous.tabs) return;
	for (const tab of next.tabs) {
		sessionRuntimeStore<MessagesStore>(tab.id, "messages")
			?.getState()
			.setSharedTab(tab.shared === true || (tab.viewerCount ?? 0) > 0);
	}
});

/** Route an extension UI frame into the tab that raised it. Blocking dialogs,
 * status text, and widgets disappear while that tab is parked and return with
 * it; a late IPC delivery can never leak into the newly selected tab. A request
 * sent again (a paired host's re-attach re-sends every open ask) while its card
 * is still up is not doubled.
 *
 * One door for live frames and for what a reloaded page or a re-attach hands
 * back: a request main marks as a provider sign-in's own (`signIn`) never becomes
 * a chat card. While its `login` still runs it goes to the login store and the
 * panel takes the sign-in over; once `login` has answered it is a leftover, answered
 * `cancelled` (stock never closes its code paste) like the panel does. */
export function pushTabExtensionUiRequest(
	tabId: string,
	request: ExtensionUIRequest,
	signIn?: IpcSignIn,
	answeredElsewhere?: boolean,
): void {
	// A request arriving after the tab closed must not resurrect a ghost runtime.
	if (isTabClosed(tabId)) return;
	ensureTabRuntime(tabId);
	const store = sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi");
	const state = store?.getState();
	// The synthetic cancel of a card another window answered first: the card closes, and the reader is told why
	// (only when this window still showed it: its own answer closes it first).
	if (answeredElsewhere && request.method === "cancel") {
		if (state?.pendingRequests.some(pending => pending.id === request.targetId)) {
			toast({ variant: "info", message: translate("extDialog.answeredElsewhere") });
		}
		state?.removeRequest(request.targetId);
		watchTabAwaitingInput(tabId);
		return;
	}
	if (!state || state.pendingRequests.some(pending => pending.id === request.id)) return;
	// This page answered it while the link was down: the answer waits in the outbox, and the card stays closed.
	if (answerHeld(tabId, request.id)) return;
	if (!signIn) state.pushRequest(request);
	else if (signIn.active) {
		state.adoptLogin(signIn);
		state.restoreLoginRequest(request);
		if (signIn.relay) state.setSignInRelay(signIn.relay);
	} else {
		answerLeftoverSignIn(tabId, request);
		return;
	}
	watchTabAwaitingInput(tabId);
}

/** The panel's answers to what a finished sign-in left open: the code paste is cancelled, the page acknowledged. */
function answerLeftoverSignIn(tabId: string, request: ExtensionUIRequest): void {
	const answer =
		request.method === "input"
			? { cancelled: true as const }
			: request.method === "open_url"
				? { value: "done" }
				: null;
	if (!answer) return;
	// A refused answer leaves the route in main, which asks again at the next restore.
	const response = { type: "extension_ui_response" as const, id: request.id, ...answer };
	void Promise.resolve(window.omp.ui.respondExtensionUi(response, tabId)).catch(() => {});
}

/** Main answered a tab's last `login` while this page showed it as adopted (`adoptLogin`): it is over, and its leftovers are answered. */
export function endTabSignIn(tabId: string, error?: string | null): void {
	const state = sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.getState();
	for (const request of state?.settleAdoptedLogin(error) ?? []) answerLeftoverSignIn(tabId, request);
}

/** This computer's stand-in for a paired host tab's sign-in callback changed (`SIGN_IN_RELAY`): the login panel reads it. */
export function setTabSignInRelay(tabId: string, relay: IpcSignInRelay | null): void {
	if (isTabClosed(tabId)) return;
	sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.getState().setSignInRelay(relay);
}

/** Show again the asks and approvals a reloaded page missed: main still holds them, and answering reaches the omp that raised them. A live frame that got here first is not doubled. */
export function restoreTabExtensionUiRequests(open: readonly IpcOpenExtensionRequest[]): void {
	for (const { tabId, request, signIn } of open) pushTabExtensionUiRequest(tabId, request, signIn);
}

export function captureTabExtensionUiRequests(): Map<
	string,
	{ runtime: SessionRuntime | null; state: ExtensionUiStore | undefined }
> {
	return new Map(
		useTabsStore.getState().tabs.map(tab => [
			tab.id,
			{
				runtime: sessionRuntime(tab.id),
				state: sessionRuntimeStore<ExtensionUiStore>(tab.id, "extensionUi")?.getState(),
			},
		]),
	);
}

/**
 * A web page catching up after a reconnect (web/resync-page.ts): `open` is everything main still waits on for this
 * window. Shows what the page missed, and drops the cards of blocking asks (`BLOCKING_UI_METHODS`, the ones main
 * holds) answered or withdrawn meanwhile (their `cancel` frame was among the missed events), except a sign-in's own
 * requests, which end with the sign-in.
 */
export function settleTabExtensionUiRequests(
	open: readonly IpcOpenExtensionRequest[],
	before = captureTabExtensionUiRequests(),
): boolean {
	const current = captureTabExtensionUiRequests();
	if (before.size !== current.size) return false;
	for (const [tabId, prior] of before) {
		const now = current.get(tabId);
		if (!now || now.runtime !== prior.runtime || now.state !== prior.state) return false;
	}
	restoreTabExtensionUiRequests(open);
	const stillOpen = new Set(open.map(entry => entry.request.id));
	for (const tab of useTabsStore.getState().tabs) {
		const state = sessionRuntimeStore<ExtensionUiStore>(tab.id, "extensionUi")?.getState();
		const stale = state?.pendingRequests.filter(
			request =>
				BLOCKING_UI_METHODS[request.method] === true &&
				!stillOpen.has(request.id) &&
				!Object.hasOwn(state.loginRequestIds, request.id),
		);
		if (!stale?.length) continue;
		for (const request of stale) state?.removeRequest(request.id);
		watchTabAwaitingInput(tab.id);
	}
	return true;
}

/** Runtimes whose extension-UI store already feeds their tab's `awaitingInput`. */
const watchedRuntimes = new WeakSet<SessionRuntime>();

/**
 * Mirror "this tab's session blocks on the user" (a response-bearing extension
 * request) onto its tab entry, so the sidebar and tab
 * signals flag background tabs too, whose dialogs are parked in their own
 * runtime until shown. Subscribes once per runtime (a replaced runtime is
 * watched afresh) and re-syncs on every call, since the tab entry can appear
 * after its runtime did.
 */
function watchTabAwaitingInput(tabId: string): void {
	const runtime = sessionRuntime(tabId);
	const extensionUi = sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi");
	if (!runtime || !extensionUi) return;
	const sync = () => {
		if (sessionRuntime(tabId) !== runtime) return;
		const awaiting = awaitedInput(extensionUi.getState()) ?? undefined;
		useTabsStore.setState(state => {
			const tab = state.tabs.find(entry => entry.id === tabId);
			if (!tab || tab.awaitingInput === awaiting) return state;
			return { tabs: state.tabs.map(entry => (entry.id === tabId ? { ...entry, awaitingInput: awaiting } : entry)) };
		});
	};
	if (!watchedRuntimes.has(runtime)) {
		watchedRuntimes.add(runtime);
		extensionUi.subscribe(sync);
	}
	sync();
}

/** Restore a failed submit to the tab that issued it, even when that tab is now
 * parked in the background. A response from one sidecar must never inject its
 * draft or attachments into whichever tab happens to be visible later. */
export function restoreTabComposer(
	tabId: string | null,
	sessionId: string,
	draft: string,
	images: ComposerImage[],
	originComposer?: StoreApi<ComposerStore>,
	files: ComposerStore["files"] = [],
): void {
	if (!tabId) return;
	const session = sessionRuntimeStore<SessionStore>(tabId, "session");
	const composer = sessionRuntimeStore<ComposerStore>(tabId, "composer");
	const restore = (current: ComposerStore) => ({
		draft: prependToDraft(draft, offsetPictureReferences(current.draft, current.pictureSlots.length, images.length)),
		files: [...new Set([...files, ...current.files])],
		images: [...images, ...current.images],
		pictureSlots: [...images, ...current.pictureSlots],
	});
	if (!session || !composer) {
		if (useTabsStore.getState().activeTabId !== tabId || useSessionStore.getState().sessionId !== sessionId) return;
		useComposerStore.setState(restore);
		return;
	}
	if (originComposer ? composer !== originComposer : session.getState().sessionId !== sessionId) return;
	composer.setState(restore);
}

/**
 * Boot wiring for session tabs: GET_TABS reconciliation (the window's initial
 * sidecar arrives as tab 0) plus the TAB_STATUS subscription. Also completes
 * the open-in-new-tab flow: when a tab spawned with a sessionPath first
 * reports ready while active, switch its sidecar to that session and hydrate.
 * Call once in App.tsx alongside useRpcEvents().
 */
export function useSessionTabs(): void {
	useEffect(() => {
		void useTabsStore
			.getState()
			.reconcileTabs()
			.then(converged => {
				if (!converged) return;
				// A restored sidecar can already be ready before either renderer
				// subscription attaches. GET_TABS is the durable boot snapshot, so
				// use it as the final hydration fallback after the active route has
				// converged. Session metadata can arrive before the transcript, so
				// an existing session id cannot prove that history was restored.
				setTimeout(() => {
					const state = useTabsStore.getState();
					for (const tabId of visibleTabIds(state)) {
						const tab = state.tabs.find(entry => entry.id === tabId);
						const session = sessionRuntimeStore<SessionStore>(tabId, "session");
						if (!tab || !session) continue;
						// A tab waiting for omp (machine setup installs it) can report that before any subscription
						// exists too; the setup screen keys on it, and nothing reads it as a failure.
						if (tab.status === "waiting") {
							session.getState().setStatus("waiting", tab.cwd);
							continue;
						}
						if (tab.status === "error" || tab.status === "exited") {
							// A launch failure (e.g. omp missing or too old) can fire before any subscription exists; its
							// reason came with the list (`applyTabFailure`).
							session.getState().setStatus(tab.status, tab.cwd);
							continue;
						}
						if (tab.status !== "ready" && tab.status !== "running") continue;
						session.getState().setStatus("ready", tab.cwd);
						void attachTabSession(tabId);
					}
				}, 0);
			});
		const subscribe = window.omp.events.onTabStatus;
		if (typeof subscribe !== "function") return;
		window.addEventListener("pagehide", flushTabSnapshot);
		const offList =
			typeof window.omp.events.onTabListChanged === "function"
				? window.omp.events.onTabListChanged(
						payload => void useTabsStore.getState().applyTabList(payload.tabs, payload.closed, payload.shown),
					)
				: undefined;
		const offView =
			typeof window.omp.events.onAgentControlView === "function"
				? window.omp.events.onAgentControlView(event => void useTabsStore.getState().applyAgentView(event))
				: undefined;
		const offStatus = subscribe.call(window.omp.events, payload => {
			if (isTabClosed(payload.tabId)) return;
			const previousStatus = useTabsStore.getState().tabs.find(entry => entry.id === payload.tabId)?.status;
			useTabsStore.getState().applyTabStatus(payload);
			const wasUp = previousStatus === "ready" || previousStatus === "running";
			const state = useTabsStore.getState();
			const shown = visibleTabIds(state).includes(payload.tabId);
			if (payload.status !== "ready") return;
			const tab = state.tabs.find(entry => entry.id === payload.tabId);
			if (shown) {
				const runtime = ensureTabRuntime(payload.tabId);
				// Best effort, as hydration's: a call a dropped link failed is asked again by the next ready or hydrate.
				void runtime.command({ type: "set_subagent_subscription", level: "progress" }).catch(() => undefined);
				if (!tab?.pendingSessionPath && !wasUp) {
					// Light TAB_STATUS is registered before the full active-tab channel.
					// If ready raced SET_ACTIVE_TAB, the full ready event was already
					// missed. Restore history on the connection transition, including
					// when metadata arrived first; idle metadata and run-end updates
					// do not need another transcript fetch.
					setTimeout(() => {
						if (!visibleTabIds(useTabsStore.getState()).includes(payload.tabId)) return;
						void attachTabSession(payload.tabId);
					}, 0);
				}
			}
			if (tab?.pendingSessionPath && shown && !wasUp) void attachVisibleTab(tab.id);
		});
		return () => {
			window.removeEventListener("pagehide", flushTabSnapshot);
			offStatus();
			offList?.();
			offView?.();
		};
	}, []);
}

/** Leave any open page (Settings, the inbox, a group's or a bot's tab) and focus `tabId` in this window. */
export const focusSessionTab = (tabId: string): Promise<void> => {
	useUiStore.getState().closeDestination();
	return useTabsStore.getState().switchTab(tabId);
};
