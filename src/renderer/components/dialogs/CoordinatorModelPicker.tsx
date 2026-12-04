/**
 * Unified Account-First Coordinator model selector popover (`[data-model-chip]` -> `ModelPicker`).
 *
 * Shows ONLY models from enabled registered accounts, switches atomically via `tabs:set-selection` (refusing
 * cross-account switches while a turn is streaming), keeps Thinking Effort and Speed under the list, and links straight
 * to `+ 계정 관리` and `오케스트레이션`.
 *
 * With models from two or more providers (the account's runtime: Antigravity, Claude Code, Codex, a direct API, and
 * each sub-provider an OMP account runs) a provider tab strip sits under the search field and opens on the model in
 * use's provider; a search looks through every provider. One provider shows no strip. A tab lists each model once
 * however many accounts offer it; with two or more ready accounts an `Account: Auto | 개인 | 회사` choice says which
 * one a pick runs on (`coordinator-picker-model.ts`). Nothing else: no kind badges, key hints or raw id line (the
 * owner's call, 4 Dec 2026: "부가적인 군더더기 없애").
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
import { ipcBackendProviderMarkId } from "../../../shared/account-channels";
import {
	type AccountModelDescriptor,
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
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { BackendMark } from "../agent-backends/BackendMark";
import {
	BrandMark,
	Button,
	EmptyState,
	IconButton,
	InlineNotice,
	Modal,
	type ModalAnchor,
	OptionGroup,
	OptionRow,
	SearchField,
	SegmentedChoice,
	Select,
	SkeletonRows,
	Spinner,
	type TabItem,
	Tabs,
} from "../common";
import { SpeedModeField, ThinkingLevelField, useSpeedModeOptions } from "../layout/composer/ThinkingControl";
import { AccountTargetNotice, useAccountTarget } from "../settings/accounts/account-target";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { sameNameSuffixes } from "../settings/providers/provider-marks";
import {
	AUTO_ACCOUNT,
	accountChoices,
	autoAccount,
	isReady,
	modelTabOf,
	type PickerRow,
	type PickerTab,
	pickerRows,
	providerTabsOf,
	rowKeyOf,
	shortAccountLabels,
	startingSelection,
} from "./coordinator-picker-model";

const DESKTOP_FLEX_BODY =
	"p-0 [html:not([data-shell=phone])_&]:flex [html:not([data-shell=phone])_&]:flex-col [html:not([data-shell=phone])_&]:overflow-hidden";

/** Up to this many accounts the account choice is a segmented track; more read as a menu. */
const SEGMENTED_ACCOUNTS = 3;

