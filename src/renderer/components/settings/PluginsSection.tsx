import { ChevronRight, FileText, PackageOpen, RefreshCw, Search, Store } from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import type {
	RpcMarketplacesResult,
	RpcPluginInfo,
	RpcPluginsResult,
	RpcPromptTemplateInfo,
	RpcPromptTemplatesResult,
	RpcResponse,
} from "../../../shared/rpc-types";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import {
	capturePluginActivationOrigin,
	handlePluginActivation,
	isPluginActivationOriginActive,
} from "../../lib/plugin-activation";
import { type TabRpc, useTabRpc } from "../../lib/tab-rpc";
import { toast } from "../../stores/toast";
import { Badge, Button, EmptyState, IconButton, ListRow, Spinner, Switch } from "../common";
import { AddMarketplaceForm, MarketplaceCard } from "../panels/inventory/MarketplacesSection";
import { PluginDetailSheet } from "../panels/inventory/PluginDetailSheet";
import { filterMarketplaces, filterPlugins, filterTemplates } from "../panels/inventory-utils";
import { PluginUiConsent } from "./PluginUiConsent";
import { SettingsRow } from "./SettingsLayout";
import type { PluginsTab as PluginsTabId } from "./settings-catalog";
import {
	HAIRLINE_LIST,
	RpcSkeleton,
	SettingsErrorBanner,
	type TabRpcResource,
	useRowMutation,
	useTabRpcResource,
} from "./shared";

export interface PluginsSectionProps {
	tab: PluginsTabId | null;
	onTabChange: (tab: PluginsTabId) => void;
	query: string;
}

const fetchPlugins = (rpc: TabRpc) => rpc.getPlugins();
const fetchMarketplaces = (rpc: TabRpc) => rpc.getMarketplaces();
const fetchTemplates = (rpc: TabRpc) => rpc.getPromptTemplates();

const usePluginResource = <T,>(active: boolean, fetcher: (rpc: TabRpc) => Promise<RpcResponse>) =>
	useTabRpcResource<T>({
		active,
		fetcher,
		notConnectedKey: "invPanel.notConnected",
		retryOnRevisit: true,
		deferMicrotask: true,
	});

function PluginListTab<T>(p: {
	visible: boolean;
	resource: TabRpcResource<T>;
	shown: number;
	total: number;
	emptyIcon: ReactNode;
	emptyTitle: string;
	emptyActions?: ReactNode;
	beforeList?: ReactNode;
	footer?: ReactNode;
	listClassName?: string;
	children: ReactNode;
}) {
	const t = useT();
	const count = p.resource.loaded && p.total > 0 ? t("invPanel.count", { shown: p.shown, total: p.total }) : undefined;
	const errorBanner = p.resource.error ? (
		<SettingsErrorBanner
			error={p.resource.error}
			onRetry={() => void p.resource.refresh()}
			retryDisabled={!p.resource.ready}
			retryTitle={!p.resource.ready ? t("invPanel.notConnected") : undefined}
			title={t("common.loadFailed")}
		/>
	) : null;

	const body = !p.resource.data ? (
		p.resource.loading ? (
			<RpcSkeleton />
		) : (
			errorBanner
		)
	) : (
		<>
			{errorBanner}
			{p.beforeList}
			{p.shown === 0 ? (
				p.total === 0 ? (
					<EmptyState actions={p.emptyActions} icon={p.emptyIcon} size="row" title={p.emptyTitle} />
				) : (
					<EmptyState icon={<Search />} size="sm" title={t("invPanel.noMatch")} />
				)
			) : (
				<div className={cx(HAIRLINE_LIST, p.listClassName)}>{p.children}</div>
			)}
		</>
	);

	return (
		<div className={cx("flex flex-col gap-3", !p.visible && "hidden")}>
			{count && (
				<div className="flex items-center justify-end gap-2">
					<span className="text-sc-xs whitespace-nowrap tabular-nums text-(--sc-text-muted)">{count}</span>
					<IconButton
						disabled={!p.resource.ready}
						icon={<RefreshCw />}
						label={!p.resource.ready ? t("invPanel.notConnected") : t("common.refresh")}
						loading={p.resource.loading}
						onClick={() => void p.resource.refresh()}
						size="sm"
					/>
				</div>
			)}
			{body}
			{p.footer && <p className="text-sc-md text-(--sc-text-muted)">{p.footer}</p>}
		</div>
	);
}

