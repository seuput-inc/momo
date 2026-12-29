import type { StoreApi } from "zustand";
import { readClaudeApiRoute } from "../../../resources/gui-bridge/claude-api-route-core";
import type { CheckoutPeers } from "../../../resources/gui-bridge/modes/checkout-peers-contracts";
import type { NextPromptState } from "../../../resources/gui-bridge/modes/next-prompt-contracts";
import { findAccountModel } from "../../shared/accounts";
import { concreteModel, concreteModelId, legacyModelAlias } from "../../shared/model-restore";
import type {
	AgentMessage,
	MessagesPage,
	ModelInfo,
	RpcGoalState,
	RpcResponse,
	RpcSessionState,
} from "../../shared/rpc-types";
import { workTurnStartedAt } from "../components/chat/work/work-turn";
import { MODEL_WRITE_DELAY_MS, type ModelSeedBatch, seedModelStore, writeModelSnapshot } from "../lib/model-snapshot";
import { recoverPromptPictures } from "../lib/prompt-images";
import { reportRuntimeError } from "../lib/runtime-errors";
import { forgetStoredTail, isTailOf, storedTail } from "../lib/stored-tail";
import {
	releaseTranscriptSnapshot,
	reuseSeededRows,
	seedStoredRows,
	seedTranscript,
	TRANSCRIPT_WRITE_DELAY_MS,
	transcriptKey,
	writeTranscriptSnapshot,
} from "../lib/transcript-snapshot";
import { useAccountsStore } from "../stores/accounts";
import {
	EMPTY_MESSAGE_STREAM,
	isWaitingEcho,
	type MessagesStore,
	mergeFetchedTranscript,
	showsUnreadRows,
	useMessagesStore,
} from "../stores/messages";
import {
	chosenModelOf,
	type ModelStore,
	sameModelSelection,
	snapshotModelSelection,
	useModelStore,
} from "../stores/model";
import { useNextPromptStore } from "../stores/next-prompt";
import { type QueueStore, useQueueStore } from "../stores/queue";
import { type SessionStore, snapshotModeState, useSessionStore } from "../stores/session";
import {
	activeTabCommand,
	focusedSessionRuntime,
	type SessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
	type TabCommand,
	withSessionRuntime,
} from "../stores/session-runtime-context";
import { type SettingsStore, useSettingsStore } from "../stores/settings";
import { useSubagentGraphStore } from "../stores/subagent-graph";
import { type SubagentsStore, useSubagentsStore } from "../stores/subagents";
import { ensureTabRuntime } from "../stores/tab-runtime";
import { isTabClosed, type SessionTab, sagaRetryInfo, useTabsStore, visibleTabIds } from "../stores/tabs";
import { useTodoStore } from "../stores/todo";
import { type ToolsStore, useToolsStore } from "../stores/tools";
import { webRuntime } from "../web/runtime";

/**
 * Tabs with an auto-retry outstanding. `AgentSession` defers/coalesces the
 * wire-level `agent_end` while a prompt is in flight, so a whole retry saga
 * usually settles with ONE `agent_end` — but any that do arrive mid-saga are
 * intermediate attempts, not the final outcome (mirrors the TUI's gate in
 * event-controller.ts). Set by auto_retry_start, cleared by auto_retry_end and
 * by any proof the tab is idle (TAB_STATUS, an idle get_state on hydrate),
 * since a background tab never sees the end event.
 */
export const retryPendingTabs = new Set<string>();

/**
 * Clear the auto-retry gate. Gates are per-tab: with no explicit target, clear
 * the FOCUSED tab's gate (the tab abortActiveTurn just acted on) — never every
 * tab's, or an Escape in one pane would re-enable error toasts
 * for a retry saga still running in the other pane.
 */
export function resetRetryPending(tabId?: string): void {
	retryPendingTabs.delete(tabId ?? useTabsStore.getState().activeTabId ?? "");
}

/** Apply the usage half of a snapshot; caller must already be runtime-scoped. */
function writeUsage(state: RpcSessionState): void {
	// A snapshot without usage proves nothing — the ring renders from this field,
	// so overwriting a good reading with null would make it vanish.
	if (!state.contextUsage) return;
	useSessionStore.setState(session => ({
		contextUsage: state.contextUsage ?? null,
		statsPulse: session.statsPulse + 1,
	}));
}

/** Only an older local host can use this registry. A paired tab resolves against its own catalog in the picker. */
function restoredModel(state: RpcSessionState): ModelInfo | undefined {
	const tabId = focusedSessionRuntime()?.tabId;
	if (!tabId || !state.accountId) return;
	const tab = useTabsStore.getState().tabs.find(t => t.id === tabId);
	if (!tab || tab.device || tab.accountId !== state.accountId) return;
	const alias = legacyModelAlias(state.model?.id) ?? tab.modelAlias;
	if (!alias) return;
	const registry = useAccountsStore.getState();
	const account = registry.accounts.find(a => a.id === state.accountId);
	if (!account) return;
	const saved = registry.selectionByTab[tabId];
	const id = tab.modelId ?? (saved?.accountId === account.id ? concreteModelId(saved.modelId) : undefined);
	const row = findAccountModel(account.cachedModels, id ?? alias, tab.subProvider);
	if (row && (id || row.aliases?.some(legacyModelAlias))) return row;
}

/** A legacy core may briefly report a role selector on wake. Only this session's own choice can fill that gap. */
function sessionModelState(state: RpcSessionState): RpcSessionState {
	const modelMissing = state.model && !concreteModelId(state.model.id);
	const chosenMissing = state.chosenModel && !concreteModelId(state.chosenModel.id);
	if (!modelMissing && !chosenMissing) return state;
	const current = useModelStore.getState();
	const sessionId = useSessionStore.getState().sessionId;
	const sameSession =
		(!sessionId || sessionId === state.sessionId) && (!current.accountId || current.accountId === state.accountId);
	const previous = sameSession ? chosenModelOf(current) : null;
	return {
		...state,
		model: modelMissing ? (previous ?? restoredModel(state) ?? state.model) : state.model,
		chosenModel: chosenMissing ? null : state.chosenModel,
	};
}

/**
 * Apply usage (already reconciled with native notifications) and the composer
 * modes when other session events overtook a snapshot.
 * Dropping these with the rest left them stale with nothing to re-sync them.
 * The model selection lands too unless something wrote it meanwhile
 * (`thinking_level_changed`, a config frame, a pick): dropped, a relaunch
 * into a busy session showed "Choose model" and thinking off for good.
 * Caller must already be runtime-scoped.
 */
function writeEventlessState(state: RpcSessionState, selectionUntouched: boolean): void {
	writeUsage(state);
	useSessionStore.setState(snapshotModeState(state));
	if (selectionUntouched) useModelStore.setState(snapshotModelSelection(sessionModelState(state)));
}

/** A native call or compaction observed after this request started wins, including while hydration awaits its transcript. */
export function withLatestUsage(
	wire: RpcSessionState,
	current: SessionStore | undefined,
	before: SessionStore["nativeUsageUpdate"] | undefined,
): RpcSessionState {
	const update = current?.nativeUsageUpdate;
	return current &&
		update &&
		update !== before &&
		update.sessionId === wire.sessionId &&
		(!current.sessionId || current.sessionId === wire.sessionId)
		? { ...wire, contextUsage: current.contextUsage }
		: wire;
}

/** A heartbeat can refresh the ring without a transcript read. */
export function applyUsageSnapshot(state: RpcSessionState, tabId: string): void {
	withSessionRuntime(tabId, () => writeUsage(state));
}

/** Preserve live run and usage readings that arrived while the snapshot was outstanding. */
function withLatestSnapshot(
	wire: RpcSessionState,
	current: SessionStore | undefined,
	before: Pick<HydrationBaseline, "runStatusVersion" | "nativeUsageUpdate"> | undefined,
): RpcSessionState {
	const state = withLatestUsage(wire, current, before?.nativeUsageUpdate);
	return current && current.runStatusVersion !== before?.runStatusVersion && current.isStreaming !== state.isStreaming
		? { ...state, isStreaming: current.isStreaming }
		: state;
}