interface CoordinatorOption {
	key: string;
	account: RegisteredAccount;
	model: AccountModelDescriptor;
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
		if (device) return tabRef && activeAccounts.some(a => a.id === tabRef.accountId) ? tabRef : null;
		return startingSelection(tabRef, activeAccounts, defaultCoordinator);
	}, [selectionByTab, effectiveTabId, activeAccounts, defaultCoordinator, device, liveAccount, liveModel]);

	const selectedAccount = activeAccounts.find(account => account.id === currentSelection?.accountId);
	// A selection saved on an Antigravity effort row (`gemini-4-neon-high`) is its family's row.
	const currentModel =
		selectedAccount && currentSelection
			? findAccountModel(selectedAccount.cachedModels, currentSelection.modelId, currentSelection.subProvider)
			: undefined;

	/** One tab per provider (per sub-provider for OMP), in the accounts' order. */
	const providers = useMemo(() => providerTabsOf(activeAccounts), [activeAccounts]);
	const showTabs = providers.length > 1;
	const currentTab = selectedAccount && currentModel ? modelTabOf(selectedAccount, currentModel) : undefined;
	// With the model in use gone from its catalog, the picker still opens on the account's own tab (its endpoint, its
	// OMP sub-provider), so the replacement runs where the chat runs; another tab only when that account lists nothing.
	const homeTab =
		currentTab ??
		(selectedAccount
			? (
					providers.find(
						tab =>
							tab.accounts.includes(selectedAccount) &&
							(tab.subProvider === undefined || tab.subProvider === currentSelection?.subProvider),
					) ?? providers.find(tab => tab.accounts.includes(selectedAccount))
				)?.id
			: undefined);
	const viewTab = providers.find(item => item.id === (pickedTab ?? homeTab)) ?? providers[0];
	const activeTab = showTabs ? viewTab?.id : undefined;
	/** A search looks through every provider; otherwise the list is the chosen tab's. */
	const searching = query.trim().length > 0;
	// The chosen tab spells its provider beside the mark; the others are their marks alone (the name in their tooltip
	// and accessible name), so any number of providers fits the picker's width without cutting a name. A Direct API tab
	// wears a key, an OMP tab the OMP mark, over its provider's.
	const providerTabs = useMemo<TabItem[]>(
		() =>
			providers.map(({ id, label, account, subProvider }) => ({
				id,
				label,
				// An OMP tab spells its provider alone: the OMP mark on its symbol says the rest (read out in words).
				labelContent: subProvider ? (
					<>
						<span className="sr-only">OMP · </span>
						{label.replace(/^OMP · /, "")}
					</>
				) : undefined,
				tooltip: label,
				attrs: { "data-model-provider-tab": id },
				className: id === activeTab && !searching ? undefined : "w-9 justify-center [&>.truncate]:sr-only",
				leading: (
					<span aria-hidden className="relative">
						{subProvider ? (
							<ProviderMark
								className="size-4"
								provider={{ id: subProvider, name: label.replace(/^OMP · /, "") }}
							/>
						) : (
							<BackendMark backend={account.backend} className="size-4" />
						)}
						{account.kind === "direct_api" && (
							<KeyRound className="absolute -right-1.5 -bottom-1 size-3 rounded-sm bg-(--sc-elevated)" />
						)}
						{subProvider && (
							<span className="absolute -right-1.5 -bottom-1 flex rounded-sm bg-(--sc-elevated)" data-omp-badge>
								<BrandMark size={10} />
							</span>
						)}
					</span>
				),
			})),
		[providers, activeTab, searching],
	);

	// Which account a tab's picks run on: `auto` until the person names one of its ready accounts.
	const [, setChoiceVersion] = useState(0);
	const choiceKey = (tab: string) => `${device ?? ""}|${tab}`;
	const readyOf = (tab: PickerTab) => tab.accounts.filter(isReady);
	const choiceOf = (tab: string): string => {
		const held = accountChoices.get(choiceKey(tab));
		const item = providers.find(candidate => candidate.id === tab);
		const ready = item ? readyOf(item) : [];
		return held && ready.length > 1 && ready.some(account => account.id === held) ? held : AUTO_ACCOUNT;
	};
	const choices = providers.map(tab => choiceOf(tab.id)).join(",");
	// The usage of the computer the tab runs on (a paired one's through its link); none while the store still holds
	// another computer's.
	const usageEntries = useUsageOverviewStore(state => (state.device === device ? state.overview?.entries : undefined));

	// The account in use leads, so a model is listed in its order and from its catalog.
	const orderedAccounts = useMemo(
		() =>
			[...activeAccounts].sort(
				(a, b) => (currentSelection?.accountId === a.id ? 0 : 1) - (currentSelection?.accountId === b.id ? 0 : 1),
			),
		[activeAccounts, currentSelection?.accountId],
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `choices` stands for `choiceOf`'s answers.
	const rows = useMemo(
		() => pickerRows(orderedAccounts, searching ? providers : viewTab ? [viewTab] : [], choiceOf, query),
		[orderedAccounts, providers, viewTab, searching, query, choices],
	);
	/** A search's matches by provider (headed only when two or more providers match); else the one tab's. */
	const sections = useMemo(() => {
		const list: Array<{ tab: PickerTab; rows: PickerRow[] }> = [];
		for (const row of rows) {
			const section = list.find(item => item.tab.id === row.tab);
			if (section) section.rows.push(row);
			else {
				const tab = providers.find(item => item.id === row.tab);
				if (tab) list.push({ tab, rows: [row] });
			}
		}
		return list;
	}, [rows, providers]);
	const flatOptions = useMemo(() => sections.flatMap(section => section.rows), [sections]);
	const indexByKey = useMemo(() => new Map(flatOptions.map((row, idx) => [row.key, idx])), [flatOptions]);

	/** The account a row's pick runs on: the tab's named account, else auto's. */
	const accountFor = (row: PickerRow): RegisteredAccount => {
		const chosen = choiceOf(row.tab);
		return (
			(chosen === AUTO_ACCOUNT
				? autoAccount(
						row.accounts,
						currentSelection?.accountId,
						usageEntries,
						Date.now(),
						providers.find(tab => tab.id === row.tab)?.subProvider,
					)
				: row.accounts.find(account => account.id === chosen)) ?? row.accounts[0]
		);
	};
	const optionFor = (row: PickerRow, account = accountFor(row)): CoordinatorOption => ({
		key: row.key,
		account,
		model: findAccountModel(account.cachedModels, row.model.id, row.model.subProvider) ?? row.model,
	});

	useEffect(() => {
		setActiveIndex(index => Math.min(index, Math.max(0, flatOptions.length - 1)));
	}, [flatOptions.length]);

	// The picker opens on the model in use, so its footer and effort row describe that model from the start; once it
	// is listed (accounts can load after the open), or as soon as the person types a query.
	const currentKey = currentTab && currentModel ? rowKeyOf(currentTab, currentModel) : undefined;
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

	const switchTab = (id: string) => {
		// The tab already in view, unfiltered: nothing to reset, the highlight stays where it is.
		if (id === activeTab && !searching) return;
		setPickedTab(id);
		setQuery("");
		setActiveIndex(0);
		// Back on the model in use's tab, its row is highlighted again.
		seedHighlight.current = true;
	};

	/**
	 * The person names a tab's account (or Auto): its rows narrow to that account's, and the model in use, when it is
	 * this tab's and the account offers it, moves there at once (the picker stays open on it).
	 */
	const chooseAccount = (tab: PickerTab, value: string) => {
		const key = choiceKey(tab.id);
		const previous = accountChoices.get(key);
		const hold = (choice: string | undefined) => {
			if (choice === undefined) accountChoices.delete(key);
			else accountChoices.set(key, choice);
			setChoiceVersion(version => version + 1);
		};
		hold(value);
		if (tab.id !== currentTab || !currentModel || !selectedAccount || currentKey === undefined) return;
		const offering = tab.accounts.filter(account =>
			findAccountModel(account.cachedModels, currentModel.id, currentModel.subProvider),
		);
		const target =
			value === AUTO_ACCOUNT
				? autoAccount(offering, selectedAccount.id, usageEntries, Date.now(), tab.subProvider)
				: offering.find(account => account.id === value);
		if (!target || target.id === selectedAccount.id) return;
		// A move the tab refused (busy, signed out) leaves the choice as it was, so the list matches the tab.
		void selectOption(
			optionFor({ key: currentKey, tab: tab.id, model: currentModel, accounts: offering }, target),
			true,
		).then(applied => {
			if (!applied) hold(previous);
		});
	};
	/** The tab whose account choice shows: the one in view with two or more ready accounts, never in a search. */
	const accountTab = !searching && viewTab && readyOf(viewTab).length > 1 ? viewTab : undefined;
	const accountLabels = useMemo(() => (accountTab ? shortAccountLabels(accountTab) : null), [accountTab]);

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
			const row = flatOptions[activeIndex];
			if (row) void selectOption(optionFor(row));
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

				{accountTab && accountLabels && (
					<div
						className="flex shrink-0 items-center gap-2 border-b border-(--sc-divider) px-2 py-1"
						data-model-picker-account={accountTab.id}
					>
						<span className="shrink-0 text-sc-xs text-(--sc-text-muted)" id={`${listboxId}-account`}>
							{t("modelPicker.account.label")}
						</span>
						{readyOf(accountTab).length <= SEGMENTED_ACCOUNTS ? (
							<SegmentedChoice
								aria-labelledby={`${listboxId}-account`}
								className="min-w-0 [&>button]:h-6"
								disabled={switchingKey !== null || isStreaming}
								fit="content"
								onChange={value => chooseAccount(accountTab, value)}
								optionAttr="data-model-account-choice"
								options={[
									{
										value: AUTO_ACCOUNT,
										label: t("modelPicker.account.auto"),
										name: t("modelPicker.account.autoHint"),
									},
									...readyOf(accountTab).map(account => ({
										value: account.id,
										label: accountLabels.get(account.id) ?? account.label,
										name: account.label,
									})),
								]}
								selectOnArrow={false}
								value={choiceOf(accountTab.id)}
							/>
						) : (
							<div className="min-w-0 flex-1">
								<Select
									aria-labelledby={`${listboxId}-account`}
									controlSize="sm"
									data-model-account-select
									disabled={switchingKey !== null || isStreaming}
									onChange={event => chooseAccount(accountTab, event.currentTarget.value)}
									options={[
										{ value: AUTO_ACCOUNT, label: t("modelPicker.account.auto") },
										...readyOf(accountTab).map(account => ({
											value: account.id,
											label: accountLabels.get(account.id) ?? account.label,
										})),
									]}
									title={t("modelPicker.account.autoHint")}
									value={choiceOf(accountTab.id)}
								/>
							</div>
						)}
					</div>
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
					) : flatOptions.length === 0 ? (
						<EmptyState size="sm" title={t("modelPicker.noMatch", { query })} />
					) : (
						sections.map(({ tab, rows: sectionRows }) => {
							// An alias and its dated snapshot read the same: the snapshot's date tells its row apart.
							const suffixes = sameNameSuffixes(sectionRows.map(row => row.model));
							const items = sectionRows.map(row => {
								const { model } = row;
								const suffix = suffixes.get(model.id);
								const account = accountFor(row);
								const optionIndex = indexByKey.get(row.key);
								const isActive = optionIndex !== undefined && optionIndex === activeIndex;
								const isCurrent = row.key === currentKey;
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
										key={row.key}
										onClick={() => void selectOption(optionFor(row, account))}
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
											{suffix && (
												<span
													className="shrink-0 text-sc-2xs font-normal text-(--sc-text-muted) tabular-nums"
													data-model-suffix
												>
													{suffix}
												</span>
											)}
										</span>
										{model.contextWindow != null && (
											<span className="shrink-0 text-sc-2xs text-(--sc-text-muted) tabular-nums">
												{formatTokens(model.contextWindow, { trimZero: true })}
											</span>
										)}
										{switchingKey === row.key && <Spinner size="sm" spin />}
										{isCurrent && (
											<Check
												aria-label={t("modelPicker.current")}
												className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-secondary)"
											/>
										)}
									</OptionRow>
								);
							});
							// One provider in view: its rows alone, no header to read past.
							return sections.length > 1 ? (
								<OptionGroup data-model-provider-group={tab.id} key={tab.id} label={tab.label}>
									{items}
								</OptionGroup>
							) : (
								<div aria-label={tab.label} data-model-provider-group={tab.id} key={tab.id} role="group">
									{items}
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
