import { codedError } from "../../shared/ipc-error-codes";
import type { AccountModelRef } from "../../shared/orchestration";
import type { ModelInfo, RpcThinkingLevelState, ThinkingLevel } from "../../shared/rpc-types";
import { hydrateSession, hydrateTabSession, refreshSessionState } from "../hooks/session-hydration";
import { liveModelRoute } from "../lib/coordinator-selection";
import { translate } from "../lib/i18n";
import { createTabRpc, type TabRpc } from "../lib/tab-rpc";
import { type ModelStore, type SpeedMode, useModelStore } from "./model";
import { useRemoteStore } from "./remote";
import { type SessionStore, useSessionStore } from "./session";
import { sessionRuntime, sessionRuntimeStore } from "./session-runtime-context";
import { READY_WAIT_CAP_MS } from "./tab-ready-gate";
import { holdTurnCommands, modelSelectionPending, sharesAccountHandoff } from "./tab-runtime";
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
	speed?: SpeedMode;
}

/** The conversation is longer than `model` holds and its backend compacts on request. One that does not makes its own room. */
export const outgrows = (
	model: { contextWindow?: number | null } | undefined,
	{ canCompact, contextUsage }: Pick<SessionStore, "canCompact" | "contextUsage">,
) => canCompact && !!model?.contextWindow && (contextUsage?.tokens ?? 0) > model.contextWindow;

export const pickerLevels = (s: ModelStore) => s.nextTurn?.target?.levels ?? s.availableThinkingLevels;
export const pickerNative = (s: ModelStore) => s.nextTurn?.target?.nativeBackend ?? s.nativeBackend;
export const pickerEffort = (s: ModelStore) => s.nextTurn?.effort ?? s.thinkingConfigured ?? s.thinkingLevel;

/** Always use the receipt: the destination model may clamp the requested level. */
async function applyEffort(tabId: string | null, rpc: TabRpc, level: Effort, signal?: AbortSignal): Promise<boolean> {
	const model = sessionRuntimeStore<ModelStore>(tabId, "model");
	const before = (model ?? useModelStore).getState();
	const fallbackId = useTabsStore.getState().activeTabId;
	const sessionId = useSessionStore.getState().sessionId;
	try {
		const res = await rpc.setThinkingLevel(level);
		if (signal?.aborted) return false;
		if (!res.success) throw res;
		const state = res.data as RpcThinkingLevelState | undefined;
		if (
			!state ||
			(!model &&
				(useTabsStore.getState().activeTabId !== fallbackId || useSessionStore.getState().sessionId !== sessionId))
		)
			return false;
		const current = (model ?? useModelStore).getState();
		if (before.modelPick !== current.modelPick) return false;
		// Our own event may precede the receipt. A different selection wins, including Auto's resolution.
		if (before.effortPick !== current.effortPick)
			return (
				(current.thinkingConfigured ?? current.thinkingLevel) === (state.thinkingConfigured ?? state.thinkingLevel)
			);
		(model ?? useModelStore).setState({
			effortPick: Symbol(),
			thinkingLevel: state.thinkingLevel,
			thinkingConfigured: state.thinkingConfigured,
			thinkingAutoResolved: undefined,
		});
		return true;
	} catch (error) {
		if (!signal?.aborted) toastError({ title: translate("input.thinking.failed"), error });
		return false;
	}
}

export function selectionMatches(
	live: { accountId?: string | null; model?: ModelInfo | null } | null | undefined,
	selection: AccountModelRef,
	ompOwner?: string,
): boolean {
	// Stock get_state identifies the route by provider. Only the pool knows
	// which registered OMP profile owns the process that answered.
	if (ompOwner && ompOwner !== selection.accountId) return false;
	return (
		(live?.accountId ?? ompOwner) === selection.accountId &&
		live?.model?.id === selection.modelId &&
		(liveModelRoute(live.model, !!ompOwner) ?? null) === (selection.subProvider ?? null)
	);
}

// A tab may replace its runtime during a successful handoff. Scope the deadline to
// the tab and its connection instead, including the read that refreshes the chip.
const inFlight = new Map<string, (error: Error) => void>();
function selectionDeadline(tabId: string | null) {
	const controller = new AbortController();
	let expired: PromiseWithResolvers<never> | undefined;
	const cancel = (error: Error) => {
		controller.abort(error);
		expired?.reject(error);
	};
	if (tabId) {
		inFlight.get(tabId)?.(codedError("model_selection_unconfirmed", "A newer selection replaced this pick"));
		inFlight.set(tabId, cancel);
	}
	const timer = setTimeout(
		() => cancel(codedError("model_selection_unconfirmed", "The session did not confirm the turn selection")),
		READY_WAIT_CAP_MS,
	);
	const device = useTabsStore.getState().tabs.find(tab => tab.id === tabId)?.device;
	const off =
		device &&
		useRemoteStore.subscribe(({ state, awaitingReconnectState }) => {
			if (awaitingReconnectState || !state?.hosts.some(host => host.deviceId === device && host.state === "online"))
				cancel(codedError("remote_offline", "The host disconnected during model selection"));
		});
	return {
		signal: controller.signal,
		wait<T>(work: Promise<T>) {
			expired ??= Promise.withResolvers<never>();
			if (controller.signal.aborted) expired.reject(controller.signal.reason);
			return Promise.race([expired.promise, work]);
		},
		dispose() {
			clearTimeout(timer);
			if (off) off();
			if (tabId && inFlight.get(tabId) === cancel) inFlight.delete(tabId);
		},
	};
}

