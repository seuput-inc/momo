/**
 * Insights › Usage: every registered account's usage in full, from the core's overview (`stores/usage-overview.ts`)
 * and history (`usage:history`), both of the focused tab's computer (a paired one's through its account target). Its own
 * chunk, loaded when the page shows it, so the chart and tables never weigh on the first screen.
 *
 * - A strip of the figures to act on: accounts, the fullest limit, the next reset, accounts needing attention.
 * - Usage by account: a row per account (or OMP sign-in) with its plan, every window's bar, share and reset, where its
 *   figures came from and when; an OMP sign-in also shows what its omp's own report adds (amounts in their unit, notes,
 *   a saved rate-limit reset to spend), matched from the focused tab's report.
 * - Reset schedule: every reset ahead, soonest first.
 * - Usage history: the last 7 days of each shown account's leading window (all windows of one account once a chip
 *   picks it), and the latest readings as a table.
 */
import { Gauge } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { UsageReport } from "../../../shared/rpc-types";
import {
	isSuppressedTransientFailure,
	primaryWindow,
	type UsageEntry,
	type UsageHistory,
	type UsageSample,
	usageNeedsAttention,
} from "../../../shared/usage-overview";
import { useUsageOverviewFeed } from "../../hooks/use-usage-overview";
import { useUsage, useUsageRead } from "../../hooks/use-usage-reports";
import { formatClock, formatSpan, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useModelStore } from "../../stores/model";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { Badge, Banner, Button, EmptyState, ProgressBar, SkeletonRows, Tabs } from "../common";
import { limitValueText, NoteFacts } from "../insights/usage-limit-text";
import { CreditsFigure } from "../settings/providers/AccountQuota";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { ResetPassControl, resetPassSummary } from "../settings/providers/ResetPasses";
import { MetricCard, MetricGrid, Panel, StatTable } from "../stats/shared";
import { entryStateText, OmpUsageBadge, useEntryIdentities } from "./UsagePanel";
import { failureText, percentText, resetText, usageAccount, windowLabel } from "./usage-display";
import { useFocusedUsageAccountId } from "./use-usage-provider-groups";

type Translate = ReturnType<typeof useT>;

const HISTORY_SPAN_MS = 7 * 24 * 60 * 60 * 1000;
const LOG_ROWS = 12;
const SERIES_COLORS = [
	"var(--sc-accent)",
	"var(--sc-info)",
	"var(--sc-success)",
	"var(--sc-warning)",
	"var(--sc-danger)",
];

/** The focused tab's own report of an OMP sign-in, for what the overview does not carry. */
function stockReportOf(entry: UsageEntry, reports: readonly UsageReport[] | null): UsageReport | undefined {
	if (entry.backend.kind !== "omp" || !reports) return undefined;
	return reports.find(
		report => report.provider === entry.provider && (report.account ?? undefined) === entry.credential,
	);
}

