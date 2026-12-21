/**
 * Insights › This session › "Usage by model": how the session's tokens and cost
 * split across models — the main agent's own usage (stock session stats) plus
 * every subagent's, grouped by the model it ran on. Renders nothing until a
 * subagent has run.
 */

import type { SessionStats } from "../../../shared/rpc-types";
import { formatTokens, formatUsd } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { modelSelector, usageByModel } from "../../lib/model-usage";
import { useModelStore } from "../../stores/model";
import { useSubagentsStore } from "../../stores/subagents";
import { Card, ProgressBar, SectionLabel } from "../common";
import { sessionCost } from "../layout/session-metrics";
import { compactModelLabels, compactModelText, modelRefOf } from "../settings/providers/provider-marks";

export function ModelUsage({ stats }: { stats: SessionStats }) {
	const t = useT();
	const model = useModelStore(s => s.model);
	const subagents = useSubagentsStore(s => s.subagents);

	const rows = usageByModel(
		model
			? {
					model: modelSelector(model),
					requests: stats.assistantMessages,
					tokens: stats.history?.totalTokens ?? stats.tokens.total,
					cost: stats.history?.cost ?? stats.cost,
				}
			: null,
		subagents.values(),
	);
	if (!rows.some(row => !row.main)) return null;
	const labels = compactModelLabels(rows.map(row => modelRefOf(row.model)));

	return (
		<section aria-labelledby="insights-model-usage" className="mt-8">
			<SectionLabel className="mb-3" size="title">
				<span id="insights-model-usage">{t("modelUsage.title")}</span>
			</SectionLabel>
			<Card as="ul" className="divide-y divide-(--sc-line)" data-model-usage padding="none" radius="lg">
				{rows.map(row => {
					// The role leads: one model often serves the main agent and its subagents, and two rows
					// that read alike differ only in who ran on it.
					const role = row.main ? t("modelUsage.main") : t("modelUsage.agents", { count: row.agents });
					return (
						<li className="flex flex-col gap-1.5 px-4 py-2.5" key={`${row.main ? "main" : "sub"}:${row.model}`}>
							<div className="flex min-w-0 items-baseline gap-3 text-sc-sm">
								<span className="min-w-0 flex-1 truncate" title={row.model}>
									<span className="text-(--sc-text)">{role}</span>
									<span className="text-(--sc-text-muted)">
										{" "}
										· {compactModelText(labels.get(row.model) ?? { name: row.model })}
									</span>
								</span>
								<span className="shrink-0 tabular-nums text-(--sc-text)">{formatTokens(row.tokens)}</span>
								<span className="w-16 shrink-0 text-right tabular-nums text-(--sc-text-muted)">
									{row.main ? sessionCost(stats.history ?? stats) : formatUsd(row.cost)}
								</span>
							</div>
							<span className="truncate text-sc-xs text-(--sc-text-muted)">
								{t("modelUsage.requests", { count: row.requests })}
							</span>
							<ProgressBar color="var(--sc-info)" value={row.share} />
						</li>
					);
				})}
			</Card>
		</section>
	);
}
