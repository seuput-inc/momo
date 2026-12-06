/** The status bar shows each provider once, with its representative's figures and a warning for any enabled account needing attention. */
import { AlertTriangle, ChevronRight } from "lucide-react";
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
import { stripFigures, UsagePanel, UsageRefresh } from "./UsagePanel";
import { compactWindows, entryIdentity, percentText, resetCompact, windowLabel, windowPools } from "./usage-display";

import { useUsageProviderGroups } from "./use-usage-provider-groups";

/** Measured providers the strip names before "+N". */
export const STRIP_PROVIDERS = 3;

const SEGMENT = "h-5 gap-1.5 rounded-(--sc-radius-sm) px-1.5 text-sc-xs font-normal text-(--sc-text-muted)";

type Translate = ReturnType<typeof useT>;

/** An account with quota pools: each pool's windows, shortest first ("Gemini 1% 5h · 20% 주간"). */
function PoolFigures({ entry, t }: { entry: UsageEntry; t: Translate }) {
	const pools = windowPools(entry.windows.filter(window => window.used !== undefined));
	return pools.map((pool, index) => (
		<span className="inline-flex items-center gap-1" data-usage-chip-pool={pool.group ?? ""} key={pool.group ?? ""}>
			{index > 0 && <span className="text-(--sc-line)">|</span>}
			{pool.group && <span className="text-(--sc-text)">{pool.group}</span>}
			{[...pool.windows]
				.sort((a, b) => (a.durationMs ?? 0) - (b.durationMs ?? 0))
				.map((window, at) => (
					<span className="inline-flex items-center gap-1" key={window.id}>
						{at > 0 && <span>·</span>}
						<span className="text-(--sc-text)">{percentText(window.used)}</span>
						<span>{windowLabel({ ...window, group: undefined }, t)}</span>
					</span>
				))}
		</span>
	));
}

/** Compact: each pool's weekly share alone ("Gemini 20% · Claude/GPT 50%"); any other window keeps its name. */
function CompactPoolFigures({ entry, t }: { entry: UsageEntry; t: Translate }) {
	return compactWindows(entry).map((window, index) => (
		<span className="inline-flex items-center gap-1" data-usage-chip-pool={window.group ?? ""} key={window.id}>
			{index > 0 && <span>·</span>}
			{window.group && <span className="text-(--sc-text)">{window.group}</span>}
			<span className="text-(--sc-text)">{percentText(window.used)}</span>
			{window.kind !== "weekly" && <span>{windowLabel({ ...window, group: undefined }, t)}</span>}
		</span>
	));
}

