import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import {
	type AccountModelDescriptor,
	accountModelKey,
	findAccountModel,
	modelTabOf,
	type RegisteredAccount,
	roleModelKey,
} from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import { pickerSearchUsesKeyboard, useShellInput } from "../../hooks/use-shell-mode";
import { useT } from "../../lib/i18n";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { BackendMark } from "../agent-backends/BackendMark";
import { Badge, EmptyState, InlineNotice, OptionGroup, type TabItem, Tabs } from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { sameNameSuffixes } from "../settings/providers/provider-marks";
import { autoRoute, type PickerRow, type PickerTab, pickerRows, providerTabsOf } from "./coordinator-picker-model";
import { ModelOptionRow, ModelSearchBar, usePickerNav } from "./picker-shell";
import { VirtualPickerRows } from "./VirtualPickerRows";

export interface CoordinatorOption {
	key: string;
	account: RegisteredAccount;
	model: AccountModelDescriptor;
}

const modelKey = (row: PickerRow) => row.key;

type Translate = ReturnType<typeof useT>;

function buildListing(
	activeAccounts: readonly RegisteredAccount[],
	accountId: string | undefined,
	providers: PickerTab[],
	viewTab: PickerTab | undefined,
	query: string,
	t: Translate,
) {
	const ordered = [...activeAccounts].sort((a, b) => Number(b.id === accountId) - Number(a.id === accountId));
	const rows = pickerRows(ordered, query.trim() ? providers : viewTab ? [viewTab] : [], query, t);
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
	const sections = [...byTab.values()].map(section => ({
		...section,
		suffixes: sameNameSuffixes(section.rows.map(r => r.model)),
	}));
	const flatOptions = sections.flatMap(s => s.rows);
	const indexByKey = new Map(flatOptions.map((row, i) => [row.key, i]));
	return { sections, flatOptions, indexByKey };
}

// Each immutable snapshot retains its provider tabs and the last unfiltered list across modal mounts.
// Routing still reads live usage and the current selection at render and click time.
const catalogs = new WeakMap<readonly RegisteredAccount[], ReturnType<typeof createCatalog>>();

function createCatalog(accounts: readonly RegisteredAccount[], t: Translate) {
	const providers = providerTabsOf(accounts, t);
	let cached:
		| { accountId: string | undefined; tab: PickerTab | undefined; listing: ReturnType<typeof buildListing> }
		| undefined;
	return {
		providers,
		t,
		list(accountId: string | undefined, tab: PickerTab | undefined, query: string) {
			if (query.trim()) return buildListing(accounts, accountId, providers, tab, query, t);
			if (cached && cached.accountId === accountId && cached.tab === tab) return cached.listing;
			const listing = buildListing(accounts, accountId, providers, tab, "", t);
			cached = { accountId, tab, listing };
			return listing;
		},
	};
}

function catalogFor(accounts: readonly RegisteredAccount[], t: Translate) {
	const cached = catalogs.get(accounts);
	if (cached?.t === t) return cached;
	const catalog = createCatalog(accounts, t);
	catalogs.set(accounts, catalog);
	return catalog;
}

export function ProviderModelList(p: {
	open: boolean;
	activeAccounts: readonly RegisteredAccount[];
	currentSelection?: AccountModelRef | null;
	/** An open chat can keep its model through rotation. A settings role must match its saved route. */
	allowRotation?: boolean;
	device?: string;
	/** An open chat says which models its conversation outgrew. A settings role holds no conversation. */
	compactsFirst?: (model: CoordinatorOption["model"]) => string | undefined;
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
	const touch = useShellInput() === "touch";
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
	// A catalog replacement can leave the same concrete model on a different route. Check its
	// row without changing the held account passed to autoRoute or saving a new selection.
	const alternate = useMemo(() => {
		if (!p.allowRotation || !selectedAccount || !currentSelection || currentModel) return;
		const key = roleModelKey(activeAccounts, currentSelection);
		for (const account of activeAccounts) {
			if (account.status.state !== "ready") continue;
			const model = account.cachedModels.find(
				m => m.id === currentSelection.modelId && accountModelKey(account, m) === key,
			);
			if (model) return { account, model, key };
		}
	}, [p.allowRotation, activeAccounts, selectedAccount, currentSelection, currentModel]);
	const catalog = catalogFor(activeAccounts, t);
	const { providers } = catalog;
	const showTabs = providers.length > 1;
	const homeTab = alternate
		? modelTabOf(alternate.account, alternate.model.subProvider ?? alternate.model.provider)
		: selectedAccount &&
			modelTabOf(
				selectedAccount,
				currentModel?.subProvider ?? currentModel?.provider ?? currentSelection?.subProvider,
			);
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

	const { sections, flatOptions, indexByKey } = useMemo(
		() => catalog.list(currentSelection?.accountId, viewTab, query),
		[catalog, currentSelection?.accountId, viewTab, query],
	);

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

	const currentKey = selectedAccount && currentModel ? accountModelKey(selectedAccount, currentModel) : alternate?.key;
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

	const retiredSelection = currentSelection && selectedAccount?.modelsSource === "live" && !currentModel && !alternate;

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
				className="relative min-h-0 flex-1 overflow-y-auto p-1"
				id={nav.listboxId}
				ref={nav.listRef}
				role={flatOptions.length > 0 ? "listbox" : undefined}
			>
				{p.emptyState ??
					(flatOptions.length === 0 ? (
						<EmptyState size="sm" title={t("modelPicker.noMatch", { query })} />
					) : (
						sections.map(({ tab, rows: sectionRows, suffixes }) => {
							const render = (row: PickerRow, index: number) => {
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
										compactsFirst={row.key === currentKey ? undefined : p.compactsFirst?.(model)}
										contextWindow={model.contextWindow}
										disabled={switchingKey != null || disabled}
										isCurrent={row.key === currentKey}
										key={row.key}
										leading={
											<BackendMark backend={account.backend} subProvider={subProvider} className="size-4" />
										}
										name={model.name || model.id}
										nav={nav}
										onClick={() => void selectOption(option)}
										optionIndex={indexByKey.get(row.key)}
										rowAttrs={{
											"aria-posinset": String(index + 1),
											"aria-setsize": String(sectionRows.length),
											"data-model-account-id": account.id,
											"data-model-id": model.id,
											"data-model-sub-provider": model.subProvider ?? undefined,
										}}
										suffix={suffixes.get(model.id)}
										suffixAttr
										switching={switchingKey === row.key}
									/>
								);
							};
							const items = (
								<VirtualPickerRows
									key={tab.id}
									rows={sectionRows}
									itemKey={modelKey}
									estimate={touch ? 44 : 28}
									initialHeight={576}
									active={nav.activeIndex - indexByKey.get(sectionRows[0].key)!}
									render={render}
								/>
							);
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