function PluginsTab(p: {
	resource: TabRpcResource<RpcPluginsResult>;
	visible: boolean;
	query: string;
	onOpenDetail: (plugin: RpcPluginInfo) => void;
	onBrowseMarketplaces: () => void;
}) {
	const tabRpc = useTabRpc();
	const t = useT();
	const mutation = useRowMutation(p.resource.refresh, p.resource.ready);
	const plugins = useMemo(() => filterPlugins(p.resource.data?.plugins ?? [], p.query), [p.resource.data, p.query]);

	const handleToggle = async (plugin: RpcPluginInfo) => {
		if (!p.resource.ready) return;
		const origin = capturePluginActivationOrigin();
		if (!origin) {
			toast({ variant: "warning", message: t("pluginActivation.routePending") });
			return;
		}
		const key = plugin.id ?? `npm:${plugin.name}`;
		const next = !mutation.effective(key, plugin.enabled);
		await mutation.run(
			key,
			next,
			() => tabRpc.setPluginEnabled(plugin.id ?? plugin.name, next, plugin.scope),
			t("invPanel.pluginToggleFailed"),
			{
				onSuccess: async res => {
					const data = res.data as { activation?: string } | undefined;
					await handlePluginActivation(
						data?.activation,
						{ pluginId: plugin.id ?? plugin.name, expected: next ? "enabled" : "disabled" },
						origin,
					);
				},
				shouldReportError: () => isPluginActivationOriginActive(origin),
			},
		);
	};

	return (
		<PluginListTab
			emptyActions={
				<Button onClick={p.onBrowseMarketplaces} size="sm">
					{t("invPanel.plugins.browseMarketplaces")}
				</Button>
			}
			emptyIcon={<PackageOpen />}
			emptyTitle={t("invPanel.plugins.empty")}
			listClassName="py-1"
			resource={p.resource}
			shown={plugins.length}
			total={p.resource.data?.plugins.length ?? 0}
			visible={p.visible}
		>
			{plugins.map(plugin => {
				const key = plugin.id ?? `npm:${plugin.name}`;
				const enabled = mutation.effective(key, plugin.enabled);
				return (
					<ListRow
						key={key}
						meta={
							<span className="relative z-(--sc-z-raised) flex items-center gap-1.5">
								<Badge variant={plugin.marketplace === "npm" ? "info" : "default"}>
									{plugin.marketplace === "npm" ? "npm" : plugin.marketplace}
								</Badge>
								{plugin.scope && <Badge variant="muted">{t(`invPanel.scope.${plugin.scope}`)}</Badge>}
								{plugin.shadowedBy && (
									<Badge dot variant="warning">
										{t("invPanel.shadowedBy", { scope: t(`invPanel.scope.${plugin.shadowedBy}`) })}
									</Badge>
								)}
								{mutation.busyKey === key ? (
									<span className="flex h-(--sc-hit-min) w-8 items-center justify-center">
										<Spinner size="sm" spin />
									</span>
								) : (
									<Switch
										checked={enabled}
										disabled={mutation.busyKey !== null || !p.resource.ready}
										label={`${plugin.name}: ${enabled ? t("invPanel.enabled") : t("invPanel.disabled")}`}
										onCheckedChange={() => void handleToggle(plugin)}
									/>
								)}
								<ChevronRight aria-hidden="true" className="size-(--sc-icon-sm) text-(--sc-text-muted)" />
							</span>
						}
						onClick={() => p.onOpenDetail(plugin)}
						secondary={[
							plugin.version && `v${plugin.version}`,
							plugin.id && plugin.id !== plugin.name ? plugin.id : null,
						]
							.filter(Boolean)
							.join(" · ")}
						title={plugin.name}
						titleText={t("pluginDetail.openHint")}
					/>
				);
			})}
		</PluginListTab>
	);
}