/** One account as a row: who it is on the left, every window's bar beside it (under it on a phone). */
function AccountRow({
	entry,
	name,
	mark,
	report,
	now,
	t,
}: {
	entry: UsageEntry;
	name: string;
	mark: { id: string; name: string };
	report: UsageReport | undefined;
	now: number;
	t: Translate;
}) {
	const state = entryStateText(entry, t);
	// The sign-in or the account's own label, unless it only repeats the name.
	const subtitle = usageAccount(entry);
	const ready = useSessionStore(s => s.status) === "ready";
	const readUsage = useUsageRead();
	const ui = useUiStore.getState;
	return (
		<li
			className="grid min-w-0 gap-x-6 gap-y-2 px-3 py-2.5 md:grid-cols-[minmax(13rem,1fr)_minmax(0,3fr)]"
			data-usage-card={entry.key}
		>
			<div className="flex min-w-0 flex-col items-start gap-1">
				<div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
					<ProviderMark provider={mark} />
					<h3 className="min-w-0 text-sc-md font-semibold break-words text-(--sc-text)">{name}</h3>
					<OmpUsageBadge entry={entry} />
					{entry.plan && !name.endsWith(` ${entry.plan.label}`) && <Badge size="xs">{entry.plan.label}</Badge>}
					{entry.active && (
						<Badge size="xs" variant="success">
							{t("usage.inUse")}
						</Badge>
					)}
					{entry.credits && <CreditsFigure credits={entry.credits} />}
					{state && (
						<Badge size="xs" variant={usageNeedsAttention(entry) ? "warning" : "muted"}>
							{state}
						</Badge>
					)}
				</div>
				<div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-sc-xs text-(--sc-text-muted)">
					{subtitle && subtitle !== name && (
						<span className="min-w-0 break-all text-(--sc-text-secondary)">{subtitle}</span>
					)}
					{entry.source && <span data-usage-source={entry.source}>{t(`usageView.source.${entry.source}`)}</span>}
					{entry.fetchedAtMs && (
						<span className="tabular-nums" title={formatClock(entry.fetchedAtMs)}>
							{t("usageView.accounts.updated", { time: formatSpan(now - entry.fetchedAtMs) })}
						</span>
					)}
					{report?.resetPasses &&
						(report.credentialId !== undefined ? (
							<ResetPassControl
								account={report.account ?? name}
								credentialId={report.credentialId}
								disabled={!ready}
								limits={report.limits}
								onRedeemed={async () => {
									const read = await readUsage(false);
									return read.ok
										? read.reports.find(
												other =>
													other.provider === report.provider && other.credentialId === report.credentialId,
											)?.limits
										: undefined;
								}}
								passes={report.resetPasses}
								providerId={report.provider}
								providerName={name}
							/>
						) : (
							<Badge variant="info">{resetPassSummary(report.resetPasses, t)}</Badge>
						))}
				</div>
			</div>
			<div className="flex min-w-0 flex-col gap-2">
				{entry.state.state === "auth_expired" && (
					<div>
						<Button onClick={() => ui().openAccounts()} size="sm" variant="secondary">
							{t("usageView.signInAgain")}
						</Button>
					</div>
				)}
				{entry.state.state === "refresh_failed" && !isSuppressedTransientFailure(entry) && entry.state.message && (
					<p className="text-sc-sm break-words text-(--sc-text-muted)">
						{failureText(entry.state.message, name, t)}
					</p>
				)}
				{report && <NoteFacts notes={report.notes} t={t} />}
				{entry.windows.length > 0 && (
					<ul className="grid grid-cols-[repeat(auto-fill,minmax(min(13rem,100%),1fr))] gap-x-5 gap-y-2">
						{entry.windows.map(window => {
							const label = windowLabel(window, t);
							const reset = resetText(window.resetsAtMs, now, t);
							const stock = report?.limits.find(
								limit => limit.id.slice(limit.id.indexOf(":") + 1) === window.id,
							);
							const amount =
								stock?.unit && stock.unit !== "percent" && stock.unit !== "unknown"
									? limitValueText(stock, t)
									: null;
							return (
								<li className="flex min-w-0 flex-col gap-1" data-usage-card-window={window.id} key={window.id}>
									<div className="flex flex-wrap items-baseline justify-between gap-x-2">
										<span className="min-w-0 text-sc-sm break-words text-(--sc-text)">{label}</span>
										<span className="ml-auto flex items-center gap-1.5 text-sc-xs tabular-nums text-(--sc-text-secondary)">
											{window.status !== "ok" && (
												<Badge size="xs" variant={window.status === "exhausted" ? "error" : "warning"}>
													{t(
														window.status === "exhausted"
															? "usage.status.exhausted"
															: "usage.status.warning",
													)}
												</Badge>
											)}
											{amount && <span>{amount}</span>}
											<span className="text-sc-sm font-semibold text-(--sc-text)">
												{percentText(window.used)}
											</span>
										</span>
									</div>
									<ProgressBar ariaLabel={label} value={Math.min(1, window.used ?? 0)} valueText="" />
									{reset && <span className="text-sc-xs text-(--sc-text-muted)">{reset}</span>}
									{stock && <NoteFacts notes={stock.notes} t={t} />}
								</li>
							);
						})}
					</ul>
				)}
			</div>
		</li>
	);
}

interface Series {
	id: string;
	label: string;
	color: string;
	points: UsageSample[];
}

/**
 * Shares over the last 7 days, one line per series (0–100 %, time left to right). The drawing stretches to the panel, so
 * its words (the shares, the days) stand around it as text rather than inside it.
 */
