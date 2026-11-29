/**
 * One model role (stock's or Momo's own) in Settings › Models & accounts › Model roles: what it is for
 * and what an empty one falls back to (`model-role-text.ts`, generic for a role no locale knows) behind the (i), and
 * the picker filtered by stock's `accepts` (the entry's candidates). The line under it says only what the picker does
 * not: an empty role's resolved model (`effective`, resolved by stock in the bridge) and its source, an account
 * problem (off, not signed in, a window near its limit) and a thinking level other than following the session.
 */

import { CircleDashed } from "lucide-react";
import { Fragment, useMemo } from "react";

import type {
	CompactionPoint,
	ModelRoleEffective,
	ModelRoleEntry,
	ProviderInfo,
	UsageReport,
} from "../../../shared/rpc-types";
import { THINKING_LEVEL_VALUES } from "../../../shared/rpc-types";
import { useLang, useT } from "../../lib/i18n";
import { usageLimitLabel } from "../../lib/usage-labels";
import { inUseReport, tightestLimit } from "../../lib/usage-reports";
import { useUiStore } from "../../stores/ui";
import { Badge, LinkButton, NEAR_FRACTION, ProgressBar, SettingInfo, Tooltip } from "../common";
import { CompactsAt } from "./CompactsAt";
import { JUDGE_ASSIST_SETTING_TARGET } from "./JudgeAssistRow";
import { ModelValueSelect, modelValueGroups } from "./ModelValueSelect";
import { roleFallback, rolePurpose } from "./model-role-text";
import { ProviderMark } from "./providers/ProviderMark";
import {
	type CompactModelLabel,
	compactModelLabel,
	compactModelLabels,
	compactModelText,
	modelRefOf,
} from "./providers/provider-marks";
import { SettingsRow } from "./SettingsLayout";

type Translate = (key: string, params?: Record<string, string | number>) => string;