/** Apply a get_state snapshot to every state-derived store. */
export function applySessionState(
	state: RpcSessionState,
	fallbackName?: string,
	turnStartedAt?: number,
	selection?: ModelStore,
): void {
	const runtime = focusedSessionRuntime();
	if (runtime) runtime.recovering = false;
	if (useSessionStore.getState().sessionId !== state.sessionId) useSubagentGraphStore.getState().reset();
	useModelStore.getState().setFromState(sessionModelState(state), selection);
	const chosen = chosenModelOf(useModelStore.getState());
	if (
		runtime?.tabId &&
		state.accountId &&
		chosen?.id &&
		(!selection || selection.modelPick === useModelStore.getState().modelPick)
	) {
		useAccountsStore.getState().recordTabSelection(runtime.tabId, {
			accountId: state.accountId,
			modelId: chosen.id,
			subProvider: chosen.subProvider ?? null,
		});
	}
	useSessionStore.getState().setFromState(state);
	writeUsage(state);
	if (!state.sessionName && fallbackName) {
		useSessionStore.setState({ sessionName: fallbackName });
	}
	useSettingsStore.getState().setFromState(state);
	// Turn first: a mid-run attach missed agent_start, and setPhases reads it.
	const todo = useTodoStore.getState();
	todo.setTurnActive(state.isStreaming, todo.turnSourceKnown ? undefined : turnStartedAt);
	useTodoStore.getState().setPhases(state.todoPhases);
	// After the phases: a list this snapshot changed read as fresh there, and the bridge's reading is the one to show.
	useTodoStore.getState().setDrift(state.todoDrift ?? null);
}

/**
 * Light re-sync of session state (no transcript/subagent fetch). Used for
 * agent_start, the sync point for what no event carries.
 * Model switches go through refreshModelState instead.
 */
export async function refreshSessionState(tabId = useTabsStore.getState().activeTabId): Promise<void> {
	if (!tabId) return;
	// Closed tabs keep their tombstone: never resurrect a runtime for them.
	// Live tabs may legitimately lack one yet (boot race) — create on demand.
	const runtime = isTabClosed(tabId) ? sessionRuntime(tabId) : ensureTabRuntime(tabId);
	if (!runtime) return;
	const session = sessionRuntimeStore<SessionStore>(tabId, "session");
	const before = session?.getState();
	const selection = sessionRuntimeStore<ModelStore>(tabId, "model")?.getState();
	const sameProcess = currentSessionProcess(tabId);
	try {
		const res = await runtime.command({ type: "get_state", brief: true });
		if (!sameProcess() || session?.getState().sessionId !== before?.sessionId || !res.success || res.data == null)
			return;
		const state = withLatestSnapshot(res.data as RpcSessionState, session?.getState(), before);
		// Lifecycle events already updated the stores. The composer modes and
		// reconciled usage can still land, alongside an untouched model selection.
		const churned = session?.getState().eventVersion !== before?.eventVersion;
		const current = sessionRuntimeStore<ModelStore>(tabId, "model")?.getState();
		withSessionRuntime(tabId, () => {
			if (churned)
				writeEventlessState(
					state,
					selection !== undefined && current !== undefined && sameModelSelection(selection, current),
				);
			else applySessionState(state, undefined, undefined, selection);
		});
	} catch {
		// Transient — the next heartbeat or hydration retries.
	}
}

/**
 * Another window that shows the tab toggled a composer mode (prewalk, the agents pause,
 * goal, fast/slow). Most have no event of their own, so the host says so with a
 * `config_update {modes: true}` frame (main/sidecar-pool.ts `noteModeChanged`) and this window re-reads them.
 */
export async function refreshSessionModes(tabId: string): Promise<void> {
	const runtime = sessionRuntime(tabId);
	if (!runtime) return;
	const current: HydrationGuard = () => sessionRuntime(tabId) === runtime;
	await Promise.all([refreshSessionState(tabId), refreshModelState(tabId), syncGoal(tabId, runtime.command, current)]);
}

/** Re-sync the model-derived stores after a model switch, ignoring event churn. */
export async function refreshModelState(
	tabId = useTabsStore.getState().activeTabId,
	current?: HydrationGuard,
): Promise<RpcSessionState | undefined> {
	if (!tabId) return;
	const runtime = isTabClosed(tabId) ? sessionRuntime(tabId) : ensureTabRuntime(tabId);
	if (!runtime) return;
	const session = sessionRuntimeStore<SessionStore>(tabId, "session");
	const before = session?.getState();
	const selection = sessionRuntimeStore<ModelStore>(tabId, "model")?.getState();
	const sameProcess = currentSessionProcess(tabId);
	try {
		const res = await runtime.command({ type: "get_state", brief: true });
		if (current && !current()) return;
		if (!sameProcess() || session?.getState().sessionId !== before?.sessionId || !res.success || res.data == null)
			return;
		const state = withLatestUsage(res.data as RpcSessionState, session?.getState(), before?.nativeUsageUpdate);
		withSessionRuntime(tabId, () => {
			useModelStore.getState().setFromState(sessionModelState(state), selection);
			// Another model means another context window, so the usage ring has to
			// follow the switch even though the token count did not change.
			writeUsage(state);
		});
		return state;
	} catch {
		// Transient — the next hydration retries.
	}
}

function asModelInfo(value: unknown): ModelInfo | undefined {
	if (typeof value !== "object" || value === null) return undefined;
	const candidate = value as ModelInfo;
	return typeof candidate.provider === "string" ? concreteModel(candidate) : undefined;
}

/**
 * Apply an out-of-band authoritative model: the `set_model` response and
 * `config_update` frames both carry the sidecar's live model. This is the only
 * channel for a switch that emits no `model_changed` at all — re-selecting the
 * current provider+id is a no-op server-side, so without it a stale label can
 * never be corrected. A pick (`picked`) is the person's choice too: stock's `set_model` ends a fallback's stand-in.
 */
export function applyModelInfo(model: unknown, tabId: string | null, options?: { picked: true }): void {
	const info = asModelInfo(model);
	if (!info || !tabId) return;
	withSessionRuntime(tabId, () =>
		useModelStore.setState(
			options?.picked
				? {
						modelPick: Symbol(),
						model: info,
						chosenModel: null,
						claudeApiRoute: readClaudeApiRoute(Reflect.get(info, "claudeApiRoute")) ?? null,
					}
				: { model: info, modelPick: Symbol() },
		),
	);
}

type HydrationGuard = () => boolean;

/** Fetch the live goal state (get_goal) into the session store; clears when no goal is active. */
export async function syncGoal(tabId: string, command: TabCommand, isCurrent: HydrationGuard): Promise<boolean> {
	const before = withSessionRuntime(tabId, () => useSessionStore.getState());
	try {
		const res = await command({ type: "get_goal" });
		if (!isCurrent() || !res.success) return false;
		const current = withSessionRuntime(tabId, () => useSessionStore.getState());
		if (
			current.eventVersion !== before.eventVersion ||
			current.goal !== before.goal ||
			current.goalState !== before.goalState
		)
			return false;
		// get_goal wire payload is RpcGoalState; `data` crosses the bridge as unknown.
		const data = res.data as RpcGoalState | undefined;
		if (!data || typeof data.enabled !== "boolean") return false;
		withSessionRuntime(tabId, () => {
			if (data?.enabled !== true) {
				useSessionStore.setState({ goal: null, goalState: null });
				return;
			}
			useSessionStore.setState({
				goal: typeof data.objective === "string" ? { objective: data.objective } : null,
				goalState: { status: data.status },
			});
		});
		return true;
	} catch {
		// Transient — the next goal_updated event or hydration retries.
		return false;
	}
}

/**
 * Fetch the other sessions sharing the tab's checkout (`get_checkout_peers`); `checkout_peers` frames keep the value
 * current afterwards, and one that lands while this read is in flight wins. An omp without the method leaves it null.
 */
