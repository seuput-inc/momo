/**
 * Insights destination: a full page in the main area, always over every session of the focused tab's computer.
 * - Activity: the global omp stats across projects and sessions (stats/AllSessionsStats).
 * - Usage: every registered account's usage, reset schedule and history (usage/UsageDetails, its own chunk).
 * One toolbar holds the page's controls: the view, the stats' range, the paired host the figures come from, and the
 * sync (or the usage refresh). It takes one row, two where the page is narrow. One session's own figures are the
 * session info sheet's (SessionInfoSheet), not a scope of this page. An offline host shows its notice instead.
 */

import { RefreshCw } from "lucide-react";
import { Suspense } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { useFocusedHost } from "../../stores/remote";
import { type InsightsTab, useUiStore } from "../../stores/ui";
import { Button, PageLayout, SettingInfo, SkeletonRows, Tabs } from "../common";
import { DeviceChip } from "../remote/DeviceChip";
import { HostScoped } from "../remote/HostScope";
import { AllSessionsStats } from "../stats/AllSessionsStats";
import { STATS_RANGES, type StatsRange } from "../stats/shared";
import { useStatsDashboard } from "../stats/use-stats-dashboard";
import { UsageRefresh } from "../usage/UsageRefresh";

const UsageDetails = lazyChunk(() => import("../usage/UsageDetails"));

const TAB_LABEL_KEY: Record<InsightsTab, string> = {
	stats: "insights.tabs.stats",
	usage: "insights.tabs.usage",
};

export function InsightsPage() {
	const t = useT();
	const tab = useUiStore(s => s.insightsTab);
	const openInsights = useUiStore(s => s.openInsights);
	const host = useFocusedHost();
	// An offline host has nothing to sync or refresh: its notice already stands in for the page.
	const reachable = !host || host.online;
	const dashboard = useStatsDashboard(host?.deviceId, tab === "stats" && reachable);

	return (
		<PageLayout
			panelLabel={t(TAB_LABEL_KEY[tab])}
			tabs={
				<div className="@container" data-insights-toolbar>
					<div className="flex flex-wrap items-center gap-2">
						<Tabs
							activeId={tab}
							ariaLabel={t("insights.title")}
							compact
							onChange={id => openInsights(id as InsightsTab)}
							tabs={(Object.keys(TAB_LABEL_KEY) as InsightsTab[]).map(id => ({
								id,
								label: t(TAB_LABEL_KEY[id]),
							}))}
							variant="segmented"
						/>
						{tab === "stats" && reachable && (
							<Tabs
								activeId={dashboard.range}
								ariaLabel={t("stats.rangeAria")}
								// The second row of a narrow page: the six ranges share its width.
								className="@max-2xl:order-last @max-2xl:w-full"
								compact
								onChange={id => dashboard.setRange(id as StatsRange)}
								tabs={STATS_RANGES.map(value => ({
									id: value,
									label: t(`stats.range.${value}`),
									className: "justify-center @max-2xl:grow @max-md:px-1.5",
								}))}
								variant="segmented"
							/>
						)}
						{/* A narrow page keeps this beside the view switch: a long device name is cut, not a third row. */}
						<div className="ml-auto flex min-w-0 items-center justify-end gap-2 @max-2xl:flex-1" data-stats-sync>
							{host && <DeviceChip className="shrink" deviceId={host.deviceId} />}
							{tab === "stats" && reachable && (
								<>
									<Button
										icon={<RefreshCw />}
										loading={dashboard.syncing}
										onClick={dashboard.sync}
										size="sm"
										variant="secondary"
									>
										{t("stats.sync")}
									</Button>
									<SettingInfo text={t("stats.scope")} />
								</>
							)}
							{tab === "usage" && reachable && <UsageRefresh />}
						</div>
					</div>
				</div>
			}
			title={t("insights.title")}
			wide
		>
			<HostScoped>
				{tab === "stats" ? (
					// Another machine is another stats server: start its page over.
					<AllSessionsStats dashboard={dashboard} key={host?.deviceId ?? ""} />
				) : (
					<Suspense
						fallback={<SkeletonRows className="py-4" label={t("common.loading")} widths={[58, 72, 44, 66]} />}
					>
						<UsageDetails />
					</Suspense>
				)}
			</HostScoped>
		</PageLayout>
	);
}
