/**
 * How a usage entry reads on screen: whose it is (provider mark and name, the account that tells two of the same
 * provider apart), what each window is called in the UI language, and its reset countdown. Shared by the status bar
 * strip, the popover and Insights › Usage.
 */
import { ipcBackendDisplayName, ipcBackendProviderMarkId } from "../../../shared/account-channels";
import { accountListProvider } from "../../../shared/account-provider";
import type { ProviderInfo } from "../../../shared/rpc-types";
import {
	primaryWindow,
	refreshFailureCode,
	type UsageEntry,
	type UsageWindowInfo,
} from "../../../shared/usage-overview";
import { formatSpan, formatSpanCompact } from "../../lib/format";
import { compareAccountIds, compareAccounts } from "../settings/accounts/account-order";
import { shortProviderName } from "../settings/providers/provider-groups";
import {
	accountProviderName,
	accountRouteLabel,
	compareProviderNames,
	stockModelCompany,
} from "../settings/providers/provider-marks";

type Translate = (key: string, params?: Record<string, string | number>) => string;

/** The provider CLIs' own names (the mark beside them says whose they are). */
const CLI_NAMES: Readonly<Record<string, string>> = {
	claude_code: "Claude Code",
	codex: "Codex",
	antigravity: "Antigravity",
	generic_pty: "Terminal",
};

export interface EntryIdentity {
	/** What `ProviderMark` draws (Momo's provider mark set; a monogram for one it has no mark for). */
	mark: { id: string; name: string };
	/** The provider's short name ("Claude", "Codex", "OpenCode Go"). */
	name: string;
	/** The account the entry belongs to, in full: the tooltip and accessible name. */
	account: string;
}

/** A profile without a provider has no service to show. Older hosts and cached
 * overviews can still send a profile-wide failure alongside the service rows. */
export function hasUsageProvider(entry: UsageEntry): boolean {
	return entry.backend.kind !== "omp" || (!!entry.provider && entry.provider !== "omp");
}

/** Prefer stock's sign-in. A cached storage label is not an account name, but
 * keep its distinguishing suffix when several profiles lack an address. */
