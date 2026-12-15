import { Activity, AlertTriangle } from "lucide-react";
import { Fragment } from "react";
import { type UsageWindowInfo, usageNeedsAttention } from "../../../shared/usage-overview";
import { useT } from "../../lib/i18n";
import { useModelStore } from "../../stores/model";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { compactWindows, entryIdentity, geminiPool, percentText, refreshFailedKey, windowLabel } from "./usage-display";

import { useUsageProviderGroups } from "./use-usage-provider-groups";

const PERIODS = { five_hour: "5H", daily: "1D", weekly: "7D", monthly: "1M" } as const;

/** One figure per provider, shared by the status bar and the drawer disclosure. */
export function UsageSummary() {
	const t = useT();
	const groups = useUsageProviderGroups().flatMap(group => group.services);
	const hidden = useUsageOverviewStore(s => s.hidden);
	const providers = useModelStore(s => s.providers);
	const chips = groups.flatMap(({ representative: entry, warning }) => {
		if (hidden.includes(entry.accountId)) return [];
		const attention = warning && entryIdentity(warning, providers);
		// Choose the pool before comparing weekly usage. The popover keeps every pool.
		const windows = usageNeedsAttention(entry) ? [] : compactWindows(entry, geminiPool(entry));
		const lead = windows.reduce<UsageWindowInfo | undefined>(
			(best, window) => (!best || (window.used ?? 0) > (best.used ?? 0) ? window : best),
			undefined,
		);
		if (!lead && !attention) return [];
		const identity = entryIdentity(entry, providers);
		const period =
			lead && (lead.kind === "model" || lead.kind === "other" ? windowLabel(lead, t) : PERIODS[lead.kind]);
		return [{ entry, warning, attention, identity, period, lead }];
	});
	return (
		<span className="inline-flex min-w-0 items-center gap-1 overflow-hidden whitespace-nowrap tabular-nums">
			{chips.length ? (
				chips.map(({ entry, warning, attention, identity, period, lead }, index) => (
					<Fragment key={entry.key}>
						{index > 0 && <span aria-hidden>·</span>}
						<span
							className="inline-flex shrink-0 items-center gap-1"
							data-usage-chip={lead ? entry.key : undefined}
							title={identity.account}
						>
							<ProviderMark className="omp-usage-mark" provider={identity.mark} />
							{warning && attention && (
								<span
									data-usage-attention={warning.state.state}
									title={`${attention.account}: ${t(warning.state.state === "refresh_failed" ? refreshFailedKey(warning.state.message) : "usageView.state.authExpired")}`}
								>
									<AlertTriangle aria-hidden className="size-(--sc-icon-sm) text-(--sc-warning)" />
								</span>
							)}
							{lead && (
								<span>
									{period} {percentText(lead.used)}
								</span>
							)}
						</span>
					</Fragment>
				))
			) : (
				<Activity aria-hidden className="size-(--sc-icon-sm)" />
			)}
		</span>
	);
}
