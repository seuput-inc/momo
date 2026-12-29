import type { StoreApi } from "zustand/vanilla";
import { codedError } from "../../shared/ipc-error-codes";
import type { IpcTabStatusPayload } from "../../shared/ipc-types";
import { restartCutsOf } from "../../shared/restart-cuts";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { sameSessionPath } from "../../shared/session-path-match";
import { translate } from "../lib/i18n";
import { type ComposerStore, createComposerStore } from "./composer";
import { createExtensionUiStore } from "./extension-ui";
import { createMessagesStore, type MessagesStore, transcriptRows } from "./messages";
import { createModelStore, type ModelStore } from "./model";
import { createQueueStore } from "./queue";
import { createSessionStore, type SessionStore } from "./session";
import {
	addRuntimeStore,
	deleteSessionRuntime,
	registerSessionRuntime,
	replacedSessionResponse,
	type SessionRuntime,
	sessionRuntime,
	sessionRuntimeStore,
} from "./session-runtime-context";
import { createSettingsStore } from "./settings";
import { createSubagentGraphStore } from "./subagent-graph";
import { createSubagentsStore, type SubagentsStore } from "./subagents";
import { deferTurn, tabForCommand, tabReady } from "./tab-ready-gate";
import { toastError } from "./toast";
import { createTodoStore } from "./todo";
import { createToolsStore } from "./tools";
import type { queueTurnSelection } from "./turn-selection";

// The picker loads the queue with its controls. Run settings can also request a speed
// before the picker has ever opened, so hold Enter from the start of that import.
let loadedSelection: typeof queueTurnSelection | undefined;
export function registerTurnSelection(queue: typeof queueTurnSelection) {
	loadedSelection = queue;
}

// The outbox can stay mounted across a disconnect, a retry and a late receipt.
const selectionListeners = new Set<() => void>();
export function onModelSelectionChange(listener: () => void): () => void {
	selectionListeners.add(listener);
	return () => selectionListeners.delete(listener);
}
function notifySelectionChange() {
	for (const listener of selectionListeners) listener();
}

// A backend switch can replace the runtime. A send made during it waits on either side of the handoff.
const switching = new Map<string, Promise<void>>();
export function holdTurnCommands(tabId: string, until: Promise<void>): void {
	switching.set(tabId, until);
	notifySelectionChange();
	const release = () => {
		if (switching.get(tabId) !== until) return;
		switching.delete(tabId);
		notifySelectionChange();
	};
	void until.then(release, release);
}

// Display rows are flat, but tool and surface ids start over in each journal.
type Rows = MessagesStore["messages"];
const handoffParts = new WeakMap<Rows, Rows[]>();
export function handoffJournals(rows: Rows): Rows[] {
	return handoffParts.get(rows) ?? [rows];
}

export function accountHandoffRows(previous: Rows, messages: Rows): Rows {
	if (!previous.length || !messages.length) return previous.length ? previous : messages;
	const rows = transcriptRows(messages, [], previous);
	handoffParts.set(rows, [...handoffJournals(previous), messages]);
	return rows;
}

// Losing the page's wait does not cancel a selection already in the host's
// per-tab queue. No further turn may use that runtime's old label until the
// host answers, or a newer pick commits. A rejected retry proves nothing
// about the earlier request.
type AccountHandoff = { accountId: string; rows: Rows };
type ModelRequest = { reconcile?: () => Promise<void>; handoff?: AccountHandoff };
const modelRequests = new WeakMap<SessionRuntime, ModelRequest[]>();
// The receipt and the pushed identity travel separately. A receipt can free
// the send gate while the renderer still shows the previous session file.
const confirmedHandoffs = new WeakMap<SessionRuntime, AccountHandoff>();

// An account switch can replace the runtime twice as the host publishes the new journal.
// Preserve only the identity, never the old runtime or an unrelated session in the same tab.
const handoffIds = new WeakMap<SessionRuntime, symbol>();
export function sharesAccountHandoff(before: SessionRuntime | null, after: SessionRuntime | null) {
	return !!before && !!after && handoffIds.has(before) && handoffIds.get(before) === handoffIds.get(after);
}