export function UsageStrip({ sidebar = false }: { sidebar?: boolean }) {
	const t = useT();
	const anchor = useRef<HTMLButtonElement>(null);
	const [open, setOpen] = useState(false);
	useUsageOverviewFeed();
	const groups = useUsageProviderGroups();
	const hidden = useUsageOverviewStore(s => s.hidden);
	const compact = useUsageOverviewStore(s => s.mode) === "compact";
	const providers = useModelStore(s => s.providers);
	const now = useNowTick(!sidebar);
	const visible = groups.filter(group => !hidden.includes(group.representative.accountId));
	const measured = visible.filter(
		({ representative: entry }) => entry.peak !== undefined && !usageNeedsAttention(entry),
	);
	const shown = measured.slice(0, STRIP_PROVIDERS);
	const more = measured.slice(STRIP_PROVIDERS).filter(group => !group.warning).length;
	const attention = visible.filter(group => !shown.includes(group)).flatMap(group => group.warning ?? []);

	const close = () => {
		setOpen(false);
		useUsageOverviewStore.getState().openDetail(null);
	};
	return (
		<>
			<Button
				aria-expanded={open}
				aria-haspopup="dialog"
				aria-label={t("usageView.stripLabel")}
				className={cx(
					SEGMENT,
					"min-w-0",
					sidebar && "h-8! w-full justify-start! overflow-hidden whitespace-nowrap",
				)}
				data-status-usage={sidebar ? undefined : true}
				data-sidebar-usage-toggle={sidebar || undefined}
				data-usage-strip-mode={compact ? "compact" : "detailed"}
				onClick={() => (open ? close() : setOpen(true))}
				ref={anchor}
				size="sm"
				variant="ghost"
			>
				<span className="shrink-0">{t("usageView.label")}</span>
				{shown.map(({ representative: entry, warning }, index) => {
					const identity = entryIdentity(entry, providers);
					const { lead, model } = stripFigures(entry);
					const pooled = entry.windows.some(window => window.group);
					// Compact reads its own windows (the weekly one before a fuller 5h one); Detailed the core's leading one.
					const figures = compact ? compactWindows(entry) : [];
					const shownLead = compact ? figures[0] : lead;
					const barUsed = compact ? Math.max(0, ...figures.map(window => window.used ?? 0)) : (lead?.used ?? 0);
					const reset = resetCompact(compact ? shownLead?.resetsAtMs : entry.nextResetMs, now);
					return (
						<span
							className={cx(
								"inline-flex min-w-0 items-center gap-1.5 tabular-nums",
								!sidebar && index > 0 && "max-[720px]:hidden",
							)}
							data-usage-chip={entry.key}
							key={entry.key}
							title={identity.account}
						>
							{sidebar && index > 0 && <span aria-hidden>·</span>}
							<ProviderMark className="omp-usage-mark" provider={identity.mark} />
							{warning && (
								<span
									data-usage-attention={warning.state.state}
									title={
										entryIdentity(warning, providers).account +
										" · " +
										t(
											warning.state.state === "auth_expired"
												? "usageView.state.authExpired"
												: "usageView.state.refreshFailed",
										)
									}
								>
									<AlertTriangle aria-hidden className="size-(--sc-icon-sm) text-(--sc-warning)" />
								</span>
							)}
							{sidebar ? (
								<span>{percentText(shownLead?.used)}</span>
							) : (
								<>
									<ProgressBar
										ariaLabel={identity.name}
										className="w-8 shrink-0 max-[560px]:hidden"
										height={4}
										value={Math.min(1, barUsed)}
										valueText=""
									/>
									{pooled ? (
										// A narrow window keeps Compact's pools ("Gemini 20% · Claude/GPT 50%"): a lone share would not say whose.
										<span
											className={cx("inline-flex items-center gap-1.5", !compact && "max-[960px]:hidden")}
											data-usage-chip-pools
										>
											{compact ? (
												<CompactPoolFigures entry={entry} t={t} />
											) : (
												<PoolFigures entry={entry} t={t} />
											)}
										</span>
									) : (
										<>
											<span className="text-(--sc-text)">{percentText(shownLead?.used)}</span>
											{reset && <span className="max-[960px]:hidden">{reset}</span>}
										</>
									)}
									{pooled && !compact && (
										<span className="text-(--sc-text) min-[961px]:hidden">{percentText(lead?.used)}</span>
									)}
									{!pooled && !compact && model && (
										<span className="max-[960px]:hidden" data-usage-chip-model>
											· {percentText(model.used)} {windowLabel(model, t)}
										</span>
									)}
								</>
							)}
						</span>
					);
				})}
				{more > 0 && <span className={sidebar ? undefined : "max-[720px]:hidden"}>+{more}</span>}
				{attention.map(entry => {
					const identity = entryIdentity(entry, providers);
					return (
						<span
							className="inline-flex shrink-0 items-center gap-0.5 text-(--sc-warning)"
							data-usage-attention={entry.state.state}
							key={entry.key}
							title={`${identity.account}: ${t(entry.state.state === "auth_expired" ? "usageView.state.authExpired" : "usageView.state.refreshFailed")}`}
						>
							<AlertTriangle aria-hidden className="size-(--sc-icon-sm)" />
							<ProviderMark className="omp-usage-mark" provider={identity.mark} />
						</span>
					);
				})}
				{sidebar && <ChevronRight aria-hidden className="ml-auto shrink-0 size-(--sc-icon-sm)" />}
			</Button>
			{!sidebar && <UsageRefresh />}
			<Popover
				anchorRef={anchor}
				ariaLabel={t("usageView.title")}
				className="omp-status-usage-popover bg-(--sc-surface-popover) p-2 backdrop-blur-none"
				onClose={close}
				open={open}
				placement="top-start"
			>
				<UsagePanel onNavigate={close} />
			</Popover>
		</>
	);
}
