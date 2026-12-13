/**
 * An account row's usage in Settings › Accounts: the chips beside its name (`AccountUsageNotes`) and its windows as
 * one aligned grid under it (`AccountUsageWindows`): name, slim bar, share and reset countdown per window, two
 * windows a line where the row has room. Only figures: a row nothing has measured draws nothing.
 */
import { accountDisplayIdentity, type RegisteredAccount } from "../../../../shared/accounts";
import type { UsageEntry, UsageWindowInfo } from "../../../../shared/usage-overview";
import { cx, uiLocale } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useNowTick } from "../../../lib/now-tick";
import { useTabsStore } from "../../../stores/tabs";
import { useUsageOverviewStore } from "../../../stores/usage-overview";
import { Badge, ProgressBar } from "../../common";
import { entryStateText } from "../../usage/UsagePanel";
import { percentText, resetCompact, resetText, windowLabel, windowPools } from "../../usage/usage-display";
import { accountRouteLabel } from "../providers/provider-marks";

type Translate = ReturnType<typeof useT>;

export interface AccountUsageScope {
	entries?: UsageEntry[];
	accounts: RegisteredAccount[];
	device?: string;
	rotate: boolean;
}

interface AccountUsageProps {
	accountId: string;
	scope: AccountUsageScope;
}

/** The account's entries (one for a CLI or API account, one per sign-in for OMP), a clock while one counts down. */
function useAccountUsage({ accountId, scope: { entries, device } }: AccountUsageProps) {
	const active = useTabsStore(s => s.tabs.find(tab => tab.id === s.activeTabId && tab.device === device));
	// Usage turned off for this account (the popover's detail panel): it is not read, so no figures are drawn.
	const off = useUsageOverviewStore(s => s.hidden.includes(accountId));
	const own = entries?.filter(entry => entry.accountId === accountId) ?? [];
	const now = useNowTick(own.some(entry => entry.cooldownUntilMs || entry.windows.some(w => w.resetsAtMs)));
	return { own, off, now, activeHere: active?.accountId === accountId };
}

/** An OMP entry is one sign-in among several: its chips sit on its own line, under the provider it belongs to. */
const isSignIn = (entry: UsageEntry) => entry.backend.kind === "omp";

/**
 * The words worth a place on the row: usage turned off, a failed read, an expired sign-in of an OMP profile. A CLI
 * account's expired sign-in is its status badge already, and "nothing measured" is said by the missing bars.
 */
function stateWord(entry: UsageEntry, t: Translate, off: boolean): string | null {
	if (off) return entryStateText(entry, t, true);
	const state = entry.state.state;
	if (state === "refresh_failed" || (state === "auth_expired" && isSignIn(entry))) return entryStateText(entry, t);
	return null;
}

function EntryNotes({
	entry,
	activeHere,
	off,
	now,
	t,
	scope: { accounts, rotate },
}: {
	entry: UsageEntry;
	activeHere: boolean;
	off: boolean;
	now: number;
	t: Translate;
	scope: AccountUsageScope;
}) {
	const isActive = activeHere && (!isSignIn(entry) || entry.active === true);
	const next = accounts.find(a => a.id === entry.nextAccountId);
	const state = stateWord(entry, t, off);
	return (
		<>
			{isActive && <Badge>{t("accounts.rotation.active")}</Badge>}
			{entry.cooldownUntilMs !== undefined && entry.cooldownUntilMs > now && (
				<Badge variant="warning">
					{t("accounts.rotation.cooldown", { time: new Date(entry.cooldownUntilMs).toLocaleString(uiLocale()) })}
				</Badge>
			)}
			{state && (
				<span
					className={cx("shrink-0 text-sc-xs", off ? "text-(--sc-text-muted)" : "text-(--sc-warning)")}
					data-account-usage-state={off ? "off" : entry.state.state}
				>
					{state}
				</span>
			)}
			{isActive && rotate && next && (
				<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">
					{t("accounts.rotation.next", { label: accountDisplayIdentity(next, accounts, t) })}
				</span>
			)}
		</>
	);
}