export async function syncCheckoutPeers(
	tabId: string,
	command: TabCommand,
	isCurrent: HydrationGuard,
): Promise<boolean> {
	const before = withSessionRuntime(tabId, () => useSessionStore.getState().checkoutPeers);
	try {
		const res = await command({ type: "get_checkout_peers" });
		if (!isCurrent() || !res.success) return false;
		// The RPC boundary is untyped; get_checkout_peers returns this contract.
		const data = res.data as { peers?: CheckoutPeers | null } | undefined;
		const peers = data?.peers;
		if (peers === undefined || withSessionRuntime(tabId, () => useSessionStore.getState().checkoutPeers) !== before)
			return false;
		withSessionRuntime(tabId, () => useSessionStore.setState({ checkoutPeers: peers }));
		return true;
	} catch {
		// unsupported_omp or transient: the next checkout_peers frame carries the value.
		return false;
	}
}

/** The session-store fields a next-prompt state (get_next_prompt / next_prompt_config) sets. */
export function nextPromptPatch(state: NextPromptState): Pick<SessionStore, "nextPrompt" | "nextPromptUnavailable"> {
	return {
		nextPrompt: state,
		nextPromptUnavailable: state.unavailable ? { reason: state.unavailable, detail: state.detail } : null,
	};
}

/** Fetch the built-in prompt suggestions' state (get_next_prompt) into the session store; an omp without
 * the feature answers unsupported_omp and the field stays null (legacy widget path). next_prompt_config follows. */
export async function syncNextPrompt(
	tabId: string,
	command: TabCommand,
	isCurrent: HydrationGuard,
	strict = false,
): Promise<boolean> {
	const before = withSessionRuntime(tabId, () => useSessionStore.getState().nextPrompt);
	const since = Date.now();
	try {
		const res = await command({ type: "get_next_prompt" });
		if (!isCurrent() || !res.success || !res.data) return false;
		const state = res.data as NextPromptState;
		if (
			strict &&
			(typeof state.suggestions !== "boolean" ||
				typeof state.inline !== "boolean" ||
				typeof state.legacyExtension !== "boolean" ||
				!state.requests)
		)
			return false;
		// The session's last suggestion: what this page missed while the frame could not reach it.
		const last = state.last;
		if (last)
			withSessionRuntime(tabId, () => {
				const session = useSessionStore.getState();
				const key = last.sessionFile || last.sessionId || session.sessionFile || session.sessionId;
				if (key) useNextPromptStore.getState().recordLast(key, last, since);
			});
		// A next_prompt_config frame that landed meanwhile is fresher than this reply.
		if (withSessionRuntime(tabId, () => useSessionStore.getState().nextPrompt) !== before) return false;
		// get_next_prompt wire payload is NextPromptState; `data` crosses the bridge as unknown.
		withSessionRuntime(tabId, () => {
			useSessionStore.setState(nextPromptPatch(state));
		});
		return true;
	} catch {
		// unsupported_omp or transient — next_prompt_config or the next hydration retries.
		return false;
	}
}

// 200 messages bounds the initial IPC/renderer work while retaining several
// recent turns. The bridge extends a page back to the start of its first run (transcript-page.ts), and main reads a
// heavier page again with fewer messages (local/sessions.ts BACKWARD_PAGE_BUDGET).
export const TRANSCRIPT_TAIL_LIMIT = 200;

/** Native lanes journal each step before agent_end. A steer can split even one running
 * turn across pages. Otherwise the live prefix survives reconciliation *after* the
 * tail, and its tools have no journal results when the tool store is rebuilt. */
async function includeLivePrefix(command: TabCommand, tail: MessagesPage, held: MessagesStore): Promise<MessagesPage> {
	if (!tail.previousEntryId || !held.historyRead || !held.liveMessages.length) return tail;
	const start = held.prevCursor ? held.historyStart : 0;
	if (start === undefined) return tail;
	const boundary = start + held.messages.length;
	if (tail.startIndex === undefined || tail.startIndex <= boundary) return tail;
	const live = new Set(held.liveMessages.flatMap(row => (row.entryId ? [row.entryId] : [])));
	const pages = [tail.messages];
	let page = tail;
	while (page.prevCursor && page.previousEntryId && page.startIndex !== undefined && page.startIndex > boundary) {
		const count = live.size;
		for (const row of page.messages) if (row.entryId) live.delete(row.entryId);
		// Follow only pages of this live run. Never walk unrelated history on a reconnect.
		if (!live.size || (live.size === count && !live.has(page.previousEntryId))) break;
		const response = await command({
			type: "get_transcript_page",
			cursor: page.prevCursor,
			limit: Math.min(TRANSCRIPT_TAIL_LIMIT, page.startIndex - boundary),
		});
		if (!response.success) throw new Error(response.error ?? "Transcript page could not be loaded");
		const older = response.data as MessagesPage;
		if (
			older.startIndex === undefined ||
			older.startIndex < boundary ||
			!older.messages.length ||
			older.startIndex + older.messages.length !== page.startIndex ||
			older.messages.at(-1)?.entryId !== page.previousEntryId
		) {
			// Leave the shown rows intact for the next probe if the journal changed between reads.
			throw new Error("Transcript changed during recovery");
		}
		pages.push(older.messages);
		page = older;
	}
	return page === tail
		? tail
		: {
				...tail,
				messages: pages.reverse().flat(),
				startIndex: page.startIndex,
				prevCursor: page.prevCursor,
				previousEntryId: page.previousEntryId,
			};
}

/**
 * The tail page, or `unchanged` when the rows `messages` holds came from the transcript as it still is: a tab switch or
 * hydration of an idle session then costs the omp a metadata read and the IPC almost nothing (`ifVersion`). Seeded
 * rows (a snapshot is a guess), a failed read and an empty store ask for the page.
 */
async function fetchTranscriptTail(command: TabCommand, messages?: StoreApi<MessagesStore>): Promise<RpcResponse> {
	const held = messages?.getState();
	const ifVersion =
		held?.tailVersion && held.restoredAt === null && held.pageError === null && held.messages.length > 0
			? held.tailVersion
			: undefined;
	const request = {
		type: "get_transcript_page" as const,
		fromEnd: true,
		limit: TRANSCRIPT_TAIL_LIMIT,
		...(ifVersion ? { ifVersion } : {}),
	};
	let response = await command(request);
	// A live commit between the metadata and tail reads invalidates that
	// snapshot, not the session. Re-read its newest page, never the full history.
	if (!response.success && response.code === "stale_cursor") response = await command(request);
	// `unchanged` vouches only for the rows the request was asked for. While it was in flight the store may have
	// dropped them (a hidden tab dehydrated) or taken a snapshot's guess instead (the tab shown again seeds its last
	// page): kept as "unchanged", the guess stayed on screen under "Updating…" and the live rows never came (#252).
	if (ifVersion && response.success && (response.data as MessagesPage | undefined)?.unchanged === true) {
		const now = messages?.getState();
		const stillHeld =
			now !== undefined &&
			now.restoredAt === null &&
			now.pageError === null &&
			now.messages.length > 0 &&
			now.tailVersion === ifVersion;
		if (!stillHeld) {
			const { ifVersion: _asked, ...full } = request;
			response = await command(full);
		}
	}
	const page = response.success ? (response.data as MessagesPage | undefined) : undefined;
	const current = messages?.getState();
	if (current && page?.messages?.length) {
		const joined = held ? await includeLivePrefix(command, page, held) : page;
		const data = await recoverPromptPictures(joined, current.liveMessages, current.messages);
		if (data !== page) return { ...response, data };
	}
	return response;
}

/**
 * Resolves in a task of its own right after the next frame paints. A history page
 * received (IPC, deserializing a few MB) and rendered in one task made the longest
 * task of a history scroll, and the frame that painted it the longest frame.
 */
function afterNextPaint(): Promise<void> {
	const { promise, resolve } = Promise.withResolvers<void>();
	requestAnimationFrame(() => setTimeout(resolve, 0));
	return promise;
}

/** A window that paints nothing (hidden, covered) runs no frame: rows never wait on one longer than this. */
const PICK_PAINT_CAP_MS = 100;

