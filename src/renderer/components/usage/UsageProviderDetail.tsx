/** Every account of the selected provider, beside the summary or in its place on narrow screens. */
import { ChevronLeft, Power, PowerOff } from "lucide-react";
import { useMemo } from "react";
import { isSuppressedTransientFailure, type UsageEntry } from "../../../shared/usage-overview";
import { cx, formatSpan } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useUiStore } from "../../stores/ui";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { Badge, IconButton, ListRow, Tooltip } from "../common";
import { CreditsFigure } from "../settings/providers/AccountQuota";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { CompactWindow, entryStateText, OmpUsageBadge } from "./UsagePanel";
import { UsageRefresh } from "./UsageRefresh";
import { compareUsageAccounts, type EntryIdentity, failureText, usageAccount, windowPools } from "./usage-display";

export default function UsageProviderDetail({
	entries,
	identity,
	onClose,
	onNavigate,
}: {
	entries: UsageEntry[];
	identity: EntryIdentity;
	onClose: () => void;
	onNavigate?: () => void;
}) {
	const t = useT();
	const now = useNowTick(true);
	const accounts = useMemo(() => [...entries].sort(compareUsageAccounts), [entries]);
	const hidden = useUsageOverviewStore(s => s.hidden);
	const ui = useUiStore.getState;
	const go = (open: () => void) => {
		onClose();
		onNavigate?.();
		open();
	};
	return (
		<section
			aria-label={t("usageView.detail.open", { name: identity.name })}
			className="omp-usage-detail flex min-w-0 flex-col"
			data-usage-detail-panel
		>
			<div className="flex items-center gap-2 px-2 pt-1 pb-2">
				<IconButton
					className="omp-usage-detail-back"
					data-usage-detail-back
					icon={<ChevronLeft className="size-(--sc-icon-sm)" />}
					label={t("usageView.detail.back")}
					onClick={onClose}
					size="sm"
				/>
				<ProviderMark provider={identity.mark} />
				<div className="flex min-w-0 flex-1 flex-col">
					<h3 className="flex min-w-0 items-baseline gap-1 text-sc-md font-semibold text-(--sc-text)">
						<span className="truncate" title={identity.account}>
							{identity.name}
						</span>
						{entries[0] && <OmpUsageBadge entry={entries[0]} />}
					</h3>
				</div>
				<UsageRefresh />
			</div>
			{accounts.map(entry => (
				<AccountDetail
					key={entry.key}
					entry={entry}
					providerName={identity.name}
					off={hidden.includes(entry.accountId)}
					now={now}
				/>
			))}
			<ListRow
				onClick={() => go(() => ui().openAccounts())}
				rowProps={{ "data-usage-detail-manage": true }}
				title={t("usageView.manage")}
			/>
		</section>
	);
}

function AccountDetail({
	entry,
	providerName,
	off,
	now,
}: {
	entry: UsageEntry;
	providerName: string;
	off: boolean;
	now: number;
}) {
	const t = useT();
	const measured = entry.windows.filter(window => window.used !== undefined);
	// A pool gets its own column, so long names like Claude/GPT are written once above the short gauges.
	const pools = windowPools(measured);
	const columns = pools.length === 1 && !pools[0]?.group ? measured.length : pools.length;
	const read = entry.fetchedAtMs;
	const updated =
		read === undefined
			? t("usageView.detail.notRead")
			: now - read < 60_000
				? t("usageView.detail.justNow")
				: t("usageView.accounts.updated", { time: formatSpan(now - read) });
	const metadata = entry.source ? `${updated} · ${t(`usageView.source.${entry.source}`)}` : updated;
	const state = entryStateText(entry, t, off);
	const failure =
		entry.state.state === "refresh_failed" && !isSuppressedTransientFailure(entry) && entry.state.message
			? failureText(entry.state.message, providerName, t)
			: null;
	return (
		<section
			className="@container border-t border-(--sc-line) px-2 pt-1 pb-2 text-sc-xs"
			data-usage-account={entry.key}
		>
			<div className="flex min-w-0 items-center gap-2">
				<div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-0.5">
					<Tooltip content={metadata} describe={false}>
						<h4 aria-description={metadata} className="min-w-0 wrap-anywhere text-sc-sm font-medium" tabIndex={0}>
							{usageAccount(entry)}
						</h4>
					</Tooltip>
					{entry.plan && (
						<Badge size="xs" data-usage-plan={entry.plan.tier}>
							{entry.plan.label}
						</Badge>
					)}
					{entry.active && (
						<span className="text-(--sc-success)" data-usage-in-use>
							{t("usage.inUse")}
						</span>
					)}
					{entry.credits && <CreditsFigure compact="column" credits={entry.credits} />}
				</div>
				<IconButton
					className="shrink-0 text-(--sc-text-muted)"
					data-usage-toggle={off ? "on" : "off"}
					icon={
						off ? (
							<PowerOff aria-hidden className="size-(--sc-icon-sm)" />
						) : (
							<Power aria-hidden className="size-(--sc-icon-sm)" />
						)
					}
					label={t(off ? "usageView.detail.turnOn" : "usageView.detail.turnOff")}
					onClick={() => useUsageOverviewStore.getState().setHidden(entry.accountId, !off)}
					size="sm"
				/>
			</div>
			{state && (
				<p
					className={cx("wrap-anywhere", off ? "text-(--sc-text-muted)" : "text-(--sc-warning)")}
					data-usage-detail-state={off ? "off" : entry.state.state}
				>
					{state}
					{failure && ` · ${failure}`}
				</p>
			)}
			{off ? (
				<p className="text-(--sc-text-muted)">{t("usageView.detail.offNote")}</p>
			) : measured.length === 0 ? (
				!state && <p className="text-(--sc-text-muted)">{t("usageView.detail.empty")}</p>
			) : (
				<div
					className={cx("grid gap-x-4 gap-y-1 tabular-nums", columns > 1 && "@min-[31em]:grid-cols-2")}
					data-usage-detail-windows
				>
					{pools.map(({ group, windows }) => (
						<div key={group ?? ""} className={group ? "grid min-w-0 content-start gap-y-1" : "contents"}>
							{group && <span className="wrap-anywhere font-medium text-(--sc-text-secondary)">{group}</span>}
							{windows.map(window => (
								<CompactWindow detail key={window.id} now={now} t={t} window={window} />
							))}
						</div>
					))}
				</div>
			)}
		</section>
	);
}