function refuseUnsentTurn(): never {
	throw codedError("model_selection_unconfirmed", "Model selection was not confirmed");
}

const idlePicks = new Map<string, { result: Promise<boolean | "busy">; selection?: AccountModelRef }>();

/** Idle picks have no nextTurn overlay. They still own any send made before the
 * reply, even if the person dismissed the picker and returned to the composer. */
export function applyModelSelection(tabId: string | null, apply: TurnModel["apply"], selection?: AccountModelRef) {
	const deadline = selectionDeadline(tabId);
	const result = deadline.wait(apply(deadline.signal)).finally(() => {
		deadline.dispose();
		if (tabId && idlePicks.get(tabId)?.result === result) idlePicks.delete(tabId);
	});
	if (tabId) {
		idlePicks.set(tabId, { result, selection });
		// A transport timeout belongs to the pick. The prompt never left the
		// page, so sendWithReceipt must not try to recover it as a lost send.
		holdTurnCommands(
			tabId,
			result.then(confirmed => {
				if (confirmed !== true) refuseUnsentTurn();
			}, refuseUnsentTurn),
		);
	}
	return result;
}

/**
 * The overlay lives on the originating runtime, outside the authoritative get_state snapshot.
 * A hidden tab gets its idle reading from applyTabRun even when no agent_end is forwarded.
 * Every picker's switch passes here first, so a pick the conversation outgrew waits here, idle or not, for a compaction.
 */
