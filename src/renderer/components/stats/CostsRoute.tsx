/**
 * Costs: what was spent in total, over time by provider, and each provider's share.
 */

import { useMemo } from "react";
import { Line } from "react-chartjs-2";
import { bucketLabels, chartColors, useChartThemeKey, withAlpha } from "../../lib/chart";
import "../../lib/chart";
import type { CostsData } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { formatUsd, uiLocale } from "../../lib/format";
import { useT } from "../../lib/i18n";
import {
	ChartPanel,
	MetricCard,
	MetricGrid,
	Panel,
	RouteFrame,
	SERIES_LINE,
	ShareList,
	type ShareRow,
	type StatsRange,
	yTickOptions,
} from "./shared";

export function CostsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const locale = uiLocale();
	const query = useStats<CostsData>("/api/stats/costs", { range });
	const { data } = query;

	const series = data?.costSeries ?? [];
	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const { total, shares, chart } = useMemo(() => {
		const colors = chartColors();
		const sum = series.reduce((acc, point) => acc + point.cost, 0);
		const providers = [...new Set(series.map(point => point.provider))].sort();
		const timestamps = [...new Set(series.map(point => point.timestamp))].sort((a, b) => a - b);
		return {
			total: sum,
			shares: providers
				.map((provider, index): ShareRow => {
					const cost = series.reduce((acc, point) => (point.provider === provider ? acc + point.cost : acc), 0);
					return {
						key: provider,
						name: provider,
						value: cost,
						text: formatUsd(cost),
						color: colors[index % colors.length],
					};
				})
				.sort((a, b) => b.value - a.value),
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
					backgroundColor: withAlpha(colors[index % colors.length], 0.25),
					// Each band fills down to the one it is stacked on, so two never mix into a third colour.
					fill: index === 0 ? "origin" : "-1",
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
				<MetricCard label={t("stats.costs.totalCost")} value={formatUsd(total)} />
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
			<div className="flex min-w-0 flex-wrap gap-3">
				<ChartPanel
					className="flex-[999_1_30rem] max-sm:basis-full"
					height={240}
					title={t("stats.costs.dailyByProvider")}
				>
					<Line data={chart} options={options} />
				</ChartPanel>
				<Panel className="flex-[1_1_22rem]" title={t("stats.costs.byProvider")}>
					<ShareList rows={shares} total={total} />
				</Panel>
			</div>
		</RouteFrame>
	);
}