/**
 * The frame that shows a session just picked: its row, its chip and its pane. The stored rows are often here before
 * that frame, and laying them out first held the answer to the click back for as long as they take (#1009).
 */
function pickPainted(): Promise<void> {
	if (typeof requestAnimationFrame !== "function") return Promise.resolve();
	const { promise, resolve } = Promise.withResolvers<void>();
	const cap = setTimeout(resolve, PICK_PAINT_CAP_MS);
	void afterNextPaint().then(() => {
		clearTimeout(cap);
		resolve();
	});
	return promise;
}

function retainLoadedHistory(merged: AgentMessage[], current: AgentMessage[], page?: MessagesPage): AgentMessage[] {
	// A large turn can leave just the new prompt in the tail. If the host places the page
	// immediately after the loaded rows, append the page itself: merged can already include
	// the previous turn when it finished during the read (#1067).
	if (page?.previousEntryId && page.previousEntryId === current.at(-1)?.entryId) return [...current, ...page.messages];
	const firstId = merged[0]?.entryId;
	const overlap = firstId ? current.findIndex(message => message.entryId === firstId) : -1;
	return overlap > 0 ? [...current.slice(0, overlap), ...merged] : merged;
}

/**
 * Load the history page before the loaded transcript. The page is received, then
 * `prepare`'s jobs run one task each after that frame paints (work the commit
 * would otherwise do itself), then the page is committed in a task of its own
 * after the next paint, `beforePrepend` first.
 */
export async function loadOlderTranscript(
	tabId?: string,
	beforePrepend?: () => void,
	prepare?: (page: MessagesPage) => (() => void)[],
): Promise<boolean> {
	const runtime = tabId ? sessionRuntime(tabId) : focusedSessionRuntime();
	const store = tabId ? sessionRuntimeStore<MessagesStore>(tabId, "messages") : useMessagesStore;
	if (!store?.getState().prevCursor || store.getState().isLoadingPage) return false;
	const command = runtime?.command ?? activeTabCommand;
	const cursor = store.getState().prevCursor;
	const before = store.getState().messages;
	const tools = tabId ? sessionRuntimeStore<ToolsStore>(tabId, "tools") : useToolsStore;
	const beforeTools = tools?.getState().revision;
	store.setState({ isLoadingPage: true, pageError: null });
	try {
		let response = await command({ type: "get_transcript_page", cursor, limit: TRANSCRIPT_TAIL_LIMIT });
		if (!response.success && response.code === "stale_cursor")
			response = await (await import("./stale-page")).pageBefore(before[0]?.entryId, command, TRANSCRIPT_TAIL_LIMIT);
		if (!response.success) throw new Error(response.error ?? "Transcript page could not be loaded");
		const jobs = prepare?.(response.data as MessagesPage) ?? [];
		if (jobs.length > 0) await afterNextPaint();
		for (const job of jobs) {
			job();
			const { promise, resolve } = Promise.withResolvers<void>();
			setTimeout(resolve, 0);
			await promise;
		}
		await afterNextPaint();
		if ((tabId && sessionRuntime(tabId) !== runtime) || store.getState().messages[0] !== before[0]) return false;
		beforePrepend?.();
		const loaded = store.getState().messages;
		store.getState().prependPage(response.data as MessagesPage);
		const messages = store.getState().messages;
		const session = tabId ? sessionRuntimeStore<SessionStore>(tabId, "session") : useSessionStore;
		tools?.getState().prependMessages(messages.slice(0, messages.length - loaded.length), loaded, {
			turnIsLive: session?.getState().isStreaming === true,
			keepChangedSince: beforeTools,
		});
		return true;
	} catch (error) {
		store.setState({ pageError: error instanceof Error ? error.message : String(error) });
		// The banner says only that the page failed; the cause goes to gui-runtime.jsonl (4 Nov 2026: a paired host's
		// page failed on the Windows PC while that host restarted for an update, and nothing recorded why).
		reportRuntimeError("background-task", error, {
			details: { task: "transcript-page", tabId: tabId ?? null, cursor: cursor ?? null },
		});
		return false;
	} finally {
		store.setState({ isLoadingPage: false });
	}
}

const hydrationVersions = new WeakMap<SessionRuntime, number>();
/**
 * The newest hydration's baseline while its read is in flight, which rows seeded meanwhile move (`seedFromJournal`). It
 * holds the rows the tab showed: kept longer, a hidden tab whose rows were let go (lib/tab-dehydration.ts) keeps them.
 */
const hydrationBaselines = new WeakMap<SessionRuntime, HydrationBaseline>();
export const holdsHydrationBaselineForTest = (runtime: SessionRuntime): boolean => hydrationBaselines.has(runtime);
/** Bumped by `supersedeTabHydration`: a read answered by the process before it may not land. */
const restartGenerations = new WeakMap<SessionRuntime, number>();
let legacyHydrationVersion = 0;

/** A request belongs to the selected runtime and the instance of its process that received it. */
export function currentSessionProcess(tabId: string): () => boolean {
	const resolve = () => (tabId ? sessionRuntime(tabId) : focusedSessionRuntime());
	const runtime = resolve();
	const restarts = runtime && restartGenerations.get(runtime);
	return () => resolve() === runtime && (!runtime || restartGenerations.get(runtime) === restarts);
}

/** The stores one hydration writes: a tab runtime's own, or the focus-following hooks on the legacy path. */
interface HydrationStores {
	messages: StoreApi<MessagesStore> | null;
	session: StoreApi<SessionStore> | null;
	tools: StoreApi<ToolsStore> | null;
	model: StoreApi<ModelStore> | null;
}

/**
 * Captured before the fetch: committed agent_end rows arriving while the
 * transcript RPC is in flight must survive the merge in `commitHydration`.
 */
interface HydrationBaseline {
	messages: AgentMessage[];
	liveMessages: AgentMessage[];
	sessionId: string | undefined;
	eventVersion: number | undefined;
	runStatusVersion: number | undefined;
	nativeUsageUpdate: SessionStore["nativeUsageUpdate"] | undefined;
	toolsRevision: number | undefined;
	selection: ModelStore | undefined;
}

function captureHydrationBaseline({ messages, session, tools, model }: HydrationStores): HydrationBaseline {
	const transcript = messages?.getState();
	return {
		messages: transcript?.messages ?? [],
		liveMessages: transcript?.liveMessages ?? [],
		sessionId: session?.getState().sessionId,
		eventVersion: session?.getState().eventVersion,
		runStatusVersion: session?.getState().runStatusVersion,
		nativeUsageUpdate: session?.getState().nativeUsageUpdate,
		toolsRevision: tools?.getState().revision,
		selection: model?.getState(),
	};
}

interface HydrationCommit {
	stores: HydrationStores;
	before: HydrationBaseline;
	stateResult: PromiseSettledResult<RpcResponse>;
	messagesResult: PromiseSettledResult<RpcResponse>;
	/** False when the snapshot was fetched for a pane the user switched away from meanwhile. */
	focusUnchanged: boolean;
	command: TabCommand;
	/** A loss-recovery pass reads state only; ordinary attachment also subscribes. */
	subscribe?: boolean;
	applyState: (wire: RpcSessionState, turnStartedAt?: number) => void;
	/** Lands the event-free part of a snapshot that events outdated in flight. */
	applyEventlessState: (wire: RpcSessionState, selectionUntouched: boolean) => void;
}

/** Empty pages over rows a store shows that the session's own state speaks against: so many are asked for again at once. */
const EMPTY_PAGES_DOUBTED = 2;
/** How often in a row page and state both have to say a restarted agent's session is empty before its rows go. */
const EMPTY_PAGES_BELIEVED = 3;
/**
 * What the empty pages since a store's last read were: how many of the newest the state agreed with, and how many it did
 * not. Kept until a page lands: rows whose read failed (`restoredAt` null again) still wait for one.
 */
const emptyPages = new WeakMap<StoreApi<MessagesStore>, { agreed: number; doubted: number }>();

