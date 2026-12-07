import { RefreshCw, Tags } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo } from "react";
import { HIDDEN_ROLE_IDS, type RoleGroupId, roleGroup } from "../../../../resources/gui-bridge/model-role-contracts";
import type {
	CompactionPoint,
	ModelRoleEffective,
	ModelRoleEntry,
	ProviderInfo,
	UsageReport,
} from "../../../shared/rpc-types";
import { THINKING_LEVEL_VALUES } from "../../../shared/rpc-types";
import { useUsageRead, useUsageReports } from "../../hooks/use-usage-reports";
import { useCompactionPoints } from "../../lib/compaction-limits";
import { cx } from "../../lib/format";
import { useLang, useT } from "../../lib/i18n";
import { useTabRpc } from "../../lib/tab-rpc";
import { usageLimitLabel } from "../../lib/usage-labels";
import { inUseReport, tightestLimit } from "../../lib/usage-reports";
import { useModelStore } from "../../stores/model";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	Badge,
	EmptyState,
	IconButton,
	InlineNotice,
	LinkButton,
	NEAR_FRACTION,
	ProgressBar,
	SettingInfo,
	Tooltip,
} from "../common";
import { CompactsAt } from "./CompactsAt";
import { JUDGE_ASSIST_SETTING_TARGET } from "./JudgeAssistRow";
import { ModelValueSelect, modelValueGroups } from "./ModelValueSelect";
import {
	type CompactModelLabel,
	compactModelLabel,
	compactModelLabels,
	compactModelText,
	modelRefOf,
} from "./providers/provider-marks";
import { SettingsRow, SettingsSection } from "./SettingsLayout";
import {
	RetryNotice,
	RpcSkeleton,
	resolveRoleName,
	roleRank,
	type Translate,
	useBusyAction,
	useModelRoles,
} from "./shared";

const GROUP_ORDER: readonly RoleGroupId[] = ["conversation", "agent", "io"];

const localized = (t: Translate, key: string) => {
	const text = t(key);
	return text === key ? undefined : text;
};

function rolePurpose(entry: ModelRoleEntry, name: string, t: Translate, lang: string): string {
	const own = localized(t, `modelRoles.use.${entry.id}`);
	if (own) return own;
	const kinds = (entry.accepts ?? []).map(kind => localized(t, `modelRoles.kind.${kind}`) ?? kind);
	if (kinds.length > 0) {
		return t("modelRoles.generic.use", {
			name,
			kinds: new Intl.ListFormat(lang, { type: "unit", style: "short" }).format(kinds),
		});
	}
	return t(entry.section === "kind" ? "modelRoles.generic.useKind" : "modelRoles.generic.useChat", { name });
}

function roleFallback(entry: ModelRoleEntry, t: Translate, roleName: (id: string) => string): string | undefined {
	if (entry.model !== undefined) return undefined;
	const own = localized(t, `modelRoles.fallback.${entry.id}`);
	if (own) return own;
	const effective = entry.effective;
	if (effective?.via) return t("modelRoles.generic.fallback.via", { role: roleName(effective.via) });
	if (effective?.source === "session") return t("modelRoles.generic.fallback.session");
	if (effective?.source === "none") return t("modelRoles.generic.fallback.none");
	return t(entry.defaults?.length ? "modelRoles.generic.fallback.builtin" : "modelRoles.generic.fallback.pool");
}

function providerProblem(provider: ProviderInfo | undefined, usage: readonly UsageReport[], t: Translate) {
	if (!provider) return null;
	if (provider.disabled) return <Badge variant="muted">{t("modelRoles.account.off")}</Badge>;
	if (!provider.authenticated)
		return (
			<Badge dot variant="warning">
				{t("modelRoles.account.signedOut")}
			</Badge>
		);
	const report = inUseReport(usage, provider.id);
	const quota = report ? tightestLimit(report) : null;
	if (!quota || quota.fraction < NEAR_FRACTION) return null;
	const percent = Math.round(quota.fraction * 100);
	const title = t("modelRoles.quotaTitle", { limit: usageLimitLabel(quota.limit, t), percent });
	return (
		<Tooltip content={title}>
			<span className="inline-flex items-center gap-1.5" data-role-quota tabIndex={0}>
				<span className="w-12">
					<ProgressBar ariaLabel={title} height={3} value={quota.fraction} valueText="" />
				</span>
				<span className="tabular-nums">{t("modelRoles.quota", { percent })}</span>
			</span>
		</Tooltip>
	);
}

