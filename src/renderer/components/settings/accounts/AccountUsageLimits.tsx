import { accountDisplayIdentity, type RegisteredAccount } from "../../../../shared/accounts";
import type { UsageEntry, UsageWindowInfo } from "../../../../shared/usage-overview";
import { uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useNowTick } from "../../../lib/now-tick";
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

export interface AccountUsageScope {
	entries?: UsageEntry[];
	accounts: RegisteredAccount[];
	device?: string;
	rotate: boolean;
}
export function AccountUsageLimits({
	accountId,
	scope: { entries, accounts, device, rotate },
}: {
	accountId: string;
	scope: AccountUsageScope;
}) {
	const t = useT();
	const active = useTabsStore(s => s.tabs.find(tab => tab.id === s.activeTabId && tab.device === device));
	const now = useNowTick(Boolean(entries?.some(e => e.accountId === accountId && e.cooldownUntilMs)));
	// Usage turned off for this account (the popover's detail panel): it is not read, so no figures are drawn.
	const off = useUsageOverviewStore(s => s.hidden.includes(accountId));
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
					{isActive && rotate && next && (
						<span>{t("accounts.rotation.next", { label: accountDisplayIdentity(next, accounts, t) })}</span>
					)}
					{entry.cooldownUntilMs && entry.cooldownUntilMs > now && (
						<Badge variant="warning">
							{t("accounts.rotation.cooldown", {
								time: new Date(entry.cooldownUntilMs).toLocaleString(uiLocale()),
							})}
						</Badge>
					)}
					{entryStateText(entry, t, off)}
					{!off && entry.windows.map(window => <LimitBadge key={window.id} scope={scope} window={window} />)}
				</span>
			);
		});
}