/** A read that failed is no answer: the empty pages before it are not in a row with the next one. */
function breakEmptyPages(messages: StoreApi<MessagesStore> | null | undefined): void {
	if (messages && (messages.getState().restoredAt !== null || emptyPages.has(messages)))
		emptyPages.set(messages, { agreed: 0, doubted: 0 });
}

/**
 * What an empty page over a conversation on screen means (#1009). `empty`: the state read beside it says the session
 * holds nothing (cleared, rewound) or is another one. Over rows waiting for a read (a restarted agent may answer before
 * it replayed the journal they came from) both have to say so three times in a row. `unread`: the state counts messages,
 * or could not be read. However often that comes, it is a read that failed: it never takes the rows away, nor counts
 * towards the three.
 */
function judgeEmptyPage(
	messages: StoreApi<MessagesStore>,
	wire: RpcSessionState | null,
	before: HydrationBaseline,
): "empty" | "ask" | "unread" {
	const shown = messages.getState();
	// Rows of a run that ended are on screen too before a page brings them.
	if (shown.messages.length === 0 && shown.liveMessages.every(isWaitingEcho)) return "empty";
	if (wire && before.sessionId && wire.sessionId !== before.sessionId) return "empty";
	const held = emptyPages.get(messages);
	const { agreed, doubted } = held ?? { agreed: 0, doubted: 0 };
	if (wire?.messageCount === 0) {
		const waiting = held !== undefined || shown.restoredAt !== null;
		if (!waiting || agreed + 1 >= EMPTY_PAGES_BELIEVED) return "empty";
		emptyPages.set(messages, { agreed: agreed + 1, doubted });
		return "ask";
	}
	emptyPages.set(messages, { agreed: 0, doubted: doubted + 1 });
	return doubted < EMPTY_PAGES_DOUBTED ? "ask" : "unread";
}

/**
 * Land a `get_state` + transcript-tail pair: the one commit path for tab and legacy hydration. False when the page has
 * to be asked for again (`judgeEmptyPage`): the rows on screen stay until it comes.
 */
function commitHydration({
	stores: { messages, session, tools, model },
	before,
	stateResult,
	messagesResult,
	focusUnchanged,
	command,
	subscribe = true,
	applyState,
	applyEventlessState,
}: HydrationCommit): boolean {
	const eventsUnchanged = session?.getState().eventVersion === before.eventVersion;
	// `get_state` is the only witness to a live turn. A failed read counts as not
	// live: a card left spinning never resolves, while a wrongly aborted card is
	// repaired by the next execution event.
	const snapshot =
		stateResult.status === "fulfilled" && stateResult.value.success
			? (stateResult.value.data as RpcSessionState | null)
			: null;
	const wire = snapshot && withLatestSnapshot(snapshot, session?.getState(), before);
	const stateIsStreaming = wire?.isStreaming === true;
	const stateIsIdle = wire != null && !stateIsStreaming;
	const page =
		messagesResult.status === "fulfilled" && messagesResult.value.success
			? (messagesResult.value.data as MessagesPage | undefined)
			: undefined;
	// An unchanged tail (`ifVersion`) leaves the rows this store holds as they are: they are the transcript's.
	const unchanged = page?.unchanged === true;
	const turnStartedAt = page
		? workTurnStartedAt(unchanged ? (messages?.getState().messages ?? []) : (page.messages ?? []))
		: undefined;

	if (eventsUnchanged && focusUnchanged && wire != null) {
		applyState(wire, turnStartedAt);
		// Mid-run attach (launch/reconnect/session switch while the agent is
		// streaming) missed the agent_start that arms the status row — re-arm
		// it like the TUI's ensureLoadingAnimation on guest attach, unless a
		// live marker already carries a more accurate start time. When content
		// is actively streaming the row stays hidden behind StreamingRows.
		if (wire.isStreaming && session?.getState().awaitingModelSince === null) {
			session.setState({ awaitingModelSince: Date.now() });
		}
		// Zombie settle: the run finished while this tab sat in the
		// background, so its message_end/agent_end never forwarded and the
		// restored bundle still paints partial assistant content. Clear only
		// those stream buffers here; the transcript merge below separately
		// removes delivered live rows while preserving an unsent local prompt.
		if (!wire.isStreaming) messages?.getState().clearStreaming();
		// Per-tab subagent subscription (F-HYDRATE), re-asserted on every
		// successful hydrate: the command channel routes to THIS tab's
		// sidecar. Tabs that report ready while active also subscribe via the
		// status handlers — this covers tabs that booted or settled in the
		// background, whose frames would otherwise stay silent on return.
		// Idempotent server-side. Best effort: a call a dropped link failed is asked again by the next hydrate.
		if (subscribe) void command({ type: "set_subagent_subscription", level: "progress" }).catch(() => undefined);
	} else if (focusUnchanged && wire != null) {
		const selection = model?.getState();
		applyEventlessState(
			wire,
			before.selection !== undefined && selection !== undefined && sameModelSelection(before.selection, selection),
		);
	}

	if (!focusUnchanged) return true;
	// The rows a snapshot seeded are a guess, not loaded history, also after a read of theirs failed: the live page
	// replaces them (rows with the same content keep their objects). Rows that were read once are history, waiting for
	// a restarted agent's page or not.
	const restored = !!messages && showsUnreadRows(messages.getState());
	const guessed = restored && !messages.getState().historyRead;
	const emptyPage =
		messages && page && !unchanged && !page.messages?.length ? judgeEmptyPage(messages, wire, before) : null;
	if (messages && emptyPage === "ask") {
		if (messages.getState().restoredAt === null) messages.setState({ restoredAt: Date.now() });
		return false;
	}
	if (messagesResult.status !== "fulfilled" || !messagesResult.value.success || emptyPage === "unread") {
		const failed = messagesResult.status === "fulfilled" ? messagesResult.value : null;
		const reason =
			messagesResult.status === "rejected"
				? messagesResult.reason instanceof Error
					? messagesResult.reason.message
					: String(messagesResult.reason)
				: (failed && !failed.success && failed.error) || "Transcript page could not be loaded";
		// The cause goes to gui-runtime.jsonl, as a history page's does: a paired host's 18.4 MB tail page refused by
		// the link left nothing but the banner on the Windows PC (4 Nov 2026). The probe asks again while it fails: said once.
		if (messages?.getState().pageError !== reason)
			reportRuntimeError("background-task", messagesResult.status === "rejected" ? messagesResult.reason : reason, {
				details: { task: "transcript-tail", code: (failed && !failed.success && failed.code) || null },
			});
		if (!emptyPage) breakEmptyPages(messages);
		// The "updating" hint never outlives the read. No page of the transcript is on screen: the failure is shown with
		// Retry, never an empty session and never a seed's last rows as the whole conversation. The liveness probe asks
		// again too (`showsUnreadRows`).
		if (messages && emptyPage)
			// Still waiting for their read, so the probe asks again, and pages the reader loaded stay with them.
			messages.setState({ pageError: reason });
		else if (messages && (restored || messages.getState().messages.length === 0))
			messages.setState({ restoredAt: null, historyRead: false, pageError: reason });
		return true;
	}
	if (messages) emptyPages.delete(messages);
	// An unchanged page also confirms the host has no missing rows after a re-attach.
	if (unchanged) {
		if (messages?.getState().reattachPending) messages.setState({ reattachPending: false });
	} else {
		const fetched = page?.messages ?? [];
		const current = messages?.getState().messages ?? [];
		const merged = mergeFetchedTranscript(fetched, before.messages, current, messages?.getState().liveMessages);
		const retained = guessed ? reuseSeededRows(merged, before.messages) : retainLoadedHistory(merged, current, page);
		const firstPage = !guessed && retained !== merged ? messages?.getState() : undefined;
		const prevCursor = firstPage ? firstPage.prevCursor : page?.prevCursor;
		messages?.getState().reconcileFetched(retained, !!prevCursor);
		messages?.setState({
			prevCursor,
			pageError: null,
			restoredAt: null,
			tailVersion: page?.version ?? null,
			historyStart: firstPage ? firstPage.historyStart : page?.startIndex,
			historyRead: true,
			reattachPending: false,
		});
	}
	if (eventsUnchanged && stateIsIdle && messages?.getState().liveMessages === before.liveMessages) {
		messages.getState().clearDeliveredLiveMessages();
	}
	// Always rebuild: a tab that returns mid-run has live events flowing,
	// but cards whose end events it missed in the background would spin
	// forever. Entries live events wrote during the fetch survive it.
	tools?.getState().hydrateMessages(messages?.getState().messages ?? [], {
		turnIsLive: eventsUnchanged ? stateIsStreaming : session?.getState().isStreaming === true,
		keepChangedSince: before.toolsRevision,
		// Which of the turn's calls ran when the state was read. Live events that overtook the read keep
		// their fresher entries (`keepChangedSince`); calls they never touched still wait as `pending`.
		runningCallIds: stateIsStreaming ? wire?.runningToolCallIds : undefined,
	});
	return true;
}