/** While the picker still owns the reply there is nothing for the person to do. */
export function modelSelectionState(tabId: string): "applying" | "unconfirmed" | null {
	if (switching.has(tabId)) return "applying";
	const runtime = sessionRuntime(tabId);
	return runtime && modelRequests.has(runtime) ? "unconfirmed" : null;
}

/** Background delivery must leave the item editable until the tab can accept a turn. */
export function modelSelectionPending(tabId: string): boolean {
	return modelSelectionState(tabId) !== null;
}

export function beginModelRequest(tabId: string, accountId?: string) {
	const runtime = sessionRuntime(tabId);
	const token: ModelRequest = {};
	// A candidate can report ready (and hydrate its empty journal) before
	// its new file reaches the tab list. Keep the loaded rows from before the pick.
	if (accountId && accountId !== tabForCommand(tabId)?.accountId) {
		const state = sessionRuntimeStore<MessagesStore>(tabId, "messages")?.getState();
		if (state) token.handoff = { accountId, rows: accountHandoffRows(state.handoff, state.messages) };
	}
	// A timed-out pick can still be refused while a retry is in front of it.
	// Remove each refusal in place so subsequent retries cannot revive it.
	const pending = (runtime && modelRequests.get(runtime)) ?? [];
	pending.push(token);
	if (runtime) modelRequests.set(runtime, pending);
	const owner = () => {
		const active = sessionRuntime(tabId);
		return active && modelRequests.get(active) === pending ? active : null;
	};
	const current = () => owner() !== null && pending.at(-1) === token;
	const clear = (active: SessionRuntime) => {
		modelRequests.delete(active);
		notifySelectionChange();
	};
	return {
		current,
		// A late success may be hidden behind a newer pick. Only a refusal
		// of that pick makes the earlier receipt relevant again.
		lateSuccess(reconcile: () => Promise<void>) {
			token.reconcile = reconcile;
			if (current()) void reconcile();
		},
		settle(committed: boolean) {
			const active = owner();
			if (!active) return;
			if (committed) {
				// A confirmed latest pick supersedes every earlier host mutation.
				if (current()) {
					if (token.handoff) confirmedHandoffs.set(active, token.handoff);
					clear(active);
				}
				return;
			}
			const wasCurrent = current();
			const index = pending.indexOf(token);
			if (index !== -1) pending.splice(index, 1);
			if (!pending.length) clear(active);
			else if (wasCurrent) void pending.at(-1)?.reconcile?.();
		},
	};
}

/**
 * Runtimes whose session a `new_session` of this window is replacing. The host names the new session (it has a file by
 * then) before it says that nobody wrote to it, so the runtime taking over learns here that no history is coming.
 */
const startingAnew = new WeakSet<SessionRuntime>();

const SESSION_CHANGING_COMMANDS = new Set<RpcCommand["type"]>([
	"new_session",
	"switch_session",
	"branch",
	"fork",
	"handoff",
	"fresh",
	"tan",
	"switch_leaf",
	"clear_context",
]);

/**
 * Hand the tab's subagents store the agents its transcript says a restart ended (`restartCuts`), now and whenever
 * the committed or live messages change: the one place the rule meets the roster, so every surface reading the
 * store (sidebar, Agents page, subagent panel, work lanes, a paired device's page) says the same.
 */
export function bindRestartCuts(messages: StoreApi<MessagesStore>, subagents: StoreApi<SubagentsStore>): void {
	const apply = (state: MessagesStore) => {
		const { agents, deliveredBy } = restartCutsOf(state.messages, state.liveMessages);
		subagents.getState().setRestartCuts(agents, deliveredBy);
	};
	messages.subscribe((state, previous) => {
		if (state.messages !== previous.messages || state.liveMessages !== previous.liveMessages) apply(state);
	});
	apply(messages.getState());
}

/** The desktop can serve reviews itself. Older hosts and model roles need the session bridge. */
export function supportsSessionRead(
	tabId: string,
	command: "get_model_roles" | "agent_control_review",
	tab = tabForCommand(tabId),
): boolean {
	if (tab?.needsAccount) return false;
	if (command === "agent_control_review" && tab?.agentControlReview) return true;
	if (tab?.backend) return tab.backend.kind === "omp";
	return sessionRuntimeStore<ModelStore>(tabId, "model")?.getState().nativeBackend !== true;
}

