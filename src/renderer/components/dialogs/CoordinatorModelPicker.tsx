/**
 * Unified Account-First Coordinator model selector popover (`[data-model-chip]` -> `ModelPicker`).
 *
 * Shows ONLY models from enabled registered accounts, switches atomically via `tabs:set-selection` (refusing
 * cross-account switches while a turn is streaming), and keeps Thinking Effort and Speed under the list.
 *
 * With models from two or more providers (the account's runtime: Antigravity, Claude Code, Codex, a direct API, and
 * each sub-provider an OMP account runs) a provider tab strip sits under the search field and opens on the model in
 * use's provider; a search looks through every provider. One provider shows no strip. A tab lists each model once
 * however many accounts offer it; with two or more ready accounts an `Account: Auto | 개인 | 회사` choice says which
 * one a pick runs on (`coordinator-picker-model.ts`). Nothing else: no kind badges, key hints or raw id line (the
 * owner's call, 4 Dec 2026: "부가적인 군더더기 없애").
 */

import { Plus, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useMemo, useState } from "react";
import { enabledAccounts } from "../../../shared/accounts";
import type { RpcSessionState } from "../../../shared/rpc-types";
import { refreshModelState } from "../../hooks/session-hydration";
import { useT } from "../../lib/i18n";
import { showSettingsOf } from "../../lib/settings-device";
import { useTabRpc } from "../../lib/tab-rpc";
import { useAccountsStore } from "../../stores/accounts";
import { useModelStore } from "../../stores/model";
import { refreshAccountModels } from "../../stores/refresh-account-models";
import { useHostView } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { isSessionReplaced, sessionRuntime, useRuntimeTabId } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { isTabClosed, useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Button, EmptyState, IconButton, InlineNotice, Modal, type ModalAnchor, SkeletonRows } from "../common";
import { SpeedModeField, ThinkingLevelField, useSpeedModeOptions } from "../layout/composer/ThinkingControl";
import { AccountTargetNotice, useAccountTarget } from "../settings/accounts/account-target";
import { accountChoices, startingSelection } from "./coordinator-picker-model";
import { type CoordinatorOption, ProviderModelList } from "./ProviderModelList";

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
		return Boolean(
			state?.model &&
				(state.accountId ?? null) === selection.accountId &&
				state.model.id === selection.modelId &&
				(state.model.subProvider ?? null) === selection.subProvider,
		);
	}
	return false;
}