/** How soon an empty page over shown rows is asked for again. */
const EMPTY_PAGE_RETRY_MS = 500;

/**
 * A new agent process starts for the session on screen (a crash, a wake, an account switch): its rows stay as the guess
 * the new process's page replaces, instead of going and coming back (#1009). What only the old process knew goes: the
 * partial reply, and the calls it ran. A tab with no saved session has nothing a new process could bring back.
 */
export function keepRowsForRestart(tabId: string): boolean {
	const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
	const { messages, tools } = runtimeStores(tabId);
	const shown = messages?.getState();
	if (!messages || !shown || !tab || !transcriptKey(snapshotIdentity(tab))) return false;
	// Delivered rows the page has not brought yet are on screen too; a prompt still waiting for its delivery is not said.
	const liveMessages = shown.liveMessages.filter(message => !isWaitingEcho(message));
	if (shown.messages.length === 0 && liveMessages.length === 0) return false;
	emptyPages.delete(messages);
	messages.setState({
		...EMPTY_MESSAGE_STREAM,
		liveMessages,
		restoredAt: shown.restoredAt ?? Date.now(),
		tailVersion: null,
		pageError: null,
		isLoadingPage: false,
	});
	tools?.getState().reset();
	tools?.getState().hydrateMessages([...shown.messages, ...liveMessages], { turnIsLive: false });
	return true;
}

export async function hydrateLegacySession(fallbackName?: string, initialState?: RpcResponse): Promise<void> {
	const version = ++legacyHydrationVersion;
	const isCurrent = () => version === legacyHydrationVersion;
	// This path has no tab runtime to scope to, so its stores are resolved by
	// focus at apply time. Remember who we fetched for and refuse to write that
	// snapshot into a pane the user switched to while the RPC was in flight.
	const originRuntime = focusedSessionRuntime();
	const stores: HydrationStores = {
		messages: useMessagesStore,
		session: useSessionStore,
		tools: useToolsStore,
		model: useModelStore,
	};
	const before = captureHydrationBaseline(stores);
	const core = Promise.allSettled([
		initialState ? Promise.resolve(initialState) : activeTabCommand({ type: "get_state", brief: true }),
		fetchTranscriptTail(activeTabCommand, useMessagesStore),
	]);
	const subagents = useSubagentsStore.getState().refresh({ expect: isCurrent });
	const secondary = Promise.allSettled([
		syncGoal("", activeTabCommand, isCurrent),
		syncCheckoutPeers("", activeTabCommand, isCurrent),
		syncNextPrompt("", activeTabCommand, isCurrent),
		useQueueStore.getState().refresh(),
		useSettingsStore.getState().syncDisplaySettings(),
		useSettingsStore.getState().syncApproval(),
	]);
	const [stateResult, messagesResult] = await core;
	if (!isCurrent()) return;
	commitHydration({
		stores,
		before,
		stateResult,
		messagesResult,
		focusUnchanged: !originRuntime || focusedSessionRuntime() === originRuntime,
		command: activeTabCommand,
		applyState: (wire, startedAt) => applySessionState(wire, fallbackName, startedAt, before.selection),
		applyEventlessState: writeEventlessState,
	});
	await subagents;
	await secondary;
}

/** Reload every renderer store that belongs to the active sidecar session. */
export async function hydrateSession(fallbackName?: string): Promise<void> {
	const tabId = useTabsStore.getState().activeTabId;
	if (!tabId || !sessionRuntime(tabId)) return hydrateLegacySession(fallbackName);
	return hydrateTabSession(tabId, fallbackName);
}

/** The session a tab hydration was started for; undefined fields are not yet known. */
interface HydrationTarget {
	sessionId?: string;
	sessionPath?: string;
}

const inFlightHydrations = new WeakMap<SessionRuntime, { target: HydrationTarget; promise: Promise<void> }>();

function hydrationTarget(tabId: string): HydrationTarget {
	const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
	return { sessionId: tab?.sessionId, sessionPath: tab?.sessionPath };
}

/**
 * Hydrate a tab whose sidecar just became visible or ready, joining a
 * hydration of the same tab and session that is already in flight. Boot,
 * ⌘T, and tab switches raise several such signals at once (TAB_STATUS ready,
 * the full status channel, the GET_TABS fallback, the post-route check); each
 * would otherwise page the whole transcript again. Callers that just changed
 * the session's content (prompt, fork, tree navigation, compaction) must use
 * `hydrateTabSession`, whose fetch starts after their change.
 */
export function attachTabSession(tabId: string): Promise<void> {
	if (isTabClosed(tabId)) return Promise.resolve();
	const inFlight = inFlightHydrations.get(ensureTabRuntime(tabId));
	const target = hydrationTarget(tabId);
	// Same rule as `applyTabStatus`: a field only proves a session change once both sides know it.
	const sameSession =
		inFlight !== undefined &&
		(inFlight.target.sessionId === undefined ||
			target.sessionId === undefined ||
			inFlight.target.sessionId === target.sessionId) &&
		(inFlight.target.sessionPath === undefined ||
			target.sessionPath === undefined ||
			inFlight.target.sessionPath === target.sessionPath);
	return sameSession ? inFlight.promise : hydrateTabSession(tabId);
}

/**
 * Reload every renderer store belonging to one visible tab. Always starts a
 * fresh fetch, superseding any in-flight one; concurrent `attachTabSession`
 * calls join it.
 */
export function hydrateTabSession(tabId: string, fallbackName?: string): Promise<void> {
	return startTabHydration(tabId, fallbackName).then(() => undefined);
}

type RequiredRecoveryReads = "core" | "all";

/** Recover a missed event stream with reads only, reporting whether every required read succeeded. */
export function recoverTabSession(tabId: string, required: RequiredRecoveryReads = "all"): Promise<boolean> {
	return startTabHydration(tabId, undefined, required);
}

function startTabHydration(tabId: string, fallbackName?: string, required?: RequiredRecoveryReads): Promise<boolean> {
	if (isTabClosed(tabId)) return Promise.resolve(false);
	const runtime = ensureTabRuntime(tabId);
	const result = loadTabSession(tabId, runtime, fallbackName, required);
	const entry = { target: hydrationTarget(tabId), promise: result.then(() => undefined) };
	inFlightHydrations.set(runtime, entry);
	const release = () => {
		if (inFlightHydrations.get(runtime) === entry) inFlightHydrations.delete(runtime);
	};
	entry.promise.then(release, release);
	return result;
}

/**
 * The tab's omp process is going away (restart, crash, respawn on a session): every read already in
 * flight — a hydration, the agent_start re-sync, the runtime-less legacy hydration of the active tab —
 * answers from that process, so none may land and no hydration may be joined. Landing, its `get_state`
 * would end the restart's recovery (`applySessionState`) before the new process reports the fresh id of
 * an unsaved session, and the runtime replaced for that id would drop the composer's unsent draft.
 */
export function supersedeTabHydration(tabId: string): void {
	// The legacy path reads whichever tab main routes the window to: the active one.
	const activeTabId = useTabsStore.getState().activeTabId;
	if (activeTabId === null || activeTabId === tabId) legacyHydrationVersion++;
	const runtime = sessionRuntime(tabId);
	if (!runtime) return;
	hydrationVersions.set(runtime, (hydrationVersions.get(runtime) ?? 0) + 1);
	hydrationBaselines.delete(runtime);
	restartGenerations.set(runtime, (restartGenerations.get(runtime) ?? 0) + 1);
	inFlightHydrations.delete(runtime);
}

