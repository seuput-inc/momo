/**
 * Providers: token shares, hourly burn histogram, and per-provider
 * aggregate table with usage-window insights.
 */

import { useMemo } from "react";
import { Bar } from "react-chartjs-2";
import { chartColors, compact, useChartThemeKey, withAlpha } from "../../lib/chart";
import "../../lib/chart";
import type { ProviderRow, ProvidersData, ProviderWindowsData, WindowInsight } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { formatUsd } from "../../lib/format";
import { useT } from "../../lib/i18n";
import {
	ChartPanel,
	Panel,
	PanelRow,
	RouteFrame,
	ShareList,
	type ShareRow,
	type StatColumn,
	type StatsRange,
	StatTable,
	speedColumn,
	sumOf,
	yTickOptions,
} from "./shared";

export function ProvidersRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const query = useStats<ProvidersData>("/api/stats/providers", { range });
	const { data: stats } = query;
	const windows = useStats<ProviderWindowsData>("/api/stats/provider-windows", { range });
	const windowInsights = windows.data?.windowInsights ?? [];

	const columns: StatColumn<ProviderRow>[] = useMemo(
		() => [
			{
				key: "provider",
				label: t("stats.col.provider"),
				render: row => <span className="font-medium whitespace-nowrap text-(--sc-text)">{row.provider}</span>,
			},
			{ key: "requests", label: t("stats.col.requests"), align: "right", render: row => compact(row.totalRequests) },
			{ key: "models", label: t("stats.models"), align: "right", render: row => row.models },
			{ key: "tokens", label: t("stats.col.tokens"), align: "right", render: row => compact(row.totalTokens) },
			{ key: "cost", label: t("stats.col.cost"), align: "right", render: row => formatUsd(row.totalCost) },
			speedColumn(t),
		],
		[t],
	);

	const insightColumns: StatColumn<WindowInsight>[] = useMemo(
		() => [
			{
				key: "provider",
				label: t("stats.col.provider"),
				render: row => <span className="font-medium whitespace-nowrap text-(--sc-text)">{row.provider}</span>,
			},
			{ key: "window", label: t("stats.providers.col.window"), render: row => row.windowLabel },
			{ key: "accounts", label: t("stats.providers.col.accounts"), align: "right", render: row => row.accounts },
			{ key: "cycles", label: t("stats.providers.col.resets"), align: "right", render: row => row.cycles },
			{
				key: "consumed",
				label: t("stats.providers.col.consumed"),
				align: "right",
				render: row => `${row.fractionConsumed.toFixed(2)}×`,
			},
			{
				key: "perWindow",
				label: t("stats.providers.col.perWindow"),
				align: "right",
				render: row => (row.estTokensPerWindow !== null ? compact(row.estTokensPerWindow) : "—"),
			},
			{ key: "ideal", label: t("stats.providers.col.ideal"), align: "right", render: row => row.idealAccounts },
			{
				key: "exhausted",
				label: t("stats.providers.col.exhausted"),
				align: "right",
				render: row =>
					row.exhaustedEvents > 0 ? <span className="text-(--sc-danger)">{row.exhaustedEvents}</span> : "0",
			},
		],
		[t],
	);

	const providers = useMemo(
		() => [...(stats?.providers ?? [])].sort((a, b) => b.totalTokens - a.totalTokens),
		[stats],
	);
	const colors = chartColors();
	// By name, as the cost chart orders them: a provider keeps its colour in every section, whatever its rank.
	const named = providers.map(row => row.provider).sort();
	const colorOf = (provider: string) => colors[Math.max(0, named.indexOf(provider)) % colors.length] as string;
	const shares: ShareRow[] = providers.map(row => ({
		key: row.provider,
		name: row.provider,
		value: row.totalTokens,
		text: compact(row.totalTokens),
		color: colorOf(row.provider),
	}));

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const hourly = useMemo(() => {
		const hours = Array.from({ length: 24 }, (_, hour) => hour);
		const byProvider = new Map<string, number[]>();
		for (const point of stats?.hourly ?? []) {
			const series = byProvider.get(point.provider) ?? Array.from({ length: 24 }, () => 0);
			series[point.hour] += point.totalTokens;
			byProvider.set(point.provider, series);
		}
		const top = [...byProvider.entries()]
			.sort(([, a], [, b]) => b.reduce((sum, value) => sum + value, 0) - a.reduce((sum, value) => sum + value, 0))
			.slice(0, 4);
		return {
			labels: hours.map(hour => `${hour}`),
			datasets: top.map(([provider, series]) => ({
				label: provider,
				data: series,
				backgroundColor: withAlpha(colorOf(provider), 0.7),
			})),
		};
	}, [providers, stats, themeKey]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey re-reads the axis tokens on a theme switch.
	const hourlyOptions = useMemo(() => yTickOptions(compact, true), [themeKey]);

	return (
		<RouteFrame empty={providers.length === 0} query={query}>
			<PanelRow>
				<Panel title={t("stats.providers.tokenShare")}>
					<ShareList rows={shares} total={sumOf(shares)} />
				</Panel>
				<ChartPanel title={t("stats.providers.peakBurn")}>
					<Bar data={hourly} options={hourlyOptions} />
				</ChartPanel>
			</PanelRow>
			<Panel title={t("stats.providers")}>
				<StatTable columns={columns} keyFor={row => row.provider} rows={providers} />
			</Panel>
			{windowInsights.length > 0 && (
				<Panel title={t("stats.providers.windows")}>
					<StatTable
						columns={insightColumns}
						keyFor={row => `${row.provider}/${row.windowKey}`}
						rows={windowInsights}
					/>
				</Panel>
			)}
		</RouteFrame>
	);
}
