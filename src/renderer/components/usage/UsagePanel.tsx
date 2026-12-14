/**
 * Usage · All agents: every registered account's usage (the core's overview, `stores/usage-overview.ts`), as the
 * status bar's popover on a desktop window and the sidebar footer's block on a phone or tablet page.
 *
 * Header: title, refresh (the core reads every CLI account's usage with its own sign-in and the focused tab's omp
 * probes its providers again, then the overview is read; the arrow turns while it runs) and the order within each
 * company (most used, least used, by name; remembered). A Detailed / Compact switch (remembered; the status bar strip follows it too):
 * Detailed draws every window of a row under it, each with its bar; Compact keeps each row to its leading window's
 * share, bar and countdown (an account with pools, Antigravity: each pool's weekly window, a line each). A row (or
 * its ›) opens all accounts of that provider in a detail panel beside the list (`UsageProviderDetail`, its own chunk; in place of the list
 * where there is no room): every window's bar and countdown, the reading's age and source on the account heading, a power toggle, and
 * Settings › Accounts. The footer opens Insights › Usage and Settings › Accounts. No registered account is a quiet
 * prompt to add one, never an error.
 */
import {
	AlertTriangle,
	ArrowDownAZ,
	ArrowDownWideNarrow,
	ArrowDownZA,
	ArrowUpNarrowWide,
	ChevronRight,
} from "lucide-react";
import { Suspense, useMemo } from "react";
import type { ProviderInfo } from "../../../shared/rpc-types";
import {
	isSuppressedTransientFailure,
	type UsageEntry,
	type UsageWindowInfo,
	usageNeedsAttention,
} from "../../../shared/usage-overview";
import { lazyChunk } from "../../lib/chunk-load";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useModelStore } from "../../stores/model";
import { useUiStore } from "../../stores/ui";
import { type UsageViewMode, useUsageOverviewStore } from "../../stores/usage-overview";
import { Badge, Button, EmptyState, ListRow, ProgressBar, SegmentedChoice } from "../common";
import { CreditsFigure } from "../settings/providers/AccountQuota";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { UsageRefresh } from "./UsageRefresh";
import {
	compactWindows,
	compareUsageAccounts,
	compareUsageProviders,
	entryDistinction,
	entryIdentity,
	failureText,
	hasUsageProvider,
	nameCounts,
	percentText,
	refreshFailedKey,
	resetCompact,
	resetText,
	windowLabel,
	windowLengthLabel,
} from "./usage-display";
import { useUsageProviderGroups } from "./use-usage-provider-groups";

const UsageProviderDetail = lazyChunk(() => import("./UsageProviderDetail"));

type Translate = ReturnType<typeof useT>;

export function OmpUsageBadge({ entry }: { entry: UsageEntry }) {
	return entry.backend.kind === "omp" ? (
		<Badge size="xs" data-usage-omp>
			OMP
		</Badge>
	) : null;
}

/** One window: its name, a short bar and the share ("주간 ━━ 51%"). */
function WindowGauge({ window, t, wide = false }: { window: UsageWindowInfo; t: Translate; wide?: boolean }) {
	const label = windowLabel(window, t);
	return (
		<span className="inline-flex min-w-0 items-center gap-1.5" data-usage-window={window.id}>
			<span className="shrink-0 text-(--sc-text-muted)">{label}</span>
			<ProgressBar
				ariaLabel={label}
				className={cx("shrink-0", wide ? "w-16" : "w-8")}
				height={4}
				value={Math.min(1, window.used ?? 0)}
				valueText=""
			/>
			<span className="shrink-0 font-medium text-(--sc-text) tabular-nums">{percentText(window.used)}</span>
		</span>
	);
}

