import { Check } from "lucide-react";
import type { ReactNode } from "react";
import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useId, useMemo, useRef, useState } from "react";
import { ipcBackendProviderMarkId } from "../../../shared/account-channels";
import { type AccountModelDescriptor, findAccountModel, type RegisteredAccount } from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import { pickerSearchUsesKeyboard } from "../../hooks/use-shell-mode";
import { cx, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { listboxTarget } from "../../lib/listbox-nav";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { BackendMark } from "../agent-backends/BackendMark";
import {
	BrandMark,
	EmptyState,
	InlineNotice,
	OptionGroup,
	OptionRow,
	SearchField,
	SegmentedChoice,
	Select,
	Spinner,
	type TabItem,
	Tabs,
} from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { sameNameSuffixes } from "../settings/providers/provider-marks";
import {
	AUTO_ACCOUNT,
	autoAccount,
	isReady,
	modelTabOf,
	type PickerRow,
	type PickerTab,
	pickerRows,
	providerTabsOf,
	rowKeyOf,
	shortAccountLabels,
} from "./coordinator-picker-model";

/** Up to this many accounts the account choice is a segmented track; more read as a menu. */
const SEGMENTED_ACCOUNTS = 3;

export interface CoordinatorOption {
	key: string;
	account: RegisteredAccount;
	model: AccountModelDescriptor;
}

export function ProviderModelList({
	open,
	activeAccounts,
	currentSelection,
	accountChoices,
	device,
	switchingKey,
	disabled = false,
	moveCurrentOnAccountChoice = false,
	selectOption,
	actions,
	notice,
	emptyState,
	footer,
}: {
	open: boolean;
	activeAccounts: readonly RegisteredAccount[];
	currentSelection?: AccountModelRef | null;
	accountChoices: Map<string, string>;
	device?: string;

	switchingKey?: string | null;
	disabled?: boolean;
	moveCurrentOnAccountChoice?: boolean;
	selectOption: (option: CoordinatorOption, stay?: boolean) => Promise<boolean>;
	actions?: ReactNode;
	notice?: ReactNode;
	emptyState?: ReactNode;
	footer?: ReactNode;
}) {
	const t = useT();
	const usageEntries = useUsageOverviewStore(s => (s.device === device ? s.overview?.entries : undefined));
	const [query, setQuery] = useState("");
	/** The provider tab the person chose since the picker opened; null = the model in use's. */
	const [pickedTab, setPickedTab] = useState<string | null>(null);
	const [activeIndex, setActiveIndex] = useState(0);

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
	}, [open]);
	const selectedAccount = activeAccounts.find(account => account.id === currentSelection?.accountId);
	// A selection saved on an Antigravity effort row (`gemini-4-neon-high`) is its family's row.
	const currentModel =
		selectedAccount && currentSelection
			? findAccountModel(selectedAccount.cachedModels, currentSelection.modelId, currentSelection.subProvider)
			: undefined;

	/** One tab per provider (per sub-provider for OMP), in the accounts' order. */
	const providers = useMemo(() => providerTabsOf(activeAccounts, t), [activeAccounts, t]);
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
	// Each provider keeps a visible name and mark on the scrollable strip.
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
						{subProvider && (
							<span
								className="absolute -right-1.5 -bottom-1 flex rounded-(--sc-radius-sm) bg-(--sc-surface-popover)"
								data-omp-badge
							>
								<BrandMark size={10} />
							</span>
						)}
					</span>
				),
			})),
		[providers],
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
		() => pickerRows(orderedAccounts, searching ? providers : viewTab ? [viewTab] : [], choiceOf, query, t),
		[orderedAccounts, providers, viewTab, searching, query, choices, t],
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
		if (
			!moveCurrentOnAccountChoice ||
			tab.id !== currentTab ||
			!currentModel ||
			!selectedAccount ||
			currentKey === undefined
		)
			return;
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
	const accountLabels = useMemo(() => (accountTab ? shortAccountLabels(accountTab, t) : null), [accountTab, t]);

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
	return (
		<div className="flex h-full min-h-0 flex-col" data-provider-model-picker>
			<div className="flex shrink-0 items-center gap-1 border-b border-(--sc-line) p-1.5">
				<div className="min-w-0 flex-1">
					<SearchField
						className="focus:border-(--sc-line-control)! focus-visible:outline-none"
						data-dialog-nofocus={pickerSearchUsesKeyboard() ? undefined : ""}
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
				{actions}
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
						if (via === "click" && pickerSearchUsesKeyboard()) inputRef.current?.focus();
					}}
					tabs={providerTabs}
				/>
			)}
			{accountTab && accountLabels && (
				<div
					className="flex shrink-0 items-center gap-2 border-b border-(--sc-line) px-2 py-1"
					data-model-picker-account={accountTab.id}
				>
					<span className="shrink-0 text-sc-xs text-(--sc-text-muted)" id={`${listboxId}-account`}>
						{t("modelPicker.account.label")}
					</span>
					{readyOf(accountTab).length <= SEGMENTED_ACCOUNTS ? (
						<SegmentedChoice
							aria-labelledby={`${listboxId}-account`}
							className="min-w-0 max-w-full overflow-x-auto [&>button]:h-6"
							disabled={switchingKey != null || disabled}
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
									label: accountLabels.get(account.id) ?? account.id,
									name: accountLabels.get(account.id) ?? account.id,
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
								disabled={switchingKey != null || disabled}
								onChange={event => chooseAccount(accountTab, event.currentTarget.value)}
								options={[
									{ value: AUTO_ACCOUNT, label: t("modelPicker.account.auto") },
									...readyOf(accountTab).map(account => ({
										value: account.id,
										label: accountLabels.get(account.id) ?? account.id,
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
			{notice}
			<div
				className="min-h-0 flex-1 overflow-y-auto p-1"
				id={listboxId}
				ref={listRef}
				role={flatOptions.length > 0 ? "listbox" : undefined}
			>
				{emptyState ??
					(flatOptions.length === 0 ? (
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
										data-model-id={model.id}
										data-model-sub-provider={model.subProvider ?? undefined}
										data-option-index={optionIndex}
										disabled={switchingKey != null || disabled}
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
					))}
			</div>
			{footer}{" "}
		</div>
	);
}