function effectiveLine(p: {
	entry: ModelRoleEntry;
	labels: ReadonlyMap<string, CompactModelLabel>;
	roleName: (id: string) => string;
	providers: readonly ProviderInfo[];
	usage: readonly UsageReport[];
	t: Translate;
	compaction?: CompactionPoint;
}) {
	const { entry, t, compaction } = p;
	const effective = entry.effective;
	if (!effective) {
		return compaction ? (
			<p className="text-sc-md text-(--sc-text-muted)">
				<CompactsAt compact point={compaction} />
			</p>
		) : null;
	}
	if (!effective.model) {
		return (
			<p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sc-md text-(--sc-text-muted)">
				{effective.unavailable ? (
					<>
						<Badge dot variant="warning">
							{t("modelRoles.unavailable")}
						</Badge>
						<Tooltip content={t("modelRoles.unavailableHint", { model: entry.model ?? "" })}>
							<span tabIndex={0}>{entry.model}</span>
						</Tooltip>
					</>
				) : (
					t("modelRoles.noModel")
				)}
			</p>
		);
	}
	const slash = effective.model.indexOf("/");
	const providerId = effective.model.slice(0, slash);
	const inherited = !entry.model || effective.source !== "configured" || effective.unavailable === true;
	const label =
		p.labels.get(effective.model) ??
		compactModelLabel({ provider: providerId, id: effective.model.slice(slash + 1), name: effective.name });
	const level = effective.thinkingLevel;
	const levelName =
		level && (level === "auto" || THINKING_LEVEL_VALUES.some(known => known === level))
			? t(`input.thinking.name.${level}`)
			: level;
	const source =
		effective.source === "fallback"
			? effective.via
				? t("modelRoles.src.via", { role: p.roleName(effective.via) })
				: t("modelRoles.src.builtin")
			: effective.source === "session"
				? t("modelRoles.src.session")
				: undefined;
	const account = providerProblem(
		p.providers.find(provider => provider.id === providerId),
		p.usage,
		t,
	);
	if (!inherited && !account && !levelName && !compaction) return null;
	return (
		<div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sc-xs text-(--sc-text-muted)" data-role-status>
			{entry.model && effective.unavailable && (
				<Tooltip content={t("modelRoles.unavailableHint", { model: entry.model })}>
					<Badge dot tabIndex={0} variant="warning">
						{t("modelRoles.unavailable")}
					</Badge>
				</Tooltip>
			)}
			{inherited && (
				<Tooltip content={[effective.name, effective.model].filter(Boolean).join(" · ")}>
					<span className="flex items-baseline gap-1.5 text-(--sc-text-secondary)" tabIndex={0}>
						{label.name}
						{label.suffix && <span className="tabular-nums text-(--sc-text-muted)">{label.suffix}</span>}
					</span>
				</Tooltip>
			)}
			{inherited && source && <span>{source}</span>}
			{account}
			{levelName && <span>{t("modelRoles.thinking", { level: levelName })}</span>}
			{compaction && <CompactsAt compact point={compaction} />}
		</div>
	);
}

function SkippedLine({
	effective,
	providers,
	t,
}: {
	effective: ModelRoleEffective;
	providers: readonly ProviderInfo[];
	t: Translate;
}) {
	const { lang } = useLang();
	const skipped = effective.skipped;
	if (!skipped) return null;
	const slot = "\u0001";
	const skippedText = compactModelText(compactModelLabel(modelRefOf(skipped.model, skipped.name)));
	const [before = "", after = ""] = t("modelRoles.skipped", { model: skippedText, providers: slot }).split(slot);
	const listed = skipped.providers.map(id => providers.find(provider => provider.id === id));
	const parts = new Intl.ListFormat(lang, { type: "disjunction" }).formatToParts(
		skipped.providers.map((id, index) => listed[index]?.name ?? id),
	);
	const info = [
		t("modelRoles.skipped.info", { model: skipped.name, using: effective.name ?? effective.model ?? "" }),
		skipped.kind === "judge" ? t("modelRoles.skipped.infoJudge") : "",
	]
		.filter(Boolean)
		.join(" ");
	let element = 0;
	return (
		<p className="text-sc-md text-(--sc-text-muted)" data-role-skipped={skipped.model}>
			{before}
			{parts.map(part => {
				if (part.type === "literal") return part.value;
				const index = element++;
				const id = skipped.providers[index] ?? "";
				return listed[index] ? (
					<LinkButton
						data-provider-link={id}
						key={id}
						onClick={() => useUiStore.getState().focusProvider(id)}
						title={t("modelRoles.skipped.open", { provider: part.value })}
					>
						{part.value}
					</LinkButton>
				) : (
					<span key={id}>{part.value}</span>
				);
			})}
			{after}
			<span className="ms-1 inline-flex align-middle">
				<SettingInfo text={info} />
			</span>
		</p>
	);
}

