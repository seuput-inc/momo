import { Check, Gauge, RefreshCw, SearchX } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useState } from "react";
import type {
	ModelInfo,
	ModelRoleEntry,
	ModelRoleMetadata,
	ModelRolesResult,
	ProviderInfo,
	UsageLimit,
	UsageReport,
} from "../../../shared/rpc-types";
import { useUsage, useUsageRead } from "../../hooks/use-usage-reports";
import { cx, formatPricePerMillion, formatTokens } from "../../lib/format";
import { useLang, useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { usageLimitLabel } from "../../lib/usage-labels";
import { inUseReport, tightestLimit } from "../../lib/usage-reports";
import { useModelStore } from "../../stores/model";
import { useSessionStore } from "../../stores/session";
import { toast } from "../../stores/toast";
import {
	Badge,
	type BadgeVariant,
	Button,
	Card,
	EmptyState,
	IconButton,
	InlineNotice,
	ProgressBar,
	SearchField,
	Select,
	type SortDirection,
	SortHeader,
	Switch,
} from "../common";
import { modelRoleName } from "./schema-i18n";
import { RetryNotice, RpcSkeleton, runTabRpc, type Translate, useBusyAction } from "./shared";

const ROLE_BADGE: Record<string, BadgeVariant> = {
	success: "success",
	warning: "warning",
	accent: "accent",
	error: "error",
	info: "info",
	muted: "muted",
	dim: "muted",
	default: "default",
};

export interface Row {
	key: string;
	provider: string;
	providerName: string;
	id: string;
	name: string | null;
	authKnown: boolean;
	authenticated: boolean;
	authKind: ProviderInfo["authKind"];
	disabled: boolean;
	contextWindow: number | null;
	costIn: number | null;
	costOut: number | null;
	roles: ModelRoleEntry[];
	quota: { limit: UsageLimit; fraction: number } | null;
}

const cmpNumber = (a: number | null, b: number | null, dir: 1 | -1) =>
	a === null && b === null ? 0 : a === null ? 1 : b === null ? -1 : (a - b) * dir;

export function buildModelRows(input: {
	models: ModelInfo[];
	providers: ProviderInfo[];
	roles: ModelRoleEntry[] | null;
	usage: UsageReport[] | null;
}): Row[] {
	const providerById = new Map(input.providers.map(provider => [provider.id, provider]));
	return input.models.map(model => {
		const key = `${model.provider}/${model.id}`;
		const provider = providerById.get(model.provider);
		const report = inUseReport(input.usage ?? [], model.provider);
		return {
			key,
			provider: model.provider,
			providerName: provider?.name ?? model.provider,
			id: model.id,
			name: typeof model.name === "string" && model.name.length > 0 && model.name !== model.id ? model.name : null,
			authKnown: provider !== undefined,
			authenticated: provider?.authenticated ?? false,
			authKind: provider?.authKind,
			disabled: provider?.disabled ?? false,
			contextWindow: typeof model.contextWindow === "number" ? model.contextWindow : null,
			costIn: typeof model.cost?.input === "number" ? model.cost.input : null,
			costOut: typeof model.cost?.output === "number" ? model.cost.output : null,
			roles: input.roles?.filter(role => role.model === key) ?? [],
			quota: report ? tightestLimit(report) : null,
		};
	});
}

type SortKey = "provider" | "model" | "context" | "cost" | "roles";
export type UnusableReason = "disabled" | "no-auth";

export const unusableReason = (row: Row): UnusableReason | null =>
	row.disabled ? "disabled" : row.authKnown && !row.authenticated ? "no-auth" : null;

const COMPARATORS: Record<SortKey, (a: Row, b: Row, dir: 1 | -1) => number> = {
	provider: (a, b, dir) =>
		a.providerName.localeCompare(b.providerName) * dir || (a.name ?? a.id).localeCompare(b.name ?? b.id),
	model: (a, b, dir) => (a.name ?? a.id).localeCompare(b.name ?? b.id) * dir || a.provider.localeCompare(b.provider),
	context: (a, b, dir) => cmpNumber(a.contextWindow, b.contextWindow, dir),
	cost: (a, b, dir) => cmpNumber(a.costIn, b.costIn, dir) || cmpNumber(a.costOut, b.costOut, dir),
	roles: (a, b, dir) => cmpNumber(a.roles.length, b.roles.length, dir),
};

const CELL = "border-b border-(--sc-line) px-3 py-2";
const SORT_COLUMNS: readonly { key: SortKey; labelKey: string; align?: "end" }[] = [
	{ key: "provider", labelKey: "modelCompare.col.provider" },
	{ key: "model", labelKey: "modelCompare.col.model" },
	{ key: "context", labelKey: "modelCompare.col.context", align: "end" },
	{ key: "cost", labelKey: "modelCompare.col.cost", align: "end" },
	{ key: "roles", labelKey: "modelCompare.col.roles" },
];

function AuthBadge({ row, t }: { row: Row; t: Translate }) {
	if (!row.authKnown) return <Badge variant="muted">?</Badge>;
	if (!row.authenticated) return <Badge variant="muted">{t("providers.badge.noAuth")}</Badge>;
	if (row.authKind === "env") return <Badge variant="info">{t("providers.badge.env")}</Badge>;
	return (
		<Badge dot variant="success">
			{t(row.authKind === "oauth" ? "providers.badge.oauth" : "providers.badge.apikey")}
		</Badge>
	);
}

export function ModelCompareSection({ onOpenBenchmark }: { onOpenBenchmark: () => void }) {
	const tabRpc = useTabRpc();
	const t = useT();
	const { lang } = useLang();
	const authOnlyId = useId();
	const sidecarReady = useSessionStore(s => s.status) === "ready";
	const current = useModelStore(s => s.model);
	const models = useModelStore(s => s.availableModels);
	const providers = useModelStore(s => s.providers);
	const refreshProviders = useModelStore(s => s.refreshProviders);

	const [roles, setRoles] = useState<ModelRoleEntry[] | null>(null);
	const [roleMeta, setRoleMeta] = useState<ModelRoleMetadata[] | null>(null);
	const { reports: usage, error: usageError } = useUsage(feed => feed);
	const readUsage = useUsageRead();
	const [loading, setLoading] = useState(false);
	const [fatalError, setFatalError] = useState<string | null>(null);
	const [failedSections, setFailedSections] = useState<string[]>([]);
	const [query, setQuery] = useState("");
	const [providerFilter, setProviderFilter] = useState("all");
	const [authOnly, setAuthOnly] = useState(false);
	const [sort, setSort] = useState<{ key: SortKey; dir: 1 | -1 }>({ key: "provider", dir: 1 });
	const { busy: busyKey, run: runRow } = useBusyAction<string>();

	const load = useCallback(async () => {
		setFatalError(null);
		setFailedSections([]);
		if (!sidecarReady) return;
		setLoading(true);
		const [catalogR, rolesR, metaR] = await Promise.allSettled([
			refreshProviders(true),
			tabRpc.getModelRoles(),
			tabRpc.getModelRoleMetadata(),
		]);
		const failed: string[] = [];
		if (catalogR.status === "rejected") {
			setFatalError(
				catalogR.reason instanceof Error
					? catalogR.reason.message
					: String(catalogR.reason ?? t("modelCompare.unknownError")),
			);
		}
		if (rolesR.status === "fulfilled" && rolesR.value.success) {
			setRoles((rolesR.value.data as ModelRolesResult | undefined)?.roles ?? []);
		} else {
			setRoles(null);
			failed.push(t("modelCompare.col.roles"));
		}
		setRoleMeta(
			metaR.status === "fulfilled" && metaR.value.success
				? ((metaR.value.data as { roles?: ModelRoleMetadata[] } | undefined)?.roles ?? [])
				: null,
		);
		setFailedSections(failed);
		setLoading(false);
	}, [sidecarReady, t, refreshProviders, tabRpc.getModelRoles, tabRpc.getModelRoleMetadata]);

	useEffect(() => {
		void load();
	}, [load]);

	const reloadRoles = useCallback(async () => {
		if (!sidecarReady) return;
		try {
			const res = await tabRpc.getModelRoles();
			if (res.success) setRoles((res.data as ModelRolesResult | undefined)?.roles ?? []);
		} catch {}
	}, [sidecarReady, tabRpc.getModelRoles]);

	const reload = () => {
		void load();
		if (sidecarReady) void readUsage();
	};
	const failed = usageError === null ? failedSections : [...failedSections, t("modelCompare.col.quota")];
	const metaById = useMemo(() => new Map((roleMeta ?? []).map(m => [m.id, m])), [roleMeta]);
	const rows = useMemo<Row[]>(
		() => buildModelRows({ models, providers, roles, usage }),
		[models, providers, roles, usage],
	);

	const providerOptions = useMemo(() => {
		const nameById = new Map<string, string>();
		for (const row of rows) if (!nameById.has(row.provider)) nameById.set(row.provider, row.providerName);
		return [
			{ value: "all", label: t("modelCompare.allProviders") },
			...[...nameById.entries()]
				.sort(([, a], [, b]) => a.localeCompare(b))
				.map(([value, label]) => ({ value, label })),
		];
	}, [rows, t]);

	const visibleRows = useMemo(() => {
		const q = query.trim().toLowerCase();
		return rows
			.filter(row => {
				if (authOnly && row.authKnown && !row.authenticated) return false;
				if (providerFilter !== "all" && row.provider !== providerFilter) return false;
				return (
					!q || [row.id, row.provider, row.providerName, row.name].some(text => text?.toLowerCase().includes(q))
				);
			})
			.sort((a, b) => COMPARATORS[sort.key](a, b, sort.dir));
	}, [rows, query, authOnly, providerFilter, sort]);

	const isCurrent = useCallback(
		(row: Row) => current !== null && current.provider === row.provider && current.id === row.id,
		[current],
	);

	const sortDirection = (key: SortKey): SortDirection | null =>
		sort.key === key ? (sort.dir === 1 ? "ascending" : "descending") : null;
	const handleSort = useCallback((key: SortKey) => {
		setSort(prev => (prev.key === key ? { key, dir: prev.dir === 1 ? -1 : 1 } : { key, dir: 1 }));
	}, []);

	const assignSession = useCallback(
		async (row: Row) => {
			if (!sidecarReady || busyKey !== null || isCurrent(row) || unusableReason(row) !== null) return;
			await runRow(row.key, async () => {
				const res = await runTabRpc(() => tabRpc.setModel(row.provider, row.id), t("modelCompare.setFailed"));
				if (res.ok)
					toast({ variant: "success", message: t("modelCompare.setSuccess", { model: row.name ?? row.key }) });
			});
		},
		[busyKey, isCurrent, runRow, sidecarReady, t, tabRpc],
	);

	const roleName = useCallback(
		(roleId: string): string => metaById.get(roleId)?.name ?? roles?.find(r => r.id === roleId)?.name ?? roleId,
		[metaById, roles],
	);

	const assignRole = useCallback(
		async (row: Row, roleId: string) => {
			const currentRoleId = row.roles[0]?.id ?? "";
			if (!sidecarReady || roleId === currentRoleId || busyKey !== null) return;
			await runRow(row.key, async () => {
				const res = await runTabRpc(
					() => (roleId ? tabRpc.setModelRole(roleId, row.key) : tabRpc.setModelRole(currentRoleId, null)),
					t("modelCompare.roleFailed"),
				);
				if (!res.ok) return;
				toast({
					variant: "success",
					message: roleId
						? t("modelCompare.roleSet", { role: roleName(roleId), model: row.name ?? row.key })
						: t("modelCompare.roleCleared", { role: roleName(currentRoleId) }),
				});
				await reloadRoles();
			});
		},
		[busyKey, reloadRoles, roleName, runRow, sidecarReady, t, tabRpc],
	);

	/** Roles offered in the per-row picker: non-hidden, plus any hidden role already on this row (so it can be cleared). */
	const roleOptions = useCallback(
		(row: Row) => [
			{ value: "", label: t("modelCompare.noRole") },
			...(roles ?? [])
				.filter(role => !metaById.get(role.id)?.hidden || row.roles.some(r => r.id === role.id))
				.map(role => ({ value: role.id, label: roleName(role.id) })),
		],
		[roles, metaById, roleName, t],
	);

	const clearFilters = () => {
		setQuery("");
		setProviderFilter("all");
		setAuthOnly(false);
	};

	const body =
		fatalError !== null && rows.length === 0 ? null : loading && rows.length === 0 ? (
			<RpcSkeleton />
		) : rows.length === 0 ? (
			sidecarReady ? (
				<EmptyState size="sm" title={t("modelCompare.emptyCatalog")} />
			) : null
		) : visibleRows.length === 0 ? (
			<EmptyState
				actions={
					<Button onClick={clearFilters} size="sm">
						{t("modelCompare.clearFilters")}
					</Button>
				}
				icon={<SearchX />}
				size="sm"
				title={t("modelCompare.empty")}
			/>
		) : (
			<Card className="max-h-[70vh] overflow-auto" padding="none">
				<table className="w-full min-w-[42rem] border-separate border-spacing-0 text-left text-sc-md">
					<thead className="sticky top-0 z-(--sc-z-raised) bg-(--sc-surface-sidebar)">
						<tr>
							{SORT_COLUMNS.map(col => (
								<SortHeader
									align={col.align}
									className={CELL}
									direction={sortDirection(col.key)}
									key={col.key}
									label={t(col.labelKey)}
									onSort={() => handleSort(col.key)}
								/>
							))}
							<th
								className={cx(
									CELL,
									"text-right text-sc-xs font-medium whitespace-nowrap text-(--sc-text-muted)",
								)}
								scope="col"
							>
								{t("modelCompare.col.actions")}
							</th>
						</tr>
					</thead>
					<tbody className="[&>tr:last-child>td]:border-b-0">
						{visibleRows.map(row => {
							const active = isCurrent(row);
							const busy = busyKey === row.key;
							const blocked = active ? null : unusableReason(row);
							return (
								<tr
									aria-current={active ? "true" : undefined}
									className={cx(
										"transition-colors duration-(--sc-duration-instant)",
										blocked ? "cursor-not-allowed opacity-60" : "cursor-pointer hover:bg-(--sc-hover)",
										active && "bg-(--sc-selected)",
									)}
									key={row.key}
									onClick={() => void assignSession(row)}
									title={
										blocked
											? t(
													blocked === "disabled"
														? "modelCompare.blockedDisabled"
														: "modelCompare.blockedNoAuth",
												)
											: t("modelCompare.useHint")
									}
								>
									<td
										className={cx(
											CELL,
											"border-l-2",
											active ? "border-l-(--sc-accent)" : "border-l-transparent",
										)}
									>
										<div className="flex min-w-0 flex-col gap-1">
											<span className="font-medium whitespace-nowrap text-(--sc-text)">
												{row.providerName}
											</span>
											<div className="flex items-center gap-1.5">
												<AuthBadge row={row} t={t} />
												{row.disabled && <Badge variant="warning">{t("providers.badge.disabled")}</Badge>}
											</div>
											{row.quota && (
												<span
													className="block w-20"
													title={`${t("modelCompare.col.quota")}: ${usageLimitLabel(row.quota.limit, t)}`}
												>
													<ProgressBar
														ariaLabel={`${t("modelCompare.col.quota")}: ${usageLimitLabel(row.quota.limit, t)}`}
														height={3}
														value={row.quota.fraction}
														valueText=""
													/>
												</span>
											)}
										</div>
									</td>
									<td className={cx(CELL, "max-w-[16rem]")}>
										<div className="flex min-w-0 flex-col">
											<div className="flex min-w-0 items-center gap-1.5">
												<span className="truncate font-medium text-(--sc-text)">{row.name ?? row.id}</span>
												{active && (
													<Badge dot variant="accent">
														{t("modelCompare.current")}
													</Badge>
												)}
											</div>
											{row.name && (
												<span className="truncate font-mono text-sc-xs text-(--sc-text-muted)">
													{row.id}
												</span>
											)}
										</div>
									</td>
									<td className={cx(CELL, "text-right whitespace-nowrap tabular-nums")}>
										{row.contextWindow !== null ? (
											<span className="text-(--sc-text)">{formatTokens(row.contextWindow)}</span>
										) : (
											<span className="text-(--sc-text-subtle)">—</span>
										)}
									</td>
									<td className={cx(CELL, "text-right whitespace-nowrap tabular-nums")}>
										{row.costIn !== null && row.costOut !== null ? (
											row.costIn === 0 && row.costOut === 0 ? (
												<span className="text-(--sc-success)">{t("modelCompare.free")}</span>
											) : (
												<span className="text-(--sc-text)">
													{formatPricePerMillion(row.costIn)}
													<span className="text-(--sc-text-subtle)"> / </span>
													{formatPricePerMillion(row.costOut)}
												</span>
											)
										) : (
											<span className="text-(--sc-text-subtle)">—</span>
										)}
									</td>
									<td className={CELL}>
										<div className="flex flex-wrap items-center gap-1">
											{row.roles.map(role => {
												const meta = metaById.get(role.id);
												return (
													<span key={role.id} title={modelRoleName(lang, meta?.name ?? role.name)}>
														<Badge
															variant={ROLE_BADGE[meta?.color ?? role.color ?? "default"] ?? "default"}
														>
															{meta?.tag ?? role.tag ?? role.name}
														</Badge>
													</span>
												);
											})}
											{row.roles.length === 0 && <span className="text-(--sc-text-subtle)">—</span>}
										</div>
									</td>
									<td className={CELL} onClick={event => event.stopPropagation()}>
										<div className="flex items-center justify-end gap-1.5">
											<Select
												aria-label={t("modelCompare.assignRole")}
												className="max-w-[8rem]"
												controlSize="sm"
												disabled={busy || roles === null || !sidecarReady}
												onChange={event => void assignRole(row, event.target.value)}
												options={roleOptions(row)}
												title={!sidecarReady ? t("modelCompare.notConnected") : undefined}
												value={row.roles[0]?.id ?? ""}
											/>
											{active ? (
												<span
													className="flex size-(--sc-control-sm) items-center justify-center text-(--sc-accent)"
													title={t("modelCompare.current")}
												>
													<Check aria-hidden className="size-(--sc-icon-sm)" />
												</span>
											) : (
												<Button
													disabled={!sidecarReady || busyKey !== null || blocked !== null}
													loading={busy}
													onClick={() => void assignSession(row)}
													size="sm"
													disabledReason={!sidecarReady ? t("modelCompare.notConnected") : undefined}
													variant="ghost"
												>
													{t("modelCompare.use")}
												</Button>
											)}
										</div>
									</td>
								</tr>
							);
						})}
					</tbody>
				</table>
			</Card>
		);

	return (
		<div className="flex min-w-0 flex-col gap-3 pt-1">
			{!sidecarReady && (
				<InlineNotice
					title={`${t("modelCompare.notConnected")}. ${t("modelCompare.notConnectedHint")}`}
					tone="info"
				/>
			)}
			{fatalError !== null && (
				<RetryNotice detail={fatalError} live onRetry={reload} title={t("modelCompare.modelsFailed")} />
			)}
			{failed.length > 0 && (
				<RetryNotice
					onRetry={reload}
					title={t("modelCompare.partialWarning", { what: failed.join(", ") })}
					tone="warning"
				/>
			)}

			<div className="flex flex-wrap items-center gap-2">
				{rows.length > 0 && (
					<>
						<div className="min-w-[12rem] flex-1">
							<SearchField
								controlSize="sm"
								label={t("modelCompare.search")}
								onValueChange={setQuery}
								placeholder={t("modelCompare.search")}
								value={query}
							/>
						</div>
						<Select
							aria-label={t("modelCompare.providerFilter")}
							controlSize="sm"
							onChange={event => setProviderFilter(event.target.value)}
							options={providerOptions}
							value={providerFilter}
						/>
						<label
							className="flex h-(--sc-control-sm) cursor-pointer items-center gap-2 text-sc-sm whitespace-nowrap text-(--sc-text-secondary)"
							htmlFor={authOnlyId}
						>
							<Switch checked={authOnly} id={authOnlyId} onCheckedChange={setAuthOnly} />
							{t("modelCompare.authOnly")}
						</label>
					</>
				)}
				<div className="ml-auto flex items-center gap-2">
					{rows.length > 0 && (
						<span className="text-sc-xs whitespace-nowrap text-(--sc-text-muted) tabular-nums">
							{t("modelCompare.count", { shown: visibleRows.length, total: rows.length })}
						</span>
					)}
					<IconButton
						disabled={!sidecarReady}
						icon={<RefreshCw />}
						label={t("common.refresh")}
						loading={loading}
						onClick={reload}
						size="sm"
					/>
					<Button icon={<Gauge />} onClick={onOpenBenchmark} size="sm" variant="secondary">
						{t("modelCompare.runBenchmark")}
					</Button>
				</div>
			</div>

			{body}
		</div>
	);
}
