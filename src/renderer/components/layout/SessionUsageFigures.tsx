import type { BotUsageDay } from "../../../shared/rpc-types";
import { formatCost, formatDuration, formatElapsed, formatPercent, formatTokens } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { usageSplit } from "./session-metrics";

interface UsageDays {
	today: BotUsageDay;
	yesterday: BotUsageDay;
}

export default function SessionUsageFigures({ today, yesterday }: UsageDays) {
	const t = useT();
	const rows: [string, (day: BotUsageDay) => string, string?][] = [
		[t("sessionStatus.cost"), day => formatCost(day.cost, 2)],
		[t("sessionStatus.tokens"), day => formatTokens(day.tokens), t("sessionStatus.historyHint")],
		[t("sessionStatus.cache"), day => formatPercent(day.cacheHitPercent, 0)],
		[
			t("sessionStatus.duration"),
			day =>
				formatElapsed(day.durationMs) ||
				(day.durationMs ? formatDuration(day.durationMs) : t("time.secondsShort", { count: 0 })),
		],
		[t("sessionStatus.workers"), day => String(day.workers)],
	];
	const split = usageSplit(today);
	return (
		<>
			<table className="w-full border-y border-(--sc-line) text-right text-sc-sm tabular-nums">
				<thead className="text-sc-xs text-(--sc-text-muted)">
					<tr>
						<td />
						<th className="pt-1 font-medium" scope="col">
							{t("sessionStatus.today")}
						</th>
						<th className="pt-1 font-medium" scope="col">
							{t("sessionStatus.yesterday")}
						</th>
					</tr>
				</thead>
				<tbody>
					{rows.map(([label, format, hint]) => (
						<tr key={label}>
							<th className="py-0.5 text-left font-normal text-(--sc-text-secondary)" scope="row" title={hint}>
								{label}
								{hint && <span className="sr-only"> ({hint})</span>}
							</th>
							<td className="whitespace-nowrap pl-2 font-semibold text-(--sc-text)">{format(today)}</td>
							<td className="whitespace-nowrap pl-2 text-(--sc-text-secondary)">{format(yesterday)}</td>
						</tr>
					))}
				</tbody>
			</table>
			<p className="pt-1.5 text-sc-xs tabular-nums text-(--sc-text-secondary)">
				{t("sessionStatus.split", { ...split, count: today.workers })}
			</p>
		</>
	);
}