/** The stores a tab's runtime owns that a hydration (or a snapshot seed) writes. */
function runtimeStores(tabId: string): HydrationStores {
	return {
		messages: sessionRuntimeStore<MessagesStore>(tabId, "messages"),
		session: sessionRuntimeStore<SessionStore>(tabId, "session"),
		tools: sessionRuntimeStore<ToolsStore>(tabId, "tools"),
		model: sessionRuntimeStore<ModelStore>(tabId, "model"),
	};
}

/** What names a tab's transcript in the snapshot cache: its file, a file it is about to open, or its id. */
export function snapshotIdentity(tab: SessionTab) {
	return { sessionPath: tab.sessionPath ?? tab.pendingSessionPath, sessionId: tab.sessionId, device: tab.device };
}

/** The tab's last known page paints before the live read answers (a restored or re-opened session, a cold start). */
function seedFromSnapshot(
	tab: SessionTab,
	{ messages, session, tools, model }: HydrationStores,
	batch?: ModelSeedBatch,
): void {
	const tabId = tab.id;
	// The tab knows its folder before its omp reports one: the title bar's project and the sidebar's rows (and the
	// selected one) read it, so without it the first frame showed "Chats" and an empty list, a frame later the project.
	if (session && !session.getState().cwd && tab.cwd) session.setState({ cwd: tab.cwd });
	const identity = snapshotIdentity(tab);
	const key = transcriptKey(identity);
	if (model) seedModelStore(model, tab.device, key, batch);
	if (!messages) return;
	const rows = seedTranscript(messages, identity);
	if (key)
		transcriptProbe.set(tabId, {
			...transcriptProbe.get(tabId),
			seeded: { key, found: rows !== null, at: Date.now() },
		});
	// The tool cards derive from the rows: rebuilt, none of them waits for a result that is already in the rows.
	if (rows) tools?.getState().hydrateMessages(rows, { turnIsLive: false });
}

/**
 * Per tab, the transcript snapshot key it was last seeded from (and whether rows were there) and last written under,
 * for `empty-transcript-probe.ts`, which reads it only when a known session's pane shows no rows.
 */
export const transcriptProbe = new Map<
	string,
	{ seeded?: { key: string; found: boolean; at: number }; written?: { key: string; at: number } }
>();

/**
 * Its agent does not answer yet, so its transcript cannot either. A ready tab's own read waits only for the route, which
 * is a round trip of its own when the host is another computer.
 */
const awaitsTranscript = (tab: SessionTab): boolean =>
	tab.ghost === true ||
	tab.status === "starting" ||
	tab.status === "asleep" ||
	(Boolean(tab.botChatId) && (tab.needsAccount || tab.status === "error" || tab.status === "waiting")) ||
	(tab.status === "ready" && (tab.device !== undefined || webRuntime() !== null));

/**
 * A tab on screen that waits for its transcript and shows nothing (no snapshot knew its session) paints its newest stored
 * rows (lib/stored-tail.ts), as a snapshot's seed does: `restoredAt` set, never `historyRead`, replaced by the live
 * page. Rows that arrive once the tab closed, moved to another session or was read are dropped (#996).
 */
async function seedFromJournal(tab: SessionTab, key: string): Promise<void> {
	const { sessionPath } = snapshotIdentity(tab);
	const runtime = sessionRuntime(tab.id);
	if (!sessionPath || !runtime) return;
	// The open asked by the reference it was given; the tab may know its session by another name already.
	const [answer] = await Promise.all([
		storedTail(tab.pendingSessionPath ?? sessionPath, tab.device, tab.botChatId),
		tab.opening ? pickPainted() : undefined,
	]);
	const now = useTabsStore.getState().tabs.find(entry => entry.id === tab.id);
	if (!answer || !now || isTabClosed(tab.id) || sessionRuntime(tab.id) !== runtime) return;
	if (transcriptKey(snapshotIdentity(now)) !== key || now.device !== tab.device || now.botChatId !== tab.botChatId)
		return;
	const { messages, session, tools } = runtimeStores(tab.id);
	// A reference read again (the tab was away, the answer let go of) may lead elsewhere by now. The rows on screen are
	// still the first read's: its names stay with them, so a status naming another conversation takes them away.
	if (!runtime.readAs || !messages?.getState().messages.length)
		runtime.readAs = { sessionPaths: answer.sessionPaths, device: tab.device };
	if (!isTailOf(answer, now)) return;
	const rows = answer.messages;
	if (!messages || session?.getState().isStreaming || !seedStoredRows(messages, rows)) return;
	transcriptProbe.set(tab.id, {
		...transcriptProbe.get(tab.id),
		seeded: { key, found: true, at: Date.now() },
	});
	tools?.getState().hydrateMessages(rows, { turnIsLive: false });
	// A read already in flight took its baseline before these rows: against it they would look like rows a live event
	// appended meanwhile, and their tool cards like fresher ones.
	const before = hydrationBaselines.get(runtime);
	if (before && before.messages.length === 0) {
		before.messages = rows;
		before.toolsRevision = tools?.getState().revision;
	}
}

/**
 * Seed every tab the store lists as soon as it (or its session file) is known, not when its omp is ready: a tab
 * a relaunch restored, a session opened from the sidebar and a web page's tabs show their last rows at once.
 * Returns the unsubscribe.
 */
export function installTranscriptSeeding(): () => void {
	const done = new Map<string, string>();
	/** The session each tab on screen came with: asked once per showing, and never for a restart under the reader. */
	const asked = new Map<string, { key: string; path?: string; bot?: string; device?: string }>();
	const readJournals = () => {
		const state = useTabsStore.getState();
		const shown = new Set(visibleTabIds(state));
		for (const id of asked.keys()) if (!shown.has(id)) asked.delete(id);
		for (const tab of state.tabs) {
			if (!shown.has(tab.id) || isTabClosed(tab.id)) continue;
			const key = transcriptKey(snapshotIdentity(tab));
			if (!key) continue;
			const previous = asked.get(tab.id);
			const path = tab.pendingSessionPath ?? tab.sessionPath;
			const bot = tab.botChatId;
			const same = previous?.key === key && previous.device === tab.device;
			if (same && (!bot || (previous.bot === bot && previous.path === path))) continue;
			// An ordinary ready tab has already had its first showing. Do not start a read on restart.
			// A blocked Home may first acquire its bot identity in a later status push.
			if (!bot) asked.set(tab.id, { key, device: tab.device });
			// Rows a snapshot painted do not say where a reference leads: the read does (`SessionRuntime.readAs`).
			if (
				path &&
				awaitsTranscript(tab) &&
				(tab.openedAs || !runtimeStores(tab.id).messages?.getState().messages.length)
			) {
				// The short-lived prefetch cache knows the path and device but not the bot.
				if (same && previous.path === path && previous.bot !== bot) forgetStoredTail(path, tab.device);
				asked.set(tab.id, { key, path, bot, device: tab.device });
				void seedFromJournal(tab, key);
			}
		}
	};
	const run = (tabs: readonly SessionTab[]) => {
		const catalogs: ModelSeedBatch = new Map();
		for (const tab of tabs) {
			const key = transcriptKey(snapshotIdentity(tab));
			if (!key || done.get(tab.id) === key || isTabClosed(tab.id)) continue;
			done.set(tab.id, key);
			ensureTabRuntime(tab.id);
			seedFromSnapshot(tab, runtimeStores(tab.id), catalogs);
		}
	};
	/** What this module keeps by tab id, or for the session a closed tab showed, goes with the tab. */
	const forgetClosed = (tabs: readonly SessionTab[], previous: readonly SessionTab[]) => {
		const open = new Set(tabs.map(tab => tab.id));
		const gone = previous.filter(tab => !open.has(tab.id));
		if (gone.length === 0) return;
		const sessionOf = (tab: SessionTab) => `${tab.device ?? ""}\0${transcriptKey(snapshotIdentity(tab))}`;
		const shown = new Set(tabs.map(sessionOf));
		for (const tab of gone) {
			done.delete(tab.id);
			transcriptProbe.delete(tab.id);
			retryPendingTabs.delete(tab.id);
			// Another tab of the same session still wants its rows.
			if (shown.has(sessionOf(tab))) continue;
			const identity = snapshotIdentity(tab);
			releaseTranscriptSnapshot(identity);
			for (const path of [identity.sessionPath, tab.sessionPath, tab.pendingSessionPath])
				if (path) forgetStoredTail(path, tab.device);
		}
	};
	run(useTabsStore.getState().tabs);
	readJournals();
	return useTabsStore.subscribe((state, previous) => {
		if (state.tabs !== previous.tabs) {
			run(state.tabs);
			forgetClosed(state.tabs, previous.tabs);
		}
		if (state.tabs !== previous.tabs || state.activeTabId !== previous.activeTabId || state.split !== previous.split)
			readJournals();
	});
}