/** Beside the account's name: in use here, limited until, usage off, a failed read, the account rotation takes next. */
export function AccountUsageNotes(props: AccountUsageProps) {
	const t = useT();
	const { own, off, now, activeHere } = useAccountUsage(props);
	return own
		.filter(entry => !isSignIn(entry) || (!entry.credential && own.length === 1))
		.map(entry => (
			<EntryNotes
				activeHere={activeHere}
				entry={entry}
				key={entry.key}
				now={now}
				off={off}
				scope={props.scope}
				t={t}
			/>
		));
}

/** The windows still counting: one whose reset has passed holds a figure of the period before. */
function liveWindows(entry: UsageEntry, now: number): UsageWindowInfo[] {
	return windowPools(entry.windows)
		.flatMap(pool => pool.windows)
		.filter(window => window.resetsAtMs === undefined || window.resetsAtMs > now);
}

/** One window, as four cells of the row's grid: name, bar, share, reset countdown. */
function WindowCells({ window, now, t }: { window: UsageWindowInfo; now: number; t: Translate }) {
	const label = windowLabel(window, t);
	const limited = window.status === "exhausted" || (window.used ?? 0) >= 1;
	const used = limited ? Math.max(1, window.used ?? 0) : window.used;
	const reset = resetText(window.resetsAtMs, now, t);
	const resetsAt = window.resetsAtMs ? new Date(window.resetsAtMs).toLocaleString(uiLocale()) : undefined;
	return (
		<div
			className="contents"
			data-account-usage-limit={limited ? "" : undefined}
			data-account-usage-window={window.id}
			title={[reset, resetsAt].filter(Boolean).join(" · ") || undefined}
		>
			<span className="max-w-28 truncate text-(--sc-text-muted)">
				{label}
				{limited && <span className="sr-only"> · {t("accounts.usage.limitReached", { window: label })}</span>}
			</span>
			<ProgressBar ariaLabel={label} height={4} value={Math.min(1, used ?? 0)} valueText="" />
			<span
				className={cx("text-right font-medium tabular-nums", limited ? "text-(--sc-danger)" : "text-(--sc-text)")}
			>
				{percentText(used)}
			</span>
			<span className="text-(--sc-text-muted) tabular-nums">
				{resetCompact(window.resetsAtMs, now)}
				{reset && <span className="sr-only"> {reset}</span>}
			</span>
		</div>
	);
}

/**
 * Under the account's name: its windows in one grid, so names, bars, shares and countdowns each share a column; a
 * second set of columns beside the first where the row is wide enough (a desktop window), one window a line on a
 * phone. An OMP profile's sign-ins each lead their windows with the provider and address they belong to.
 */
export function AccountUsageWindows(props: AccountUsageProps) {
	const t = useT();
	const { own, off, now, activeHere } = useAccountUsage(props);
	const rows = own.flatMap(entry => {
		const windows = off ? [] : liveWindows(entry, now);
		const signIn = isSignIn(entry) && (own.length > 1 || Boolean(entry.credential));
		// A sign-in with nothing to say (no window, no chip) is left out; the providers list below names them all.
		const noted = signIn && (windows.length > 0 || stateWord(entry, t, off) !== null || entry.cooldownUntilMs);
		return windows.length > 0 || noted ? [{ entry, windows, signIn }] : [];
	});
	if (rows.length === 0) return null;
	return (
		<div className="@container" data-account-usage>
			<div className="grid grid-cols-[auto_minmax(2.5rem,1fr)_auto_auto] items-center gap-x-2 gap-y-1 text-sc-xs @md:grid-cols-[auto_minmax(2.5rem,1fr)_auto_auto_auto_minmax(2.5rem,1fr)_auto_auto]">
				{rows.map(({ entry, windows, signIn }) => (
					<div className="contents" data-account-usage-entry={entry.key} key={entry.key}>
						{signIn && (
							<div className="col-span-full flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 not-first:mt-1">
								<span className="truncate font-medium text-(--sc-text-secondary)">
									{[own.length > 1 && accountRouteLabel(entry.backend, entry.provider), entry.credential]
										.filter(Boolean)
										.join(" · ")}
								</span>
								<EntryNotes
									activeHere={activeHere}
									entry={entry}
									now={now}
									off={off}
									scope={props.scope}
									t={t}
								/>
							</div>
						)}
						<div className="contents @md:*:even:*:first:pl-4">
							{windows.map(window => (
								<WindowCells key={window.id} now={now} t={t} window={window} />
							))}
						</div>
					</div>
				))}
			</div>
		</div>
	);
}