/** The account only when it is a problem: off, not signed in, or the tightest window near its limit. */
function providerProblem({
	provider,
	usage,
	t,
}: {
	provider: ProviderInfo | undefined;
	usage: readonly UsageReport[];
	t: Translate;
}) {
	if (!provider) return null;
	if (provider.disabled) return <Badge variant="muted">{t("modelRoles.account.off")}</Badge>;
	if (!provider.authenticated) {
		return (
			<Badge dot variant="warning">
				{t("modelRoles.account.signedOut")}
			</Badge>
		);
	}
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

/**
 * What the picker does not say: for a role left empty the model it resolves to and where that comes from; an account
 * problem; a thinking level other than following the session; where compaction starts. Nothing at all for a role set
 * directly with no problem, so that row stays one line.
 */
function effectiveLine({
	entry,
	labels,
	roleName,
	providers,
	usage,
	compaction,
	t,
}: {
	entry: ModelRoleEntry;
	/** The picker's labels, so the line names the model as its row does. */
	labels: ReadonlyMap<string, CompactModelLabel>;
	roleName: (id: string) => string;
	providers: readonly ProviderInfo[];
	usage: readonly UsageReport[];
	t: Translate;
	compaction?: CompactionPoint;
}) {
	const effective = entry.effective;
	if (!effective) {
		return compaction ? (
			<p className="text-sc-xs text-(--sc-text-muted)">
				<CompactsAt compact point={compaction} />
			</p>
		) : null;
	}
	if (!effective.model) {
		return (
			<p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-sc-xs text-(--sc-text-muted)">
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
	// A value of its own that does not resolve (signed out, gone) runs on something else: the row says so.
	const inherited = !entry.model || effective.source !== "configured" || effective.unavailable === true;
	const label =
		labels.get(effective.model) ??
		compactModelLabel({ provider: providerId, id: effective.model.slice(slash + 1), name: effective.name });
	const level = effective.thinkingLevel;
	const levelName =
		level && (level === "auto" || THINKING_LEVEL_VALUES.some(known => known === level))
			? t(`input.thinking.name.${level}`)
			: level;
	const source =
		effective.source === "fallback"
			? effective.via
				? t("modelRoles.src.via", { role: roleName(effective.via) })
				: t("modelRoles.src.builtin")
			: effective.source === "session"
				? t("modelRoles.src.session")
				: undefined;
	const account = providerProblem({ provider: providers.find(provider => provider.id === providerId), t, usage });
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

/**
 * What stock prefers for an empty role but cannot use for want of a key (`effective.skipped`): one muted line whose
 * provider names, each a link to its card in Providers & accounts, are the ones that would lift the skip. Names come
 * from the catalog and the provider list, never from this file. The benefit sits behind the (i): stock marks a native
 * judge model as cheaper than a prompted completion for classification (`prompts/system/workflow-notice.md`) and
 * never lets a prompted model stand in for one (`judgment/index.ts` `textJudgeRoleChain`), but says nothing about speed.
 */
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
		<p className="text-sc-xs text-(--sc-text-muted)" data-role-skipped={skipped.model}>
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

/** The provider id of the model a role resolves to (its own pick, else what it falls back to); "" when none. */
function roleProviderId(entry: ModelRoleEntry): string {
	const model = entry.effective?.model ?? entry.model ?? "";
	const slash = model.indexOf("/");
	return slash < 0 ? "" : model.slice(0, slash);
}

/** Stock's tag (SLOW, SMOL …) when it says something the name does not; none where it only repeats the name (Plan, Advisor). */
function roleTag(entry: ModelRoleEntry, name: string): string | undefined {
	const tag = entry.tag;
	if (!tag) return undefined;
	const same = (label: string) => label.toLowerCase() === tag.toLowerCase();
	return same(name) || same(entry.name) ? undefined : tag;
}

export function ModelRoleRow({
	entry,
	name,
	roleName,
	providers,
	usage,
	compaction,
	busy,
	sidecarReady,
	onChange,
}: {
	entry: ModelRoleEntry;
	/** The role's display name. */
	name: string;
	/** A role id's display name, for "from Fast" and fallback lists. */
	roleName: (id: string) => string;
	providers: readonly ProviderInfo[];
	usage: readonly UsageReport[];
	/** Where the role's resolved model compacts (omp 18.8.5+; absent before). */
	compaction?: CompactionPoint;
	busy: boolean;
	sidecarReady: boolean;
	onChange: (role: string, modelId: string | null) => void;
}) {
	const t = useT();
	const { lang } = useLang();
	const candidates = entry.candidates ?? [];
	// Labelled over the whole pool, so the effective line names the model as its row does.
	const labels = useMemo(() => compactModelLabels(candidates), [candidates]);
	const groups = useMemo(() => modelValueGroups(candidates, providers), [candidates, providers]);

	const tag = roleTag(entry, name);
	// What the role is for and, while empty, what it follows: both in the info tooltip.
	const use = rolePurpose(entry, name, t, lang);
	const fallback = roleFallback(entry, t, roleName);
	const line = effectiveLine({ compaction, entry, labels, providers, roleName, t, usage });
	const details = [
		line && <Fragment key="line">{line}</Fragment>,
		entry.effective?.skipped && <SkippedLine effective={entry.effective} key="skipped" providers={providers} t={t} />,
		entry.id === "judge" && (
			// Quiet pointer to what Momo asks this role (Settings › Agent behavior), never a notice about the model.
			<p className="text-sc-xs" key="judge">
				<LinkButton
					data-judge-assist-link=""
					onClick={() => useUiStore.getState().openSettings(JUDGE_ASSIST_SETTING_TARGET)}
				>
					{t("modelRoles.judgeSmallDecisions")}
				</LinkButton>
			</p>
		),
		entry.source === "project" && (
			<p className="text-sc-xs text-(--sc-text-muted)" key="project">
				{t("modelRoles.sourceProject")}
			</p>
		),
		// The effective line already says whether the role resolves (a role can run on another role's model with an
		// empty pool of its own); this one speaks only for a bridge that reports no resolution.
		candidates.length === 0 && !entry.effective && (
			<p className="text-sc-xs text-(--sc-text-muted)" key="none">
				{t("modelRoles.noCandidates")}
			</p>
		),
	].filter(Boolean);
	return (
		<SettingsRow
			// Stock's tag (SLOW, SMOL …) is an id, not something to read: it sits in a tooltip on the name, and not at all
			// where it only repeats the name (Plan, Advisor).
			control={
				<ModelValueSelect
					clearLabel={t("modelRoles.default")}
					disabled={busy || !sidecarReady}
					groups={groups}
					kind="model"
					labelSuffix={t("modelRoles.select", { role: name })}
					onCommit={next => onChange(entry.id, next === "" ? null : next)}
					placeholder={t("modelRoles.default")}
					title={!sidecarReady ? t("modelRoles.notConnected") : undefined}
					value={entry.model ?? ""}
				/>
			}
			description={[use, fallback].filter(Boolean).join(" ") || undefined}
			icon={
				roleProviderId(entry) ? (
					<ProviderMark provider={{ id: roleProviderId(entry), name: roleProviderId(entry) }} />
				) : (
					<CircleDashed />
				)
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