function HistoryChart({ series, since, now, t }: { series: Series[]; since: number; now: number; t: Translate }) {
	const width = 640;
	const height = 160;
	const x = (at: number) => ((at - since) / Math.max(1, now - since)) * width;
	const y = (used: number) => (1 - Math.min(1, Math.max(0, used))) * height;
	const days = Array.from({ length: 8 }, (_, index) => since + index * (HISTORY_SPAN_MS / 7));
	const dayName = new Intl.DateTimeFormat(uiLocale(), { month: "numeric", day: "numeric" });
	return (
		<figure className="flex min-w-0 flex-col gap-2 px-3 pt-1 pb-3" data-usage-chart>
			<div className="flex h-44 min-w-0 gap-2 text-sc-2xs tabular-nums text-(--sc-text-muted)">
				<div
					aria-hidden
					className="-mt-[0.5em] flex flex-col justify-between pb-[calc(1.25rem-0.5em)] text-right leading-none"
				>
					<span>100%</span>
					<span>50%</span>
					<span>0%</span>
				</div>
				<div className="flex min-w-0 flex-1 flex-col">
					<svg
						aria-label={t("usageView.history.chart")}
						className="min-h-0 w-full flex-1 overflow-visible"
						preserveAspectRatio="none"
						role="img"
						viewBox={`0 0 ${width} ${height}`}
					>
						{[0, 0.5, 1].map(level => (
							<line
								key={level}
								stroke="var(--sc-line)"
								vectorEffect="non-scaling-stroke"
								x1={0}
								x2={width}
								y1={y(level)}
								y2={y(level)}
							/>
						))}
						{series.map(line => (
							<polyline
								data-usage-series={line.id}
								fill="none"
								key={line.id}
								points={line.points
									.map(point => `${x(point.atMs).toFixed(1)},${y(point.used).toFixed(1)}`)
									.join(" ")}
								stroke={line.color}
								strokeLinejoin="round"
								strokeWidth={2}
								vectorEffect="non-scaling-stroke"
							/>
						))}
						{series
							.filter(line => line.points.length === 1)
							.map(line => {
								const [point] = line.points as [UsageSample];
								// One sample draws no line: a dot, kept round while the chart stretches (its stroke does not scale).
								return (
									<circle
										cx={x(point.atMs)}
										cy={y(point.used)}
										data-usage-point={line.id}
										fill={line.color}
										key={line.id}
										r={0.5}
										stroke={line.color}
										strokeWidth={6}
										vectorEffect="non-scaling-stroke"
									/>
								);
							})}
					</svg>
					<div aria-hidden className="flex h-5 items-end justify-between leading-none">
						{days.map(day => (
							<span key={day}>{dayName.format(new Date(day))}</span>
						))}
					</div>
				</div>
			</div>
			<figcaption className="flex flex-wrap gap-x-4 gap-y-1 text-sc-xs text-(--sc-text-secondary)">
				{series.map(line => (
					<span className="inline-flex items-center gap-1.5" key={line.id}>
						<span
							aria-hidden
							className="inline-block h-0.5 w-3 rounded-full"
							style={{ background: line.color }}
						/>
						{line.label}
					</span>
				))}
			</figcaption>
		</figure>
	);
}