function MarketplacesTab(p: { resource: TabRpcResource<RpcMarketplacesResult>; visible: boolean; query: string }) {
	const t = useT();
	const marketplaces = useMemo(
		() => filterMarketplaces(p.resource.data?.marketplaces ?? [], p.query),
		[p.resource.data, p.query],
	);
	return (
		<PluginListTab
			beforeList={<AddMarketplaceForm onAdded={p.resource.refresh} ready={p.resource.ready} />}
			emptyIcon={<Store />}
			emptyTitle={t("invPanel.marketplaces.empty")}
			footer={t("marketplace.footerNote")}
			resource={p.resource}
			shown={marketplaces.length}
			total={p.resource.data?.marketplaces.length ?? 0}
			visible={p.visible}
		>
			{marketplaces.map(m => (
				<MarketplaceCard key={m.name} marketplace={m} ready={p.resource.ready} reload={p.resource.refresh} />
			))}
		</PluginListTab>
	);
}

function TemplatesTab(p: { resource: TabRpcResource<RpcPromptTemplatesResult>; visible: boolean; query: string }) {
	const t = useT();
	const templates = useMemo(
		() => filterTemplates(p.resource.data?.templates ?? [], p.query),
		[p.resource.data, p.query],
	);
	return (
		<PluginListTab
			emptyIcon={<FileText />}
			emptyTitle={t("invPanel.templates.empty")}
			footer={t("invPanel.readonlyNote")}
			resource={p.resource}
			shown={templates.length}
			total={p.resource.data?.templates.length ?? 0}
			visible={p.visible}
		>
			{templates.map((tpl: RpcPromptTemplateInfo) => (
				<SettingsRow
					badge={
						<>
							<Badge variant="muted">{tpl.source}</Badge>
							{tpl.argumentHint && (
								<code className="rounded-(--sc-radius-xs) bg-(--sc-selected) px-1.5 py-px font-mono text-sc-sm text-(--sc-text-secondary)">
									{tpl.argumentHint}
								</code>
							)}
						</>
					}
					description={tpl.description || undefined}
					key={`${tpl.source}:${tpl.name}`}
					label={tpl.name}
				/>
			))}
		</PluginListTab>
	);
}

export function PluginsSection({ tab, onTabChange, query }: PluginsSectionProps) {
	const [detailPlugin, setDetailPlugin] = useState<RpcPluginInfo | null>(null);
	const plugins = usePluginResource<RpcPluginsResult>(tab === "plugins", fetchPlugins);
	const marketplaces = usePluginResource<RpcMarketplacesResult>(tab === "marketplaces", fetchMarketplaces);
	const templates = usePluginResource<RpcPromptTemplatesResult>(tab === "templates", fetchTemplates);

	return (
		<div className={cx("flex flex-col gap-4", tab === null && "hidden")}>
			<PluginsTab
				onBrowseMarketplaces={() => onTabChange("marketplaces")}
				onOpenDetail={setDetailPlugin}
				query={query}
				resource={plugins}
				visible={tab === "plugins"}
			/>
			<PluginUiConsent visible={tab === "plugins" && plugins.ready} />
			<MarketplacesTab query={query} resource={marketplaces} visible={tab === "marketplaces"} />
			<TemplatesTab query={query} resource={templates} visible={tab === "templates"} />
			<PluginDetailSheet onChanged={plugins.refresh} onClose={() => setDetailPlugin(null)} plugin={detailPlugin} />
		</div>
	);
}
