/**
 * The usage popover's detail panel for one account (its own chunk, loaded when a row opens it): the provider's mark,
 * name and plan, when it was read and from where, then every window as a full-width bar under "<pool> · <window> ·
 * <reset>" with its share ("Gemini · 주간 · 5일 2시간 후 초기화 … 20%"), and below them turning this account's usage
 * off or on, Insights › Usage on it and Settings › Accounts. It stands beside the list in a wide popover and in its
 * place on a narrow one or the phone's sidebar block (`.omp-usage-split`, sidebar.css).
 */
import { ChevronLeft, Power } from "lucide-react";
import type { UsageEntry } from "../../../shared/usage-overview";
import { cx, formatSpan } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useUiStore } from "../../stores/ui";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { IconButton, ListRow, ProgressBar } from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { entryStateText, UsageRefresh } from "./UsagePanel";
import { type EntryIdentity, failureText, percentText, resetText, windowLabel } from "./usage-display";

export default function UsageProviderDetail({
	entry,
	identity,
	off,
	onClose,
	onNavigate,
}: {
	entry: UsageEntry;
	identity: EntryIdentity;
	off: boolean;
	onClose: () => void;
	onNavigate?: () => void;
}) {
	const t = useT();
	const now = useNowTick(true);
	const ui = useUiStore.getState;
	const go = (open: () => void) => {
		onClose();
		onNavigate?.();
		open();
	};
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
		entry.state.state === "refresh_failed" && entry.state.message
			? failureText(entry.state.message, identity.name, t)
			: null;
	return (
		<section
			aria-label={t("usageView.detail.open", { name: identity.name })}
			className="omp-usage-detail flex min-w-0 flex-col"
			data-usage-detail-panel={entry.key}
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
						{entry.plan && (
							<span
								className="shrink-0 font-normal text-sc-sm text-(--sc-text-muted)"
								data-usage-plan={entry.plan.tier}
							>
								· {entry.plan.label}
							</span>
						)}
					</h3>
					<span className="truncate text-sc-xs text-(--sc-text-muted)" data-usage-detail-updated>
						{updated}
						{entry.source && ` · ${t(`usageView.source.${entry.source}`)}`}
					</span>
				</div>
				<UsageRefresh />
			</div>
			<div className="flex flex-col gap-3 border-t border-(--sc-divider) px-2 py-3" data-usage-detail-windows>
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
			<div className="mt-auto flex flex-col border-t border-(--sc-divider) pt-1">
				<ListRow
					leading={<Power aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-muted)" />}
					onClick={() => useUsageOverviewStore.getState().setHidden(entry.accountId, !off)}
					rowProps={{ "data-usage-toggle": off ? "on" : "off" }}
					title={t(off ? "usageView.detail.turnOn" : "usageView.detail.turnOff")}
				/>
				<ListRow
					onClick={() =>
						go(() => {
							useUsageOverviewStore.getState().focus(entry.key);
							ui().openInsights("usage");
						})
					}
					rowProps={{ "data-usage-detail-history": true }}
					title={t("usageView.detail.history")}
				/>
				<ListRow
					onClick={() => go(() => ui().openAccounts())}
					rowProps={{ "data-usage-detail-manage": true }}
					title={t("usageView.manage")}
				/>
			</div>
		</section>
	);
}