/** The same four cells in the compact summary and each account's detail grid. */
export function CompactWindow({
	window,
	now,
	t,
	detail = false,
}: {
	window: UsageWindowInfo;
	now: number;
	t: Translate;
	detail?: boolean;
}) {
	const label = windowLabel(window, t);
	const percent = percentText(window.used);
	const reset = detail ? resetText(window.resetsAtMs, now, t) : null;
	return (
		<span
			className={
				detail
					? "grid min-w-0 grid-cols-[minmax(1.8em,auto)_minmax(1.5rem,1fr)_4.25ch_7.25ch] items-center gap-x-1.5"
					: "contents"
			}
			data-usage-compact-window={detail ? undefined : window.id}
			data-usage-detail-window={detail ? window.id : undefined}
			title={reset ?? undefined}
		>
			<span className={cx("text-(--sc-text-muted)", detail ? "min-w-0 wrap-anywhere" : "justify-self-end")}>
				{detail && window.group ? windowLengthLabel(window, t) : label}
			</span>
			<ProgressBar
				ariaLabel={label}
				ariaValueText={reset ? `${percent} · ${reset}` : undefined}
				className={detail ? "min-w-0" : "w-12 shrink-0"}
				height={4}
				value={Math.min(1, window.used ?? 0)}
				valueText=""
			/>
			<span className="justify-self-end font-medium text-(--sc-text)">{percent}</span>
			<span className="text-(--sc-text-muted)">{resetCompact(window.resetsAtMs, now) ?? reset}</span>
		</span>
	);
}

const STATE_KEY: Record<string, string> = {
	auth_expired: "usageView.state.authExpired",
	no_data: "usageView.state.noData",
	unsupported: "usageView.state.unsupported",
};

/**
 * The row's quiet status word, or null for a measured row (including LKG during transient failure). A read only a
 * newer omp or agy can make says "Update required" (#603); its tooltip and the detail keep the whole reason.
 */
export function entryStateText(entry: UsageEntry, t: Translate, off = false): string | null {
	if (off) return t("usageView.state.off");
	if (entry.state.state === "ok" || isSuppressedTransientFailure(entry)) return null;
	if (entry.state.state === "refresh_failed") return t(refreshFailedKey(entry.state.message));
	const key = STATE_KEY[entry.state.state];
	return key ? t(key) : null;
}

function EntryRow({
	entry,
	identity,
	accountCount,
	mode,
	now,
	t,
	off,
	selected,
	onOpen,
}: {
	entry: UsageEntry;
	identity: ReturnType<typeof entryIdentity>;
	accountCount: number;
	mode: UsageViewMode;
	now: number;
	t: Translate;
	off: boolean;
	selected: boolean;
	onOpen: () => void;
}) {
	const measured = off ? [] : entry.windows.filter(window => window.used !== undefined);
	const state = entryStateText(entry, t, off);
	const attention = !off && usageNeedsAttention(entry);
	const reset = resetText(entry.nextResetMs, now, t);
	const title = (
		<span className="flex min-w-0 flex-wrap items-baseline gap-x-1">
			<span className="max-w-full truncate font-medium text-(--sc-text)">{identity.name}</span>
			<OmpUsageBadge entry={entry} />
			{entry.plan && !identity.name.endsWith(` ${entry.plan.label}`) && (
				<span className="shrink-0 text-(--sc-text-muted)" data-usage-plan={entry.plan.tier}>
					· {entry.plan.label}
				</span>
			)}
			{accountCount > 1 && <span className="text-sc-xs text-(--sc-text-muted)">({accountCount})</span>}
			{entry.active && (
				<span className="shrink-0 text-sc-xs text-(--sc-success)" data-usage-in-use>
					· {t("usage.inUse")}
				</span>
			)}
			{state ? (
				<span
					className={cx("ml-2 shrink-0 text-sc-xs", attention ? "text-(--sc-warning)" : "text-(--sc-text-muted)")}
					data-usage-state={off ? "off" : entry.state.state}
				>
					{state}
				</span>
			) : (
				mode === "detailed" &&
				reset && (
					<span className="ml-2 min-w-0 shrink truncate text-sc-xs text-(--sc-text-muted)" data-usage-reset>
						{reset}
					</span>
				)
			)}
		</span>
	);
	// Detailed: every measured window under the title. Compact: one line, the leading window's figures trailing it.
	const detail =
		mode === "detailed" && measured.length > 0 ? (
			<span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5 text-sc-xs" data-usage-detail>
				{measured.map(window => (
					<WindowGauge key={window.id} t={t} window={window} />
				))}
			</span>
		) : undefined;
	// Compact: the leading window's name, bar, share and countdown trail the title; an account with pools gives each
	// pool's weekly window a line of its own, the columns lined up.
	const compactShown = mode === "compact" ? compactWindows(entry) : [];
	const compact =
		measured.length > 0 && compactShown.length > 0 ? (
			<span
				className="grid shrink-0 grid-cols-[repeat(4,auto)] items-center gap-x-1.5 gap-y-0.5 text-sc-xs tabular-nums"
				data-usage-compact
			>
				{compactShown.map(window => (
					<CompactWindow key={window.id} now={now} t={t} window={window} />
				))}
			</span>
		) : null;
	return (
		<ListRow
			buttonProps={{ "aria-expanded": selected }}
			description={detail}
			leading={
				<span className="relative">
					<ProviderMark provider={identity.mark} />
					{attention && (
						<AlertTriangle
							aria-hidden
							className="absolute -right-1 -bottom-1 size-3 rounded-full bg-(--sc-surface-popover) text-(--sc-warning)"
						/>
					)}
				</span>
			}
			onClick={onOpen}
			rowProps={{
				"data-usage-entry": entry.key,
				"data-usage-entry-state": entry.state.state,
				"data-usage-credential": entry.credential,
				"data-usage-selected": selected || undefined,
				"data-usage-off": off || undefined,
			}}
			title={title}
			titleText={identity.account}
			tooltip={
				entry.state.state === "refresh_failed" && !isSuppressedTransientFailure(entry)
					? failureText(entry.state.message, identity.name, t)
					: identity.account
			}
			// The figures and the › sit in `meta`, under the row's click target, so a press on them opens the detail like
			// the rest of the row; only the credits badge (its own tooltip and focus) is raised above it.
			meta={
				<span className="flex shrink-0 items-center gap-1.5">
					{compact}
					{entry.credits && (
						<span className="relative z-(--sc-z-raised)">
							<CreditsFigure compact="column" credits={entry.credits} />
						</span>
					)}
					<ChevronRight
						aria-hidden
						className={cx("size-(--sc-icon-sm)", selected ? "text-(--sc-text)" : "text-(--sc-text-muted)")}
						data-usage-open={entry.key}
					/>
				</span>
			}
		/>
	);
}

