/**
 * The status bar's usage item: "사용" / "Usage", then per measured account its mark, a short bar, the leading
 * window's share and reset ("51% 5d 22h"), and the tightest model cap beside it ("· 14% Fable"); a warning with the
 * mark for each account whose sign-in expired or whose last read failed. A click toggles the usage popover
 * (`UsagePanel`). A narrow window drops the countdowns first, then every account but the first. No registered
 * account shows the label alone; its popover prompts to add one.
 */
import { AlertTriangle } from "lucide-react";
import { useRef, useState } from "react";
import { type UsageEntry, usageNeedsAttention } from "../../../shared/usage-overview";
import { useUsageOverviewFeed } from "../../hooks/use-usage-overview";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { useModelStore } from "../../stores/model";
import { useUsageOverviewStore } from "../../stores/usage-overview";
import { Button, Popover, ProgressBar } from "../common";
import { ProviderMark } from "../settings/providers/ProviderMark";
import { stripFigures, UsagePanel } from "./UsagePanel";
import { entryIdentity, percentText, resetCompact, windowLabel } from "./usage-display";

/** Measured accounts the strip names before "+N". */
export const STRIP_ACCOUNTS = 3;

const SEGMENT = "h-5 gap-1.5 rounded-(--sc-radius-sm) px-1.5 text-sc-xs font-normal text-(--sc-text-muted)";

/** What the strip draws of an overview: the measured accounts it names, the rest's count, and the ones in trouble. */
export function stripParts(entries: readonly UsageEntry[]) {
	const measured = entries.filter(entry => entry.peak !== undefined && !usageNeedsAttention(entry));
	return {
		shown: measured.slice(0, STRIP_ACCOUNTS),
		more: Math.max(0, measured.length - STRIP_ACCOUNTS),
		attention: entries.filter(usageNeedsAttention),
	};
}

export function UsageStrip() {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	useUsageOverviewFeed();
	const overview = useUsageOverviewStore(s => s.overview);
	const providers = useModelStore(s => s.providers);
	const now = useNowTick(true);
	const { shown, more, attention } = stripParts(overview?.entries ?? []);
	return (
		<>
			<Button
				aria-expanded={open}
				aria-haspopup="dialog"
				aria-label={t("usageView.stripLabel")}
				className={cx(SEGMENT, "min-w-0")}
				data-status-usage
				onClick={() => setOpen(!open)}
				ref={anchor}
				size="sm"
				variant="ghost"
			>
				<span className="shrink-0">{t("usageView.label")}</span>
				{shown.map((entry, index) => {
					const identity = entryIdentity(entry, providers);
					const { lead, model } = stripFigures(entry);
					const reset = resetCompact(entry.nextResetMs, now);
					return (
						<span
							className={cx(
								"inline-flex min-w-0 items-center gap-1.5 tabular-nums",
								index > 0 && "max-[720px]:hidden",
							)}
							data-usage-chip={entry.key}
							key={entry.key}
							title={identity.account}
						>
							<ProviderMark className="omp-usage-mark" provider={identity.mark} />
							<ProgressBar
								ariaLabel={identity.name}
								className="w-8 shrink-0 max-[560px]:hidden"
								height={4}
								value={Math.min(1, lead?.used ?? 0)}
								valueText=""
							/>
							<span className="text-(--sc-text)">{percentText(lead?.used)}</span>
							{reset && <span className="max-[960px]:hidden">{reset}</span>}
							{model && (
								<span className="max-[960px]:hidden" data-usage-chip-model>
									· {percentText(model.used)} {windowLabel(model, t)}
								</span>
							)}
						</span>
					);
				})}
				{more > 0 && <span className="max-[720px]:hidden">+{more}</span>}
				{attention.map(entry => {
					const identity = entryIdentity(entry, providers);
					return (
						<span
							className="inline-flex shrink-0 items-center gap-0.5 text-(--sc-warning)"
							data-usage-attention={entry.state.state}
							key={entry.key}
							title={`${identity.account}: ${t(entry.state.state === "auth_expired" ? "usageView.state.authExpired" : "usageView.state.refreshFailed")}`}
						>
							<AlertTriangle aria-hidden className="size-3" />
							<ProviderMark className="omp-usage-mark" provider={identity.mark} />
						</span>
					);
				})}
			</Button>
			<Popover
				anchorRef={anchor}
				ariaLabel={t("usageView.title")}
				className="omp-status-usage-popover bg-(--sc-elevated) p-2 backdrop-blur-none"
				onClose={() => setOpen(false)}
				open={open}
				placement="top-start"
			>
				<UsagePanel onNavigate={() => setOpen(false)} />
			</Popover>
		</>
	);
}
