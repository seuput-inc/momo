/**
 * Overview: headline metric cards + requests/errors time series + per-agent
 * type breakdown.
 */

import { useMemo } from "react";
import { Line } from "react-chartjs-2";
import {
	baseChartOptions,
	bucketLabels,
	chartTheme,
	compact,
	formatMs,
	useChartThemeKey,
	withAlpha,
} from "../../lib/chart";
import "../../lib/chart";
import type { AgentTypeRow, OverviewData } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { formatUsd, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { DailyActivitySection } from "./DailyActivity";
import {
	ChartBox,
	MetricCard,
	MetricGrid,
	RouteFrame,
	SERIES_LINE,
	type StatColumn,
	type StatsRange,
	StatsTitle,
	StatTable,
	totalTokens,
} from "./shared";

export function OverviewRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const locale = uiLocale();
	const query = useStats<OverviewData>("/api/stats/overview", { range });
	const { data } = query;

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
					label: t("stats.col.requests"),
					data: series.map(point => point.requests),
					borderColor: theme.accent,
					backgroundColor: withAlpha(theme.accent, 0.13),
					fill: true,
					...SERIES_LINE,
				},
				{
					label: t("stats.col.errors"),
					data: series.map(point => point.errors),
					borderColor: theme.error,
					backgroundColor: "transparent",
					...SERIES_LINE,
				},
			],
		};
	}, [series, locale, t, themeKey]);
	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey re-reads the axis tokens on a theme switch.
	const chartOptions = useMemo(() => baseChartOptions(), [themeKey]);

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

	return (
		<RouteFrame empty={!overall || overall.totalRequests === 0} query={query}>
			{overall && (
				<>
					<MetricGrid>
						<MetricCard
							label={t("stats.col.requests")}
							sub={t("stats.overview.failedSub", { count: overall.failedRequests })}
							tone="accent"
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
							tone={overall.errorRate > 0.05 ? "error" : "success"}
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

					<DailyActivitySection />

					<ChartBox height={240} title={t("stats.overview.activity")}>
						<Line data={activityChart} options={chartOptions} />
					</ChartBox>

					<StatsTitle>{t("stats.overview.byAgentType")}</StatsTitle>
					<StatTable columns={agentColumns} keyFor={row => row.agentType} rows={data?.byAgentType ?? []} />
				</>
			)}
		</RouteFrame>
	);
}
