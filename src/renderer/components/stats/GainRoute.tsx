/**
 * Gain: token savings from compaction — totals, per-source breakdown,
 * daily savings chart, and project filter.
 */

import { useMemo, useState } from "react";
import { Bar } from "react-chartjs-2";
import { chartTheme, compact, useChartThemeKey, withAlpha } from "../../lib/chart";
import "../../lib/chart";
import type { GainData } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { formatPercent } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Select } from "../common";
import { ChartPanel, MetricCard, MetricGrid, Panel, RouteFrame, type StatsRange, yTickOptions } from "./shared";

export function GainRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const themeKey = useChartThemeKey();
	const [project, setProject] = useState<string>("");
	const query = useStats<GainData>("/api/stats/gain", project ? { range, project } : { range });
	const { data: stats } = query;
	const overall = stats?.overall;
	const sourceEntries = Object.entries(stats?.bySource ?? {}).filter(([, totals]) => totals.hits > 0);
	// Every project the unfiltered answer named: the filter keeps offering them while a project's own answer loads.
	const [projects, setProjects] = useState<string[]>([]);
	if (!project && stats && stats.projects !== projects) setProjects(stats.projects);

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey repaints the series colors on a theme switch.
	const chart = useMemo(() => {
		const theme = chartTheme();
		const series = stats?.timeSeries ?? [];
		return {
			labels: series.map(point => point.date),
			datasets: [
				{
					label: t("stats.gain.tokensSaved"),
					data: series.map(point => point.total),
					backgroundColor: withAlpha(theme.accent, 0.7),
					borderRadius: 3,
					maxBarThickness: 32,
				},
			],
		};
	}, [stats, t, themeKey]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: themeKey re-reads the axis tokens on a theme switch.
	const barOptions = useMemo(() => {
		const options = yTickOptions(compact);
		return { ...options, plugins: { ...options.plugins, legend: { display: false } } };
	}, [themeKey]);

	return (
		<div className="flex min-w-0 flex-col gap-3">
			{/* Outside the frame: a project that saved nothing leaves its section empty, and the way back must stay. */}
			{projects.length > 0 && (
				<div className="flex items-center gap-2">
					<span className="text-sc-xs text-(--sc-text-muted)" id="stats-gain-project">
						{t("stats.col.project")}
					</span>
					<Select
						aria-labelledby="stats-gain-project"
						className="max-w-64"
						controlSize="sm"
						onChange={event => setProject(event.target.value)}
						options={[
							{ value: "", label: t("stats.gain.allProjects") },
							...projects.map(name => ({ value: name, label: name })),
						]}
						value={project}
					/>
				</div>
			)}
			<RouteFrame empty={!overall || overall.savedTokens === 0} query={query}>
				{overall && (
					<>
						<MetricGrid>
							<MetricCard label={t("stats.gain.tokensSaved")} value={compact(overall.savedTokens)} />
							<MetricCard label={t("stats.gain.compactions")} value={compact(overall.hits)} />
							<MetricCard label={t("stats.gain.reduction")} value={formatPercent(overall.reductionPercent, 0)} />
							<MetricCard label={t("stats.gain.bytesSaved")} value={compact(overall.savedBytes)} />
						</MetricGrid>
						<div className="flex min-w-0 flex-wrap gap-3">
							<ChartPanel
								className="flex-[999_1_30rem] max-sm:basis-full"
								height={220}
								title={t("stats.gain.daily")}
							>
								<Bar data={chart} options={barOptions} />
							</ChartPanel>
							{sourceEntries.length > 0 && (
								<Panel className="flex-[1_1_22rem]" title={t("stats.gain.bySource")}>
									<ul className="divide-y divide-(--sc-line) border-t border-(--sc-line)">
										{sourceEntries.map(([source, totals]) => (
											<li className="flex items-baseline gap-3 px-3 py-2 text-sc-sm" key={source}>
												<span className="min-w-0 truncate font-mono text-(--sc-text)">{source}</span>
												<span className="ml-auto shrink-0 tabular-nums text-(--sc-text)">
													{t("stats.gain.tokens", { count: compact(totals.savedTokens) })}
												</span>
												<span className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-muted)">
													{t("stats.gain.hits", { count: totals.hits })}
												</span>
												{totals.reductionPercent != null && Number.isFinite(totals.reductionPercent) && (
													<span className="shrink-0 tabular-nums text-(--sc-success)">
														−{formatPercent(totals.reductionPercent, 0)}
													</span>
												)}
											</li>
										))}
									</ul>
								</Panel>
							)}
						</div>
					</>
				)}
			</RouteFrame>
		</div>
	);
}
