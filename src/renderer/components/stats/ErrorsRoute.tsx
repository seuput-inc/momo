/**
 * Errors: failed requests with messages, newest first.
 */

import { useMemo } from "react";
import type { ErrorRow } from "../../../shared/stats-types";
import { useStatsList } from "../../hooks/use-stats";
import { compact } from "../../lib/chart";
import { useT } from "../../lib/i18n";
import { Badge } from "../common";
import {
	modelColumn,
	Panel,
	RouteFrame,
	type StatColumn,
	type StatsRange,
	StatTable,
	stopReasonLabel,
	useModelLabels,
	whenColumn,
} from "./shared";

export function ErrorsRoute({ range }: { range: StatsRange }) {
	const t = useT();
	const query = useStatsList<ErrorRow>("/api/stats/errors", { range, limit: "100" });
	const { data } = query;
	const rows = useMemo(() => [...(data ?? [])].sort((a, b) => b.timestamp - a.timestamp), [data]);
	const labels = useModelLabels(rows);

	const columns: StatColumn<ErrorRow>[] = useMemo(
		() => [
			whenColumn(t),
			modelColumn(t, labels),
			{
				key: "reason",
				label: t("stats.errors.col.stop"),
				render: row => <Badge variant="error">{stopReasonLabel(t, row)}</Badge>,
			},
			{
				key: "message",
				label: t("stats.errors.col.message"),
				render: row => (
					<span className="block min-w-48 max-w-[72ch] break-words font-mono text-sc-2xs leading-snug text-(--sc-danger)">
						{row.errorMessage ?? t("stats.errors.noMessage")}
					</span>
				),
			},
			{
				key: "tokens",
				label: t("stats.col.tokens"),
				align: "right",
				render: row => compact(row.usage?.totalTokens ?? 0),
			},
		],
		[t, labels],
	);

	return (
		<RouteFrame empty={rows.length === 0} query={query}>
			<Panel title={t("stats.errors.sectionTitle", { count: rows.length })}>
				<StatTable columns={columns} keyFor={row => `${row.id ?? row.entryId ?? row.timestamp}`} rows={rows} />
			</Panel>
		</RouteFrame>
	);
}
