/**
 * The host's account switch for a cross-account `set_model` (e.g. a remote picker choosing another host account):
 * serialized with every tab selection, it snapshots history, records the pool, reopens the tab's sidecar and rolls
 * pool and sidecar back to the previous selection when the replacement fails to start.
 */

import type { OmpAccountSwitchHandler } from "./local/settings";
import type { SidecarPool } from "./sidecar-pool";
import {
	bumpCommittedSelectionVersion,
	type ResolvedAccountSelection,
	runTabSelectionSerialized,
} from "./tab-account-selection";

export interface OmpAccountSwitchDeps {
	resolveAccountSelection(ref: {
		accountId: string;
		modelId?: string;
		subProvider?: string | null;
	}): ResolvedAccountSelection | undefined;
	sidecarPool(): Pick<
		SidecarPool,
		"tabInventory" | "resumeFacts" | "tabWindows" | "sidecarForTab" | "recordTabSelection"
	>;
	isHostedTabBusy(tabId: string): boolean;
}

export function createOmpAccountSwitchHandler(deps: OmpAccountSwitchDeps): OmpAccountSwitchHandler {
	return async ({
		tabId,
		accountId,
		provider,
		modelId,
		subProvider,
		currentSelection,
		applyAccountSelection,
		snapshotHistoryForSwitch,
		waitForSwitchSettlement,
		invalidateAccount,
	}) => {
		const executeSwitch = async (isCurrentEpoch: () => boolean) => {
			const sidecarPool = deps.sidecarPool();
			const resolved = deps.resolveAccountSelection({
				accountId,
				modelId,
				subProvider: subProvider === undefined ? provider : subProvider,
			});
			if (!resolved) {
				throw new Error(`Account '${accountId}' is not available or disabled`);
			}
			// R8 P1-10: Check busy state for BOTH window-displayed tabs AND remote/hosted tabs not
			// shown in any host window BEFORE replacing the live session!
			let ownerWin: ReturnType<typeof sidecarPool.tabWindows>[number] | undefined;
			let existingSidecar: ReturnType<typeof sidecarPool.sidecarForTab> | undefined;
			// R11 P1-7: The sidecar being switched states its own selection: a hosted tab with no window of this
			// computer still rolls back to it instead of invalidating the target account.
			let prevState:
				| {
						accountId?: string;
						backend?: typeof resolved.backend;
						model?: string;
						subProvider?: string | null;
				  }
				| undefined = currentSelection?.();
			if (tabId) {
				const poolBusy =
					sidecarPool.tabInventory().some(entry => entry.tabId === tabId && entry.inFlight) ||
					sidecarPool.resumeFacts().some(fact => fact.tabId === tabId && (fact.running || fact.awaitingUi));
				if (poolBusy || deps.isHostedTabBusy(tabId)) {
					throw new Error("Tab is busy or unavailable for account switch");
				}
				ownerWin = sidecarPool.tabWindows().find(win => sidecarPool.sidecarForTab(win, tabId));
				if (ownerWin) {
					existingSidecar = sidecarPool.sidecarForTab(ownerWin, tabId);
					if (existingSidecar) {
						prevState = {
							accountId: existingSidecar.accountId,
							backend: existingSidecar.backend,
							model: existingSidecar.model,
							subProvider: existingSidecar.subProvider ?? null,
						};
					}
				}
			}
			// R10 P1-3: Snapshot conversation history BEFORE mutating pool or replacing the live lane;
			// abort on transcript read failure/timeout instead of silently wiping context!
			const snapshotFn =
				snapshotHistoryForSwitch ?? existingSidecar?.snapshotHistoryForSwitch?.bind(existingSidecar);
			let initialHistory: Array<{ role: string; content: string }> = [];
			if (snapshotFn) {
				const snap = await snapshotFn();
				if (!snap.ok) {
					throw new Error(snap.error);
				}
				if (!isCurrentEpoch()) {
					throw new Error("Account switch superseded");
				}
				initialHistory = snap.history;
			}
			const rollbackPool = () => {
				if (!ownerWin || !tabId || !isCurrentEpoch()) return;
				// R11 P1-6: Same condition as `rollbackSidecar` (a model-less previous account included).
				if (prevState?.accountId && prevState.backend) {
					sidecarPool.recordTabSelection(ownerWin, tabId, {
						accountId: prevState.accountId,
						backend: prevState.backend,
						modelId: prevState.model ?? null,
						subProvider: prevState.subProvider ?? null,
						rollback: true,
						preserveResumeHandle: true,
					});
				} else {
					sidecarPool.recordTabSelection(ownerWin, tabId, {
						accountId: null,
						backend: prevState?.backend ?? null,
						modelId: null,
						subProvider: null,
						rollback: true,
					});
				}
			};
			const rollbackSidecar = () => {
				if (!isCurrentEpoch()) return;
				if (prevState?.accountId && prevState.backend) {
					applyAccountSelection?.({
						accountId: prevState.accountId,
						backend: prevState.backend,
						model: prevState.model ?? null,
						subProvider: prevState.subProvider ?? null,
						...(initialHistory.length > 0 ? { initialHistory } : {}),
					});
				} else {
					(invalidateAccount ?? existingSidecar?.invalidateAccount?.bind(existingSidecar))?.(resolved.accountId);
				}
			};
			if (ownerWin && tabId) {
				const recorded = sidecarPool.recordTabSelection(ownerWin, tabId, {
					accountId: resolved.accountId,
					backend: resolved.backend,
					modelId: resolved.modelId,
					subProvider: resolved.subProvider,
				});
				if (!recorded) {
					throw new Error("Tab is busy or unavailable for account switch");
				}
			}
			const applied =
				applyAccountSelection?.({
					accountId: resolved.accountId,
					backend: resolved.backend,
					model: resolved.modelSpec,
					subProvider: resolved.subProvider,
					env: resolved.env,
					...(initialHistory.length > 0 ? { initialHistory } : {}),
				}) ?? false;
			if (!applied) {
				rollbackPool();
				throw new Error("Failed to apply account switch on tab");
			}
			// R10 P1-4: Await replacement lane settlement before returning success; roll back on startup failure!
			const waitFn = waitForSwitchSettlement ?? existingSidecar?.waitForSwitchSettlement?.bind(existingSidecar);
			if (waitFn) {
				const settled = await waitFn();
				if (!settled.ok) {
					rollbackPool();
					rollbackSidecar();
					throw new Error(settled.error ?? "Replacement runtime failed to start");
				}
			}
			if (tabId) bumpCommittedSelectionVersion(tabId);
			return {
				model: {
					id: resolved.modelId,
					provider: resolved.provider,
					accountId: resolved.accountId,
				},
				accountId: resolved.accountId,
			};
		};
		return tabId
			? runTabSelectionSerialized(tabId, (_epoch, isCurrentEpoch) => executeSwitch(isCurrentEpoch))
			: executeSwitch(() => true);
	};
}
