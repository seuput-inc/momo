/**
 * Insights › Activity: the global omp stats across every project and session on the focused tab's machine — this one,
 * or the paired host the tab runs on (the stats HTTP API through the stats:fetch IPC bridge). One row of tabs for the
 * ten sections, then the open one; the range and the sync sit in the page's toolbar (`useStatsDashboard`). When the
 * stats server is down for good the page shows one calm state with a retry instead of ten failing sections.
 */

import { BarChart3, RefreshCw } from "lucide-react";
import { type ComponentType, useMemo, useState } from "react";
import { useT } from "../../lib/i18n";
import { Button, EmptyState, Tabs } from "../common";
import { useFirstVisitTour } from "../onboarding/surface-tours";
import { CostsRoute } from "./CostsRoute";
import { ErrorsRoute } from "./ErrorsRoute";
import { FrustrationRoute } from "./FrustrationRoute";
import { GainRoute } from "./GainRoute";
import { ModelsRoute } from "./ModelsRoute";
import { OverviewRoute } from "./OverviewRoute";
import { ProjectsRoute } from "./ProjectsRoute";
import { ProvidersRoute } from "./ProvidersRoute";
import { RequestsRoute } from "./RequestsRoute";
import { StatsPageContext, type StatsRange, type StatsSection } from "./shared";
import { ToolsRoute } from "./ToolsRoute";
import type { StatsDashboard } from "./use-stats-dashboard";

const SECTIONS: Record<StatsSection, ComponentType<{ range: StatsRange }>> = {
	overview: OverviewRoute,
	models: ModelsRoute,
	providers: ProvidersRoute,
	tools: ToolsRoute,
	costs: CostsRoute,
	errors: ErrorsRoute,
	frustration: FrustrationRoute,
	gain: GainRoute,
	projects: ProjectsRoute,
	requests: RequestsRoute,
};
const SECTION_IDS = Object.keys(SECTIONS) as StatsSection[];

export function AllSessionsStats({ dashboard }: { dashboard: StatsDashboard }) {
	const t = useT();
	useFirstVisitTour("stats");
	const [section, setSection] = useState<StatsSection>("overview");
	const { range, setRange, refreshKey, syncing, stopped, sync } = dashboard;
	const page = useMemo(
		() => ({ open: setSection, widen: range === "all" ? undefined : () => setRange("all") }),
		[range, setRange],
	);

	if (stopped) {
		return (
			<EmptyState
				actions={
					<Button icon={<RefreshCw />} loading={syncing} onClick={sync} size="sm" variant="secondary">
						{t("common.retry")}
					</Button>
				}
				className="min-h-64"
				description={t("stats.stopped.desc")}
				icon={<BarChart3 />}
				size="sm"
				title={t("stats.stopped.title")}
			/>
		);
	}

	const View = SECTIONS[section];
	const name = t(`stats.${section}`);
	return (
		<div className="flex min-w-0 flex-col gap-3">
			<Tabs
				activeId={section}
				ariaLabel={t("stats.sectionsAria")}
				compact
				data-stats-nav
				onChange={id => setSection(id as StatsSection)}
				tabs={SECTION_IDS.map(id => ({ id, label: t(`stats.${id}`) }))}
			/>
			<section aria-label={name} className="min-w-0">
				{/* The selected tab names the section on screen; the heading stays for the outline a screen reader walks. */}
				<h2 className="sr-only">{name}</h2>
				<StatsPageContext value={page}>
					<View key={`${section}:${refreshKey}`} range={range} />
				</StatsPageContext>
			</section>
		</div>
	);
}
