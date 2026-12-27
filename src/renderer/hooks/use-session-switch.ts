import { create } from "zustand";
import { createTabRpc } from "../lib/tab-rpc";
import type { SessionStore } from "../stores/session";
import {
	focusedSessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
	withSessionRuntime,
} from "../stores/session-runtime-context";
import { useSubagentGraphStore } from "../stores/subagent-graph";
/**
 * Shared session-switch entry. One window owns one sidecar, and the server
 * aborts the in-flight turn on `switch_session` (TUI parity) — so while the
 * attached session is busy (streaming / compacting), callers route through
 * {@link requestSessionSwitch}, which opens the SessionSwitchDialog offering
 * "open in a new tab" (a pooled parallel sidecar in this window, the
 * recommended non-destructive path) or a new window instead of silently
 * killing the run. Sidebar, ⌘P picker, deep links, and
 * the dialog itself all funnel through here so the switch flow — RPC, hook
 * veto, hydrate, toasts — exists exactly once.
 */

import type { IpcSessionOwner, SessionInfo, SessionKind } from "../../shared/ipc-types";
import { parseModelRestoreFailure, type SessionModelOverride } from "../../shared/model-restore";
import { isNativeSessionId } from "../../shared/native-session";
import type { RpcResponse } from "../../shared/rpc-types";
import { translate } from "../lib/i18n";
import { sessionDisplayTitle } from "../lib/session-title";
import { blockNewBotChat } from "../stores/bots";
import { hasComposerDraft, useComposerStore } from "../stores/composer";
import { useExtensionUiStore } from "../stores/extension-ui";
import { useForkHandoffStore } from "../stores/fork-handoff";
import { useMessagesStore } from "../stores/messages";
import { type ModelStore, useModelStore } from "../stores/model";
import { useQueueStore } from "../stores/queue";
import { useSessionStore } from "../stores/session";
import { useSubagentsStore } from "../stores/subagents";
import { focusSessionTab, useTabsStore } from "../stores/tabs";
import { toast, toastError } from "../stores/toast";
import { useTodoStore } from "../stores/todo";
import { useToolsStore } from "../stores/tools";
import { useUiStore } from "../stores/ui";
import { attachTabSession, hydrateSession, hydrateTabSession } from "./use-rpc-events";

/** Clear every renderer slice owned by one session before a replacement hydrates. */
export function resetSessionSurface(closeOverlays = true): void {
	useMessagesStore.getState().reset();
	useComposerStore.getState().reset();
	useToolsStore.getState().reset();
	useSubagentGraphStore.getState().reset();
	useSubagentsStore.getState().reset();
	useTodoStore.getState().reset();
	// The catalog is the machine's, not the session's: the picker keeps its list through a new session.
	const { availableModels, providers, discoveryStates, catalogGeneration } = useModelStore.getState();
	useModelStore.getState().reset();
	useModelStore.setState({ availableModels, providers, discoveryStates, catalogGeneration });
	useQueueStore.getState().setFromFrame({ steering: [], followUp: [] });
	useExtensionUiStore.getState().clearAll();
	if (closeOverlays) {
		useForkHandoffStore.getState().closeHandoffDialog();
		useUiStore.getState().closeSessionOverlays();
	}
	useSessionStore.setState({
		sessionId: "",
		sessionName: null,
		autoTitle: null,
		sessionFile: null,
		isStreaming: false,
		isCompacting: false,
		awaitingModelSince: null,
		retryInfo: null,
		compactionInfo: null,
		compactionRuns: [],
		contextUsage: null,
		messageCount: 0,
		queuedMessageCount: 0,
		prewalkArmed: false,
		agentsPaused: false,
		agentsPausedAt: null,
		goal: null,
		goalState: null,
	});
}

/** Start a new in-place session and remove the previous surface at the commit boundary. */
export async function newSessionNow(): Promise<RpcResponse> {
	const runtime = focusedSessionRuntime();
	if (blockNewBotChat(runtime?.tabId)) {
		return { type: "response", command: "new_session", success: true, data: { cancelled: true } };
	}
	const response = await (runtime ? createTabRpc(runtime.command) : window.omp.rpc).newSession();
	if (!response.success) throw new Error(response.error);
	if ((response.data as { cancelled?: boolean } | undefined)?.cancelled) return response;
	if (runtime) {
		if (sessionRuntime(runtime.tabId) !== runtime) return response;
		withSessionRuntime(runtime.tabId, () => {
			resetSessionSurface(useTabsStore.getState().activeTabId === runtime.tabId);
			// Nothing to wait for: the start screen shows at once, not the shape of a history to come.
			useMessagesStore.setState({ historyRead: true });
		});
		await hydrateTabSession(runtime.tabId);
	} else {
		resetSessionSurface();
		await hydrateSession();
	}
	return response;
}

