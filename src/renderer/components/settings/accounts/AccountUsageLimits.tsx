import type { UsageWindowInfo } from "../../../../shared/usage-overview";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useNowTick } from "../../../lib/now-tick";
import { useAccountsStore } from "../../../stores/accounts";
import { useOrchestrationStore } from "../../../stores/orchestration";
import { useTabsStore } from "../../../stores/tabs";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { Badge } from "../../common";
import { entryStateText, WindowGauge } from "../../usage/UsagePanel";
import { resetText, windowLabel } from "../../usage/usage-display";

function LimitBadge({ scope, window }: { scope: string; window: UsageWindowInfo }) {
	const t = useT();
	const now = useNowTick(window.resetsAtMs !== undefined);
	if (window.resetsAtMs !== undefined && window.resetsAtMs <= now) return null;
	const limited = window.status === "exhausted" || (window.used ?? 0) >= 1;
	const limit = t("accounts.usage.limitReached", { window: windowLabel(window, t) });
	const title = window.resetsAtMs ? new Date(window.resetsAtMs).toLocaleString(uiLocale()) : undefined;
	if (!limited)
		return (
			<span title={title}>
				{scope && `${scope} · `}
				<WindowGauge window={window} t={t} /> {resetText(window.resetsAtMs, now, t)}
			</span>
		);
	return (
		<Badge data-account-usage-limit variant="warning" title={title}>
			{[scope, limit, resetText(window.resetsAtMs, now, t)].filter(Boolean).join(" · ")}
		</Badge>
	);
}

export function AccountUsageLimits({ accountId }: { accountId: string }) {
	const entries = useUsageOverviewStore(state => state.overview?.entries);
	const t = useT();
	const accounts = useAccountsStore(s => s.accounts);
	const active = useTabsStore(s => s.tabs.find(tab => tab.id === s.activeTabId && !tab.device));
	const rotate = useOrchestrationStore(s => s.config.rotateOnUsageLimit);
	const now = useNowTick(Boolean(entries?.some(e => e.accountId === accountId && e.cooldownUntilMs)));
	return entries
		?.filter(entry => entry.accountId === accountId)
		.map(entry => {
			const scope =
				entry.backend.kind === "omp" ? [entry.provider, entry.credential].filter(Boolean).join(" · ") : "";
			const next = accounts.find(a => a.id === entry.nextAccountId);
			const isActive = active?.accountId === accountId && (entry.backend.kind !== "omp" || entry.active);
			return (
				<span className="inline-flex flex-wrap items-center gap-2" key={entry.key}>
					{isActive && <Badge>{t("accounts.rotation.active")}</Badge>}
					{isActive && rotate && next && <span>{t("accounts.rotation.next", { label: next.label })}</span>}
					{entry.cooldownUntilMs && entry.cooldownUntilMs > now && (
						<Badge variant="warning">
							{t("accounts.rotation.cooldown", {
								time: new Date(entry.cooldownUntilMs).toLocaleString(uiLocale()),
							})}
						</Badge>
					)}
					{entryStateText(entry, t)}
					{entry.windows.map(window => (
						<LimitBadge key={window.id} scope={scope} window={window} />
					))}
				</span>
			);
		});
}
