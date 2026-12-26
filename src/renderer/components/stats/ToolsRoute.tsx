/**
 * Tools: the most called tools' shares of all calls, and a ranked usage table with error rate and attributed cost.
 */

import { useMemo } from "react";
import type { ToolRow, ToolsData } from "../../../shared/stats-types";
import { useStats } from "../../hooks/use-stats";
import { compact } from "../../lib/chart";
import { formatUsd } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { Badge } from "../common";
import {
	Panel,
	RouteFrame,
	ShareList,
	type ShareRow,
	type StatColumn,
	type StatsRange,
	StatTable,
	statTime,
	sumOf,
} from "./shared";

/** Every tool by calls, most called first. */
export function toolShares(rows: readonly ToolRow[] | undefined): ShareRow[] {
	return [...(rows ?? [])]
		.sort((a, b) => b.calls - a.calls)
		.map(row => ({
			key: row.tool,
			name: row.tool,
			label: <span className="font-mono">{row.tool}</span>,
			value: row.calls,
			text: compact(row.calls),
		}));
}

export function ToolsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const query = useStats<ToolsData>("/api/stats/tools", { range });
	const { data: stats } = query;

	const columns: StatColumn<ToolRow>[] = useMemo(
		() => [
			{
				key: "tool",
				label: t("stats.tools.col.tool"),
				render: row => <span className="font-mono font-medium text-(--sc-text)">{row.tool}</span>,
			},
			{ key: "calls", label: t("stats.tools.col.calls"), align: "right", render: row => compact(row.calls) },
			{
				key: "errors",
				label: t("stats.col.errors"),
				align: "right",
				render: row =>
					row.errors > 0 ? (
						<Badge variant="error">{compact(row.errors)}</Badge>
					) : (
						<span className="text-(--sc-text-subtle)">0</span>
					),
			},
			{ key: "args", label: t("stats.tools.col.args"), align: "right", render: row => compact(row.argsChars) },
			{ key: "result", label: t("stats.tools.col.result"), align: "right", render: row => compact(row.resultChars) },
			{
				key: "tokens",
				label: t("stats.tools.col.tokensShare"),
				align: "right",
				render: row => compact(row.totalTokensShare),
			},
			{
				key: "cost",
				label: t("stats.tools.col.costShare"),
				align: "right",
				render: row => formatUsd(row.costShare),
			},
			{
				key: "last",
				label: t("stats.tools.col.last"),
				align: "right",
				render: row => (row.lastUsed > 0 ? statTime(row.lastUsed) : t("stats.tools.never")),
			},
		],
		[t],
	);

	const byTool = useMemo(() => [...(stats?.byTool ?? [])].sort((a, b) => b.calls - a.calls), [stats]);
	const shares = toolShares(byTool);
	const total = sumOf(shares);
	const top = shares.slice(0, 12);
	const half = Math.ceil(top.length / 2);

	return (
		<RouteFrame empty={byTool.length === 0} query={query}>
			<Panel title={t("stats.tools.callVolume")}>
				{/* Two columns where they fit, read down the first and then the second. */}
				<div className="grid gap-x-3 lg:grid-cols-2 [&>:first-child]:max-lg:pb-0">
					<ShareList rows={top.slice(0, half)} total={total} />
					<ShareList rows={top.slice(half)} total={total} />
				</div>
			</Panel>
			<Panel title={t("stats.tools.allTools")}>
				<StatTable columns={columns} keyFor={row => row.tool} rows={byTool} />
			</Panel>
		</RouteFrame>
	);
}
