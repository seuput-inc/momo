/**
 * Costs: stacked daily cost line chart by provider + total card.
 */

import { useMemo } from "react";
import { Line } from "react-chartjs-2";
import { bucketLabels, chartColors, useChartThemeKey, withAlpha } from "../../lib/chart";
import "../../lib/chart";
import type { CostsData } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { formatUsd, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { ChartBox, MetricCard, MetricGrid, RouteFrame, SERIES_LINE, type StatsRange, yTickOptions } from "./shared";

export function CostsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const locale = uiLocale();
	const query = useStats<CostsData>("/api/stats/costs", { range });
	const { data } = query;

	const series = data?.costSeries ?? [];
	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const { total, chart } = useMemo(() => {
		const colors = chartColors();
		const sum = series.reduce((acc, point) => acc + point.cost, 0);
		const providers = [...new Set(series.map(point => point.provider))].sort();
		const timestamps = [...new Set(series.map(point => point.timestamp))].sort((a, b) => a - b);
		return {
			total: sum,
			chart: {
				labels: bucketLabels(timestamps, locale),
				datasets: providers.map((provider, index) => ({
					label: provider,
					data: timestamps.map(ts =>
						series
							.filter(point => point.timestamp === ts && point.provider === provider)
							.reduce((acc, point) => acc + point.cost, 0),
					),
					borderColor: colors[index % colors.length],
					backgroundColor: withAlpha(colors[index % colors.length], 0.15),
					fill: true,
					stacked: true,
					...SERIES_LINE,
				})),
			},
		};
	}, [series, locale, themeKey]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey re-reads the axis tokens on a theme switch.
	const options = useMemo(() => yTickOptions(formatUsd, true), [themeKey]);

	return (
		<RouteFrame empty={series.length === 0} query={query}>
			<MetricGrid>
				<MetricCard label={t("stats.costs.totalCost")} tone="accent" value={formatUsd(total)} />
				<MetricCard
					label={t("stats.col.requests")}
					value={series.reduce((acc, point) => acc + point.requests, 0).toLocaleString(uiLocale())}
				/>
				<MetricCard
					label={t("stats.costs.outputCost")}
					value={formatUsd(series.reduce((acc, point) => acc + point.costOutput, 0))}
				/>
				<MetricCard
					label={t("stats.costs.cacheCost")}
					value={formatUsd(series.reduce((acc, point) => acc + point.costCacheRead + point.costCacheWrite, 0))}
				/>
			</MetricGrid>
			<ChartBox height={280} title={t("stats.costs.dailyByProvider")}>
				<Line data={chart} options={options} />
			</ChartBox>
		</RouteFrame>
	);
}