/** Rows' identities, with the words that tell two of one provider apart. */
export function useEntryIdentities(entries: readonly UsageEntry[], providers: readonly ProviderInfo[]) {
	return useMemo(() => {
		const services = entries.filter(hasUsageProvider);
		const identities = services.map(entry => entryIdentity(entry, providers));
		const counts = nameCounts(
			identities.map((identity, index) => ({ name: identity.name, credential: services[index]?.credential })),
		);
		return services
			.map((entry, index) => {
				const identity = identities[index] as ReturnType<typeof entryIdentity>;
				return { entry, identity, distinction: entryDistinction(entry, identity.name, counts) };
			})
			.sort((a, b) => compareUsageProviders(a.entry, b.entry) || compareUsageAccounts(a.entry, b.entry));
	}, [entries, providers]);
}

/** The order's direction at a glance: most or least used first, A→Z or Z→A. */
const SORT_ICON: Record<string, typeof ArrowDownWideNarrow> = {
	"usage:desc": ArrowDownWideNarrow,
	"usage:asc": ArrowUpNarrowWide,
	"name:asc": ArrowDownAZ,
	"name:desc": ArrowDownZA,
};

const SORT_KEY: Record<string, string> = {
	"usage:desc": "usageView.sort.mostUsed",
	"usage:asc": "usageView.sort.leastUsed",
	"name:asc": "usageView.sort.byName",
	"name:desc": "usageView.sort.byName",
};