export function usageAccount(entry: UsageEntry): string {
	if (entry.backend.kind !== "omp") return entry.accountLabel;
	if (entry.credential) return entry.credential;
	return entry.accountLabel.replace(/^(?:Isolated OMP profile|Existing host OMP|OMP(?: profile)?)(?= · #|$)/, () =>
		accountRouteLabel(entry.backend, entry.provider),
	);
}

export function usageCompany(entry: UsageEntry): string {
	return accountProviderName(accountListProvider(entry.backend, entry.provider));
}

/** Group by company for A–Z while keeping each service’s own quota and mark. */
export function compareUsageProviders(a: UsageEntry, b: UsageEntry) {
	return (
		compareProviderNames(usageCompany(a), usageCompany(b)) ||
		compareProviderNames(accountRouteLabel(a.backend, a.provider), accountRouteLabel(b.backend, b.provider))
	);
}

/** Individual sign-ins of one profile can share an account ID. */
export function compareUsageAccounts(a: UsageEntry, b: UsageEntry) {
	return (
		compareAccounts({ name: usageAccount(a), id: a.accountId }, { name: usageAccount(b), id: b.accountId }) ||
		compareAccountIds(a.key, b.key)
	);
}

/** Whose figures an entry holds. */
export function entryIdentity(entry: UsageEntry, providers: readonly ProviderInfo[]): EntryIdentity {
	const account = usageAccount(entry);
	if (entry.backend.kind === "omp") {
		const info = providers.find(provider => provider.id === entry.provider);
		const name =
			stockModelCompany(entry.provider) === "google"
				? accountRouteLabel(entry.backend, entry.provider)
				: shortProviderName(info ?? { id: entry.provider, name: accountRouteLabel(entry.backend, entry.provider) });
		return { mark: { id: entry.provider, name }, name, account };
	}
	const markId = ipcBackendProviderMarkId(entry.backend) ?? entry.provider;
	const name =
		entry.backend.kind === "provider_cli"
			? (CLI_NAMES[entry.backend.provider] ?? ipcBackendDisplayName(entry.backend))
			: ipcBackendDisplayName(entry.backend);
	return { mark: { id: markId, name }, name, account };
}

/**
 * The words that tell entries of the same provider apart (1:N accounts): the OMP sign-in's address (its local part, or
 * the whole address when another sign-in of that provider shares the local part), else the account's label; nothing
 * for a provider shown once.
 */
export function entryDistinction(entry: UsageEntry, name: string, counts: Map<string, number>): string | null {
	if ((counts.get(name) ?? 0) < 2) return null;
	if (entry.credential) {
		const local = shortCredential(entry.credential);
		return (counts.get(localKey(name, local)) ?? 0) > 1 ? entry.credential : local;
	}
	const label = usageAccount(entry);
	if (label?.startsWith(`${name} (`) && label.endsWith(")")) return label.slice(name.length + 2, -1);
	return label !== name ? label : null;
}

function localKey(name: string, local: string): string {
	return `${name}\n${local}`;
}

/** How many entries go by each name, and by each name and sign-in local part (what `entryDistinction` reads). */
export function nameCounts(entries: readonly { name: string; credential?: string | undefined }[]): Map<string, number> {
	const counts = new Map<string, number>();
	const add = (key: string) => counts.set(key, (counts.get(key) ?? 0) + 1);
	for (const { name, credential } of entries) {
		add(name);
		if (credential) add(localKey(name, shortCredential(credential)));
	}
	return counts;
}

/** An address's local part ("avery.2952@example.com" → "avery.2952"); anything else as it is. */
export function shortCredential(credential: string): string {
	const at = credential.indexOf("@");
	return at > 0 ? credential.slice(0, at) : credential;
}

/**
 * A window's short name: "5h", "주간" / "Weekly", the model ("Fable"); a pool's window leads with its pool
 * ("Gemini 주간", or "Gemini · 주간" with `separator`).
 */
/** The core's failure codes (`crates/agent/src/usage/active`, `binary_missing`) and the message each is worded by. */
const FAILURE_KEY: Record<string, string> = {
	unreachable: "usageView.failure.unreachable",
	unreadable: "usageView.failure.unreadable",
	http: "usageView.failure.http",
	rate_limited: "usageView.failure.rateLimited",
	renews_on_run: "usageView.failure.renewsOnRun",
	signin_scope: "usageView.failure.signinScope",
	signed_out: "usageView.failure.signedOut",
	timeout: "usageView.failure.timeout",
	agy_missing: "usageView.failure.agyMissing",
	agy_update: "usageView.failure.agyUpdate",
	omp_update: "usageView.failure.ompUpdate",
	no_quota: "usageView.failure.noQuota",
	server: "usageView.failure.server",
	no_report: "usageView.failure.noReport",
	credential: "usageView.failure.credential",
	binary_missing: "usageView.failure.binaryMissing",
};

/** An update code that names the release reading the account (`omp_update:19.6.0`) and the message saying so. */
const UPDATE_TO_KEY: Record<string, string> = {
	agy_update: "usageView.failure.agyUpdateTo",
	omp_update: "usageView.failure.ompUpdateTo",
};

/**
 * A failed read's reason in the person's language: a core failure code (`http:503`, `agy_update:1.5.21`) worded with
 * the provider's `name`; any other message (a sign-in error stock reported) as it came.
 */
export function failureText(message: string, name: string, t: Translate): string {
	const { code, detail } = refreshFailureCode(message);
	if (detail && Object.hasOwn(UPDATE_TO_KEY, code)) return t(UPDATE_TO_KEY[code], { detail });
	const key = FAILURE_KEY[code];
	return key ? t(key, { name, detail }) : message;
}

/**
 * A failed read's short status word: "Update required" while only a newer omp or agy reads the account (`omp_update`,
 * `agy_update`, with or without a version), else "Refresh failed". The full reason stays `failureText`'s.
 */
export function refreshFailedKey(message: string): string {
	return Object.hasOwn(UPDATE_TO_KEY, refreshFailureCode(message).code)
		? "usageView.state.updateRequired"
		: "usageView.state.refreshFailed";
}

export function windowLabel(window: UsageWindowInfo, t: Translate, separator = " "): string {
	const length = windowLengthLabel(window, t);
	return window.group ? `${window.group}${separator}${length}` : length;
}

export function windowLengthLabel(window: UsageWindowInfo, t: Translate): string {
	switch (window.kind) {
		case "five_hour":
			return t("usageView.window.fiveHour");
		case "daily":
			return t("usageView.window.daily");
		case "weekly":
			return t("usageView.window.weekly");
		case "monthly":
			return t("usageView.window.monthly");
		case "model":
			return window.label || window.id;
		default:
			if (window.label) return window.label;
			if (window.durationMs) return formatSpanCompact(window.durationMs);
			return window.id;
	}
}

/** A share as a whole percent ("51%"). */
export function percentText(used: number | undefined): string {
	return used === undefined ? "–" : `${Math.round(Math.max(0, used) * 100)}%`;
}

/** "5일 22시간 후 초기화" / "Resets in 5d 22h"; null without a reset ahead. */
export function resetText(resetsAt: number | undefined, now: number, t: Translate): string | null {
	if (!resetsAt) return null;
	const left = resetsAt - now;
	if (left <= 0) return t("usage.resetting");
	return t("usage.resetsIn", { time: formatSpan(left) });
}

/** An entry's windows by pool, in the provider's order ("Gemini" → its windows); one unnamed pool without pools. */
export function windowPools(
	windows: readonly UsageWindowInfo[],
): { group: string | null; windows: UsageWindowInfo[] }[] {
	const pools: { group: string | null; windows: UsageWindowInfo[] }[] = [];
	for (const window of windows) {
		const group = window.group ?? null;
		const pool = pools.find(candidate => candidate.group === group);
		if (pool) pool.windows.push(window);
		else pools.push({ group, windows: [window] });
	}
	return pools;
}

/** "5d 22h": the strip's narrow countdown, the same units in every language. */
export function resetCompact(resetsAt: number | undefined, now: number): string | null {
	if (!resetsAt || resetsAt <= now) return null;
	return formatSpanCompact(resetsAt - now);
}

/** Antigravity's summary uses the Gemini pool for both account selection and the displayed share.
 * Scope it before choosing a period so a Claude/GPT week cannot displace a Gemini 5h reading. */
export function geminiPool(entry: UsageEntry): UsageWindowInfo[] | undefined {
	if (entry.backend.kind !== "provider_cli" || entry.backend.provider !== "antigravity") return undefined;
	const pool = entry.windows.filter(window => window.group?.toLowerCase().includes("gemini"));
	return pool.some(window => window.used !== undefined) ? pool : undefined;
}

/**
 * The windows an entry shows in Compact (the popover row, the phone's sidebar block and the status bar strip): its
 * weekly window, even when the core leads with a fuller 5h one (Claude at 23% of its 5h and 13% of its week shows the
 * week), else its leading window; for an account with quota pools (Antigravity), each pool's weekly window, since the
 * pools are spent apart and one alone would hide the other (no weekly read yet: the pools' measured windows).
 */
export function compactWindows(entry: UsageEntry, windows = entry.windows): UsageWindowInfo[] {
	const measured = windows.filter(window => window.used !== undefined);
	if (measured.length === 0) return [];
	const weekly = measured.filter(window => window.kind === "weekly");
	if (!measured.some(window => window.group)) {
		const lead = weekly[0] ?? primaryWindow(entry);
		return lead ? [lead] : [];
	}
	const pools = weekly.filter(window => window.group);
	return pools.length > 0 ? pools : measured;
}