const watchedTranscripts = new WeakSet<SessionRuntime>();

/** Keep the tab's snapshot following its committed rows: one idle write per quiet moment, keyed by what the tab shows then. */
function watchTranscript(tabId: string, runtime: SessionRuntime, { messages, model }: HydrationStores): void {
	if (!messages || watchedTranscripts.has(runtime)) return;
	watchedTranscripts.add(runtime);
	let modelTimer: ReturnType<typeof setTimeout> | undefined;
	model?.subscribe((state, previous) => {
		if (state.availableModels === previous.availableModels && state.model === previous.model) return;
		clearTimeout(modelTimer);
		modelTimer = setTimeout(() => {
			const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
			if (tab && sessionRuntime(tabId) === runtime)
				writeModelSnapshot(tab.device, transcriptKey(snapshotIdentity(tab)), model.getState());
		}, MODEL_WRITE_DELAY_MS);
	});
	let timer: ReturnType<typeof setTimeout> | undefined;
	messages.subscribe((state, previous) => {
		if (state.messages === previous.messages || state.messages.length === 0) return;
		clearTimeout(timer);
		timer = setTimeout(() => {
			const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
			if (!tab || sessionRuntime(tabId) !== runtime) return;
			const key = writeTranscriptSnapshot(snapshotIdentity(tab), messages.getState().messages);
			if (key) transcriptProbe.set(tabId, { ...transcriptProbe.get(tabId), written: { key, at: Date.now() } });
		}, TRANSCRIPT_WRITE_DELAY_MS);
	});
}

async function loadTabSession(
	tabId: string,
	runtime: SessionRuntime,
	fallbackName: string | undefined,
	required?: RequiredRecoveryReads,
): Promise<boolean> {
	const readOnly = required !== undefined;
	const version = (hydrationVersions.get(runtime) ?? 0) + 1;
	hydrationVersions.set(runtime, version);
	const isCurrent = (): boolean => hydrationVersions.get(runtime) === version && sessionRuntime(tabId) === runtime;
	const stores = runtimeStores(tabId);
	const tab = useTabsStore.getState().tabs.find(entry => entry.id === tabId);
	if (tab) seedFromSnapshot(tab, stores);
	watchTranscript(tabId, runtime, stores);
	// Reads from the previous connection can still resolve on this same runtime.
	if (readOnly || stores.messages?.getState().reattachPending) stores.model?.setState({ modelPick: Symbol() });
	const before = captureHydrationBaseline(stores);
	hydrationBaselines.set(runtime, before);

	const coreResult = Promise.allSettled([
		runtime.command({ type: "get_state", brief: true }),
		fetchTranscriptTail(runtime.command, stores.messages ?? undefined),
	]);
	const subagentsResult = sessionRuntimeStore<SubagentsStore>(tabId, "subagents")
		?.getState()
		.refresh({ expect: isCurrent });
	const queue = sessionRuntimeStore<QueueStore>(tabId, "queue")?.getState();
	const settings = sessionRuntimeStore<SettingsStore>(tabId, "settings")?.getState();
	const secondaryResult = Promise.allSettled([
		// Goal state isn't on the get_state wire — fetch alongside so the
		// composer chip reflects an active goal after boot/session switches,
		// not only on goal_updated events.
		syncGoal(tabId, runtime.command, isCurrent),
		syncCheckoutPeers(tabId, runtime.command, isCurrent),
		syncNextPrompt(tabId, runtime.command, isCurrent, required === "all"),
		// Queue snapshot: queue_update frames keep it fresh afterwards;
		// get_queue is only the hydrate fallback (boot/reconnect/session
		// switch all land here). refresh() swallows its own failures.
		queue?.refresh(),
		// Project-scoped agent settings can differ between tab workspaces. The
		// settings store is per-tab (each runtime owns one bound to its own
		// command channel), so re-read this tab's sidecar on every hydrate; both
		// methods already reject stale out-of-order replies.
		settings?.syncDisplaySettings(),
		settings?.syncApproval(),
	]);
	const [stateResult, messagesResult] = await coreResult;
	// Nothing moves the baseline from here on: the commit below runs in this task. A newer read's own stays.
	if (hydrationBaselines.get(runtime) === before) hydrationBaselines.delete(runtime);
	if (!isCurrent()) return false;
	const stateData =
		stateResult.status === "fulfilled" && stateResult.value.success ? stateResult.value.data : undefined;
	const pageData =
		messagesResult.status === "fulfilled" && messagesResult.value.success ? messagesResult.value.data : undefined;
	const coreOk =
		!!stateData &&
		typeof stateData === "object" &&
		typeof (stateData as RpcSessionState).sessionId === "string" &&
		!!pageData &&
		typeof pageData === "object" &&
		((pageData as MessagesPage).unchanged === true || Array.isArray((pageData as MessagesPage).messages));
	// A failed recovery leaves what the pane shows as it is. A pane that shows neither rows nor a failure has nothing to
	// keep, and this read may have overtaken its first one: it lands like any first read, so a failure comes with Retry
	// instead of a skeleton that stays (#996).
	const held = stores.messages?.getState();
	const neverRead = !!held && !held.historyRead && held.pageError === null && held.messages.length === 0;
	if (readOnly && !coreOk && !neverRead) {
		breakEmptyPages(stores.messages);
		await subagentsResult;
		await secondaryResult;
		return false;
	}
	const landed = commitHydration({
		stores,
		before,
		stateResult,
		messagesResult,
		focusUnchanged: true,
		command: runtime.command,
		subscribe: !readOnly,
		applyState: (wire, startedAt) => {
			withSessionRuntime(tabId, () => {
				applySessionState(wire, fallbackName, startedAt, before.selection);
				// A view that joined after the retry saga started heard no auto_retry_start, and its status may have
				// come before this runtime existed: main's status for the tab has the saga.
				const saga = useTabsStore.getState().tabs.find(tab => tab.id === tabId)?.retrySaga;
				if (wire.isStreaming && saga && useSessionStore.getState().retryInfo === null)
					useSessionStore.setState({ retryInfo: sagaRetryInfo(saga, null) });
			});
			// An idle session has no retry outstanding, whatever end event was missed.
			if (!wire.isStreaming) retryPendingTabs.delete(tabId);
		},
		applyEventlessState: (wire, selectionUntouched) =>
			withSessionRuntime(tabId, () => writeEventlessState(wire, selectionUntouched)),
	});
	if (!landed)
		setTimeout(() => {
			if (isCurrent()) void hydrateTabSession(tabId, fallbackName);
		}, EMPTY_PAGE_RETRY_MS);

	// Subagents and secondary chips do not hold the transcript hostage. Their
	// requests still begin in parallel, but the core session can paint first.
	const subagentsOk = await subagentsResult;
	const secondary = await secondaryResult;
	if (required === "core") return isCurrent() && coreOk;
	return (
		isCurrent() &&
		coreOk &&
		subagentsOk === true &&
		secondary.every(result => result.status === "fulfilled" && result.value === true)
	);
}
