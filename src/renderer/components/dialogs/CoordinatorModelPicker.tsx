/** Unified Account-First Coordinator model selector popover (`[data-model-chip]` -> `ModelPicker`). */

import { Plus } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { enabledAccounts, roleModelEffort, roleModelKey } from "../../../shared/accounts";
import { concreteModel } from "../../../shared/model-restore";
import { accountModelRefKey } from "../../../shared/orchestration";
import { isThinkingLevel, type RpcSessionState } from "../../../shared/rpc-types";
import { refreshModelState } from "../../hooks/session-hydration";
import { useCoordinatorSelection } from "../../lib/coordinator-selection";
import { useT } from "../../lib/i18n";
import { showSettingsOf } from "../../lib/settings-device";
import { useTabRpc } from "../../lib/tab-rpc";
import { useAccountsStore } from "../../stores/accounts";
import { chosenModelOf, type ModelStore, useModelStore } from "../../stores/model";
import { refreshAccountModels } from "../../stores/refresh-account-models";
import { useHostView } from "../../stores/remote";
import {
	isSessionReplaced,
	sessionRuntime,
	sessionRuntimeStore,
	useRuntimeTabId,
} from "../../stores/session-runtime-context";
import { beginModelRequest, ensureTabRuntime } from "../../stores/tab-runtime";
import { isTabClosed, useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { applyModelSelection, pickerLevels, queueTurnSelection, selectionMatches } from "../../stores/turn-selection";
import { useUiStore } from "../../stores/ui";
import { Button, EmptyState, SkeletonRows } from "../common";
import { AccountTargetNotice, useAccountTarget } from "../settings/accounts/account-target";
import { type CoordinatorOption, ProviderModelList } from "./ProviderModelList";
import {
	DEFAULT_SKELETON_WIDTHS,
	ModelEffortRows,
	ModelPickerModal,
	ModelRefreshButton,
	RetryNotice,
	useCompactsFirst,
} from "./picker-shell";

async function verifyReplacedModelApplied(
	tabId: string,
	selection: { accountId: string; modelId: string; subProvider: string | null },
	signal?: AbortSignal,
): Promise<boolean> {
	for (let i = 0; i < 2 && !signal?.aborted && !isTabClosed(tabId); i++) {
		const res = await (sessionRuntime(tabId) ?? ensureTabRuntime(tabId))
			.command({ type: "get_state", brief: true })
			.catch(() => null);
		if (!res) return false;
		if (isSessionReplaced(res)) continue;
		const state = res.success ? (res.data as RpcSessionState | null) : null;
		return selectionMatches(state, selection);
	}
	return false;
}

export function CoordinatorModelPicker() {
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(s => s.activeTabId);
	const effectiveTabId = runtimeTabId ?? activeTabId ?? "tab-active";
	const device = useTabsStore(s => s.tabs.find(tab => tab.id === effectiveTabId)?.device);
	const link = useHostView(device)?.state;
	// A target owns its account revision history. Do not let the previous connection's
	// outstanding replies populate a newly connected host, even if its id is unchanged.
	return (
		<Picker key={JSON.stringify([effectiveTabId, device, link])} device={device} effectiveTabId={effectiveTabId} />
	);
}

function Picker({ device, effectiveTabId }: { device: string | undefined; effectiveTabId: string }) {
	const t = useT();
	const host = useHostView(device);
	const hostName = host?.name ?? t("remote.tab.unknownDevice");
	const offline = host !== undefined && host.state !== "online";
	const ready = useTabsStore(s => {
		const status = s.tabs.find(tab => tab.id === effectiveTabId)?.status;
		return status === "ready" || status === "running";
	});
	const rpc = useTabRpc();
	const open = useUiStore(s => s.modelPickerOpen);
	const { accountsStore, orchestrationStore, api } = useAccountTarget(device, open && !offline);
	const close = useUiStore(s => s.closeModelPicker);
	const openAccounts = useUiStore(s => s.openAccounts);
	const accounts = accountsStore(s => s.accounts);
	const loaded = accountsStore(s => s.loaded);
	const waitingForAccounts = accountsStore(s => s.loading && !s.loaded);
	const error = accountsStore(s => s.error);
	const loadAccounts = accountsStore(s => s.load);
	const recordTabSelection = useAccountsStore(s => s.recordTabSelection);
	const defaultCoordinator = orchestrationStore(s => s.config.defaultCoordinator);
	const loadOrchestration = orchestrationStore(s => s.load);
	const pending = useModelStore(s => s.nextTurn?.target?.selection);
	const levels = useModelStore(pickerLevels);
	const compactsFirst = useCompactsFirst();
	const liveModel = useModelStore(chosenModelOf);
	const [switchingKey, setSwitchingKey] = useState<string | null>(null);

	useEffect(() => {
		if (!open || offline) return;
		void loadAccounts(true, true);
		if (!device) void loadOrchestration(false);
	}, [open, loadAccounts, loadOrchestration, device, offline]);

	// A paired tab can be ready before its transcript has hydrated. Fetch the small
	// live selection alongside its catalog, without waiting for the rest of the chat.
	const missingModelState = levels.length === 0 && liveModel?.reasoning !== false;
	useEffect(() => {
		if (!device || offline || !open || !ready || !missingModelState || switchingKey) return;
		let current = true;
		void refreshModelState(effectiveTabId, () => current);
		return () => {
			current = false;
		};
	}, [device, effectiveTabId, open, ready, missingModelState, switchingKey, offline]);

	const activeAccounts = useMemo(() => enabledAccounts(accounts), [accounts]);
	const currentSelection = useCoordinatorSelection(effectiveTabId, activeAccounts, defaultCoordinator);
	const selected = pending ?? currentSelection;
	const descriptor = selected && roleModelEffort(activeAccounts, selected).model;
	const fallbackLevels =
		descriptor && descriptor.reasoning !== false ? descriptor.reasoningEfforts?.filter(isThinkingLevel) : undefined;
	const thinkingLevels = levels.length ? levels : fallbackLevels;

	const addAccount = async () => {
		close();
		try {
			await showSettingsOf(device);
			openAccounts("add");
		} catch (cause) {
			toastError({ title: t("modelPicker.addAccount"), error: cause });
		}
	};

	const selectOption = async (option: CoordinatorOption): Promise<boolean> => {
		if (switchingKey !== null || offline) return false;
		const selection = {
			accountId: option.account.id,
			modelId: option.model.id,
			subProvider: option.model.subProvider ?? null,
		};
		const apply = async (signal: AbortSignal): Promise<boolean | "busy"> => {
			const request = beginModelRequest(effectiveTabId, selection.accountId);
			let res: { ok: true; closed?: boolean } | { ok: false; error?: string | null };
			if (device) {
				const reply = await rpc.command({
					type: "set_model",
					provider: option.model.subProvider ?? option.model.provider,
					...selection,
				});
				if (
					!reply.success &&
					!isSessionReplaced(reply) &&
					(reply.code === "remote_timeout" ||
						reply.code === "rpc_delivery_unknown" ||
						reply.code === "remote_offline")
				)
					throw reply;
				res = reply.success
					? { ok: true }
					: isSessionReplaced(reply)
						? !isTabClosed(effectiveTabId) &&
							(await verifyReplacedModelApplied(effectiveTabId, selection, signal))
							? { ok: true }
							: isTabClosed(effectiveTabId)
								? { ok: true, closed: true }
								: { ok: false, error: reply.error }
						: { ok: false, error: reply.error };
			} else {
				res = await window.omp.tabs.setSelection({ tabId: effectiveTabId, ...selection });
			}
			if (signal.aborted) {
				// A late acknowledgement never replays the turn or saves a default.
				// Reconcile only from this runtime, never from the expired pick.
				if (!res.ok) request.settle(false);
				else
					request.lateSuccess(async () => {
						const state = await refreshModelState(effectiveTabId, request.current);
						const tab = useTabsStore.getState().tabs.find(t => t.id === effectiveTabId);
						const stock = option.account.kind === "omp";
						if (
							stock &&
							((tab?.backend && tab.backend.kind !== "omp") || (state?.backend && state.backend.kind !== "omp"))
						)
							return;
						const ompOwner = stock ? tab?.accountId : undefined;
						if (!selectionMatches(state, selection, ompOwner)) return;
						const live = sessionRuntimeStore<ModelStore>(effectiveTabId, "model")?.getState();
						if (request.current() && selectionMatches(live, selection, ompOwner)) {
							recordTabSelection(effectiveTabId, selection);
							request.settle(true);
						}
					});
				return false;
			}
			request.settle(res.ok);
			if (!res.ok) {
				if (res.error === "busy") return "busy";
				toastError({ title: t("modelPicker.failed"), error: res.error ?? "" });
				return false;
			}
			if (("closed" in res && res.closed) || isTabClosed(effectiveTabId)) return true;
			recordTabSelection(effectiveTabId, selection);
			// The pool acknowledges only a committed selection. Keep that model on
			// the chip even if the follow-up read of its capabilities fails.
			const confirmed = concreteModel(option.model);
			if (confirmed) {
				sessionRuntimeStore<ModelStore>(effectiveTabId, "model")?.setState({
					accountId: selection.accountId,
					model: confirmed,
					modelPick: Symbol(),
					chosenModel: null,
					nativeBackend: option.account.backend.kind !== "omp",
				});
			}
			await refreshModelState(effectiveTabId, () => !signal.aborted);
			if (signal.aborted) return false;
			// Saving a default for future chats is independent of this tab's confirmed
			// selection. A slow registry read must not block this turn or revive a past pick.
			const saveDefault = async () => {
				const samePick = () => {
					const recorded = useAccountsStore.getState().selectionByTab[effectiveTabId];
					return (
						!isTabClosed(effectiveTabId) &&
						recorded &&
						accountModelRefKey(recorded) === accountModelRefKey(selection)
					);
				};
				await loadOrchestration();
				if (!samePick()) return;
				const { config, error, setRole } = orchestrationStore.getState();
				if (error) throw new Error(error);
				const prev = config.defaultCoordinator;
				if (prev && accountModelRefKey(prev) === accountModelRefKey(selection)) return;
				const saved = await setRole("defaultCoordinator", selection);
				if (!saved.ok && samePick()) throw new Error(saved.error ?? "");
			};
			if (!device)
				void saveDefault().catch(error => toastError({ title: t("orchestration.error.saveFailed"), error }));
			return true;
		};
		const original =
			currentSelection?.accountId === selection.accountId &&
			(currentSelection.subProvider ?? null) === selection.subProvider &&
			roleModelKey(activeAccounts, currentSelection) === roleModelKey(activeAccounts, selection);
		const target = {
			model: option.model,
			selection,
			nativeBackend: option.account.backend.kind !== "omp",
			levels: option.model.reasoning === false ? [] : option.model.reasoningEfforts?.filter(isThinkingLevel),
			apply,
		};
		if (queueTurnSelection(effectiveTabId, { target, original })) {
			close();
			return true;
		}
		setSwitchingKey(option.key);
		try {
			const result = await applyModelSelection(effectiveTabId, apply, selection);
			if (result === "busy") {
				queueTurnSelection(effectiveTabId, { target }, true);
			} else if (!result) return false;
			close();
			return true;
		} catch (cause) {
			toastError({ title: t("modelPicker.failed"), error: cause });
			return false;
		} finally {
			setSwitchingKey(null);
		}
	};

	const waiting = waitingForAccounts && activeAccounts.length === 0;
	const headerTitle = t("modelPicker.coordinatorTitle");

	return (
		<ModelPickerModal ariaLabel={device ? `${headerTitle} · ${hostName}` : headerTitle} onClose={close} open={open}>
			<div className="flex h-full min-h-0 flex-col" data-coordinator-model-picker="true">
				<ProviderModelList
					allowRotation
					onClose={close}
					actions={
						<>
							{device && (
								<span
									className="max-w-24 shrink-0 truncate px-1 text-sc-xs text-(--sc-text-muted)"
									data-model-picker-host
								>
									{hostName}
								</span>
							)}
							<ModelRefreshButton
								disabled={!api || offline || waiting}
								onRefresh={() =>
									api && refreshAccountModels(accountsStore.getState(), api, { device, tabId: effectiveTabId })
								}
							/>
						</>
					}
					activeAccounts={activeAccounts}
					compactsFirst={compactsFirst}
					currentSelection={selected}
					device={device}
					emptyState={
						device && offline ? (
							<EmptyState size="sm" title={t("remote.tab.reconnecting", { name: hostName })} />
						) : device && (!api || error || !loaded) ? (
							<AccountTargetNotice error={error} name={hostName} retry={() => void loadAccounts(true)} />
						) : error ? (
							<RetryNotice
								className="px-2"
								failure={{ message: t("providers.accounts.loadFailed"), cause: error }}
								onRetry={() => void loadAccounts(true)}
								retryIcon={undefined}
							/>
						) : waiting ? (
							<SkeletonRows className="py-2" label={t("modelPicker.loading")} widths={DEFAULT_SKELETON_WIDTHS} />
						) : activeAccounts.length === 0 ? (
							<EmptyState
								actions={
									<Button
										data-picker-add-account
										icon={<Plus />}
										onClick={() => void addAccount()}
										size="sm"
										variant="primary"
									>
										{t("modelPicker.addAccount")}
									</Button>
								}
								description={t("modelPicker.noAccountsDesc")}
								size="sm"
								title={t("modelPicker.noAccountsTitle")}
							/>
						) : null
					}
					footer={
						<ModelEffortRows
							show={activeAccounts.length > 0}
							supportsThinking={Boolean(thinkingLevels?.length)}
							levels={thinkingLevels}
						/>
					}
					open={open}
					selectOption={selectOption}
					switchingKey={switchingKey}
				/>
			</div>
		</ModelPickerModal>
	);
}
