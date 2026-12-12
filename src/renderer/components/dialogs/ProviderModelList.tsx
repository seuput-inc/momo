import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import {
	type AccountModelDescriptor,
	accountModelKey,
	findAccountModel,
	modelTabOf,
	type RegisteredAccount,
} from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import { pickerSearchUsesKeyboard } from "../../hooks/use-shell-mode";
import { useT } from "../../lib/i18n";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { BackendMark } from "../agent-backends/BackendMark";
import { Badge, EmptyState, InlineNotice, OptionGroup, type TabItem, Tabs } from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { sameNameSuffixes } from "../settings/providers/provider-marks";
import { autoRoute, type PickerRow, type PickerTab, pickerRows, providerTabsOf } from "./coordinator-picker-model";
import { ModelOptionRow, ModelSearchBar, usePickerNav } from "./picker-shell";

export interface CoordinatorOption {
	key: string;
	account: RegisteredAccount;
	model: AccountModelDescriptor;
}

export function ProviderModelList(p: {
	open: boolean;
	activeAccounts: readonly RegisteredAccount[];
	currentSelection?: AccountModelRef | null;
	device?: string;
	switchingKey?: string | null;
	disabled?: boolean;
	selectOption: (option: CoordinatorOption) => Promise<boolean>;
	actions?: ReactNode;
	onClose?: () => void;
	emptyState?: ReactNode;
	footer?: ReactNode;
}) {
	const { open, activeAccounts, currentSelection, device, switchingKey, selectOption } = p;
	const disabled = p.disabled ?? false;
	const t = useT();
	const usageEntries = useUsageOverviewStore(s => (s.device === device ? s.overview?.entries : undefined));
	const [query, setQuery] = useState("");
	const [pickedTab, setPickedTab] = useState<string | null>(null);
	const seedHighlight = useRef(false);

	const selectedAccount = activeAccounts.find(a => a.id === currentSelection?.accountId);
	const currentModel =
		selectedAccount && currentSelection
			? findAccountModel(selectedAccount.cachedModels, currentSelection.modelId, currentSelection.subProvider)
			: undefined;
	const providers = useMemo(() => providerTabsOf(activeAccounts, t), [activeAccounts, t]);
	const showTabs = providers.length > 1;
	const homeTab =
		selectedAccount &&
		modelTabOf(selectedAccount, currentModel?.subProvider ?? currentModel?.provider ?? currentSelection?.subProvider);
	const viewTab =
		providers.find(item => item.id === (pickedTab ?? homeTab)) ??
		(selectedAccount && providers.find(item => item.accounts.includes(selectedAccount))) ??
		providers[0];
	const activeTab = showTabs ? viewTab?.id : undefined;
	const searching = query.trim().length > 0;

	const providerTabs = useMemo<TabItem[]>(
		() =>
			providers.map(({ id, label, account }) => ({
				id,
				label,
				tooltip: label,
				attrs: { "data-model-provider-tab": id },
				leading: account.customBaseUrl ? (
					<BackendMark backend={account.backend} className="size-4" />
				) : (
					<ProviderMark className="size-4" provider={{ id, name: label }} />
				),
			})),
		[providers],
	);

	const orderedAccounts = useMemo(
		() =>
			[...activeAccounts].sort(
				(a, b) => (currentSelection?.accountId === a.id ? 0 : 1) - (currentSelection?.accountId === b.id ? 0 : 1),
			),
		[activeAccounts, currentSelection?.accountId],
	);
	const rows = useMemo(
		() => pickerRows(orderedAccounts, searching ? providers : viewTab ? [viewTab] : [], query, t),
		[orderedAccounts, providers, viewTab, searching, query, t],
	);
	const sections = useMemo(() => {
		const byTab = new Map<string, { tab: PickerTab; rows: PickerRow[] }>();
		for (const row of rows) {
			let entry = byTab.get(row.tab);
			if (!entry) {
				const tab = providers.find(item => item.id === row.tab);
				if (!tab) continue;
				entry = { tab, rows: [] };
				byTab.set(row.tab, entry);
			}
			entry.rows.push(row);
		}
		return [...byTab.values()];
	}, [rows, providers]);
	const flatOptions = useMemo(() => sections.flatMap(s => s.rows), [sections]);
	const indexByKey = useMemo(() => new Map(flatOptions.map((row, i) => [row.key, i])), [flatOptions]);

	const optionFor = (row: PickerRow) => ({
		key: row.key,
		...autoRoute(row, currentSelection, usageEntries, Date.now()),
	});

	const switchTab = (id: string) => {
		if (id === activeTab && !searching) return;
		setPickedTab(id);
		setQuery("");
		nav.setActiveIndex(0);
		seedHighlight.current = true;
	};

	const nav = usePickerNav({
		open,
		count: flatOptions.length,
		focusOnOpen: false,
		onUnhandledKey: event => {
			if (!showTabs || query || !activeTab || (event.key !== "ArrowLeft" && event.key !== "ArrowRight"))
				return false;
			event.preventDefault();
			const at = providerTabs.findIndex(tab => tab.id === activeTab);
			switchTab(
				providerTabs[(at + (event.key === "ArrowRight" ? 1 : -1) + providerTabs.length) % providerTabs.length].id,
			);
			return true;
		},
		onSelect: index => {
			const row = flatOptions[index];
			if (row) void selectOption(optionFor(row));
		},
	});

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset state on open.
	useEffect(() => {
		if (!open) return;
		setQuery("");
		setPickedTab(null);
		nav.setActiveIndex(0);
		seedHighlight.current = true;
	}, [open]);

	const currentKey = selectedAccount && currentModel ? accountModelKey(selectedAccount, currentModel) : undefined;
	// biome-ignore lint/correctness/useExhaustiveDependencies: seed highlight once the current model appears.
	useEffect(() => {
		if (!seedHighlight.current) return;
		if (query) {
			seedHighlight.current = false;
			return;
		}
		const index = currentKey === undefined ? undefined : indexByKey.get(currentKey);
		if (index === undefined) return;
		seedHighlight.current = false;
		nav.setActiveIndex(index);
	}, [currentKey, indexByKey, query]);

	const retiredSelection = currentSelection && selectedAccount?.modelsSource === "live" && !currentModel;

	return (
		<div className="flex h-full min-h-0 flex-1 flex-col" data-provider-model-picker>
			<ModelSearchBar actions={p.actions} nav={nav} onClose={p.onClose} onQueryChange={setQuery} query={query} />
			{showTabs && activeTab && (
				<Tabs
					activeId={searching ? "" : activeTab}
					ariaLabel={t("modelCompare.providerFilter")}
					className="shrink-0 px-1.5"
					compact
					data-model-provider-tabs
					onChange={(id, via) => {
						switchTab(id);
						if (via === "click" && pickerSearchUsesKeyboard()) nav.inputRef.current?.focus();
					}}
					tabs={providerTabs}
				/>
			)}
			{retiredSelection && (
				<InlineNotice title={t("modelPicker.retired", { model: currentSelection.modelId })} tone="warning" />
			)}
			<div
				className="min-h-0 flex-1 overflow-y-auto p-1"
				id={nav.listboxId}
				ref={nav.listRef}
				role={flatOptions.length > 0 ? "listbox" : undefined}
			>
				{p.emptyState ??
					(flatOptions.length === 0 ? (
						<EmptyState size="sm" title={t("modelPicker.noMatch", { query })} />
					) : (
						sections.map(({ tab, rows: sectionRows }) => {
							const suffixes = sameNameSuffixes(sectionRows.map(r => r.model));
							const items = sectionRows.map(row => {
								const option = optionFor(row);
								const services = [...new Set(row.routes.map(route => route.label))];
								const { account, model, label, subProvider } = option;
								return (
									<ModelOptionRow
										badges={
											<Badge
												size="xs"
												data-model-route
												truncate
												className="max-w-[40%]"
												title={services.join(", ")}
											>
												<span className="flex gap-1">
													<span className="truncate">{label}</span>
													{services.length > 1 && (
														<span className="shrink-0 tabular-nums">+{services.length - 1}</span>
													)}
												</span>
											</Badge>
										}
										contextWindow={model.contextWindow}
										disabled={switchingKey != null || disabled}
										isCurrent={row.key === currentKey}
										key={row.key}
										leading={
											subProvider ? (
												<ProviderMark
													className="size-4"
													provider={{ id: subProvider, name: subProvider }}
												/>
											) : (
												<BackendMark backend={account.backend} className="size-4" />
											)
										}
										name={model.name || model.id}
										nav={nav}
										onClick={() => void selectOption(option)}
										optionIndex={indexByKey.get(row.key)}
										rowAttrs={{
											"data-model-account-id": account.id,
											"data-model-id": model.id,
											"data-model-sub-provider": model.subProvider ?? undefined,
										}}
										suffix={suffixes.get(model.id)}
										suffixAttr
										switching={switchingKey === row.key}
									/>
								);
							});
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
			{p.footer}
		</div>
	);
}