export function createTabRuntime(tabId: string): SessionRuntime {
	let generation = 0;
	const command = (rpcCommand: RpcCommand, timeoutMs?: number): Promise<RpcResponse> => {
		// An old dialog/continuation must not send a mutation to this tab's new owner.
		if (sessionRuntime(tabId) !== runtime) return Promise.resolve(replacedSessionResponse(rpcCommand));
		const submitsTurn =
			rpcCommand.type === "prompt" ||
			rpcCommand.type === "steer" ||
			rpcCommand.type === "follow_up" ||
			rpcCommand.type === "abort_and_prompt" ||
			rpcCommand.type === "retry";
		// Hydration reasserts progress; keep events while an inline surface owns a lease.
		if (
			rpcCommand.type === "set_subagent_subscription" &&
			rpcCommand.level === "progress" &&
			(sessionRuntimeStore<SubagentsStore>(tabId, "subagents")?.getState().eventConsumers ?? 0) > 0
		) {
			rpcCommand = { ...rpcCommand, level: "events" };
		}
		const changesSession = SESSION_CHANGING_COMMANDS.has(rpcCommand.type);
		if (changesSession) {
			generation++;
			confirmedHandoffs.delete(runtime);
			for (const request of modelRequests.get(runtime) ?? []) request.handoff = undefined;
		}
		const requestGeneration = generation;
		const origin = sessionRuntimeStore<SessionStore>(tabId, "session")?.getState().sessionId;
		const handoff = submitsTurn && switching.get(tabId);
		const ready = handoff
			? handoff.then(() => (sessionRuntime(tabId) === runtime ? (tabReady(tabId) ?? undefined) : undefined))
			: tabReady(tabId);
		const dispatch = async (): Promise<RpcResponse> => {
			if (sessionRuntime(tabId) !== runtime) return replacedSessionResponse(rpcCommand);
			if (submitsTurn && modelRequests.has(runtime))
				throw codedError("model_selection_unconfirmed", "Model selection was not confirmed");
			if (
				(rpcCommand.type === "get_model_roles" || rpcCommand.type === "agent_control_review") &&
				!supportsSessionRead(tabId, rpcCommand.type)
			) {
				return {
					type: "response",
					command: rpcCommand.type,
					success: true,
					data: rpcCommand.type === "get_model_roles" ? { roles: [] } : null,
				};
			}
			const startsAnew = rpcCommand.type === "new_session";
			if (startsAnew) startingAnew.add(runtime);
			let response: RpcResponse | undefined;
			try {
				response = await window.omp.rpc.commandForTab(tabId, rpcCommand, timeoutMs);
			} finally {
				// Refused, cancelled or lost: whatever replaces this runtime later is not that new session.
				if (startsAnew && !(response?.success && !(response.data as { cancelled?: boolean } | null)?.cancelled))
					startingAnew.delete(runtime);
			}
			// Session metadata can retire a runtime before the host's receipt arrives. A turn
			// acknowledgement still belongs to its sender. Only stale reads must be discarded.
			if (changesSession || submitsTurn) return response;
			if (
				requestGeneration !== generation ||
				sessionRuntime(tabId) !== runtime ||
				(origin && sessionRuntimeStore<SessionStore>(tabId, "session")?.getState().sessionId !== origin)
			) {
				return {
					...replacedSessionResponse(rpcCommand),
					code: response.success ? "rpc_delivery_unknown" : response.code,
				};
			}
			return response;
		};
		if (!ready) return dispatch();
		return submitsTurn ? deferTurn(tabId, ready, dispatch) : ready.then(dispatch);
	};

	const runtime: SessionRuntime = { tabId, command, stores: new Map() };
	addRuntimeStore(runtime, "composer", createComposerStore(tabId));
	addRuntimeStore(runtime, "extensionUi", createExtensionUiStore());
	const messages = createMessagesStore();
	const subagents = createSubagentsStore(command);
	bindRestartCuts(messages, subagents);
	addRuntimeStore(runtime, "messages", messages);
	const model = createModelStore(command, async speed => {
		if (sessionRuntime(tabId) !== runtime) return;
		if (loadedSelection) loadedSelection(tabId, { speed });
		else {
			const requested = generation;
			const loading: Promise<void> = import("./turn-selection")
				.catch(error => {
					toastError({ title: translate("modelPicker.failed"), error });
					throw codedError("model_selection_unconfirmed", "Could not load model controls");
				})
				.then(({ queueTurnSelection }) => {
					if (sessionRuntime(tabId) !== runtime || generation !== requested)
						throw codedError("model_selection_unconfirmed", "Session changed");
					queueTurnSelection(tabId, { speed });
					const pending = switching.get(tabId);
					if (pending !== loading) return pending;
				});
			holdTurnCommands(tabId, loading);
			await loading.catch(() => {});
		}
		if (!model.getState().nextTurn) return;
		await new Promise<void>(resolve => {
			const off = model.subscribe(state => {
				if (state.nextTurn) return;
				off();
				resolve();
			});
		});
	});
	addRuntimeStore(runtime, "model", model);
	addRuntimeStore(runtime, "queue", createQueueStore(command));
	addRuntimeStore(runtime, "session", createSessionStore());
	addRuntimeStore(runtime, "settings", createSettingsStore(command));
	addRuntimeStore(runtime, "subagentGraph", createSubagentGraphStore());
	addRuntimeStore(runtime, "subagents", subagents);
	addRuntimeStore(runtime, "todo", createTodoStore());
	addRuntimeStore(runtime, "tools", createToolsStore());
	return registerSessionRuntime(runtime);
}