function ModelRoleRow(p: {
	entry: ModelRoleEntry;
	name: string;
	roleName: (id: string) => string;
	providers: readonly ProviderInfo[];
	usage: readonly UsageReport[];
	compaction?: CompactionPoint;
	busy: boolean;
	sidecarReady: boolean;
	onChange: (role: string, modelId: string | null) => void;
}) {
	const t = useT();
	const { lang } = useLang();
	const { entry, name } = p;
	const candidates = entry.candidates ?? [];
	const labels = useMemo(() => compactModelLabels(candidates), [candidates]);
	const groups = useMemo(() => modelValueGroups(candidates, p.providers), [candidates, p.providers]);
	const tag =
		entry.tag &&
		name.toLowerCase() !== entry.tag.toLowerCase() &&
		entry.name.toLowerCase() !== entry.tag.toLowerCase()
			? entry.tag
			: undefined;
	const line = effectiveLine({
		compaction: p.compaction,
		entry,
		labels,
		providers: p.providers,
		roleName: p.roleName,
		t,
		usage: p.usage,
	});
	const details = [
		line && <Fragment key="line">{line}</Fragment>,
		entry.effective?.skipped && (
			<SkippedLine effective={entry.effective} key="skipped" providers={p.providers} t={t} />
		),
		entry.id === "judge" && (
			<p className="text-sc-md" key="judge">
				<LinkButton
					data-judge-assist-link=""
					onClick={() => useUiStore.getState().openSettings(JUDGE_ASSIST_SETTING_TARGET)}
				>
					{t("modelRoles.judgeSmallDecisions")}
				</LinkButton>
			</p>
		),
		entry.source === "project" && (
			<p className="text-sc-md text-(--sc-text-muted)" key="project">
				{t("modelRoles.sourceProject")}
			</p>
		),
		candidates.length === 0 && !entry.effective && (
			<p className="text-sc-md text-(--sc-text-muted)" key="none">
				{t("modelRoles.noCandidates")}
			</p>
		),
	].filter(Boolean);
	return (
		<SettingsRow
			control={
				<ModelValueSelect
					clearLabel={t("modelRoles.default")}
					disabled={p.busy || !p.sidecarReady}
					groups={groups}
					kind="model"
					labelSuffix={t("modelRoles.select", { role: name })}
					onCommit={next => p.onChange(entry.id, next === "" ? null : next)}
					placeholder={t("modelRoles.default")}
					title={!p.sidecarReady ? t("modelRoles.notConnected") : undefined}
					value={entry.model ?? ""}
				/>
			}
			description={
				[rolePurpose(entry, name, t, lang), roleFallback(entry, t, p.roleName)].filter(Boolean).join(" ") ||
				undefined
			}
			id={`model-role-${entry.id}`}
			label={
				tag ? (
					<Tooltip content={tag}>
						<span tabIndex={0}>{name}</span>
					</Tooltip>
				) : (
					name
				)
			}
		>
			{details.length > 0 ? <div className="space-y-0.5">{details}</div> : undefined}
		</SettingsRow>
	);
}

