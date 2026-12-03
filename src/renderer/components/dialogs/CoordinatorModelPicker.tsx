/**
 * Unified Account-First Coordinator model selector popover (`[data-model-chip]` -> `ModelPicker`).
 *
 * Shows ONLY models from enabled registered accounts, switches atomically via `tabs:set-selection` (refusing
 * cross-account switches while a turn is streaming), keeps Thinking Effort and Speed under the list, and links straight
 * to `+ 계정 관리` and `오케스트레이션`.
 *
 * With models from two or more providers (the account's runtime: Antigravity, Claude Code, Codex, a direct API, OMP) a
 * provider tab strip sits under the search field and opens on the model in use's provider; a search looks through
 * every provider. One provider shows no strip. An account name heads its rows only where two accounts share the view.
 * Nothing else: no kind badges, key hints or raw id line (the owner's call, 4 Dec 2026: "부가적인 군더더기 없애").
 */

import { Check, KeyRound, Plus, RefreshCw, Workflow } from "lucide-react";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { ipcBackendDisplayName, ipcBackendKey, ipcBackendProviderMarkId } from "../../../shared/account-channels";
import {
	type AccountModelDescriptor,
	accountIdentitySubtitle,
	enabledAccounts,
	findAccountModel,
	type RegisteredAccount,
} from "../../../shared/accounts";
import type { RpcSessionState } from "../../../shared/rpc-types";
import { refreshModelState } from "../../hooks/session-hydration";
import { cx, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { listboxTarget } from "../../lib/listbox-nav";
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
import { BackendMark } from "../agent-backends/BackendMark";
import {
	Button,
	EmptyState,
	IconButton,
	InlineNotice,
	Modal,
	type ModalAnchor,
	OptionGroup,
	OptionRow,
	SearchField,
	SkeletonRows,
	Spinner,
	type TabItem,
	Tabs,
} from "../common";
import { SpeedModeField, ThinkingLevelField, useSpeedModeOptions } from "../layout/composer/ThinkingControl";
import { AccountTargetNotice, useAccountTarget } from "../settings/accounts/account-target";
import { ProviderMark } from "../settings/providers/ProviderMark";

const DESKTOP_FLEX_BODY =
	"p-0 [html:not([data-shell=phone])_&]:flex [html:not([data-shell=phone])_&]:flex-col [html:not([data-shell=phone])_&]:overflow-hidden";

/** A provider tab's name: the brand alone (the mark beside it says the rest); else the backend's display name. */
const PROVIDER_TAB_NAMES: Record<string, string> = {
	claude_code: "Claude",
	codex: "Codex",
	antigravity: "Antigravity",
	anthropic: "Claude API",
	open_ai: "OpenAI API",
	google: "Gemini API",
	open_router: "OpenRouter",
};

/** The provider tab an account's models sit under: one per runtime and provider (all OMP accounts share one). */
function providerTabOf(account: RegisteredAccount): string {
	return account.kind === "omp" ? "omp" : ipcBackendKey(account.backend);
}

function providerTabName(account: RegisteredAccount): string {
	return account.backend.kind === "omp"
		? "OMP"
		: (PROVIDER_TAB_NAMES[account.backend.provider] ?? ipcBackendDisplayName(account.backend));
}

interface CoordinatorOption {
	key: string;
	account: RegisteredAccount;
	model: AccountModelDescriptor;
}

function optionKeyFor(accountId: string, model: AccountModelDescriptor): string {
	return `${accountId}:${model.subProvider ?? ""}:${model.id}`;
}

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
	const openOrchestration = useUiStore(state => state.openOrchestration);

	const manageAccounts = async (sub?: string) => {
		close();
		try {
			await showSettingsOf(device);
			openAccounts(sub);
		} catch (error) {
			toastError({ title: t("modelPicker.manageAccounts"), error });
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

	const [query, setQuery] = useState("");
	/** The provider tab the person chose since the picker opened; null = the model in use's. */
	const [pickedTab, setPickedTab] = useState<string | null>(null);
	const [activeIndex, setActiveIndex] = useState(0);
	const [switchingKey, setSwitchingKey] = useState<string | null>(null);
	const [refreshing, setRefreshing] = useState(false);

	const inputRef = useRef<HTMLInputElement>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const listboxId = useId();
	/** Set on open until the highlight has been put on the model in use. */
	const seedHighlight = useRef(false);

	useEffect(() => {
		if (!open) return;
		setQuery("");
		setPickedTab(null);
		setActiveIndex(0);
		seedHighlight.current = true;
		globalThis.requestAnimationFrame?.(() => inputRef.current?.focus());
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
		if (tabRef && activeAccounts.some(a => a.id === tabRef.accountId)) return tabRef;
		if (device) return null;
		if (defaultCoordinator && activeAccounts.some(a => a.id === defaultCoordinator.accountId)) {
			return defaultCoordinator;
		}
		const first = activeAccounts[0];
		const firstModel = first?.cachedModels[0];
		if (first && firstModel) {
			return { accountId: first.id, modelId: firstModel.id, subProvider: firstModel.subProvider ?? null };
		}
		return null;
	}, [selectionByTab, effectiveTabId, activeAccounts, defaultCoordinator, device, liveAccount, liveModel]);

	const selectedAccount = activeAccounts.find(account => account.id === currentSelection?.accountId);
	// A selection saved on an Antigravity effort row (`gemini-4-neon-high`) is its family's row.
	const currentModel =
		selectedAccount && currentSelection
			? findAccountModel(selectedAccount.cachedModels, currentSelection.modelId, currentSelection.subProvider)
			: undefined;

	/** One tab per provider, in the accounts' order: its id, name and the first account's backend for its mark. */
	const providers = useMemo(() => {
		const list: Array<{ id: string; label: string; account: RegisteredAccount }> = [];
		for (const account of activeAccounts) {
			const id = providerTabOf(account);
			if (account.cachedModels.length > 0 && !list.some(item => item.id === id))
				list.push({ id, label: providerTabName(account), account });
		}
		return list;
	}, [activeAccounts]);
	const showTabs = providers.length > 1;
	const currentTab = selectedAccount ? providerTabOf(selectedAccount) : undefined;
	const activeTab = showTabs
		? (providers.find(item => item.id === (pickedTab ?? currentTab))?.id ?? providers[0]?.id)
		: undefined;
	/** A search looks through every provider; otherwise the list is the chosen tab's. */
	const searching = query.trim().length > 0;
	// The chosen tab spells its provider beside the mark; the others are their marks alone (the name in their tooltip
	// and accessible name), so any number of providers fits the picker's width without cutting a name.
	const providerTabs = useMemo<TabItem[]>(
		() =>
			providers.map(({ id, label, account }) => ({
				id,
				label,
				tooltip: label,
				attrs: { "data-model-provider-tab": id },
				className: id === activeTab && !searching ? undefined : "w-9 justify-center [&>.truncate]:sr-only",
				leading: (
					<span aria-hidden className="relative">
						<BackendMark backend={account.backend} className="size-4" />
						{account.kind === "direct_api" && (
							<KeyRound className="absolute -right-1.5 -bottom-1 size-3 rounded-sm bg-(--sc-elevated)" />
						)}
					</span>
				),
			})),
		[providers, activeTab, searching],
	);

	const grouped = useMemo(() => {
		const q = query.trim().toLowerCase();
		const sortedAccounts = [...activeAccounts].sort((a, b) => {
			const aCurrent = currentSelection?.accountId === a.id ? 0 : 1;
			const bCurrent = currentSelection?.accountId === b.id ? 0 : 1;
			return aCurrent - bCurrent;
		});
		const groups: Array<{ account: RegisteredAccount; models: AccountModelDescriptor[] }> = [];
		for (const account of sortedAccounts) {
			if (!q && activeTab && providerTabOf(account) !== activeTab) continue;
			const backendName = ipcBackendDisplayName(account.backend).toLowerCase();
			const accountHaystack = `${account.label} ${backendName} ${account.identity?.email ?? ""}`.toLowerCase();
			const models = account.cachedModels.filter(model => {
				if (!q) return true;
				return (
					accountHaystack.includes(q) ||
					model.id.toLowerCase().includes(q) ||
					model.name.toLowerCase().includes(q) ||
					model.provider.toLowerCase().includes(q) ||
					(model.subProvider?.toLowerCase().includes(q) ?? false)
				);
			});
			if (models.length > 0) groups.push({ account, models });
		}
		return groups;
	}, [activeAccounts, activeTab, currentSelection?.accountId, query]);

	const flatOptions = useMemo<CoordinatorOption[]>(
		() =>
			grouped.flatMap(({ account, models }) =>
				models.map(model => ({
					key: optionKeyFor(account.id, model),
					account,
					model,
				})),
			),
		[grouped],
	);
	const indexByKey = useMemo(() => new Map(flatOptions.map((opt, idx) => [opt.key, idx])), [flatOptions]);

	useEffect(() => {
		setActiveIndex(index => Math.min(index, Math.max(0, flatOptions.length - 1)));
	}, [flatOptions.length]);

	// The picker opens on the model in use, so its footer and effort row describe that model from the start; once it
	// is listed (accounts can load after the open), or as soon as the person types a query.
	const currentKey = selectedAccount && currentModel ? optionKeyFor(selectedAccount.id, currentModel) : undefined;
	useEffect(() => {
		if (!seedHighlight.current) return;
		if (query) {
			seedHighlight.current = false;
			return;
		}
		const index = currentKey === undefined ? undefined : indexByKey.get(currentKey);
		if (index === undefined) return;
		seedHighlight.current = false;
		setActiveIndex(index);
	}, [currentKey, indexByKey, query]);

	useEffect(() => {
		listRef.current?.querySelector(`[data-option-index="${activeIndex}"]`)?.scrollIntoView({ block: "nearest" });
	}, [activeIndex]);

	const selectOption = useCallback(
		async (option: CoordinatorOption) => {
			if (isStreaming) {
				toast({ variant: "warning", message: t("modelPicker.switchBusy") });
				return;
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
					return;
				}
				if ("closed" in res && res.closed) {
					close();
					return;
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
				close();
			} catch (cause) {
				toastError({ title: t("modelPicker.failed"), error: cause });
			} finally {
				setSwitchingKey(null);
			}
		},
		[close, effectiveTabId, device, rpc, isStreaming, loadOrchestration, orchestrationStore, recordTabSelection, t],
	);

	const switchTab = (id: string) => {
		setPickedTab(id);
		setQuery("");
		setActiveIndex(0);
		// Back on the model in use's tab, its row is highlighted again.
		seedHighlight.current = true;
	};

	const onKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
		if (isImeKeyEvent(event)) return;
		// ←/→ in an empty field (the caret has nowhere to go) move between provider tabs.
		if (showTabs && !query && activeTab && (event.key === "ArrowLeft" || event.key === "ArrowRight")) {
			event.preventDefault();
			const at = providerTabs.findIndex(tab => tab.id === activeTab);
			const step = event.key === "ArrowRight" ? 1 : -1;
			switchTab(providerTabs[(at + step + providerTabs.length) % providerTabs.length].id);
			return;
		}
		const target = listboxTarget(event.key, activeIndex, flatOptions.length, { wrap: false });
		if (target !== null) {
			event.preventDefault();
			setActiveIndex(target);
			return;
		}
		if (event.key === "Enter") {
			event.preventDefault();
			const option = flatOptions[activeIndex];
			if (option) void selectOption(option);
		}
	};

	const retiredSelection = currentSelection && selectedAccount?.modelsSource === "live" && !currentModel;
	const showBusyHint = isStreaming && activeAccounts.length > 0;
	const waiting = loading && !loaded && activeAccounts.length === 0;

	const headerTitle = t("modelPicker.coordinatorTitle");
	return (
		<Modal
			anchor={anchor}
			ariaLabel={device ? `${headerTitle} · ${hostName}` : headerTitle}
			backdrop={false}
			bodyClassName={DESKTOP_FLEX_BODY}
			chromeless
			onClose={close}
			open={open}
			placement={anchor ? "above" : "top"}
			size="picker-compact"
		>
			<div className="flex h-full min-h-0 flex-col" data-coordinator-model-picker="true">
				<div className="flex shrink-0 items-center gap-1 border-b border-(--sc-divider) p-1.5">
					<div className="min-w-0 flex-1">
						<SearchField
							controlSize="sm"
							label={t("modelPicker.searchLabel")}
							listbox={{
								id: listboxId,
								activeId: flatOptions.length > 0 ? `${listboxId}-option-${activeIndex}` : undefined,
							}}
							onKeyDown={onKeyDown}
							onValueChange={setQuery}
							placeholder={t("modelPicker.placeholder")}
							ref={inputRef}
							value={query}
						/>
					</div>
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
				</div>
				{showTabs && activeTab && (
					<Tabs
						activeId={searching ? "" : activeTab}
						ariaLabel={t("modelCompare.providerFilter")}
						className="shrink-0 px-1.5"
						compact
						data-model-provider-tabs
						onChange={(id, via) => {
							switchTab(id);
							if (via === "click") inputRef.current?.focus();
						}}
						tabs={providerTabs}
					/>
				)}

				{retiredSelection && (
					<InlineNotice title={t("modelPicker.retired", { model: currentSelection.modelId })} tone="warning" />
				)}
				{showBusyHint && (
					<div className="shrink-0 border-b border-(--sc-divider) px-2 py-1">
						<InlineNotice title={t("modelPicker.busySwitchHint")} tone="warning" />
					</div>
				)}

				<div
					className="min-h-0 flex-1 overflow-y-auto p-1"
					id={listboxId}
					ref={listRef}
					role={flatOptions.length > 0 ? "listbox" : undefined}
				>
					{device && (!api || error || !loaded) ? (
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
									onClick={() => void manageAccounts("add")}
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
					) : grouped.length === 0 ? (
						<EmptyState size="sm" title={t("modelPicker.noMatch", { query })} />
					) : (
						grouped.map(({ account, models }) => {
							// The account's name, and who it is only where another listed account has the same name.
							const identity = grouped.some(
								other => other.account.id !== account.id && other.account.label === account.label,
							)
								? accountIdentitySubtitle(account)
								: null;
							const groupLabel = identity ? `${account.label} · ${identity}` : account.label;
							const rows = models.map(model => {
								const key = optionKeyFor(account.id, model);
								const optionIndex = indexByKey.get(key);
								const isActive = optionIndex !== undefined && optionIndex === activeIndex;
								const isCurrent = currentSelection?.accountId === account.id && model === currentModel;
								const subMarkId = model.subProvider ?? ipcBackendProviderMarkId(account.backend);
								return (
									<OptionRow
										active={isActive}
										data-model-account-id={account.id}
										data-model-option
										data-model-sub-provider={model.subProvider ?? undefined}
										data-option-index={optionIndex}
										disabled={switchingKey !== null || isStreaming}
										id={optionIndex === undefined ? undefined : `${listboxId}-option-${optionIndex}`}
										key={key}
										onClick={() => void selectOption({ key, account, model })}
										onMouseEnter={() => {
											if (optionIndex !== undefined) setActiveIndex(optionIndex);
										}}
										pointerMoves
										selected={isCurrent}
										size="xs"
									>
										{account.kind === "omp" && subMarkId ? (
											<ProviderMark
												className="size-4"
												provider={{ id: subMarkId, name: model.subProvider ?? model.provider }}
											/>
										) : (
											<BackendMark backend={account.backend} className="size-4" />
										)}
										<span
											className={cx(
												"flex min-w-0 flex-1 items-baseline gap-1.5 text-sc-sm",
												isCurrent ? "font-medium text-(--sc-text)" : "text-(--sc-text)",
											)}
										>
											<span className="min-w-0 truncate">{model.name || model.id}</span>
										</span>
										{model.contextWindow != null && (
											<span className="shrink-0 text-sc-2xs text-(--sc-text-muted) tabular-nums">
												{formatTokens(model.contextWindow, { trimZero: true })}
											</span>
										)}
										{switchingKey === key && <Spinner size="sm" spin />}
										{isCurrent && (
											<Check
												aria-label={t("modelPicker.current")}
												className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-secondary)"
											/>
										)}
									</OptionRow>
								);
							});
							// One account in view: its rows alone, no header to read past.
							return grouped.length > 1 ? (
								<OptionGroup data-account-model-group={account.id} key={account.id} label={groupLabel}>
									{rows}
								</OptionGroup>
							) : (
								<div
									aria-label={groupLabel}
									data-account-model-group={account.id}
									key={account.id}
									role="group"
								>
									{rows}
								</div>
							);
						})
					)}
				</div>

				{supportsThinking && activeAccounts.length > 0 && (
					<div className="shrink-0 border-t border-(--sc-divider) px-3 py-2" data-model-picker-thinking>
						<ThinkingLevelField />
					</div>
				)}
				{/* Speed beside effort: only where the model in use has a faster tier (no row otherwise). */}
				{hasSpeedModes && activeAccounts.length > 0 && (
					<div className="shrink-0 border-t border-(--sc-divider) px-3 py-2" data-model-picker-speed>
						<SpeedModeField />
					</div>
				)}

				<div
					className="flex shrink-0 items-center justify-end gap-1 border-t border-(--sc-divider) px-1.5 py-1"
					data-model-picker-footer
				>
					<Button
						data-model-picker-manage-accounts
						icon={<Plus />}
						onClick={() => void manageAccounts()}
						size="sm"
						variant="ghost"
					>
						{t("modelPicker.manageAccounts")}
					</Button>
					<Button
						data-model-picker-orchestration
						icon={<Workflow />}
						onClick={() => {
							close();
							openOrchestration();
						}}
						size="sm"
						variant="ghost"
					>
						{t("modelPicker.orchestrationSettings")}
					</Button>
				</div>
			</div>
		</Modal>
	);
}
