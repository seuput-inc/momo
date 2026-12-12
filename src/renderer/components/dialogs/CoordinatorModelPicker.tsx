/** Unified Account-First Coordinator model selector popover (`[data-model-chip]` -> `ModelPicker`). */

import { Plus } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { enabledAccounts, roleModelEffort, roleModelKey } from "../../../shared/accounts";
import { isThinkingLevel, type RpcSessionState } from "../../../shared/rpc-types";
import { refreshModelState } from "../../hooks/session-hydration";
import { useT } from "../../lib/i18n";
import { showSettingsOf } from "../../lib/settings-device";
import { useTabRpc } from "../../lib/tab-rpc";
import { useAccountsStore } from "../../stores/accounts";
import { chosenModelOf, useModelStore } from "../../stores/model";
import { refreshAccountModels } from "../../stores/refresh-account-models";
import { useHostView } from "../../stores/remote";
import { isSessionReplaced, sessionRuntime, useRuntimeTabId } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { isTabClosed, useTabsStore } from "../../stores/tabs";
import { toastError } from "../../stores/toast";
import { pickerLevels, queueTurnSelection, selectionMatches } from "../../stores/turn-selection";
import { useUiStore } from "../../stores/ui";
import { Button, EmptyState, SkeletonRows } from "../common";
import { AccountTargetNotice, useAccountTarget } from "../settings/accounts/account-target";
import { startingSelection } from "./coordinator-picker-model";
import { type CoordinatorOption, ProviderModelList } from "./ProviderModelList";
import {
	DEFAULT_SKELETON_WIDTHS,
	ModelEffortRows,
	ModelPickerModal,
	ModelRefreshButton,
	RetryNotice,
} from "./picker-shell";

async function verifyReplacedModelApplied(
	tabId: string,
	selection: { accountId: string; modelId: string; subProvider: string | null },
): Promise<boolean> {
	for (let i = 0; i < 2 && !isTabClosed(tabId); i++) {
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
	return <Picker key={JSON.stringify([device, link])} device={device} effectiveTabId={effectiveTabId} />;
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
	const { accountsStore, orchestrationStore, api } = useAccountTarget(device);

	const open = useUiStore(s => s.modelPickerOpen);
	const close = useUiStore(s => s.closeModelPicker);
	const openAccounts = useUiStore(s => s.openAccounts);
	const accounts = accountsStore(s => s.accounts);
	const loaded = accountsStore(s => s.loaded);
	const loading = accountsStore(s => s.loading);
	const error = accountsStore(s => s.error);
	const loadAccounts = accountsStore(s => s.load);
	const selectionByTab = useAccountsStore(s => s.selectionByTab);
	const recordTabSelection = useAccountsStore(s => s.recordTabSelection);
	const defaultCoordinator = orchestrationStore(s => s.config.defaultCoordinator);
	const loadOrchestration = orchestrationStore(s => s.load);
	const pending = useModelStore(s => s.nextTurn?.target?.selection);
	const levels = useModelStore(pickerLevels);
	const liveModel = useModelStore(chosenModelOf);
	const tabAccount = useTabsStore(s => s.tabs.find(tab => tab.id === effectiveTabId)?.accountId);
	const liveAccount = useModelStore(s => s.accountId);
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
	const currentSelection = useMemo(() => {
		const tabRef = selectionByTab[effectiveTabId];
		const accountId = liveAccount ?? tabAccount;
		const account = activeAccounts.find(a => a.id === accountId);
		// Bot panes can hydrate their runtime without a focused-tab selection event.
		// A CLI has one catalog. Its RPC provider (e.g. google) is not a sub-provider.
		if (account && liveModel?.id) {
			return {
				accountId: account.id,
				modelId: liveModel.id,
				subProvider: account.kind === "provider_cli" ? null : liveModel.subProvider,
			};
		}
		const saved = device
			? tabRef && activeAccounts.some(a => a.id === tabRef.accountId)
				? tabRef
				: null
			: startingSelection(tabRef, activeAccounts, defaultCoordinator);
		if (!saved) return null;
		return activeAccounts.some(a => a.id === saved.accountId && a.kind === "provider_cli")
			? { ...saved, subProvider: null }
			: saved;
	}, [selectionByTab, effectiveTabId, activeAccounts, defaultCoordinator, device, liveAccount, liveModel, tabAccount]);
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
		const selection = {
			accountId: option.account.id,
			modelId: option.model.id,
			subProvider: option.model.subProvider ?? null,
		};
		const apply = async (): Promise<boolean | "busy"> => {
			let res: { ok: true; closed?: boolean } | { ok: false; error?: string | null };
			if (device) {
				const reply = await rpc.command({
					type: "set_model",
					provider: option.model.subProvider ?? option.model.provider,
					...selection,
				});
				res = reply.success
					? { ok: true }
					: isSessionReplaced(reply)
						? !isTabClosed(effectiveTabId) && (await verifyReplacedModelApplied(effectiveTabId, selection))
							? { ok: true }
							: isTabClosed(effectiveTabId)
								? { ok: true, closed: true }
								: { ok: false, error: reply.error }
						: { ok: false, error: reply.error };
			} else {
				res = await window.omp.tabs.setSelection({ tabId: effectiveTabId, ...selection });
			}
			if (!res.ok) {
				if (res.error === "busy") return "busy";
				toastError({ title: t("modelPicker.failed"), error: res.error ?? "" });
				return false;
			}
			if (("closed" in res && res.closed) || isTabClosed(effectiveTabId)) return true;
			recordTabSelection(effectiveTabId, selection);
			if (!device) {
				await loadOrchestration();
				const { config, error: orchErr, setRole } = orchestrationStore.getState();
				const prev = config.defaultCoordinator;
				if (orchErr) toastError({ title: t("orchestration.error.saveFailed"), error: orchErr });
				else if (
					!prev ||
					prev.accountId !== selection.accountId ||
					prev.modelId !== selection.modelId ||
					(prev.subProvider ?? null) !== selection.subProvider
				) {
					const saved = await setRole("defaultCoordinator", selection);
					if (!saved.ok) toastError({ title: t("orchestration.error.saveFailed"), error: saved.error ?? "" });
				}
			}
			await refreshModelState(effectiveTabId);
			return true;
		};
		const original =
			currentSelection?.accountId === selection.accountId &&
			(currentSelection.subProvider ?? null) === selection.subProvider &&
			roleModelKey(activeAccounts, currentSelection) === roleModelKey(activeAccounts, selection);
		const target = original
			? undefined
			: {
					model: option.model,
					selection,
					nativeBackend: option.account.backend.kind !== "omp",
					levels: option.model.reasoning === false ? [] : option.model.reasoningEfforts?.filter(isThinkingLevel),
					apply,
				};
		if (queueTurnSelection(effectiveTabId, { target })) {
			close();
			return true;
		}
		setSwitchingKey(option.key);
		try {
			const result = await apply();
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

	const waiting = loading && !loaded && activeAccounts.length === 0;
	const headerTitle = t("modelPicker.coordinatorTitle");

	return (
		<ModelPickerModal ariaLabel={device ? `${headerTitle} · ${hostName}` : headerTitle} onClose={close} open={open}>
			<div className="flex h-full min-h-0 flex-col" data-coordinator-model-picker="true">
				<ProviderModelList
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
								disabled={!api}
								onRefresh={() =>
									api &&
									refreshAccountModels(accountsStore.getState(), api).catch(err =>
										toastError({ title: t("modelPicker.refresh"), error: err }),
									)
								}
							/>
						</>
					}
					activeAccounts={activeAccounts}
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
