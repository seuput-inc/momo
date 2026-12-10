/** Every account of the selected provider, beside the summary or in its place on narrow screens. */
import { ChevronLeft, Power } from "lucide-react";
import { isSuppressedTransientFailure, type UsageEntry } from "../../../shared/usage-overview";
import { cx, formatSpan } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useUiStore } from "../../stores/ui";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { IconButton, ListRow, ProgressBar } from "../common";
import { CreditsFigure } from "../settings/providers/AccountQuota";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { entryStateText } from "./UsagePanel";
import { UsageRefresh } from "./UsageRefresh";
import { type EntryIdentity, failureText, percentText, resetText, windowLabel } from "./usage-display";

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
			<div className="flex items-start gap-2 px-2 pt-1 pb-2">
				<IconButton
					className="omp-usage-detail-back"
					data-usage-detail-back
					icon={<ChevronLeft className="size-(--sc-icon-sm)" />}
					label={t("usageView.detail.back")}
					onClick={onClose}
					size="sm"
				/>
				<ProviderMark className="mt-0.5" provider={identity.mark} />
				<div className="flex min-w-0 flex-1 flex-col">
					<h3 className="flex min-w-0 items-baseline gap-1 text-sc-md font-semibold text-(--sc-text)">
						<span className="truncate" title={identity.account}>
							{identity.name}
						</span>
					</h3>
				</div>
				<UsageRefresh />
			</div>
			{entries.map(entry => (
				<AccountDetail
					key={entry.key}
					entry={entry}
					providerName={identity.name}
					off={hidden.includes(entry.accountId)}
					now={now}
					onHistory={() =>
						go(() => {
							useUsageOverviewStore.getState().focus(entry.key);
							ui().openInsights("usage");
						})
					}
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
	onHistory,
}: {
	entry: UsageEntry;
	providerName: string;
	off: boolean;
	now: number;
	onHistory: () => void;
}) {
	const t = useT();
	const measured = entry.windows.filter(window => window.used !== undefined);
	const read = entry.fetchedAtMs;
	const updated =
		read === undefined
			? t("usageView.detail.notRead")
			: now - read < 60_000
				? t("usageView.detail.justNow")
				: t("usageView.accounts.updated", { time: formatSpan(now - read) });
	const state = entryStateText(entry, t, off);
	const failure =
		entry.state.state === "refresh_failed" && !isSuppressedTransientFailure(entry) && entry.state.message
			? failureText(entry.state.message, providerName, t)
			: null;
	return (
		<section className="border-t border-(--sc-line)" data-usage-account={entry.key}>
			<div className="px-2 pt-2">
				<h4 className="wrap-anywhere text-sc-sm font-medium">
					{entry.accountLabel}
					{entry.credential && ` · ${entry.credential}`}
					{entry.active && (
						<span className="text-(--sc-success)" data-usage-in-use>
							{" "}
							· {t("usage.inUse")}
						</span>
					)}
					{entry.plan && (
						<span
							className="shrink-0 font-normal text-sc-sm text-(--sc-text-muted)"
							data-usage-plan={entry.plan.tier}
						>
							· {entry.plan.label}
						</span>
					)}
				</h4>
				<span className="truncate text-sc-xs text-(--sc-text-muted)" data-usage-detail-updated>
					{updated}
					{entry.source && ` · ${t(`usageView.source.${entry.source}`)}`}
				</span>
				{entry.credits && <CreditsFigure compact="column" credits={entry.credits} />}
			</div>
			<div className="flex flex-col gap-3 border-t border-(--sc-line) px-2 py-3" data-usage-detail-windows>
				{state && (
					<p
						className={cx(
							"text-sc-sm",
							entry.state.state === "ok" || off ? "text-(--sc-text-muted)" : "text-(--sc-warning)",
						)}
						data-usage-detail-state={off ? "off" : entry.state.state}
						title={failure ?? undefined}
					>
						{state}
						{failure && <span className="block text-sc-xs text-(--sc-text-muted)">{failure}</span>}
					</p>
				)}
				{off ? (
					<p className="text-sc-xs text-(--sc-text-muted)">{t("usageView.detail.offNote")}</p>
				) : measured.length === 0 ? (
					!state && <p className="text-sc-xs text-(--sc-text-muted)">{t("usageView.detail.empty")}</p>
				) : (
					measured.map(window => {
						const label = windowLabel(window, t, " · ");
						const reset = resetText(window.resetsAtMs, now, t);
						return (
							<div
								className="flex min-w-0 flex-col gap-1.5"
								data-usage-detail-window={window.id}
								key={window.id}
							>
								<div className="flex min-w-0 items-baseline gap-1 text-sc-sm">
									<span className="shrink-0 font-semibold text-(--sc-text)">{label}</span>
									{reset && <span className="min-w-0 truncate text-(--sc-text-muted)">· {reset}</span>}
									<span className="ml-auto shrink-0 pl-2 font-semibold text-(--sc-text) tabular-nums">
										{percentText(window.used)}
									</span>
								</div>
								<ProgressBar ariaLabel={label} height={6} value={Math.min(1, window.used ?? 0)} valueText="" />
							</div>
						);
					})
				)}
			</div>
			<div className="mt-auto flex flex-col border-t border-(--sc-line) pt-1">
				<ListRow
					leading={<Power aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-muted)" />}
					onClick={() => useUsageOverviewStore.getState().setHidden(entry.accountId, !off)}
					rowProps={{ "data-usage-toggle": off ? "on" : "off" }}
					title={t(off ? "usageView.detail.turnOn" : "usageView.detail.turnOff")}
				/>
				<ListRow
					onClick={onHistory}
					rowProps={{ "data-usage-detail-history": true }}
					title={t("usageView.detail.history")}
				/>
			</div>
		</section>
	);
}