/**
 * F-OWN: route the user to the tab/window already attached to a session file
 * instead of attaching a second sidecar to it. Owner lives in THIS window →
 * switchTab (which hydrates); a foreign window → openInNewWindow, which main
 * turns into a focus of the owner window for an owned path. A paired device's
 * tab on this computer (`hosted`) → a tab of this window viewing it (`kind`
 * the session's). `device` is the paired host the session is on. Resolves with openInNewWindow's result for the foreign case,
 * whether a tab opened for the hosted one, true for the local switch.
 */
export async function routeToSessionOwner(
	owner: IpcSessionOwner,
	sessionPath: string,
	kind?: SessionKind,
	device?: string,
): Promise<boolean> {
	const tabsStore = useTabsStore.getState();
	const there = device === undefined ? {} : { device };
	if (owner.hosted) return (await tabsStore.openTab({ sessionPath, ...(kind ? { kind } : {}), ...there })) !== null;
	if (tabsStore.tabs.some(tab => tab.id === owner.tabId)) {
		await focusSessionTab(owner.tabId);
		return true;
	}
	return window.omp.sessions.openInNewWindow({ sessionPath, ...there });
}

/**
 * Only a stock omp tab switches sessions in place (`switch_session`): a Provider CLI / Direct API lane answers it
 * `unsupported_backend_command` ("only available on the OMP backend"), and stock omp cannot load a Provider CLI /
 * Direct API conversation (`momo-journal:` ref or a native conversation id). Either way the pick opens as a tab of its
 * own, where main's spawn resumes it on the backend it belongs to (`spawnTabForWindow`).
 */
function cannotSwitchInPlace(
	session: SessionInfo,
	activeTab: { backend?: { kind: string } } | undefined,
	tabId: string | null | undefined,
): boolean {
	if (/^momo-(?:journal|live):/.test(session.path) || isNativeSessionId(session.path)) return true;
	if (activeTab?.backend && activeTab.backend.kind !== "omp") return true;
	return tabId ? sessionRuntimeStore<ModelStore>(tabId, "model")?.getState().nativeBackend === true : false;
}

/**
 * Stock's RPC `switch_session` refuses a session recorded in another folder than the focused tab's
 * (SESSION_CWD_CHANGE_REJECTED, answered `cancelled`; stock compares `path.resolve` of both), so such a pick opens it
 * as a tab in its own folder, as a sidebar row does, and aborts nothing. So does any pick a non-OMP tab, or stock omp,
 * cannot switch to in place (`cannotSwitchInPlace`).
 */
export function opensInOwnTab(session: SessionInfo): boolean {
	const runtime = focusedSessionRuntime();
	const store = runtime ? sessionRuntimeStore<SessionStore>(runtime.tabId, "session") : null;
	const tabsState = useTabsStore.getState();
	const activeTab = tabsState.tabs.find(tab => tab.id === (runtime?.tabId ?? tabsState.activeTabId));
	if (cannotSwitchInPlace(session, activeTab, runtime?.tabId ?? tabsState.activeTabId)) return true;
	const tabCwd = (store ?? useSessionStore).getState().cwd || activeTab?.cwd;
	if (!tabCwd || !session.cwd) return false;
	const trim = (folder: string) => folder.replace(/[\\/]+$/, "") || folder;
	return trim(tabCwd) !== trim(session.cwd);
}

/** One entry per switch, from the owner lookup through hydration, even if the tab's runtime changes. */
export const useSwitchingTabs = create<readonly string[]>(() => []);

/**
 * The focused tab is still the untouched landing surface: no transcript, no
 * draft, nothing queued or running. A project picked there re-roots it, and a
 * session opens beside it, so no empty tab stays behind. `device` is the computer the pick is on: a tab runs on its
 * own computer for good, so it can never be re-rooted to another's sessions or folders.
 */
export function activeTabUntouched(device?: string): boolean {
	const tabs = useTabsStore.getState();
	// A pane of a split is never re-rooted by opening a session or project: that opens it alone.
	if (tabs.split) return false;
	const tab = tabs.tabs.find(entry => entry.id === tabs.activeTabId);
	if (!tab || tab.device !== device || tab.worktree || tab.status === "running" || tab.compacting) return false;
	// A pick still loading has not reached the stores below: the tab is not empty, whatever they read yet.
	if (useSwitchingTabs.getState().includes(tab.id)) return false;
	// Main names a saved session there (a switch it answered, a restored tab): its transcript may still be loading, and
	// a pick that ends the switch before the replacement's stores fill would otherwise re-root it.
	if (tab.sessionPath && tab.unstarted !== true) return false;
	const session = useSessionStore.getState();
	const composer = useComposerStore.getState();
	const queue = useQueueStore.getState();
	return (
		!session.isStreaming &&
		!session.isCompacting &&
		session.messageCount === 0 &&
		useMessagesStore.getState().messages.length === 0 &&
		queue.steering.length === 0 &&
		queue.followUp.length === 0 &&
		!hasComposerDraft(composer)
	);
}