export function CoordinatorModelPicker() {
	const t = useT();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const effectiveTabId = runtimeTabId ?? activeTabId ?? "tab-active";
	const device = useTabsStore(state => state.tabs.find(tab => tab.id === effectiveTabId)?.device);
	const hostName = useHostView(device)?.name ?? t("remote.tab.unknownDevice");
	const rpc = useTabRpc();
	const { accountsStore, orchestrationStore, api } = useAccountTarget(device);

	const open = useUiStore(state => state.modelPickerOpen);
	const close = useUiStore(state => state.closeModelPicker);
	const openAccounts = useUiStore(state => state.openAccounts);

	const addAccount = async () => {
		close();
		try {
			await showSettingsOf(device);
			openAccounts("add");
		} catch (error) {
			toastError({ title: t("modelPicker.addAccount"), error });
		}
	};

	const accounts = accountsStore(state => state.accounts);
	const loaded = accountsStore(state => state.loaded);
	const loading = accountsStore(state => state.loading);
	const error = accountsStore(state => state.error);
	const loadAccounts = accountsStore(state => state.load);
	const selectionByTab = useAccountsStore(state => state.selectionByTab);
	const recordTabSelection = useAccountsStore(state => state.recordTabSelection);

	const defaultCoordinator = orchestrationStore(state => state.config.defaultCoordinator);
	const loadOrchestration = orchestrationStore(state => state.load);
	const isStreaming = useSessionStore(state => state.isStreaming);
	const supportsThinking = useModelStore(state => state.availableThinkingLevels.length > 0);
	const hasSpeedModes = useSpeedModeOptions().length > 0;

	const [switchingKey, setSwitchingKey] = useState<string | null>(null);
	const [refreshing, setRefreshing] = useState(false);
	useEffect(() => {
		if (!open) return;
		void loadAccounts(true, true);
		if (!device) void loadOrchestration(false);
	}, [open, loadAccounts, loadOrchestration, device]);

	const [anchor, setAnchor] = useState<ModalAnchor | null>(null);
	useLayoutEffect(() => {
		if (!open) return undefined;
		const measure = () => {
			const box = document
				.querySelector('.omp-session-pane[data-active="true"] .omp-composer-box')
				?.getBoundingClientRect();
			setAnchor(box && box.width > 0 && box.height > 0 ? { top: box.top, right: box.right } : null);
		};
		measure();
		window.addEventListener("resize", measure);
		return () => window.removeEventListener("resize", measure);
	}, [open]);

	const activeAccounts = useMemo(() => enabledAccounts(accounts), [accounts]);
	const liveModel = useModelStore(s => s.model);
	const liveAccount = useModelStore(s => s.accountId);
	const currentSelection = useMemo(() => {
		if (device && liveAccount && liveModel)
			return { accountId: liveAccount, modelId: liveModel.id, subProvider: liveModel.subProvider };
		const tabRef = selectionByTab[effectiveTabId];
		if (device) return tabRef && activeAccounts.some(a => a.id === tabRef.accountId) ? tabRef : null;
		return startingSelection(tabRef, activeAccounts, defaultCoordinator);
	}, [selectionByTab, effectiveTabId, activeAccounts, defaultCoordinator, device, liveAccount, liveModel]);

	const selectOption = useCallback(
		/** `stay`: an account choice that moved the model in use keeps the picker open on it. True once applied. */
		async (option: CoordinatorOption, stay = false): Promise<boolean> => {
			if (isStreaming) {
				toast({ variant: "warning", message: t("modelPicker.switchBusy") });
				return false;
			}
			setSwitchingKey(option.key);
			try {
				const selection = {
					accountId: option.account.id,
					modelId: option.model.id,
					subProvider: option.model.subProvider ?? null,
				};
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
					if (res.error === "busy") {
						toast({ variant: "warning", message: t("modelPicker.switchBusy") });
					} else {
						toastError({ title: t("modelPicker.failed"), error: res.error ?? "" });
					}
					return false;
				}
				if ("closed" in res && res.closed) {
					close();
					return true;
				}
				recordTabSelection(effectiveTabId, selection);
				if (!device) {
					await loadOrchestration();
					const { config, error, setRole } = orchestrationStore.getState();
					const previous = config.defaultCoordinator;
					if (error) toastError({ title: t("orchestration.error.saveFailed"), error });
					else if (
						!previous ||
						previous.accountId !== selection.accountId ||
						previous.modelId !== selection.modelId ||
						(previous.subProvider ?? null) !== selection.subProvider
					) {
						const saved = await setRole("defaultCoordinator", selection);
						if (!saved.ok) toastError({ title: t("orchestration.error.saveFailed"), error: saved.error ?? "" });
					}
				}
				await refreshModelState(effectiveTabId);
				if (!stay) close();
				return true;
			} catch (cause) {
				toastError({ title: t("modelPicker.failed"), error: cause });
				return false;
			} finally {
				setSwitchingKey(null);
			}
		},
		[close, effectiveTabId, device, rpc, isStreaming, loadOrchestration, orchestrationStore, recordTabSelection, t],
	);

	const showBusyHint = isStreaming && activeAccounts.length > 0;
	const waiting = loading && !loaded && activeAccounts.length === 0;

	const headerTitle = t("modelPicker.coordinatorTitle");
	return (
		<Modal
			anchor={anchor}
			ariaLabel={device ? `${headerTitle} · ${hostName}` : headerTitle}
			backdrop={false}
			bodyClassName="flex flex-col p-0"
			chromeless
			onClose={close}
			open={open}
			placement={anchor ? "above" : "top"}
			size="picker-compact"
		>
			<div className="h-full min-h-0" data-coordinator-model-picker="true">
				<ProviderModelList
					open={open}
					activeAccounts={activeAccounts}
					currentSelection={currentSelection}
					accountChoices={accountChoices}
					device={device}
					switchingKey={switchingKey}
					disabled={isStreaming}
					selectOption={selectOption}
					moveCurrentOnAccountChoice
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
							<IconButton
								data-model-refresh
								icon={<RefreshCw />}
								label={t("modelPicker.refresh")}
								loading={refreshing}
								disabled={!api}
								onClick={() => {
									setRefreshing(true);
									if (!api) return;
									void refreshAccountModels(accountsStore.getState(), api)
										.catch(error => toastError({ title: t("modelPicker.refresh"), error }))
										.finally(() => setRefreshing(false));
								}}
								size="sm"
								variant="ghost"
							/>
						</>
					}
					notice={
						showBusyHint && (
							<div className="shrink-0 border-b border-(--sc-line) px-2 py-1">
								<InlineNotice title={t("modelPicker.busySwitchHint")} tone="warning" />
							</div>
						)
					}
					emptyState={
						device && (!api || error || !loaded) ? (
							<AccountTargetNotice name={hostName} error={error} retry={() => void loadAccounts(true)} />
						) : error ? (
							<InlineNotice
								action={
									<Button onClick={() => void loadAccounts(true)} size="sm">
										{t("common.retry")}
									</Button>
								}
								className="px-2"
								detail={error}
								title={t("providers.accounts.loadFailed")}
								tone="danger"
							/>
						) : waiting ? (
							<SkeletonRows className="py-2" label={t("modelPicker.loading")} widths={[60, 44, 70, 52]} />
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
						<>
							{supportsThinking && activeAccounts.length > 0 && (
								<div className="shrink-0 border-t border-(--sc-line) px-3 py-2" data-model-picker-thinking>
									<ThinkingLevelField />
								</div>
							)}
							{/* Speed beside effort: only where the model in use has a faster tier (no row otherwise). */}
							{hasSpeedModes && activeAccounts.length > 0 && (
								<div className="shrink-0 border-t border-(--sc-line) px-3 py-2" data-model-picker-speed>
									<SpeedModeField />
								</div>
							)}
						</>
					}
				/>
			</div>
		</Modal>
	);
}
