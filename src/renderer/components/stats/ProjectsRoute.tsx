/**
 * Projects: per-folder usage breakdown with share bars.
 */

import { useCallback, useMemo } from "react";
import { isWindowsDrivePath } from "../../../shared/session-path-match";
import type { FolderRow } from "../../../shared/stats-types";
import { useStatsList } from "../../hooks/use-stats";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { compact } from "../../lib/chart";
import { formatUsd } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useFocusedTabDevice } from "../../stores/remote";
import { ProgressBar } from "../common";
import { Panel, RouteFrame, type StatColumn, type StatsRange, StatTable, speedColumn, totalTokens } from "./shared";

/**
 * A stats folder made readable. Stock writes either a path (`/private-tmp/`)
 * or a session dir name from pi-coding-agent `session/session-paths.ts`
 * (`getDefaultSessionDirName`: `-Desktop-GitHub-omgdesk` for ~/Desktop/GitHub/omgdesk).
 * That encoding turns both "/" and "-" into "-" and stock has no decoder, so
 * the segments cannot be recovered safely ("rng-arena" would read as "arena"):
 * a path keeps its last segment; a dir name only loses its scope dashes.
 * The raw value stays in the tooltip unless a registered bot names the folder.
 */
export function projectLabel(folder: string): string {
	if (folder.includes("/")) return folder.split("/").filter(Boolean).at(-1) ?? folder;
	return folder.replace(/^-+|-+$/g, "") || folder;
}

export function useStatsProject() {
	const botFolderName = useBotFolderName();
	const device = useFocusedTabDevice();
	return useCallback(
		(folder: string) => {
			const isPath = folder.startsWith("/") || folder.startsWith("\\\\") || isWindowsDrivePath(folder);
			const name = isPath ? botFolderName(folder, device) : undefined;
			return { label: name ?? projectLabel(folder), title: name ?? folder };
		},
		[botFolderName, device],
	);
}

export function ProjectsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const project = useStatsProject();
	const query = useStatsList<FolderRow>("/api/stats/folders", { range });
	const { data } = query;

	const rows = useMemo(() => [...(data ?? [])].sort((a, b) => b.totalCost - a.totalCost), [data]);

	const totalCost = rows.reduce((sum, row) => sum + row.totalCost, 0);

	const columns: StatColumn<FolderRow>[] = useMemo(
		() => [
			{
				key: "folder",
				label: t("stats.col.project"),
				render: row => {
					if (!row.folder) return <span className="text-(--sc-text-muted)">{t("stats.projects.unknown")}</span>;
					const { label, title } = project(row.folder);
					return (
						<span className="block min-w-28 font-mono break-all text-(--sc-text)" title={title}>
							{label}
						</span>
					);
				},
			},
			{ key: "requests", label: t("stats.col.requests"), align: "right", render: row => compact(row.totalRequests) },
			{ key: "tokens", label: t("stats.col.tokens"), align: "right", render: row => compact(totalTokens(row)) },
			{ key: "cost", label: t("stats.col.cost"), align: "right", render: row => formatUsd(row.totalCost) },
			{
				key: "share",
				label: t("stats.projects.col.share"),
				render: row => {
					const fraction = totalCost > 0 ? row.totalCost / totalCost : 0;
					return (
						<ProgressBar
							className="min-w-28"
							color="var(--sc-accent)"
							value={fraction}
							valueText={`${(fraction * 100).toFixed(0)}%`}
						/>
					);
				},
			},
			speedColumn(t),
		],
		[project, totalCost, t],
	);

	return (
		<RouteFrame empty={rows.length === 0} query={query}>
			<Panel title={t("stats.projects.sectionTitle", { count: rows.length })}>
				<StatTable columns={columns} keyFor={row => row.folder} rows={rows} />
			</Panel>
		</RouteFrame>
	);
}