export function queueTurnSelection(
	tabId: string | null,
	change: { target: TurnModel; original?: boolean } | { effort: Effort } | { speed: SpeedMode },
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
	// Speed alone can change during a turn. A model or effort still waits for idle.
	const mustWait = () => {
		const pick = model.getState().nextTurn;
		return busy() && !(pick?.speed && !pick.target && !pick.effort);
	};
	const before = model.getState();
	const tooLong = "target" in change && !change.original && outgrows(change.target.model, session.getState());
	if ("target" in change && !hostBusy && !tooLong && !busy() && !before.nextTurn) return false;
	const next = { ...before.nextTurn };
	if ("target" in change) {
		// Returning to the live choice cancels a queued pick only before dispatch.
		// Once the host can commit it, explicitly switch back before releasing Enter.
		next.target = change.original && !(tabId && modelSelectionPending(tabId)) ? undefined : change.target;
	} else if ("speed" in change) next.speed = change.speed;
	else next.effort = change.effort;
	if (
		!next.target &&
		!(tabId && modelSelectionPending(tabId)) &&
		next.effort === (before.thinkingConfigured ?? before.thinkingLevel)
	)
		next.effort = undefined;
	if (!next.target && !next.effort && !next.speed) {
		model.setState({ nextTurn: null });
		return true;
	}
	model.setState({ nextTurn: next });
	if (before.nextTurn) return true;

	const origin = session.getState().sessionId;
	let handoff: AccountModelRef | undefined;
	const current = () => {
		if (tabId && isTabClosed(tabId)) return false;
		const active = sessionRuntime(tabId);
		if (active !== runtime) {
			// An effort chosen during an idle account switch still belongs to this conversation.
			const live = sessionRuntimeStore<ModelStore>(tabId, "model")?.getState();
			return (
				!!handoff && sharesAccountHandoff(runtime, active) && !live?.nextTurn && selectionMatches(live, handoff)
			);
		}
		return (
			(!origin || session.getState().sessionId === origin) &&
			(runtime || useTabsStore.getState().activeTabId === tabId || !tabId) &&
			!session.getState().switchPending
		);
	};
	let applying = false;
	let compactedFor: TurnModel | undefined;
	let waitForStatus: PromiseWithResolvers<void> | undefined;
	const flush = async () => {
		let refused = false;
		let compacted = false;
		let deadline = selectionDeadline(tabId);
		try {
			// Reduce the whole batch first. An immediate retry can follow agent_end.
			await Promise.resolve();
			let applied: TurnModel | undefined;
			while (current()) {
				deadline.signal.throwIfAborted();
				if (mustWait()) return;
				const pick = model.getState().nextTurn;
				if (!pick) return;
				if (
					pick.target &&
					pick.target !== applied &&
					pick.target !== compactedFor &&
					outgrows(pick.target.model, session.getState())
				) {
					compactedFor = pick.target;
					// A compaction takes minutes, and the deadline is the switch's own.
					deadline.dispose();
					const fits = await (await import("./make-room")).makeRoom(tabId, session);
					deadline = selectionDeadline(tabId);
					compacted ||= fits;
					// Whatever is picked now is measured against what the compaction left.
					if (fits && runtime) await deadline.wait(refreshSessionState(tabId));
					if (fits || model.getState().nextTurn?.target !== pick.target) continue;
					refused = true;
					break;
				}
				const version = session.getState().runStatusVersion;
				let result: boolean | "busy" = true;
				if (pick.target && pick.target !== applied) {
					// Treat a lost reply like a refused pick. A different account
					// selected in the meantime still has to run before the prompt.
					result = await deadline.wait(
						pick.target.apply(deadline.signal).catch(error => {
							if (!deadline.signal.aborted) toastError({ title: translate("modelPicker.failed"), error });
							return false;
						}),
					);
				}
				if (result === "busy") {
					// The host may still be settling after agent_end. Don't miss a ready
					// reading that arrived while its refusal was in flight.
					if (
						session.getState().runStatusVersion === version &&
						current() &&
						!busy() &&
						model.getState().nextTurn === pick
					) {
						// Keep the same deadline and send gate while the host still sees
						// the last turn. Missing the final status must not strand nextTurn.
						waitForStatus = Promise.withResolvers<void>();
						await deadline.wait(waitForStatus.promise);
						waitForStatus = undefined;
					}
					continue;
				}
				if (result) applied = pick.target;
				const latest = model.getState().nextTurn;
				if (!latest) return;
				if (latest.target !== pick.target) continue;
				if (!result) {
					refused = true;
					break;
				}
				const effort = pick.target?.levels?.length === 0 ? undefined : latest.effort;
				if ((!latest.speed && !effort) || (tabId && isTabClosed(tabId))) break;
				const destination = sessionRuntime(tabId);
				// Only a verified model handoff may carry the effort and speed into a replacement runtime.
				const selection = pick.target?.selection;
				const live = sessionRuntimeStore<ModelStore>(tabId, "model")?.getState();
				if (
					current() ||
					(destination && destination !== runtime && selection && selectionMatches(live, selection))
				) {
					if (effort) {
						const rpc = destination ? createTabRpc(destination.command) : window.omp.rpc;
						const confirmed = await deadline.wait(applyEffort(tabId, rpc, effort, deadline.signal));
						const updated = model.getState().nextTurn;
						if (updated?.target !== latest.target || updated?.effort !== latest.effort) continue;
						if (!confirmed) {
							refused = true;
							break;
						}
					}
					const chosen = model.getState().nextTurn;
					if (chosen?.speed) {
						const confirmed = await deadline.wait(
							(live ?? model.getState()).applySpeedMode(chosen.speed, deadline.signal),
						);
						if (model.getState().nextTurn !== chosen) continue;
						if (!confirmed) refused = true;
					}
				} else refused = true;
				break;
			}
			model.setState({ nextTurn: null });
		} catch (error) {
			model.setState({ nextTurn: null });
			toastError({ title: translate("modelPicker.failed"), error });
			// A pending send belongs to this selection. Restore its draft on
			// timeout instead of silently sending it to an unconfirmed account.
			refused = true;
		} finally {
			deadline.dispose();
			waitForStatus = undefined;
			applying = false;
			// After the switch, so no reading of the model it left lands late. A send does not wait for the transcript.
			if (compacted) void (tabId && runtime ? hydrateTabSession(tabId) : hydrateSession()).catch(() => {});
		}
		if (tabId && refused) refuseUnsentTurn();
	};
	const whenIdle = () => {
		if (applying) return;
		if (!current()) {
			model.setState({ nextTurn: null });
			return;
		}
		if (mustWait()) return;
		// Changing the effort while an idle model switch is pending must not cancel its deadline.
		const pending = tabId && idlePicks.get(tabId);
		applying = true;
		const done = pending
			? pending.result
					.catch(() => false)
					.then(result => {
						if (result === true && !model.getState().nextTurn?.target) handoff = pending.selection;
						if ((result === true || (result === "busy" && model.getState().nextTurn?.target)) && current())
							return flush();
						model.setState({ nextTurn: null });
						refuseUnsentTurn();
					})
			: flush();
		if (tabId) holdTurnCommands(tabId, done);
	};
	const off = session.subscribe((state, previous) => {
		if (waitForStatus && (state.runStatusVersion !== previous.runStatusVersion || busy() || !current()))
			waitForStatus.resolve();
		whenIdle();
	});
	const reset = model.subscribe((state, previous) => {
		if (state.nextTurn !== previous.nextTurn) waitForStatus?.resolve();
		if (!state.nextTurn) {
			off();
			reset();
		}
	});
	// A pick made while the tab looked idle can receive "busy" after the host's
	// final ready push. Recheck once now, then wait for a new status on refusal.
	whenIdle();
	return true;
}