export default function UsageDetails() {
	const t = useT();
	useUsageOverviewFeed();
	const overview = useUsageOverviewStore(s => s.overview);
	const error = useUsageOverviewStore(s => s.error);
	const live = useUsageOverviewStore(s => s.live);
	const focusKey = useUsageOverviewStore(s => s.focusKey);
	const providers = useModelStore(s => s.providers);
	const reports = useUsage(feed => feed.reports);
	const focusedAccount = useFocusedUsageAccountId();
	const now = useNowTick(true);
	const rows = useEntryIdentities(overview?.entries ?? [], providers);
	const focused = rows.find(row => row.entry.key === focusKey) ?? null;
	const shown = focused ? [focused] : rows;
	// The focused tab's computer, whose overview this is: its own book holds the history, never this one's (read from the
	// tab itself, so the first read already goes there).
	const device = useFocusedTabDevice();
	const [read, setRead] = useState<{ device: string | undefined; history: UsageHistory } | null>(null);
	const history = read && read.device === device ? read.history : null;
	const generated = overview?.generatedAtMs;
	useEffect(() => {
		let live = true;
		// Read again with each overview: its time is the history's end.
		const since = (generated ?? Date.now()) - HISTORY_SPAN_MS;
		const request = { sinceMs: since, ...(focusKey ? { key: focusKey } : {}) };
		const target = device === undefined ? undefined : window.omp.accountTarget?.(device);
		(device === undefined
			? window.omp.usage.history(request)
			: (target?.usageHistory(request) ?? Promise.reject(new Error("No paired account target")))
		)
			.then(answer => {
				if (live) setRead({ device, history: answer });
			})
			.catch(() => {
				if (live) setRead({ device, history: { samples: [], sinceMs: since } });
			});
		return () => {
			live = false;
		};
	}, [device, focusKey, generated]);

	const names = useMemo(
		() =>
			new Map(
				rows.map(row => [row.entry.key, row.identity.name + (row.distinction ? ` · ${row.distinction}` : "")]),
			),
		[rows],
	);
	const series = useMemo<Series[]>(() => {
		if (!history) return [];
		if (focused) {
			return focused.entry.windows.map((window, index) => ({
				id: window.id,
				label: windowLabel(window, t),
				color: SERIES_COLORS[index % SERIES_COLORS.length] as string,
				points: history.samples.filter(sample => sample.key === focused.entry.key && sample.window === window.id),
			}));
		}
		return rows
			.map(row => ({ row, lead: primaryWindow(row.entry) }))
			.filter(({ lead }) => lead)
			.map(({ row, lead }, index) => ({
				id: row.entry.key,
				label: `${names.get(row.entry.key) ?? row.identity.name} · ${lead ? windowLabel(lead, t) : ""}`,
				color: SERIES_COLORS[index % SERIES_COLORS.length] as string,
				points: history.samples.filter(sample => sample.key === row.entry.key && sample.window === lead?.id),
			}));
	}, [history, focused, rows, names, t]);
	const plotted = series.filter(line => line.points.length > 0);
	const schedule = shown
		.flatMap(({ entry, identity }) =>
			entry.windows
				.filter(window => window.resetsAtMs && window.resetsAtMs > now)
				.map(window => ({
					entry,
					name: names.get(entry.key) ?? identity.name,
					window,
					at: window.resetsAtMs as number,
				})),
		)
		.sort((a, b) => a.at - b.at);
	// Only samples of an account the overview lists (the core already keeps to enabled registered ones): an entry key is
	// an internal id and is never shown.
	const log = (history?.samples ?? [])
		.flatMap(sample => {
			const name = names.get(sample.key);
			return name ? [{ ...sample, name }] : [];
		})
		.slice(-LOG_ROWS)
		.reverse();
	const windowNames = new Map(
		rows.flatMap(row => row.entry.windows.map(window => [`${row.entry.key}\n${window.id}`, windowLabel(window, t)])),
	);

	const fullest = shown
		.map(row => row.entry)
		.filter(entry => entry.peak !== undefined)
		.reduce<UsageEntry | undefined>(
			(best, entry) => ((entry.peak ?? 0) > (best?.peak ?? -1) ? entry : best),
			undefined,
		);
	const nextReset = schedule[0];
	const attention = shown.filter(row => usageNeedsAttention(row.entry)).length;

	if (!overview && !error)
		return <SkeletonRows className="py-4" label={t("common.loading")} widths={[58, 72, 44, 66]} />;
	return (
		<div className="flex min-w-0 flex-col gap-3" data-usage-details-view>
			{error && !live && !overview && (
				<Banner live title={t("usageView.loadFailed")} variant="danger">
					{error}
				</Banner>
			)}
			{overview && overview.accountCount === 0 ? (
				<EmptyState
					className="min-h-64"
					icon={<Gauge />}
					size="sm"
					actions={
						<Button onClick={() => useUiStore.getState().openAccounts()} size="sm" variant="secondary">
							{t("usageView.empty.action")}
						</Button>
					}
					description={t("usageView.empty.body")}
					title={t("usageView.empty.title")}
				/>
			) : overview && rows.length === 0 ? (
				<EmptyState className="min-h-64" icon={<Gauge />} size="sm" title={t("usageView.state.noData")} />
			) : (
				<>
					<MetricGrid>
						<MetricCard label={t("usageView.summary.accounts")} value={String(shown.length)} />
						<MetricCard
							label={t("usageView.summary.fullest")}
							sub={fullest && (names.get(fullest.key) ?? undefined)}
							tone={(fullest?.peak ?? 0) >= 0.9 ? "error" : "default"}
							value={fullest ? percentText(fullest.peak) : "—"}
						/>
						<MetricCard
							label={t("usageView.summary.nextReset")}
							sub={nextReset && `${nextReset.name} · ${windowLabel(nextReset.window, t)}`}
							value={nextReset ? formatSpan(nextReset.at - now) : "—"}
						/>
						<MetricCard
							label={t("usageView.summary.attention")}
							tone={attention > 0 ? "warning" : "default"}
							value={String(attention)}
						/>
					</MetricGrid>
					{rows.length > 1 && (
						<Tabs
							activeId={focusKey ?? "all"}
							ariaLabel={t("usageView.accounts.title")}
							compact
							onChange={id => useUsageOverviewStore.getState().focus(id === "all" ? null : id)}
							tabs={[
								{ id: "all", label: t("usageView.accounts.all") },
								...rows.map(row => ({
									id: row.entry.key,
									label: names.get(row.entry.key) ?? row.identity.name,
								})),
							]}
						/>
					)}
					<Panel title={t("usageView.accounts.title")}>
						<ul className="divide-y divide-(--sc-line) border-t border-(--sc-line)">
							{shown.map(({ entry, identity }) => (
								<AccountRow
									entry={entry}
									key={entry.key}
									mark={identity.mark}
									name={identity.name}
									now={now}
									report={
										!focusedAccount || entry.accountId === focusedAccount
											? stockReportOf(entry, reports)
											: undefined
									}
									t={t}
								/>
							))}
						</ul>
					</Panel>
					<div className="flex min-w-0 flex-wrap gap-3">
						<div className="min-w-0 flex-[999_1_30rem] max-sm:basis-full" data-usage-history>
							<Panel
								className="h-full"
								count={t("usageView.history.range")}
								title={t("usageView.history.title")}
							>
								{plotted.length === 0 ? (
									<p className="px-3 pb-3 text-sc-sm text-(--sc-text-muted)" data-usage-history-empty>
										{t("usageView.history.empty")}
									</p>
								) : (
									<HistoryChart
										now={now}
										series={plotted}
										since={history?.sinceMs ?? now - HISTORY_SPAN_MS}
										t={t}
									/>
								)}
							</Panel>
						</div>
						<div className="min-w-0 flex-[1_1_22rem]" data-usage-schedule>
							<Panel className="h-full" title={t("usageView.schedule.title")}>
								{schedule.length === 0 ? (
									<p className="px-3 pb-3 text-sc-sm text-(--sc-text-muted)">
										{t("usageView.schedule.empty")}
									</p>
								) : (
									<ul className="divide-y divide-(--sc-line) border-t border-(--sc-line)">
										{schedule.map(({ entry, name, window, at }) => (
											<li
												className="flex items-baseline gap-x-3 px-3 py-1.5 text-sc-sm"
												key={`${entry.key}\n${window.id}`}
											>
												<span className="min-w-0 flex-1 truncate text-(--sc-text)">
													{name} · {windowLabel(window, t)}
												</span>
												<span className="tabular-nums text-(--sc-text-muted)">
													{percentText(window.used)}
												</span>
												<span
													className="shrink-0 text-sc-xs text-(--sc-text-secondary)"
													title={formatClock(at)}
												>
													{resetText(at, now, t)}
												</span>
											</li>
										))}
									</ul>
								)}
							</Panel>
						</div>
					</div>
					{log.length > 0 && (
						<div className="min-w-0" data-usage-log>
							<Panel title={t("usageView.history.log")}>
								<StatTable
									columns={[
										{
											key: "time",
											label: t("usageView.history.time"),
											render: sample => (
												<span className="whitespace-nowrap tabular-nums">{formatClock(sample.atMs)}</span>
											),
										},
										{
											key: "account",
											label: t("usageView.history.account"),
											render: sample => <span className="text-(--sc-text)">{sample.name}</span>,
										},
										{
											key: "window",
											label: t("usageView.history.window"),
											render: sample => windowNames.get(`${sample.key}\n${sample.window}`) ?? sample.window,
										},
										{
											key: "used",
											label: t("usageView.history.used"),
											align: "right",
											render: sample => percentText(sample.used),
										},
									]}
									keyFor={sample => `${sample.key}\n${sample.window}\n${sample.atMs}`}
									rows={log}
								/>
							</Panel>
						</div>
					)}
				</>
			)}
		</div>
	);
}