/**
 * Run the switch immediately. The server aborts any in-flight turn
 * (`switchSession` → `abort({goalReason:"internal"})`) — this is NOT a
 * parallel session, it replaces the current one. Returns true when the
 * switch went through (false on RPC failure or extension-hook veto).
 *
 * `model` binds the session to that model instead of its saved one. Without
 * it, a session whose saved model is unavailable fails closed upstream; that
 * failure opens the ModelRestoreDialog instead of a dead-end error toast.
 *
 * F-OWN belt guard: when the file is already attached to a tab, route to the
 * owner instead of double-attaching. Main independently refuses raced
 * attaches with `session_owned_elsewhere` (handled below), so a failed
 * pre-check is safe to ignore.
 */
export async function switchSessionNow(session: SessionInfo, model?: SessionModelOverride): Promise<boolean> {
	const tabId = focusedSessionRuntime()?.tabId ?? useTabsStore.getState().activeTabId;
	if (!tabId) return switchSession(session, model);
	// Nothing here to replace, and its agent may still be starting: the session opens as a tab, shown at once.
	const focused = useTabsStore.getState().tabs.find(tab => tab.id === tabId);
	const device = session.device ?? focused?.device;
	if (!model && focused?.unstarted === true && activeTabUntouched(device))
		return (
			(await useTabsStore.getState().openTab({
				cwd: session.cwd,
				sessionPath: session.path,
				kind: session.kind === "chat" ? "chat" : "agent",
				...(device === undefined ? {} : { device }),
			})) !== null
		);
	useSwitchingTabs.setState(tabs => [...tabs, tabId], true);
	try {
		return await switchSession(session, model);
	} finally {
		useSwitchingTabs.setState(tabs => tabs.toSpliced(tabs.indexOf(tabId), 1), true);
	}
}

