/**
 * Models: usage bar chart, performance series, and per-model table.
 */

import { useCallback, useMemo } from "react";
import { Bar, Line } from "react-chartjs-2";
import { baseChartOptions, bucketLabels, chartColors, compact, formatMs, useChartThemeKey } from "../../lib/chart";
import "../../lib/chart";
import type { ModelRow, ModelsData } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { formatUsd, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { compactModelText } from "../settings/providers/provider-marks";
import {
	ChartBox,
	modelColumn,
	RouteFrame,
	rankedBars,
	SERIES_LINE,
	type StatColumn,
	type StatsRange,
	StatsTitle,
	StatTable,
	speedColumn,
	useModelLabels,
} from "./shared";

const tokenCountFormatter = new Intl.NumberFormat("en-US");

export function ModelsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const locale = uiLocale();
	const query = useStats<ModelsData>("/api/stats/model-dashboard", { range });
	const { data: stats } = query;
	const labels = useModelLabels(stats?.byModel);
	const modelText = useCallback(
		(row: ModelRow) => compactModelText(labels.get(`${row.provider}/${row.model}`) ?? { name: row.model }),
		[labels],
	);
	const columns: StatColumn<ModelRow>[] = useMemo(
		() => [
			modelColumn(t, labels, true),
			{ key: "requests", label: t("stats.col.requests"), align: "right", render: row => compact(row.totalRequests) },
			{
				key: "errors",
				label: t("stats.col.errors"),
				align: "right",
				render: row => (
					<span className={row.errorRate > 0.05 ? "text-(--sc-danger)" : undefined}>
						{(row.errorRate * 100).toFixed(1)}%
					</span>
				),
			},
			{
				key: "inputTokens",
				label: t("stats.col.inputTokens"),
				align: "right",
				render: row => tokenCountFormatter.format(row.totalInputTokens),
			},
			{
				key: "outputTokens",
				label: t("stats.col.outputTokens"),
				align: "right",
				render: row => tokenCountFormatter.format(row.totalOutputTokens),
			},
			{
				key: "cacheReadTokens",
				label: t("stats.col.cacheReadTokens"),
				align: "right",
				render: row => tokenCountFormatter.format(row.totalCacheReadTokens),
			},
			{
				key: "cacheWriteTokens",
				label: t("stats.col.cacheWriteTokens"),
				align: "right",
				render: row => tokenCountFormatter.format(row.totalCacheWriteTokens),
			},
			{
				key: "cacheRate",
				label: t("stats.col.cacheHitRate"),
				align: "right",
				info: t("stats.models.cacheHitFormula"),
				render: row => `${(row.cacheRate * 100).toFixed(2)}%`,
			},
			{ key: "cost", label: t("stats.col.cost"), align: "right", render: row => formatUsd(row.totalCost) },
			{ key: "ttft", label: t("stats.col.ttft"), align: "right", render: row => formatMs(row.avgTtft) },
			speedColumn(t),
		],
		[t, labels],
	);

	const byModel = useMemo(
		() => [...(stats?.byModel ?? [])].sort((a, b) => b.totalRequests - a.totalRequests),
		[stats],
	);
	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const usageChart = useMemo(
		() =>
			rankedBars(
				t("stats.col.requests"),
				byModel.slice(0, 10),
				row => modelText(row),
				row => row.totalRequests,
			),
		[byModel, t, themeKey, modelText],
	);

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const perfChart = useMemo(() => {
		const colors = chartColors();
		const points = stats?.modelPerformanceSeries ?? [];
		const topModels = byModel.slice(0, 5);
		const timestamps = [...new Set(points.map(point => point.timestamp))].sort((a, b) => a - b);
		return {
			labels: bucketLabels(timestamps, locale),
			datasets: topModels.map((row, index) => ({
				label: modelText(row),
				data: timestamps.map(ts => {
					const point = points.find(p => p.timestamp === ts && p.model === row.model);
					return point?.avgTokensPerSecond ?? null;
				}),
				borderColor: colors[index % colors.length],
				backgroundColor: "transparent",
				...SERIES_LINE,
				spanGaps: true,
			})),
		};
	}, [stats, byModel, locale, themeKey, modelText]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey re-reads the axis tokens on a theme switch.
	const { usageOptions, perfOptions } = useMemo(() => {
		const base = baseChartOptions();
		return { usageOptions: { ...base, plugins: { ...base.plugins, legend: { display: false } } }, perfOptions: base };
	}, [themeKey]);

	return (
		<RouteFrame empty={byModel.length === 0} query={query}>
			<div className="grid gap-3 xl:grid-cols-2">
				<div>
					<ChartBox height={230} title={t("stats.models.requestsByModel")}>
						<Bar data={usageChart} options={usageOptions} />
					</ChartBox>
				</div>
				<div>
					<ChartBox height={230} title={t("stats.models.throughput")}>
						<Line data={perfChart} options={perfOptions} />
					</ChartBox>
				</div>
			</div>
			<StatsTitle>{t("stats.models.allModels")}</StatsTitle>
			<StatTable columns={columns} keyFor={row => `${row.provider}/${row.model}`} rows={byModel} />
		</RouteFrame>
	);
}