export function ModelRolesSection() {
	const tabRpc = useTabRpc();
	const t = useT();
	const { lang } = useLang();
	const compactionPoints = useCompactionPoints();
	const providers = useModelStore(s => s.providers);
	const refreshProviders = useModelStore(s => s.refreshProviders);
	const { roles, loaded, loading, error, load, sidecarReady } = useModelRoles();
	const roleAction = useBusyAction<string>();

	// The account state and quota beside a row are context, read through the tab's one usage poll
	// (hooks/use-usage-reports.ts): a failed read leaves the rows, never blocks them.
	const usage = useUsageReports() ?? [];
	const readUsage = useUsageRead();

	useEffect(() => {
		if (!sidecarReady) return;
		// The account state beside each row; the catalog the app already holds shows until this answers.
		refreshProviders().catch(() => undefined);
	}, [sidecarReady, refreshProviders]);

	const visible = useMemo(() => roles.filter(role => !role.hidden && !HIDDEN_ROLE_IDS.includes(role.id)), [roles]);
	const roleName = useCallback((id: string) => resolveRoleName(roles, lang, id), [roles, lang]);

	const groups = useMemo(
		() =>
			GROUP_ORDER.map(id => ({
				id,
				roles: visible
					.filter(entry => roleGroup(entry.id, entry.section) === id)
					.sort((a, b) => roleRank(a.id) - roleRank(b.id)),
			})).filter(group => group.roles.length > 0),
		[visible],
	);

	const handleChange = async (role: string, modelId: string | null) => {
		if (!sidecarReady) return;
		const roleLabel = roleName(role);
		const entry = roles.find(candidate => candidate.id === role);
		// Named as the row's picker names it: the compact label over the role's own candidates.
		const modelLabel = modelId
			? compactModelText(
					compactModelLabels(entry?.candidates ?? []).get(modelId) ?? compactModelLabel(modelRefOf(modelId)),
				)
			: modelId;
		await roleAction.run(
			role,
			async () => {
				const res = await tabRpc.setModelRole(role, modelId);
				if (!res.success) {
					toastError({ title: t("modelRoles.failed"), error: res });
					return;
				}
				toast({
					variant: "success",
					message: modelLabel
						? t("modelRoles.set", { role: roleLabel, model: modelLabel })
						: t("modelRoles.cleared", { role: roleLabel }),
				});
				await load();
			},
			t("modelRoles.failed"),
		);
	};

	const hasRows = visible.length > 0;

	return (
		<SettingsSection
			actions={
				<IconButton
					disabled={!sidecarReady}
					icon={<RefreshCw />}
					label={sidecarReady ? t("settings.models.rolesRefresh") : t("modelRoles.notConnected")}
					loading={loading}
					onClick={() => {
						void load();
						void readUsage();
					}}
					size="sm"
				/>
			}
			id="settings-models-roles"
			title={t("settings.models.roles")}
		>
			{!sidecarReady && (
				<InlineNotice
					title={`${t("modelRoles.notConnected")}. ${hasRows ? t("modelRoles.stale") : t("modelRoles.notConnectedHint")}`}
					tone="info"
				/>
			)}
			{sidecarReady && error !== null && (
				<RetryNotice
					detail={error}
					live
					onRetry={() => void load()}
					title={hasRows ? `${t("modelRoles.loadFailed")} ${t("modelRoles.stale")}` : t("modelRoles.loadFailed")}
				/>
			)}
			{loading && !hasRows && <RpcSkeleton />}
			{sidecarReady && loaded && !loading && error === null && !hasRows && (
				<EmptyState icon={<Tags />} size="sm" title={t("modelRoles.empty")} />
			)}
			{groups.map((group, index) => (
				<div aria-labelledby={`model-roles-${group.id}`} key={group.id} role="group">
					<div className={cx("flex items-center justify-between gap-3 pb-0.5", index > 0 && "pt-2")}>
						<div className="flex min-w-0 items-center gap-1.5">
							<h4 className="text-sc-sm font-medium text-(--sc-text-muted)" id={`model-roles-${group.id}`}>
								{t(`modelRoles.group.${group.id}`)}
							</h4>
						</div>
					</div>
					<div className="divide-y divide-(--sc-line)">
						{group.roles.map(entry => (
							<ModelRoleRow
								busy={roleAction.busy === entry.id}
								compaction={compactionPoints?.byRole.get(entry.id)?.point}
								entry={entry}
								key={entry.id}
								name={roleName(entry.id)}
								onChange={handleChange}
								providers={providers}
								roleName={roleName}
								sidecarReady={sidecarReady}
								usage={usage}
							/>
						))}
					</div>
				</div>
			))}
		</SettingsSection>
	);
}