export function UsagePanel({ onNavigate }: { onNavigate?: () => void }) {
	const t = useT();
	const overview = useUsageOverviewStore(s => s.overview);
	const mode = useUsageOverviewStore(s => s.mode);
	const sort = useUsageOverviewStore(s => s.sort);
	const hidden = useUsageOverviewStore(s => s.hidden);
	const detailKey = useUsageOverviewStore(s => s.detailKey);
	const providers = useModelStore(s => s.providers);
	const now = useNowTick(true);
	const groups = useUsageProviderGroups();
	const ui = useUiStore.getState;
	const go = (open: () => void) => {
		onNavigate?.();
		open();
	};
	const store = useUsageOverviewStore.getState;
	const detail = groups.flatMap(group => group.services).find(service => service.key === detailKey);
	const empty = overview !== null && overview.accountCount === 0;
	const sortName = t(SORT_KEY[`${sort.key}:${sort.order}`] ?? "usageView.sort.mostUsed");
	const SortIcon = SORT_ICON[`${sort.key}:${sort.order}`] ?? ArrowDownWideNarrow;
	return (
		<div className="omp-usage-split flex w-full min-w-0" data-usage-split={detail ? "open" : undefined}>
			<div
				className="omp-usage-panel flex w-full min-w-0 flex-col"
				data-usage-mode={mode}
				data-usage-panel="popover"
			>
				<div className="flex items-center gap-1 px-2 pt-1 pb-2">
					<h2 className="min-w-0 truncate text-sc-md font-semibold text-(--sc-text)">
						{t("usageView.title")}
						<span className="font-normal text-sc-sm text-(--sc-text-muted)"> · {t("usageView.scope")}</span>
					</h2>
					<UsageRefresh />
					<span className="flex-1" />
					<Button
						aria-label={t("usageView.sort.label", { order: sortName })}
						className="h-6 gap-1 px-1.5 text-sc-sm font-normal text-(--sc-text-muted)"
						data-usage-sort={`${sort.key}:${sort.order}`}
						onClick={() => useUsageOverviewStore.getState().cycleSort()}
						size="sm"
						title={sortName}
						variant="ghost"
					>
						{t(sort.key === "name" ? "usageView.sort.name" : "usageView.sort.usage")}
						<SortIcon aria-hidden className="size-(--sc-icon-sm)" />
					</Button>
				</div>
				{!empty && (
					<SegmentedChoice
						aria-label={t("usageView.mode.label")}
						className="mx-2 mb-1"
						fit="equal"
						onChange={next => useUsageOverviewStore.getState().setMode(next)}
						optionAttr="data-usage-mode-option"
						options={[
							{ value: "detailed", label: t("usageView.mode.detailed") },
							{ value: "compact", label: t("usageView.mode.compact") },
						]}
						value={mode}
					/>
				)}
				{empty ? (
					<EmptyState
						actions={
							<Button onClick={() => go(() => ui().openAccounts())} size="sm" variant="secondary">
								{t("usageView.empty.action")}
							</Button>
						}
						description={t("usageView.empty.body")}
						size="sm"
						title={t("usageView.empty.title")}
					/>
				) : (
					<ul aria-label={t("usageView.title")} className="omp-usage-rows flex flex-col" data-usage-rows>
						{overview && groups.length === 0 && (
							<li className="px-2 py-3 text-sc-sm text-(--sc-text-muted)">{t("usageView.state.noData")}</li>
						)}
						{groups.map(({ company, services }) => (
							<li key={company} data-usage-company={company}>
								<h3 className="px-2 pt-2 text-sc-xs font-medium text-(--sc-text-muted)">{company}</h3>
								<ul>
									{services.map(({ key, representative: entry, entries }) => (
										<li key={key}>
											<EntryRow
												accountCount={entries.length}
												entry={entry}
												identity={entryIdentity(entry, providers)}
												mode={mode}
												now={now}
												off={hidden.includes(entry.accountId)}
												onOpen={() => store().openDetail(detailKey === key ? null : key)}
												selected={key === detailKey}
												t={t}
											/>
										</li>
									))}
								</ul>
							</li>
						))}
					</ul>
				)}
				<div className="mt-1 flex flex-col border-t border-(--sc-line) pt-1">
					<ListRow
						onClick={() =>
							go(() => {
								useUsageOverviewStore.getState().focus(null);
								ui().openInsights("usage");
							})
						}
						rowProps={{ "data-usage-details": true }}
						title={t("usageView.details")}
						trailing={<ChevronRight aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-muted)" />}
					/>
					<ListRow
						onClick={() => go(() => ui().openAccounts())}
						rowProps={{ "data-usage-manage": true }}
						title={t("usageView.manage")}
						trailing={<ChevronRight aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-muted)" />}
					/>
				</div>
			</div>
			{detail && (
				<Suspense fallback={null}>
					<UsageProviderDetail
						entries={detail.entries}
						identity={entryIdentity(detail.representative, providers)}
						onClose={() => store().openDetail(null)}
						onNavigate={onNavigate}
					/>
				</Suspense>
			)}
		</div>
	);
}
