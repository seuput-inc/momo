/**
 * Unified Account-First Coordinator model selector popover (`[data-model-chip]` -> `ModelPicker`).
 *
 * Shows ONLY models from enabled registered accounts (grouped by account with 1:N
 * disambiguation, active account first), switches atomically via `tabs:set-selection`
 * (refusing cross-account switches while a turn is streaming), keeps Thinking Effort
 * pinned in the footer, and links straight to `+ 계정 추가` and `오케스트레이션`.
 */

import { Check, Plus, RefreshCw, Workflow } from "lucide-react";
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
import { ipcBackendDisplayName, ipcBackendProviderMarkId } from "../../../shared/account-channels";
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
	Badge,
	Button,
	EmptyState,
	IconButton,
	InlineNotice,
	KeyHints,
	Modal,
	type ModalAnchor,
	OptionGroup,
	OptionRow,
	SearchField,
	SkeletonRows,
	Spinner,
} from "../common";
import { SpeedModeField, ThinkingLevelField, useSpeedModeOptions } from "../layout/composer/ThinkingControl";
import { AccountTargetNotice, useAccountTarget } from "../settings/accounts/account-target";
import { ProviderMark } from "../settings/providers/ProviderMark";

const DESKTOP_FLEX_BODY =
	"p-0 [html:not([data-shell=phone])_&]:flex [html:not([data-shell=phone])_&]:flex-col [html:not([data-shell=phone])_&]:overflow-hidden";

const KIND_BADGE_KEY = {
	provider_cli: "accounts.kind.providerCli",
	direct_api: "accounts.kind.directApi",
	omp: "accounts.kind.omp",
} as const;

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
	const heldEffort = useModelStore(state => state.thinkingConfigured ?? state.thinkingLevel);
	const hasSpeedModes = useSpeedModeOptions().length > 0;

	const [query, setQuery] = useState("");
	const [activeIndex, setActiveIndex] = useState(0);
	const [switchingKey, setSwitchingKey] = useState<string | null>(null);
	const [refreshing, setRefreshing] = useState(false);

	const inputRef = useRef<HTMLInputElement>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const listboxId = useId();
	const detailId = `${listboxId}-detail`;
	/** Set on open until the highlight has been put on the model in use. */
	const seedHighlight = useRef(false);

	useEffect(() => {
		if (!open) return;
		setQuery("");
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

	const grouped = useMemo(() => {
		const q = query.trim().toLowerCase();
		const sortedAccounts = [...activeAccounts].sort((a, b) => {
			const aCurrent = currentSelection?.accountId === a.id ? 0 : 1;
			const bCurrent = currentSelection?.accountId === b.id ? 0 : 1;
			return aCurrent - bCurrent;
		});
		const groups: Array<{ account: RegisteredAccount; models: AccountModelDescriptor[] }> = [];
		for (const account of sortedAccounts) {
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
	}, [activeAccounts, currentSelection?.accountId, query]);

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

	const onKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
		if (isImeKeyEvent(event)) return;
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

	const highlighted = flatOptions[activeIndex];
	const highlightedBackendName = highlighted ? ipcBackendDisplayName(highlighted.account.backend) : null;
	// The model in use names the effort it holds; another row lists the efforts it offers.
	const highlightedEfforts =
		highlighted &&
		highlighted.model === currentModel &&
		heldEffort &&
		highlighted.model.reasoningEfforts?.includes(heldEffort)
			? heldEffort
			: highlighted?.model.reasoningEfforts?.join(" / ");
	const activeDetail = highlighted
		? [
				highlighted.account.label,
				highlightedBackendName && !highlighted.account.label.includes(highlightedBackendName)
					? highlightedBackendName
					: null,
				highlighted.model.id,
				highlightedEfforts,
				highlighted.model.contextWindow ? formatTokens(highlighted.model.contextWindow, { trimZero: true }) : null,
			]
				.filter(Boolean)
				.join(" · ")
		: "";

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
				<div className="flex shrink-0 items-center justify-between gap-2 border-b border-(--sc-divider) px-3 py-2">
					<span className="min-w-0 truncate text-sc-xs font-semibold tracking-(--sc-tracking-tight) text-(--sc-text-secondary)">
						{headerTitle}
						{device && <span className="ml-1.5 font-normal text-(--sc-text-muted)">{hostName}</span>}
					</span>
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

				<div className="shrink-0 border-b border-(--sc-divider) p-1.5">
					<SearchField
						aria-describedby={activeDetail ? detailId : undefined}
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
							const identity = accountIdentitySubtitle(account);
							const groupLabel = identity ? `${account.label} · ${identity}` : account.label;
							return (
								<OptionGroup
									action={<Badge variant="default">{t(KIND_BADGE_KEY[account.kind])}</Badge>}
									data-account-model-group={account.id}
									key={account.id}
									label={groupLabel}
								>
									{models.map(model => {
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
									})}
								</OptionGroup>
							);
						})
					)}
				</div>

				{activeDetail && (
					<p
						className="shrink-0 truncate whitespace-nowrap border-t border-(--sc-divider) px-3 py-1.5 text-sc-xs text-(--sc-text-muted) [html[data-input=touch]_&]:hidden"
						data-model-picker-detail
						id={detailId}
					>
						{activeDetail}
					</p>
				)}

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

				<KeyHints
					className="shrink-0"
					data-model-picker-footer
					hints={[
						{ keys: ["↑", "↓"], label: t("modelPicker.keys.move") },
						{ keys: ["↵"], label: t("modelPicker.keys.pick") },
					]}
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
				</KeyHints>
			</div>
		</Modal>
	);
}
