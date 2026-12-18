import { codedError } from "../../shared/ipc-error-codes";
import type { AccountModelRef } from "../../shared/orchestration";
import type { ModelInfo, RpcThinkingLevelState, ThinkingLevel } from "../../shared/rpc-types";
import { translate } from "../lib/i18n";
import { createTabRpc, type TabRpc } from "../lib/tab-rpc";
import { type ModelStore, useModelStore } from "./model";
import { type SessionStore, useSessionStore } from "./session";
import { sessionRuntime, sessionRuntimeStore } from "./session-runtime-context";
import { READY_WAIT_CAP_MS } from "./tab-ready-gate";
import { holdTurnCommands } from "./tab-runtime";
import { isTabClosed, useTabsStore } from "./tabs";
import { toastError } from "./toast";

type Effort = ThinkingLevel | "auto";

export interface TurnModel {
	model: ModelInfo;
	selection?: AccountModelRef;
	auto?: boolean;
	nativeBackend: boolean;
	levels?: ThinkingLevel[];
	/** The batch can expire while a model change or its prerequisite is in flight. */
	apply(signal: AbortSignal): Promise<boolean | "busy">;
}

export interface TurnSelection {
	target?: TurnModel;
	effort?: Effort;
}

export const pickerLevels = (s: ModelStore) => s.nextTurn?.target?.levels ?? s.availableThinkingLevels;
export const pickerNative = (s: ModelStore) => s.nextTurn?.target?.nativeBackend ?? s.nativeBackend;
export const pickerEffort = (s: ModelStore) => s.nextTurn?.effort ?? s.thinkingConfigured ?? s.thinkingLevel;

/** Always use the receipt: the destination model may clamp the requested level. */
export async function applyEffort(
	tabId: string | null,
	rpc: TabRpc,
	level: Effort,
	signal?: AbortSignal,
): Promise<void> {
	const model = sessionRuntimeStore<ModelStore>(tabId, "model");
	const fallbackId = useTabsStore.getState().activeTabId;
	const sessionId = useSessionStore.getState().sessionId;
	try {
		const res = await rpc.setThinkingLevel(level);
		if (signal?.aborted) return;
		if (!res.success) throw res;
		const state = res.data as RpcThinkingLevelState | undefined;
		if (
			!state ||
			(!model &&
				(useTabsStore.getState().activeTabId !== fallbackId || useSessionStore.getState().sessionId !== sessionId))
		)
			return;
		(model ?? useModelStore).setState({
			thinkingLevel: state.thinkingLevel,
			thinkingConfigured: state.thinkingConfigured,
			thinkingAutoResolved: undefined,
		});
	} catch (error) {
		if (!signal?.aborted) toastError({ title: translate("input.thinking.failed"), error });
	}
}

export function selectionMatches(
	live: { accountId?: string | null; model?: ModelInfo | null } | null | undefined,
	selection: AccountModelRef,
): boolean {
	return (
		live?.accountId === selection.accountId &&
		live.model?.id === selection.modelId &&
		(live.model.subProvider ?? null) === (selection.subProvider ?? null)
	);
}

/**
 * The overlay lives on the originating runtime, outside the authoritative get_state snapshot.
 * A hidden tab gets its idle reading from applyTabRun even when no agent_end is forwarded.
 */