async function switchSession(session: SessionInfo, model?: SessionModelOverride): Promise<boolean> {
	const runtime = focusedSessionRuntime();
	const originStore = runtime ? sessionRuntimeStore<SessionStore>(runtime.tabId, "session")! : useSessionStore;
	const originSessionId = originStore.getState().sessionId;
	const originTabId = runtime?.tabId ?? useTabsStore.getState().activeTabId;
	// The picker lists the sessions of the computer the tab runs on: each stays there wherever it opens.
	const device = session.device ?? useTabsStore.getState().tabs.find(tab => tab.id === originTabId)?.device;
	const there = device === undefined ? {} : { device };
	const stillCurrent = () => {
		if (!runtime) return true;
		if (sessionRuntime(runtime.tabId) !== runtime) return false;
		const current = originStore.getState();
		if (current.sessionId === originSessionId) return true;
		// The landing tab's initial hydration supplies its first id; it has not switched sessions.
		return (
			!originSessionId &&
			!current.isStreaming &&
			!current.isCompacting &&
			useTabsStore.getState().tabs.some(tab => tab.id === originTabId && tab.unstarted)
		);
	};
	try {
		const owner = await window.omp.tabs.getSessionOwner(session.path, device);
		if (owner)
			return await routeToSessionOwner(owner, session.path, session.kind === "chat" ? "chat" : "agent", device);
	} catch {
		// Pre-check best-effort — the main-process refusal is the backstop.
	}
	if (!stillCurrent()) return false;
	// Cross-kind pre-check: agent and chat sessions never convert (I2). A
	// mismatch opens the file in a NEW tab of its own kind instead of
	// switching the current tab onto it — more intuitive than an error, and
	// main's spawn-tab guard is the backstop.
	const fileKind = session.kind === "chat" ? "chat" : "agent";
	const tabsState = useTabsStore.getState();
	// A pane of a split keeps its session: the picked one opens alone, full width.
	if (tabsState.split) {
		const tabId = await tabsState.openTab({ sessionPath: session.path, kind: fileKind, ...there });
		return tabId !== null;
	}
	const activeTab = tabsState.tabs.find(tab => tab.id === originTabId);
	if (activeTab && activeTab.kind !== fileKind) {
		const tabId = await tabsState.openTab({ sessionPath: session.path, kind: fileKind, ...there });
		if (tabId !== null) {
			// Explain the surprise: the user clicked expecting an in-place switch,
			// but kinds never convert — the file opened in its own tab instead.
			toast({ variant: "info", message: translate("sidebar.openedInNewTab") });
		}
		return tabId !== null;
	}
	// Another folder than the tab's, a non-OMP tab, or a non-OMP conversation: no `switch_session` can take it in place,
	// so it opens as its own tab there (the main spawn
	// says why, or offers Restore, when that folder is gone).
	if (opensInOwnTab(session)) {
		const tabId = await tabsState.openTab({
			sessionPath: session.path,
			kind: fileKind,
			...there,
		});
		return tabId !== null;
	}
	const fromId = originSessionId;
	const pending = { fromId, toId: session.id };
	originStore.getState().setSwitchPending(pending);
	const clearPending = () => {
		if (originStore.getState().switchPending === pending) originStore.getState().setSwitchPending(null);
	};
	try {
		const rpc = runtime ? createTabRpc(runtime.command) : window.omp.rpc;
		const response = await (model ? rpc.switchSession(session.path, model) : rpc.switchSession(session.path));
		if (!response.success) {
			clearPending();
			const missingModel = model ? null : parseModelRestoreFailure(response.error);
			if (missingModel) {
				useUiStore.getState().requestModelRestore({ session, missingModel });
				return false;
			}
			// Cross-kind switch guard: refuse agent ↔ chat switches.
			if (response.code === "session_kind_mismatch") {
				toast({
					variant: "error",
					title: translate("sidebar.openFailed"),
					message: translate("sidebar.kindMismatch"),
				});
				return false;
			}
			// Raced attach refused by main: route via the owner in the payload.
			if (response.code === "session_owned_elsewhere") {
				const data = response.data as { ownerTabId?: unknown; ownerWinId?: unknown; hosted?: unknown } | undefined;
				const kind = session.kind === "chat" ? "chat" : "agent";
				if (data?.hosted === true)
					return await routeToSessionOwner({ tabId: "", winId: 0, hosted: true }, session.path, kind, device);
				if (typeof data?.ownerTabId === "string" && typeof data.ownerWinId === "number") {
					return await routeToSessionOwner(
						{ tabId: data.ownerTabId, winId: data.ownerWinId },
						session.path,
						undefined,
						device,
					);
				}
			}
			toastError({ title: translate("sidebar.openFailed"), error: response });
			return false;
		}
		// Hook veto: success:true with cancelled:true — stay on the current session.
		const data = response.data as { cancelled?: boolean } | undefined;
		if (data?.cancelled) {
			clearPending();
			toast({ variant: "info", message: translate("sidebar.openCancelled") });
			return false;
		}
		// Main may already have committed the replacement runtime (a later switch also owns its own pending marker and
		// fallback title). The replacement's hydration is the tab's attach, still under way: the switch stays in flight
		// until it lands, or the tab reads like the empty landing tab and the next pick re-roots it.
		if (runtime && (sessionRuntime(runtime.tabId) !== runtime || originStore.getState().switchPending !== pending)) {
			clearPending();
			if (sessionRuntime(runtime.tabId) !== runtime) await attachTabSession(runtime.tabId);
			return true;
		}
		// Keep the outgoing transcript painted until hydrate commits the next
		// session. Events for the target sidecar are dropped while pending.
		const fallbackName = sessionDisplayTitle(session, "");
		if (runtime) await hydrateTabSession(runtime.tabId, fallbackName);
		else await hydrateSession(fallbackName);
		clearPending();
		return true;
	} catch (error) {
		clearPending();
		toastError({ title: translate("sidebar.openFailed"), error });
		return false;
	}
}

/**
 * Switch to `session` unless the attached session is busy. Streaming /
 * compacting means the switch would abort the run server-side, so ask first
 * via the SessionSwitchDialog (new tab / new window vs abort-and-switch).
 * Idle sessions switch straight through.
 */
export function requestSessionSwitch(session: SessionInfo): void {
	const { isStreaming, isCompacting, sessionId } = useSessionStore.getState();
	if (session.id === sessionId) {
		useUiStore.getState().closeDestination();
		return;
	}
	// The picked session shows, not the page tab over it: its own change of session says nothing there.
	if (useUiStore.getState().destination === "tab") useUiStore.getState().closeDestination();
	if ((isStreaming || isCompacting) && !opensInOwnTab(session)) {
		useUiStore.getState().requestSessionSwitch(session);
		return;
	}
	void switchSessionNow(session);
}
