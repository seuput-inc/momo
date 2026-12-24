/**
 * Model picker: search, models grouped by provider, current model checked.
 * Picking switches this session only (stock `set_model`).
 */

import { KeyRound, Settings2, TriangleAlert } from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { concreteModels } from "../../../shared/model-restore";
import type { ModelInfo, ModelReleaseDatesResult } from "../../../shared/rpc-types";
import { hydrateTabSession, refreshModelState } from "../../hooks/session-hydration";
import { applyModelInfo, hydrateSession } from "../../hooks/use-rpc-events";
import { pickerSearchUsesKeyboard } from "../../hooks/use-shell-mode";
import { compactionPointValue, useCompactionPoints } from "../../lib/compaction-limits";
import { type InlineFailure, inlineFailure } from "../../lib/error-detail";
import { formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { runManualMaintenance } from "../../lib/messages";
import { claudeApiKeyLabel, modelProviderGroup } from "../../lib/model-provider-group";
import { useTabRpc } from "../../lib/tab-rpc";
import { hasAccountsApi } from "../../stores/accounts";
import { chosenModelOf, useModelStore } from "../../stores/model";
import { type SessionStore, useSessionStore } from "../../stores/session";
import { sessionRuntimeStore, useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { applyModelSelection, pickerLevels, queueTurnSelection } from "../../stores/turn-selection";
import { useUiStore } from "../../stores/ui";
import {
	Badge,
	Button,
	Collapse,
	DisclosureButton,
	EmptyState,
	InlineNotice,
	KeyHints,
	OptionGroup,
	SettingInfo,
	SkeletonRows,
	Tabs,
} from "../common";
import { KeyQueryFailure } from "../common/KeyQueryFailure";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { MIN_SERVING_CONTEXT, modelDisplayName } from "../settings/providers/provider-catalog";
import {
	compactModelLabels,
	compareProviderNames,
	groupModelsByProvider,
	stockModelCompany,
	stockModelHeading,
	stockModelService,
	stockRouteLabel,
} from "../settings/providers/provider-marks";
import {
	DEFAULT_SKELETON_WIDTHS,
	ModelEffortRows,
	ModelOptionRow,
	ModelPickerModal,
	ModelRefreshButton,
	ModelSearchBar,
	RetryNotice,
	usePickerNav,
} from "./picker-shell";

const LazyCoordinatorModelPicker = lazy(() =>
	import("./CoordinatorModelPicker").then(m => ({ default: m.CoordinatorModelPicker })),
);

const RECENT_LIMIT = 5;
const RECENT_GROUP = "recent";
const CURRENT_GROUP = "current";
const AUTO_GROUP = "claude-api-auto";

interface PickerGroup {
	id: string;
	provider: string | null;
	models: ModelInfo[];
	collapsed: boolean;
}

type RemoteAwareModel = ModelInfo & { accountId?: string; accountLabel?: string; subProvider?: string | null };
const modelRowKey = (m: ModelInfo) =>
	(m as RemoteAwareModel).accountId
		? `${(m as RemoteAwareModel).accountId}:${m.provider}/${m.id}`
		: `${m.provider}/${m.id}`;

export function ModelPicker() {
	const tabId = useRuntimeTabId();
	const activeTabId = useTabsStore(s => s.activeTabId);
	const tab = useTabsStore(s => s.tabs.find(c => c.id === (tabId || activeTabId)));
	if (tab?.device || hasAccountsApi() || tab?.backend?.kind !== "omp") {
		return (
			<Suspense fallback={null}>
				<LazyCoordinatorModelPicker />
			</Suspense>
		);
	}
	return <LegacyOmpModelPicker />;
}

function LegacyOmpModelPicker() {
	const tabRpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const t = useT();
	const open = useUiStore(s => s.modelPickerOpen);
	const close = useUiStore(s => s.closeModelPicker);
	const openProviders = useUiStore(s => s.openProviders);
	const generation = useModelStore(s => s.catalogGeneration);
	const [readSince, setReadSince] = useState<number | null>(() => generation);
	const accountRead = readSince === null || generation > readSince;
	const catalog = useModelStore(s => s.availableModels);
	const discovery = useModelStore(s => s.discoveryStates);
	const failedKeys = useMemo(
		() =>
			new Map(
				discovery
					.filter(s => s.status === "unavailable" && modelProviderGroup(s.provider) === "anthropic-api-key")
					.map(s => [s.provider, s]),
			),
		[discovery],
	);
	const availableModels = useMemo(
		() =>
			concreteModels(catalog).filter(
				r =>
					!failedKeys.has(r.provider) &&
					(!r.pickerAvailability || (accountRead && r.pickerAvailability !== "account-unverified")),
			),
		[catalog, accountRead, failedKeys],
	);
	const unconfirmed = catalog.some(
		r =>
			!failedKeys.has(r.provider) &&
			r.pickerAvailability &&
			(!accountRead || r.pickerAvailability === "account-unverified"),
	);
	const catalogProviders = useModelStore(s => s.providers);
	const live = useModelStore(chosenModelOf);
	const pending = useModelStore(s => s.nextTurn?.target);
	const current = pending?.model ?? live;
	const autoRoute = useModelStore(s => s.claudeApiRoute);
	const autoSelected = pending
		? Boolean(pending.auto)
		: Boolean(autoRoute && autoRoute.provider === current?.provider);
	const supportsThinking = useModelStore(s => pickerLevels(s).length > 0);
	const refreshProviders = useModelStore(s => s.refreshProviders);
	const contextUsage = useSessionStore(s => s.contextUsage);
	const canCompact = useSessionStore(s => s.canCompact);
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const compactionPoints = useCompactionPoints(open);

	const [query, setQuery] = useState("");
	const [pickedGroup, setPickedGroup] = useState<string | null>(null);
	const [openRouterExpanded, setOpenRouterExpanded] = useState(false);
	const [releaseDates, setReleaseDates] = useState<ReadonlyMap<string, number>>(() => new Map());
	const [switching, setSwitching] = useState<string | null>(null);
	const [loading, setLoading] = useState(false);
	const [error, setError] = useState<InlineFailure | null>(null);
	const requestVersion = useRef(0);
	const [recentSelectors, setRecentSelectors] = useState<readonly string[]>([]);

	const load = useCallback(
		async (forceRefresh: boolean, failedCopy?: string): Promise<void> => {
			const version = ++requestVersion.current;
			const known = useModelStore.getState().availableModels.length > 0;
			setLoading(!known);
			setError(null);
			if (!sidecarReady) {
				if (!known) setError({ message: t("modelPicker.notConnected") });
				setLoading(false);
				return;
			}
			try {
				await refreshProviders(forceRefresh);
				if (version === requestVersion.current) setReadSince(null);
			} catch (cause) {
				if (version === requestVersion.current)
					setError(
						failedCopy ? { message: failedCopy, cause } : inlineFailure(cause, t("modelPicker.notResponding")),
					);
			} finally {
				if (version === requestVersion.current) setLoading(false);
			}
		},
		[refreshProviders, sidecarReady, t],
	);

	useEffect(() => {
		if (!open) setReadSince(generation);
	}, [open, generation]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset picker state on open.
	useEffect(() => {
		if (!open) return;
		setQuery("");
		setPickedGroup(null);
		setOpenRouterExpanded(false);
		nav.setActiveIndex(0);
		void load(false);
		return () => {
			requestVersion.current++;
			setReadSince(useModelStore.getState().catalogGeneration);
		};
	}, [open, load]);

	const hasOpenRouter = availableModels.some(m => m.provider === "openrouter");
	useEffect(() => {
		if (!open || !sidecarReady) return;
		let cancelled = false;
		void tabRpc
			.getRecentModels()
			.then(res => {
				const raw = res.success ? (res.data as { selectors?: unknown } | undefined)?.selectors : undefined;
				if (!cancelled && Array.isArray(raw))
					setRecentSelectors(raw.filter((s): s is string => typeof s === "string"));
				else if (!cancelled) setRecentSelectors([]);
			})
			.catch(() => undefined);
		if (hasOpenRouter) {
			void tabRpc
				.getModelReleaseDates()
				.then(res => {
					if (!cancelled && res.success)
						setReleaseDates(
							new Map(Object.entries((res.data as ModelReleaseDatesResult | undefined)?.dates ?? {})),
						);
				})
				.catch(() => undefined);
		}
		return () => {
			cancelled = true;
		};
	}, [open, sidecarReady, hasOpenRouter, tabRpc]);

	const nameByProvider = useMemo(
		() =>
			new Map(
				catalogProviders.map(({ id, name }) => [
					id,
					modelProviderGroup(id) === "anthropic-api-key" ? claudeApiKeyLabel(id, name, t) : name,
				]),
			),
		[catalogProviders, t],
	);
	const connected = useMemo(
		() => new Set(catalogProviders.filter(p => p.authenticated && !p.disabled).map(p => p.id)),
		[catalogProviders],
	);
	const providerTabs = useMemo(
		() =>
			[...new Set(Array.from(connected, stockModelCompany))]
				.map(id => {
					const label = stockModelHeading(id, nameByProvider.get(id));
					const keyOnly = catalogProviders
						.filter(p => connected.has(p.id) && stockModelCompany(p.id) === id)
						.every(p => p.authKind === "apikey" || modelProviderGroup(p.id) === "anthropic-api-key");
					return {
						id,
						label,
						tooltip: label,
						leading: (
							<span aria-hidden className="relative">
								<ProviderMark className="size-(--sc-icon-md)" provider={{ id, name: label }} />
								{keyOnly && (
									<KeyRound className="absolute -right-1.5 -bottom-1 size-(--sc-icon-sm) rounded-(--sc-radius-sm) bg-(--sc-surface-popover)" />
								)}
							</span>
						),
					};
				})
				.sort((a, b) => compareProviderNames(a.label, b.label) || compareProviderNames(a.id, b.id)),
		[catalogProviders, connected, nameByProvider],
	);
	const activeGroup =
		providerTabs.find(tab => tab.id === (pickedGroup ?? (current && stockModelCompany(current.provider))))?.id ??
		providerTabs[0]?.id;
	const visibleFailures =
		activeGroup === "anthropic" ? [...failedKeys.values()].filter(s => connected.has(s.provider)) : [];

	const groups = useMemo((): PickerGroup[] => {
		const q = query.trim().toLowerCase();
		const filtered = availableModels.filter(
			m =>
				connected.has(m.provider) &&
				stockModelCompany(m.provider) === activeGroup &&
				(!q ||
					[
						m.id,
						m.provider,
						stockRouteLabel(m.provider),
						nameByProvider.get(m.provider),
						m.name,
						m.description,
					].some(v => v?.toLowerCase().includes(q))),
		);
		const relOf = (id: string) => {
			const rel = releaseDates.get(id);
			return typeof rel === "number" && Number.isFinite(rel) ? rel : -Infinity;
		};
		const byProvider = groupModelsByProvider(filtered, catalogProviders, "route").map(
			({ provider, models }): PickerGroup => ({
				id: provider,
				provider,
				models: provider === "openrouter" ? [...models].sort((a, b) => relOf(b.id) - relOf(a.id) || 0) : models,
				collapsed: provider === "openrouter" && !q && !openRouterExpanded,
			}),
		);
		let auto: PickerGroup | undefined;
		if (activeGroup === "anthropic" && byProvider.length > 1) {
			const first = new Map<string, ModelInfo>();
			const shared = new Map<string, ModelInfo>();
			for (const g of byProvider) {
				for (const m of g.models) {
					if (
						modelProviderGroup(m.provider) !== "anthropic-api-key" ||
						m.pickerAvailability !== "account-verified"
					)
						continue;
					const prev = first.get(m.id);
					if (!prev) first.set(m.id, m);
					else if (prev.provider !== m.provider) shared.set(m.id, prev);
				}
			}
			if (shared.size) auto = { id: AUTO_GROUP, provider: null, models: [...shared.values()], collapsed: false };
		}
		const bySelector = new Map(filtered.map(m => [`${m.provider}/${m.id}`, m]));
		const currentModel = current && bySelector.get(`${current.provider}/${current.id}`);
		const recent = q ? [] : recentSelectors.flatMap(s => bySelector.get(s) ?? []);
		const pinned = currentModel?.provider === "openrouter" && !q ? currentModel : undefined;
		const seen = new Set<string>();
		// A row already offered by Auto, Current or Recent never repeats under a route.
		const unique = (models: ModelInfo[], limit = Infinity) => {
			const rows: ModelInfo[] = [];
			for (const model of models) {
				if (seen.has(model.id)) continue;
				seen.add(model.id);
				rows.push(currentModel?.id === model.id ? currentModel : model);
				if (rows.length === limit) break;
			}
			return rows;
		};
		if (auto) for (const model of auto.models) seen.add(model.id);
		const top: PickerGroup[] = auto ? [auto] : [];
		if (pinned) top.push({ id: CURRENT_GROUP, provider: null, models: unique([pinned]), collapsed: false });
		const recentRows = unique(recent, RECENT_LIMIT);
		if (recentRows.length) top.push({ id: RECENT_GROUP, provider: null, models: recentRows, collapsed: false });
		for (const group of byProvider) {
			const models = unique(
				group.models.filter(model => model.id !== currentModel?.id || model.provider === currentModel.provider),
			);
			if (models.length) top.push({ ...group, models });
		}
		return top;
	}, [
		availableModels,
		activeGroup,
		connected,
		current,
		nameByProvider,
		catalogProviders,
		openRouterExpanded,
		query,
		recentSelectors,
		releaseDates,
	]);

	const labels = useMemo(() => compactModelLabels(groups.flatMap(group => group.models)), [groups]);
	const waitingForModels = loading && availableModels.length === 0;
	const showOptions = !error && !waitingForModels && groups.length > 0;
	const flatOptions = useMemo(
		() =>
			showOptions
				? groups.flatMap(g =>
						(g.collapsed ? [] : g.models).map(model => ({
							provider: model.provider,
							modelId: model.id,
							accountId: (model as RemoteAwareModel).accountId,
							model,
							auto: g.id === AUTO_GROUP,
							key: `${g.id}:${modelRowKey(model)}`,
						})),
					)
				: [],
		[groups, showOptions],
	);
	const indexByKey = useMemo(() => new Map(flatOptions.map((o, i) => [o.key, i])), [flatOptions]);

	/** The conversation outgrows this model, so it is compacted first. A backend that takes no such request makes its own room. */
	const isOverContext = (m: ModelInfo, state = { contextUsage, canCompact }) =>
		state.canCompact && (m.contextWindow ?? 0) > 0 && (state.contextUsage?.tokens ?? 0) > (m.contextWindow ?? 0);

	const describeModel = (m: ModelInfo): string => {
		const isCurrent = current?.provider === m.provider && current.id === m.id;
		const compaction =
			m.contextWindow == null && modelProviderGroup(m.provider) === "anthropic-api-key"
				? undefined
				: compactionPoints?.bySelector.get(`${m.provider}/${m.id}`);
		const compactVal = compaction ? compactionPointValue(compaction) : null;
		return [
			modelDisplayName(m),
			m.name && m.name !== m.id ? m.id : null,
			m.description,
			m.int != null && Number.isFinite(m.int) ? t("modelPicker.intelligence", { value: Math.round(m.int) }) : null,
			m.tps != null && Number.isFinite(m.tps) && m.tps > 0
				? t("modelPicker.speed", { value: m.tps >= 10 ? Math.round(m.tps) : m.tps.toFixed(1) })
				: null,
			compaction
				? compactVal === null
					? t("compactionLimits.compactsOff")
					: t("compactionLimits.compactsAt", { value: compactVal })
				: null,
			m.contextWindow != null && m.contextWindow < MIN_SERVING_CONTEXT ? t("modelPicker.smallContextHint") : null,
			!isCurrent && isOverContext(m)
				? t("modelPicker.overContextHint", {
						current: formatTokens(contextUsage?.tokens),
						limit: formatTokens(m.contextWindow),
					})
				: null,
		]
			.filter(Boolean)
			.join(" · ");
	};

	const select = async (provider: string, modelId: string, auto: boolean, accountId?: string) => {
		if (!sidecarReady || switching !== null) return;

		const target = availableModels.find(
			m =>
				m.provider === provider &&
				m.id === modelId &&
				(accountId === undefined || (m as RemoteAwareModel).accountId === accountId),
		);
		const apply = async (signal: AbortSignal) => {
			// The last answer may have filled the destination's context since the pick.
			const session = sessionRuntimeStore<SessionStore>(tabId, "session") ?? useSessionStore;
			const overContext = target !== undefined && isOverContext(target, session.getState());
			if (overContext) {
				const {
					response: compactRes,
					cancelled,
					skipped,
				} = await runManualMaintenance("compact", () => tabRpc.compact(), tabId);
				if (signal.aborted) return;
				if (cancelled) return void toast({ variant: "info", message: t("command.compactCancelled") });
				if (!skipped && !compactRes.success)
					return void toastError({ title: t("modelPicker.compactFailed"), error: compactRes });
				if (!skipped) toast({ variant: "info", message: t("modelPicker.compactedSwitching") });
			}
			const meta = target as RemoteAwareModel | undefined;
			const effectiveAccountId = accountId ?? meta?.accountId;
			const response = auto
				? await tabRpc.command({ type: "set_claude_api_auto_model", modelId })
				: meta?.subProvider !== undefined || effectiveAccountId
					? await tabRpc.command({
							type: "set_model",
							provider,
							modelId,
							...(meta?.subProvider !== undefined ? { subProvider: meta.subProvider } : {}),
							...(effectiveAccountId ? { accountId: effectiveAccountId } : {}),
						})
					: await tabRpc.setModel(provider, modelId);
			if (signal.aborted) return;
			if (!response.success) return void toastError({ title: t("modelPicker.failed"), error: response });
			if (tabId) applyModelInfo(response.data, tabId, { picked: true });
			if (overContext) await (tabId ? hydrateTabSession(tabId) : hydrateSession());
			else if (tabId) await refreshModelState(tabId, () => !signal.aborted);
			return true;
		};
		const pick = async (signal: AbortSignal) => (await apply(signal)) === true;
		const original =
			live?.id === modelId &&
			(!accountId || (live as RemoteAwareModel).accountId === accountId) &&
			(auto ? autoRoute?.provider === live.provider : !autoRoute && live.provider === provider);
		if (
			target &&
			queueTurnSelection(tabId, {
				original,
				target: {
					model: target,
					auto,
					nativeBackend: false,
					levels: target.reasoning === false ? [] : undefined,
					apply: pick,
				},
			})
		) {
			close();
			return;
		}
		setSwitching(accountId ? `${accountId}:${provider}/${modelId}` : `${provider}/${modelId}`);
		try {
			if (await applyModelSelection(tabId, pick)) close();
		} catch (cause) {
			toastError({ title: t("modelPicker.failed"), error: cause });
		} finally {
			setSwitching(null);
		}
	};

	const nav = usePickerNav({
		open,
		count: flatOptions.length,
		focusOnOpen: false,
		onSelect: index => {
			const o = flatOptions[index];
			if (o) void select(o.provider, o.modelId, o.auto, o.accountId);
		},
	});

	const manageProviders = () => {
		close();
		openProviders();
	};
	const activeModel = showOptions ? flatOptions[nav.activeIndex]?.model : undefined;
	const activeDetail = activeModel ? describeModel(activeModel) : "";
	const detailId = `${nav.listboxId}-detail`;
	const notConnected = t("modelPicker.notConnected");

	return (
		<ModelPickerModal ariaLabel={t("modelPicker.searchLabel")} onClose={close} open={open}>
			<div className="flex h-full min-h-0 flex-col">
				{activeGroup && (
					<Tabs
						activeId={activeGroup}
						ariaLabel={t("modelCompare.providerFilter")}
						className="shrink-0 px-1.5"
						onChange={(id, via) => {
							setPickedGroup(id);
							setQuery("");
							nav.setActiveIndex(0);
							if (via === "click" && pickerSearchUsesKeyboard()) nav.inputRef.current?.focus();
						}}
						tabs={providerTabs}
					/>
				)}
				<ModelSearchBar
					actions={
						<ModelRefreshButton
							disabled={!sidecarReady}
							disabledReason={notConnected}
							onRefresh={() => load(true)}
						/>
					}
					describedBy={activeDetail ? detailId : undefined}
					nav={nav}
					onClose={close}
					onQueryChange={setQuery}
					query={query}
				/>
				{!error &&
					visibleFailures.map(({ provider, fetchedAt, lastConfirmedAt, models, stale }) => (
						<div className="px-2 py-1 text-sc-sm" key={provider}>
							<strong>{nameByProvider.get(provider) ?? provider}</strong>
							<KeyQueryFailure
								account={nameByProvider.get(provider) ?? provider}
								disabled={!sidecarReady}
								fetchedAt={fetchedAt}
								lastConfirmedAt={lastConfirmedAt}
								lastModels={stale ? models : undefined}
								provider={provider}
							/>
						</div>
					))}
				{unconfirmed && !error && (
					<InlineNotice
						action={
							<Button
								disabled={!sidecarReady}
								disabledReason={notConnected}
								onClick={() => void load(true)}
								size="sm"
							>
								{t("common.retry")}
							</Button>
						}
						className="px-2"
						title={t("modelPicker.accountUnverified")}
						tone="warning"
					/>
				)}
				<div
					className="min-h-0 flex-1 overflow-y-auto p-1"
					id={nav.listboxId}
					ref={nav.listRef}
					role={showOptions ? "listbox" : undefined}
				>
					{error ? (
						<RetryNotice
							className="px-2"
							disabled={!sidecarReady}
							disabledReason={notConnected}
							failure={error}
							onRetry={() => void load(true, t("modelPicker.stillNotResponding"))}
							retryIcon={undefined}
							title={
								<>
									{error.message}
									<span className="block text-sc-xs text-(--sc-text-muted)">
										{t("modelPicker.notRespondingHint")}
									</span>
								</>
							}
						/>
					) : (visibleFailures.length > 0 && groups.length === 0) ||
						(unconfirmed && availableModels.length === 0) ? null : waitingForModels ? (
						<SkeletonRows className="py-2" label={t("modelPicker.loading")} widths={DEFAULT_SKELETON_WIDTHS} />
					) : !activeGroup || availableModels.length === 0 ? (
						<EmptyState
							actions={
								<Button onClick={manageProviders} size="sm" variant="primary">
									{t("modelPicker.connectProvider")}
								</Button>
							}
							size="sm"
							title={t("modelPicker.empty")}
						/>
					) : groups.length === 0 ? (
						<EmptyState
							size="sm"
							title={query.trim() ? t("modelPicker.noMatch", { query }) : t("modelPicker.empty")}
						/>
					) : (
						<>
							{!sidecarReady && <InlineNotice className="px-2" title={notConnected} tone="warning" />}
							{groups.map(({ id: groupId, provider, models, collapsed }) => {
								const groupName =
									provider === null
										? t(
												groupId === AUTO_GROUP
													? "modelPicker.claudeApiAuto"
													: groupId === CURRENT_GROUP
														? "modelPicker.current"
														: "modelPicker.recent",
											)
										: (nameByProvider.get(provider) ?? provider);
								return (
									<OptionGroup
										action={
											provider === "openrouter" &&
											!query.trim() && (
												<DisclosureButton
													aria-label={groupName}
													inline
													onToggle={() => setOpenRouterExpanded(v => !v)}
													open={!collapsed}
												>
													{models.length}
												</DisclosureButton>
											)
										}
										className={
											groups.length === 1 &&
											provider !== "openrouter" &&
											modelProviderGroup(provider ?? "") !== "anthropic-api-key"
												? "[&>[data-option-group-header]]:hidden"
												: undefined
										}
										data-model-group={groupId}
										key={groupId}
										label={groupName}
									>
										<Collapse open={!collapsed}>
											{models.map(model => {
												const meta = model as RemoteAwareModel;
												const rowKey = modelRowKey(model);
												const auto = groupId === AUTO_GROUP;
												const currentAcct = (current as RemoteAwareModel | null | undefined)?.accountId;
												const isCurrent =
													current?.id === model.id &&
													(!meta.accountId || !currentAcct || currentAcct === meta.accountId) &&
													(auto
														? stockModelCompany(current.provider) === activeGroup
														: current.provider === model.provider && !autoSelected);
												const over = !isCurrent && isOverContext(model);
												const label = labels.get(`${model.provider}/${model.id}`) ?? {
													name: modelDisplayName(model),
												};
												const apiKey = modelProviderGroup(model.provider) === "anthropic-api-key";
												const service = !apiKey && stockModelService(model.provider);
												const baseSuffix = auto
													? undefined
													: apiKey
														? provider === null
															? nameByProvider.get(model.provider)
															: label.suffix?.replace(model.provider, "").trim()
														: label.suffix;
												return (
													<ModelOptionRow
														badges={
															<>
																{service && (
																	<Badge data-model-route size="xs">
																		{service}
																	</Badge>
																)}
																{model.isRecommended && (
																	<Badge variant="accent">{t("modelPicker.badge.recommended")}</Badge>
																)}
																{model.isNew && (
																	<Badge variant="info">{t("modelPicker.badge.new")}</Badge>
																)}
																{model.isBeta && (
																	<Badge variant="warning">{t("modelPicker.badge.beta")}</Badge>
																)}
															</>
														}
														contextWindow={model.contextWindow}
														disabled={switching !== null || !sidecarReady}
														isCurrent={isCurrent}
														key={rowKey}
														leading={
															<ProviderMark
																className="size-4"
																provider={{
																	id: apiKey ? "anthropic" : model.provider,
																	name: nameByProvider.get(model.provider) ?? model.provider,
																}}
															/>
														}
														muted={over}
														name={label.name}
														nav={nav}
														onClick={() => void select(model.provider, model.id, auto, meta.accountId)}
														optionIndex={indexByKey.get(`${groupId}:${rowKey}`)}
														smallContext={
															model.contextWindow != null && model.contextWindow < MIN_SERVING_CONTEXT
														}
														suffix={
															[meta.accountLabel, baseSuffix].filter(Boolean).join(" · ") || undefined
														}
														switching={switching === rowKey}
														trailing={
															over && (
																<span
																	aria-label={t("modelPicker.overContext")}
																	className="flex shrink-0 text-(--sc-warning)"
																	role="img"
																>
																	<TriangleAlert aria-hidden className="size-(--sc-icon-sm)" />
																</span>
															)
														}
													/>
												);
											})}
										</Collapse>
									</OptionGroup>
								);
							})}
						</>
					)}
				</div>
				{activeDetail && (
					<p
						className="line-clamp-2 border-t border-(--sc-line) px-3 py-1.5 text-sc-xs break-words text-(--sc-text-muted) keyboard-hint"
						data-model-picker-detail
						id={detailId}
					>
						{activeDetail}
					</p>
				)}
				<ModelEffortRows supportsThinking={supportsThinking} />
				<KeyHints
					data-model-picker-footer
					hints={[
						{ keys: ["↑", "↓"], label: t("modelPicker.keys.move") },
						{ keys: ["↵"], label: t("modelPicker.keys.pick") },
					]}
				>
					<SettingInfo text={t("modelPicker.sessionOnlyHint")} />
					<Button icon={<Settings2 />} onClick={manageProviders} size="sm" variant="ghost">
						{t("modelPicker.manageProviders")}
					</Button>
				</KeyHints>
			</div>
		</ModelPickerModal>
	);
}