export function queueTurnSelection(
	tabId: string | null,
	change: { target: TurnModel | undefined } | { effort: Effort },
	hostBusy = false,
): boolean {
	const runtime = sessionRuntime(tabId);
	const session = sessionRuntimeStore<SessionStore>(tabId, "session") ?? useSessionStore;
	const model = sessionRuntimeStore<ModelStore>(tabId, "model") ?? useModelStore;
	const busy = () => {
		const state = session.getState();
		return (
			state.isStreaming ||
			state.isCompacting ||
			useTabsStore.getState().tabs.some(t => t.id === tabId && t.status === "running")
		);
	};
	const before = model.getState();
	if (!hostBusy && !busy() && !before.nextTurn) return false;
	const next = { ...before.nextTurn, ...change };
	if (!next.target && next.effort === (before.thinkingConfigured ?? before.thinkingLevel)) next.effort = undefined;
	if (!next.target && !next.effort) {
		model.setState({ nextTurn: null });
		return true;
	}
	model.setState({ nextTurn: next });
	if (before.nextTurn) return true;

	const origin = session.getState().sessionId;
	const current = () =>
		sessionRuntime(tabId) === runtime &&
		(!tabId || !isTabClosed(tabId)) &&
		(!origin || session.getState().sessionId === origin) &&
		(runtime || useTabsStore.getState().activeTabId === tabId || !tabId) &&
		!session.getState().switchPending;
	let applying = false;
	const flush = async () => {
		applying = true;
		// Bound the batch even without a waiting send. A lost selection reply
		// must not keep this tab's future picks and prompts behind it forever.
		const deadline = Promise.withResolvers<never>();
		const controller = new AbortController();
		const timer = setTimeout(() => {
			controller.abort();
			deadline.reject(codedError("sidecar_not_ready", "The session did not confirm the turn selection"));
		}, READY_WAIT_CAP_MS);
		try {
			// Reduce the whole batch first. An immediate retry can follow agent_end.
			await Promise.resolve();
			let applied: TurnModel | undefined;
			while (current()) {
				if (busy()) return;
				const pick = model.getState().nextTurn;
				if (!pick) return;
				const version = session.getState().runStatusVersion;
				let result: boolean | "busy" = true;
				if (pick.target && pick.target !== applied) {
					// Treat a lost reply like a refused pick. A different account
					// selected in the meantime still has to run before the prompt.
					result = await Promise.race([
						pick.target.apply(controller.signal).catch(error => {
							if (!controller.signal.aborted) toastError({ title: translate("modelPicker.failed"), error });
							return false;
						}),
						deadline.promise,
					]);
				}
				if (result === "busy") {
					// The host may still be settling after agent_end. Don't miss a ready
					// reading that arrived while its refusal was in flight.
					if (session.getState().runStatusVersion === version) return;
					continue;
				}
				if (result) applied = pick.target;
				const latest = model.getState().nextTurn;
				if (!latest) return;
				if (latest.target !== pick.target) continue;
				if (!result || !latest.effort || pick.target?.levels?.length === 0 || (tabId && isTabClosed(tabId))) break;
				const destination = sessionRuntime(tabId);
				// Only a verified model handoff may carry the effort into a replacement runtime.
				const selection = pick.target?.selection;
				const live = sessionRuntimeStore<ModelStore>(tabId, "model")?.getState();
				if (
					current() ||
					(destination && destination !== runtime && selection && selectionMatches(live, selection))
				) {
					const rpc = destination ? createTabRpc(destination.command) : window.omp.rpc;
					await Promise.race([applyEffort(tabId, rpc, latest.effort, controller.signal), deadline.promise]);
					// A picker can still replace the model or effort during its RPC.
					if (model.getState().nextTurn !== latest) continue;
				}
				break;
			}
			model.setState({ nextTurn: null });
		} catch (error) {
			model.setState({ nextTurn: null });
			toastError({ title: translate("modelPicker.failed"), error });
			// A pending send belongs to this selection. Restore its draft on
			// timeout instead of silently sending it to an unconfirmed account.
			if (tabId && controller.signal.aborted) throw error;
		} finally {
			clearTimeout(timer);
			applying = false;
		}
	};
	const whenIdle = () => {
		if (applying) return;
		if (!current()) {
			model.setState({ nextTurn: null });
			return;
		}
		if (busy()) return;
		const done = flush();
		if (tabId) holdTurnCommands(tabId, done);
	};
	const off = session.subscribe(whenIdle);
	const reset = model.subscribe(state => {
		if (!state.nextTurn) {
			off();
			reset();
		}
	});
	// A pick made while the tab looked idle can receive "busy" after the host's
	// final ready push. Recheck once now, then wait for a new status on refusal.
	if (hostBusy) whenIdle();
	return true;
}