export function ensureTabRuntime(tabId: string): SessionRuntime {
	return sessionRuntime(tabId) ?? createTabRuntime(tabId);
}

/** A restart or the account handoff requested in this tab continues the same conversation. */
export function replaceTabRuntime(tabId: string, next?: IpcTabStatusPayload): SessionRuntime {
	const previous = sessionRuntime(tabId);
	const recovering = previous?.recovering;
	const pending = previous && modelRequests.get(previous);
	const tab = tabForCommand(tabId);
	const request = pending?.findLast(item => item.handoff?.accountId === next?.accountId);
	const candidate = request?.handoff ?? (previous && confirmedHandoffs.get(previous));
	const handoff =
		next &&
		tab &&
		candidate &&
		candidate.accountId === next.accountId &&
		tab.device === next.device &&
		(!next.cwd || !tab.cwd || sameSessionPath(tab.cwd, next.cwd))
			? candidate
			: null;
	const composer = recovering || handoff ? sessionRuntimeStore<ComposerStore>(tabId, "composer") : null;
	deleteSessionRuntime(tabId);
	const runtime = createTabRuntime(tabId);
	runtime.recovering = recovering;
	if (previous && startingAnew.has(previous))
		sessionRuntimeStore<MessagesStore>(tabId, "messages")?.setState({ historyRead: true });
	if (handoff && previous) {
		const identity = handoffIds.get(previous) ?? Symbol();
		handoffIds.set(previous, identity);
		handoffIds.set(runtime, identity);
		// The journal is new. The native handoff alone supplies history to the
		// first prompt. Keep the send gate until the actual receipt, even here.
		if (pending) modelRequests.set(runtime, pending);
		// The pool releases the old file before the new process reports its id.
		if (tab?.sessionId && next?.sessionId === tab.sessionId) {
			if (!request) confirmedHandoffs.set(runtime, handoff);
		} else if (request) request.handoff = undefined;
		// Lane::on_agent_started already seeds CLI and Direct API transcripts.
		// Only stock OMP (also the default for an absent backend) needs display rows.
		if ((next?.backend?.kind ?? "omp") === "omp") {
			sessionRuntimeStore<MessagesStore>(tabId, "messages")?.setState({ handoff: handoff.rows });
		}
	}
	if (composer) {
		// The pending send still owns this draft. Its ACK/failure must settle into
		// the recovered task even when an unsaved Core session gets a fresh id.
		addRuntimeStore(runtime, "composer", composer);
	}
	return runtime;
}
