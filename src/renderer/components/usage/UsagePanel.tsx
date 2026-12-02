/**
 * Usage · All agents: every registered account's usage (the core's overview, `stores/usage-overview.ts`), as the
 * status bar's popover on a desktop window and the sidebar footer's block on a phone or tablet page.
 *
 * Header: title, refresh (the focused tab's omp probes its providers again, then the overview is read; the arrow
 * turns while it runs) and the order (most used, least used, by name; remembered). A Detailed / Compact switch
 * (remembered): Detailed draws every window of a row with its bar, Compact only the row's leading one. A row opens
 * the account's figures in Insights › Usage; a row whose sign-in expired opens Settings › Accounts, one whose last
 * read failed reads again. The footer opens Insights › Usage and Settings › Accounts. No registered account is a
 * quiet prompt to add one, never an error.
 */
import {
	AlertTriangle,
	ArrowDownAZ,
	ArrowDownWideNarrow,
	ArrowDownZA,
	ArrowUpNarrowWide,
	ChevronRight,
	RefreshCw,
} from "lucide-react";
import { useMemo } from "react";
import type { ProviderInfo } from "../../../shared/rpc-types";
import {
	modelWindow,
	primaryWindow,
	type UsageEntry,
	type UsageWindowInfo,
	usageNeedsAttention,
} from "../../../shared/usage-overview";
import { useUsageRead } from "../../hooks/use-usage-reports";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useModelStore } from "../../stores/model";
import { useUiStore } from "../../stores/ui";
import { type UsageViewMode, useUsageOverviewStore } from "../../stores/usage-overview";
import { Button, EmptyState, IconButton, ListRow, ProgressBar, SegmentedChoice } from "../common";
import { CreditsFigure } from "../settings/providers/AccountQuota";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { entryDistinction, entryIdentity, nameCounts, percentText, resetText, windowLabel } from "./usage-display";

type Translate = ReturnType<typeof useT>;

/** One window: its name, a short bar and the share ("주간 ━━ 51%"). */
export function WindowGauge({ window, t, wide = false }: { window: UsageWindowInfo; t: Translate; wide?: boolean }) {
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

const STATE_KEY: Record<string, string> = {
	refresh_failed: "usageView.state.refreshFailed",
	auth_expired: "usageView.state.authExpired",
	no_data: "usageView.state.noData",
	unsupported: "usageView.state.unsupported",
};

/** The row's quiet status word, or null for a measured row. */
export function entryStateText(entry: UsageEntry, t: Translate): string | null {
	if (entry.state.state === "ok") return null;
	const key = STATE_KEY[entry.state.state];
	return key ? t(key) : null;
}

function EntryRow({
	entry,
	identity,
	distinction,
	mode,
	now,
	t,
	onOpen,
}: {
	entry: UsageEntry;
	identity: ReturnType<typeof entryIdentity>;
	distinction: string | null;
	mode: UsageViewMode;
	now: number;
	t: Translate;
	onOpen: (entry: UsageEntry) => void;
}) {
	const lead = primaryWindow(entry);
	const measured = entry.windows.filter(window => window.used !== undefined);
	const state = entryStateText(entry, t);
	const attention = usageNeedsAttention(entry);
	const reset = resetText(entry.nextResetMs, now, t);
	const title = (
		<span className="flex min-w-0 items-baseline gap-1">
			<span className="truncate font-medium text-(--sc-text)">{identity.name}</span>
			{entry.plan && (
				<span className="shrink-0 text-(--sc-text-muted)" data-usage-plan={entry.plan.tier}>
					· {entry.plan.label}
				</span>
			)}
			{distinction && <span className="min-w-0 truncate text-(--sc-text-muted)">· {distinction}</span>}
			{entry.active && (
				<span className="shrink-0 text-sc-xs text-(--sc-success)" data-usage-in-use>
					· {t("usage.inUse")}
				</span>
			)}
			{state ? (
				<span
					className={cx("ml-2 shrink-0 text-sc-xs", attention ? "text-(--sc-warning)" : "text-(--sc-text-muted)")}
					data-usage-state={entry.state.state}
				>
					{state}
				</span>
			) : (
				reset && (
					<span className="ml-2 min-w-0 shrink truncate text-sc-xs text-(--sc-text-muted)" data-usage-reset>
						{reset}
					</span>
				)
			)}
		</span>
	);
	const detail =
		measured.length === 0 ? undefined : mode === "detailed" ? (
			<span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5 text-sc-xs" data-usage-detail>
				{measured.map(window => (
					<WindowGauge key={window.id} t={t} window={window} />
				))}
			</span>
		) : (
			lead && (
				<span className="flex min-w-0 items-center gap-2 text-sc-xs" data-usage-compact>
					<ProgressBar
						ariaLabel={windowLabel(lead, t)}
						className="min-w-0 flex-1"
						height={4}
						value={Math.min(1, lead.used ?? 0)}
						valueText=""
					/>
					<span className="shrink-0 font-medium tabular-nums">{percentText(lead.used)}</span>
				</span>
			)
		);
	return (
		<ListRow
			description={detail}
			leading={
				<span className="relative">
					<ProviderMark provider={identity.mark} />
					{attention && (
						<AlertTriangle
							aria-hidden
							className="absolute -right-1 -bottom-1 size-3 rounded-full bg-(--sc-elevated) text-(--sc-warning)"
						/>
					)}
				</span>
			}
			onClick={() => onOpen(entry)}
			rowProps={{
				"data-usage-entry": entry.key,
				"data-usage-entry-state": entry.state.state,
				"data-usage-credential": entry.credential,
			}}
			title={title}
			titleText={identity.account}
			tooltip={entry.state.state === "refresh_failed" ? entry.state.message : identity.account}
			trailing={
				<span className="flex shrink-0 items-center gap-1.5">
					{entry.credits && <CreditsFigure compact="column" credits={entry.credits} />}
					<ChevronRight aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-muted)" />
				</span>
			}
		/>
	);
}

