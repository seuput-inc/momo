/**
 * Overview: the headline figures, activity over the range (requests with errors, tokens or cost), the last six weeks,
 * the leading models, tools and projects with a way into their sections, and the split by agent type.
 */

import { useContext, useMemo, useState } from "react";
import { Line } from "react-chartjs-2";
import { bucketLabels, chartTheme, compact, formatMs, useChartThemeKey, withAlpha } from "../../lib/chart";
import "../../lib/chart";
import type { AgentTypeRow, FolderRow, ModelsData, OverviewData, ToolsData } from "../../../shared/stats-types";
import { useStats, useStatsList } from "../../hooks/use-stats";
import { formatUsd, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { LinkButton, SkeletonRows, Tabs } from "../common";
import { DailyActivitySection } from "./DailyActivity";
import { useModelShares } from "./ModelsRoute";
import { projectLabel } from "./ProjectsRoute";
import {
	ChartPanel,
	MetricCard,
	MetricGrid,
	Panel,
	RouteFrame,
	SERIES_LINE,
	ShareList,
	type ShareRow,
	type StatColumn,
	StatsPageContext,
	type StatsRange,
	type StatsSection,
	StatTable,
	sumOf,
	totalTokens,
	yTickOptions,
} from "./shared";
import { toolShares } from "./ToolsRoute";

/** What the activity chart draws; its ids are the figures' column labels. */
const METRICS = ["requests", "tokens", "cost"] as const;
type Metric = (typeof METRICS)[number];

export function OverviewRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const locale = uiLocale();
	const query = useStats<OverviewData>("/api/stats/overview", { range });
	const { data } = query;
	const [metric, setMetric] = useState<Metric>("requests");

	const overall = data?.overall;
	const series = data?.timeSeries ?? [];

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const activityChart = useMemo(() => {
		const theme = chartTheme();
		return {
			labels: bucketLabels(
				series.map(point => point.timestamp),
				locale,
			),
			datasets: [
				{
					label: t(`stats.col.${metric}`),
					data: series.map(point => point[metric]),
					borderColor: theme.accent,
					backgroundColor: withAlpha(theme.accent, 0.13),
					fill: true,
					...SERIES_LINE,
				},
				// Errors are a part of the requests; beside tokens or cost they would share an axis with another unit.
				...(metric === "requests"
					? [
							{
								label: t("stats.col.errors"),
								data: series.map(point => point.errors),
								borderColor: theme.error,
								backgroundColor: "transparent",
								// Dashed too: some themes' accent and danger are near the same hue.
								borderDash: [4, 3],
								...SERIES_LINE,
							},
						]
					: []),
			],
		};
	}, [series, metric, locale, t, themeKey]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey re-reads the axis tokens on a theme switch.
	const chartOptions = useMemo(() => {
		const options = yTickOptions(metric === "cost" ? formatUsd : compact);
		return metric === "requests"
			? options
			: { ...options, plugins: { ...options.plugins, legend: { display: false } } };
	}, [metric, themeKey]);

	const agentColumns: StatColumn<AgentTypeRow>[] = useMemo(
		() => [
			{
				key: "type",
				label: t("stats.overview.col.agentType"),
				render: row => <span className="font-medium text-(--sc-text)">{row.agentType}</span>,
			},
			{ key: "requests", label: t("stats.col.requests"), align: "right", render: row => compact(row.totalRequests) },
			{ key: "tokens", label: t("stats.col.tokens"), align: "right", render: row => compact(totalTokens(row)) },
			{ key: "cost", label: t("stats.col.cost"), align: "right", render: row => formatUsd(row.totalCost) },
		],
		[t],
	);

	const { open } = useContext(StatsPageContext);
	return (
		<RouteFrame empty={!overall || overall.totalRequests === 0} query={query}>
			{overall && (
				<>
					<MetricGrid>
						<MetricCard
							label={t("stats.col.requests")}
							sub={t("stats.overview.failedSub", { count: overall.failedRequests })}
							value={compact(overall.totalRequests)}
						/>
						<MetricCard
							label={t("stats.col.tokens")}
							sub={t("stats.overview.outputSub", { count: compact(overall.totalOutputTokens) })}
							value={compact(totalTokens(overall))}
						/>
						<MetricCard label={t("stats.col.cost")} value={formatUsd(overall.totalCost)} />
						<MetricCard
							label={t("stats.overview.errorRate")}
							tone={overall.errorRate > 0.05 ? "error" : "default"}
							value={`${(overall.errorRate * 100).toFixed(1)}%`}
						/>
						<MetricCard label={t("stats.overview.cacheHit")} value={`${(overall.cacheRate * 100).toFixed(0)}%`} />
						<MetricCard
							label={t("stats.overview.speed")}
							sub={t("stats.overview.ttftSub", { time: formatMs(overall.avgTtft) })}
							value={
								overall.avgTokensPerSecond !== null
									? t("stats.overview.tokensPerSecond", { rate: Math.round(overall.avgTokensPerSecond) })
									: "—"
							}
						/>
					</MetricGrid>

					<div className="flex min-w-0 flex-wrap gap-3">
						<ChartPanel
							action={
								<Tabs
									activeId={metric}
									ariaLabel={t("stats.overview.activity")}
									compact
									onChange={id => setMetric(id as Metric)}
									tabs={METRICS.map(id => ({ id, label: t(`stats.col.${id}`) }))}
									variant="segmented"
								/>
							}
							className="flex-[999_1_30rem] max-sm:basis-full"
							height={212}
							title={t("stats.overview.activity")}
						>
							<Line data={activityChart} options={chartOptions} />
						</ChartPanel>
						<DailyActivitySection />
					</div>

					<div className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-3 lg:grid-cols-2">
						<TopModels open={open} range={range} />
						<TopTools open={open} range={range} />
						<TopProjects open={open} range={range} />
						<Panel title={t("stats.overview.byAgentType")}>
							<StatTable columns={agentColumns} keyFor={row => row.agentType} rows={data?.byAgentType ?? []} />
						</Panel>
					</div>
				</>
			)}
		</RouteFrame>
	);
}

/** Rows a breakdown on the overview shows; its section holds the rest. */
const TOP = 5;

interface TopProps {
	range: StatsRange;
	open?: (section: StatsSection) => void;
}

/** A section's leading rows on the overview, with the way into it; nothing when the range has none. */
function TopPanel({
	section,
	title,
	loading,
	rows,
	open,
}: Pick<TopProps, "open"> & { section: StatsSection; title: string; loading: boolean; rows: ShareRow[] }) {
	const t = useT();
	if (rows.length === 0 && !loading) return null;
	return (
		<Panel
			action={
				open && (
					<LinkButton
						aria-label={`${t("stats.seeAll")}: ${title}`}
						className="text-sc-xs"
						onClick={() => open(section)}
						tone="muted"
					>
						{t("stats.seeAll")}
					</LinkButton>
				)
			}
			title={title}
		>
			{rows.length > 0 ? (
				<ShareList rows={rows.slice(0, TOP)} total={sumOf(rows)} />
			) : (
				<SkeletonRows className="h-36 overflow-hidden px-3" label={t("stats.loading")} widths={[58, 72, 44, 66]} />
			)}
		</Panel>
	);
}

function TopModels({ range, open }: TopProps) {
	const t = useT();
	const { data, isLoading } = useStats<ModelsData>("/api/stats/model-dashboard", { range });
	const rows = useModelShares(data?.byModel);
	return (
		<TopPanel
			open={open}
			loading={isLoading}
			rows={rows}
			section="models"
			title={t("stats.models.requestsByModel")}
		/>
	);
}

function TopTools({ range, open }: TopProps) {
	const t = useT();
	const { data, isLoading } = useStats<ToolsData>("/api/stats/tools", { range });
	const rows = toolShares(data?.byTool);
	return (
		<TopPanel open={open} loading={isLoading} rows={rows} section="tools" title={t("stats.overview.callsByTool")} />
	);
}

function TopProjects({ range, open }: TopProps) {
	const t = useT();
	const { data, isLoading } = useStatsList<FolderRow>("/api/stats/folders", { range });
	const rows: ShareRow[] = [...(data ?? [])]
		.sort((a, b) => b.totalCost - a.totalCost)
		.map(row => ({
			key: row.folder,
			name: row.folder ? projectLabel(row.folder) : t("stats.projects.unknown"),
			value: row.totalCost,
			text: formatUsd(row.totalCost),
		}));
	return (
		<TopPanel
			open={open}
			loading={isLoading}
			rows={rows}
			section="projects"
			title={t("stats.overview.costByProject")}
		/>
	);
}