/** Rows' identities, with the words that tell two of one provider apart. */
export function useEntryIdentities(entries: readonly UsageEntry[], providers: readonly ProviderInfo[]) {
	return useMemo(() => {
		const identities = entries.map(entry => entryIdentity(entry, providers));
		const counts = nameCounts(
			identities.map((identity, index) => ({ name: identity.name, credential: entries[index]?.credential })),
		);
		return entries.map((entry, index) => {
			const identity = identities[index] as ReturnType<typeof entryIdentity>;
			return { entry, identity, distinction: entryDistinction(entry, identity.name, counts) };
		});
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

/** Re-reads usage: the focused tab's omp probes its providers again, then the core's overview is read. Spins while it works. */
export function UsageRefresh() {
	const t = useT();
	const refreshing = useUsageOverviewStore(s => s.refreshing);
	const readTab = useUsageRead();
	return (
		<IconButton
			data-usage-refresh
			disabled={refreshing}
			icon={
				<span
					className={cx("inline-flex", refreshing && "animate-spin")}
					data-usage-refreshing={refreshing || undefined}
				>
					<RefreshCw className="size-(--sc-icon-sm)" />
				</span>
			}
			label={t("usageView.refresh")}
			onClick={() => void useUsageOverviewStore.getState().refresh(readTab)}
			size="sm"
		/>
	);
}

export function UsagePanel({
	onNavigate,
	variant = "popover",
}: {
	onNavigate?: () => void;
	variant?: "popover" | "sidebar";
}) {
	const t = useT();
	const overview = useUsageOverviewStore(s => s.overview);
	const mode = useUsageOverviewStore(s => s.mode);
	const sort = useUsageOverviewStore(s => s.sort);
	const providers = useModelStore(s => s.providers);
	const readTab = useUsageRead();
	const now = useNowTick(true);
	const rows = useEntryIdentities(overview?.entries ?? [], providers);
	const ui = useUiStore.getState;
	const go = (open: () => void) => {
		onNavigate?.();
		open();
	};
	const refresh = () => void useUsageOverviewStore.getState().refresh(readTab);
	const openEntry = (entry: UsageEntry) => {
		if (entry.state.state === "auth_expired") return go(() => ui().openAccounts());
		if (entry.state.state === "refresh_failed") return refresh();
		useUsageOverviewStore.getState().focus(entry.key);
		go(() => ui().openInsights("usage"));
	};
	const empty = overview !== null && overview.accountCount === 0;
	const sortName = t(SORT_KEY[`${sort.key}:${sort.order}`] ?? "usageView.sort.mostUsed");
	const SortIcon = SORT_ICON[`${sort.key}:${sort.order}`] ?? ArrowDownWideNarrow;
	return (
		<div
			className={cx("omp-usage-panel flex min-w-0 flex-col", variant === "popover" && "w-full")}
			data-usage-mode={mode}
			data-usage-panel={variant}
		>
			<div className="flex items-center gap-1 px-2 pt-1 pb-2">
				{variant === "popover" && (
					<h2 className="min-w-0 truncate text-sc-md font-semibold text-(--sc-text)">
						{t("usageView.title")}
						<span className="font-normal text-sc-sm text-(--sc-text-muted)"> · {t("usageView.scope")}</span>
					</h2>
				)}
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
					{rows.map(({ entry, identity, distinction }) => (
						<li key={entry.key}>
							<EntryRow
								distinction={distinction}
								entry={entry}
								identity={identity}
								mode={mode}
								now={now}
								onOpen={openEntry}
								t={t}
							/>
						</li>
					))}
				</ul>
			)}
			<div className="mt-1 flex flex-col border-t border-(--sc-divider) pt-1">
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
	);
}

/** The strip's figures of an entry: its leading window and the tightest model cap beside it. */
export function stripFigures(entry: UsageEntry) {
	return { lead: primaryWindow(entry), model: modelWindow(entry) };
}
