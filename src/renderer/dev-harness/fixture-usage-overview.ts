/**
 * The dev harness's answers to `usage:overview` and `usage:history`, which the core serves in the app
 * (`native/momo/crates/agent/src/usage`). Made-up figures only:
 *
 * - `?usage=<fixture>` (blocked, credits, windows, …): that fixture's stock reports as the sign-ins of one registered
 *   OMP account, roughly as the core's book reads them, so the popover and Insights › Usage draw the same accounts
 *   the harness's tab reports.
 * - `?usageOverview=screenshot`: the owner's reference (Orca's usage popover, 3 Dec 2026): Codex with a weekly window,
 *   Antigravity with its four pool windows (Gemini and Claude/GPT, weekly and 5h), Claude Code with a weekly and a
 *   Fable window, an OMP sign-in whose read failed and one whose sign-in expired.
 * - `?usageOverview=empty` (or `?accounts=empty`): no registered account.
 * - otherwise: the harness's registered accounts, none measured yet.
 */
import { accountDisplayIdentity, type RegisteredAccount } from "../../shared/accounts";
import type { UsageReport } from "../../shared/rpc-types";
import type {
	UsageEntry,
	UsageHistory,
	UsageOverview,
	UsageSort,
	UsageWindowInfo,
	UsageWindowKind,
} from "../../shared/usage-overview";
import { DEFAULT_USAGE_SORT } from "../../shared/usage-overview";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const HARNESS_OMP = "acct_omp_host";

function kindOf(id: string): UsageWindowKind {
	if (id === "5h") return "five_hour";
	if (id === "1d" || id === "24h") return "daily";
	if (id === "7d") return "weekly";
	if (id === "30d") return "monthly";
	return "other";
}

/** One stock report as an OMP sign-in's entry. */
function stockEntry(report: UsageReport): UsageEntry {
	const creditsLimit = report.credits && "limitId" in report.credits ? report.credits.limitId : undefined;
	const windows: UsageWindowInfo[] = report.limits
		.filter(limit => limit.id !== creditsLimit)
		.flatMap(limit => {
			const [, middle = "", scope = ""] = limit.id.split(":");
			const used =
				limit.usedFraction ?? (limit.used !== undefined && limit.limit ? limit.used / limit.limit : undefined);
			if (used === undefined && (!limit.status || limit.status === "ok")) return [];
			const windowId = limit.windowId ?? middle;
			const model = scope ? (/\(([^)]+)\)\s*$/.exec(limit.label)?.[1] ?? scope) : "";
			return [
				{
					id: scope ? `${windowId}:${scope}` : windowId,
					kind: scope ? ("model" as const) : kindOf(windowId),
					label: model,
					...(used !== undefined ? { used } : {}),
					...(limit.resetsAt ? { resetsAtMs: limit.resetsAt } : {}),
					status: limit.status === "exhausted" || limit.status === "warning" ? limit.status : ("ok" as const),
				},
			];
		});
	return finish({
		key: `${HARNESS_OMP}/${report.provider}/${report.account ?? "-"}`,
		accountId: HARNESS_OMP,
		accountLabel: "OMP",
		backend: { kind: "omp" },
		provider: report.provider,
		...(report.account ? { credential: report.account } : {}),
		...(report.plan ? { plan: { tier: "other" as const, label: report.plan } } : {}),
		windows,
		state: { state: windows.length > 0 ? "ok" : "no_data" },
		...(report.fetchedAt ? { fetchedAtMs: report.fetchedAt } : {}),
		source: "omp_stock",
		...(report.credits ? { credits: report.credits } : {}),
		...(report.active ? { active: true } : {}),
	});
}

/** Fills what the core derives: windows in order, the peak, the leading window and its reset. */
function finish(entry: UsageEntry): UsageEntry {
	const rank: Record<UsageWindowKind, number> = { five_hour: 0, daily: 1, weekly: 2, monthly: 3, other: 4, model: 5 };
	// Pools keep the provider's order, as the core keeps them.
	const windows = entry.windows.every(window => window.group)
		? [...entry.windows]
		: [...entry.windows].sort((a, b) => rank[a.kind] - rank[b.kind] || a.id.localeCompare(b.id));
	const measured = windows.filter(window => window.used !== undefined);
	const tightest = (list: UsageWindowInfo[]) =>
		list.reduce<UsageWindowInfo | undefined>(
			(best, window) => ((window.used ?? 0) > (best?.used ?? -1) ? window : best),
			undefined,
		);
	const primary = tightest(measured.filter(window => window.kind !== "model")) ?? tightest(measured);
	const peak = measured.length > 0 ? Math.max(...measured.map(window => window.used ?? 0)) : undefined;
	return {
		...entry,
		windows,
		...(peak !== undefined ? { peak } : {}),
		...(primary ? { primary: primary.id } : {}),
		...(primary?.resetsAtMs ? { nextResetMs: primary.resetsAtMs } : {}),
	};
}

/** The owner's reference screenshot, under made-up accounts. */
function screenshotEntries(now: number): UsageEntry[] {
	return [
		finish({
			key: "acct_claude_personal",
			accountId: "acct_claude_personal",
			accountLabel: "Claude Code (개인)",
			backend: { kind: "provider_cli", provider: "claude_code" },
			provider: "claude_code",
			plan: { tier: "ultra", label: "Ultra" },
			windows: [
				{ id: "7d", kind: "weekly", label: "", used: 0.13, resetsAtMs: now + 5 * DAY + 8 * HOUR, status: "ok" },
				{
					id: "7d:fable",
					kind: "model",
					label: "Fable",
					used: 0,
					resetsAtMs: now + 5 * DAY + 8 * HOUR,
					status: "ok",
				},
			],
			state: { state: "ok" },
			fetchedAtMs: now - 4 * 60_000,
			source: "claude_oauth",
		}),
		finish({
			key: "acct_agy",
			accountId: "acct_agy",
			accountLabel: "Antigravity",
			backend: { kind: "provider_cli", provider: "antigravity" },
			provider: "antigravity",
			windows: [
				{
					id: "7d:gemini",
					kind: "weekly",
					label: "",
					used: 0.2,
					resetsAtMs: now + 5 * DAY + 2 * HOUR,
					durationMs: 7 * DAY,
					status: "ok",
					group: "Gemini",
				},
				{
					id: "5h:gemini",
					kind: "five_hour",
					label: "",
					used: 0.01,
					resetsAtMs: now + 4 * HOUR + 3 * 60_000,
					durationMs: 5 * HOUR,
					status: "ok",
					group: "Gemini",
				},
				{
					id: "7d:3p",
					kind: "weekly",
					label: "",
					used: 0.5,
					resetsAtMs: now + 2 * DAY + 9 * HOUR,
					durationMs: 7 * DAY,
					status: "ok",
					group: "Claude/GPT",
				},
				{
					id: "5h:3p",
					kind: "five_hour",
					label: "",
					used: 0,
					durationMs: 5 * HOUR,
					status: "ok",
					group: "Claude/GPT",
				},
			],
			state: { state: "ok" },
			fetchedAtMs: now - 5 * 60_000,
			source: "antigravity_cli",
		}),
		finish({
			key: "acct_codex_main",
			accountId: "acct_codex_main",
			accountLabel: "Codex",
			backend: { kind: "provider_cli", provider: "codex" },
			provider: "codex",
			plan: { tier: "pro", label: "Pro Max" },
			windows: [
				{ id: "7d", kind: "weekly", label: "", used: 0.8, resetsAtMs: now + 6 * DAY + 2 * HOUR, status: "ok" },
			],
			state: { state: "ok" },
			fetchedAtMs: now - 12 * 60_000,
			source: "codex_usage",
		}),
		{
			key: `${HARNESS_OMP}/opencode-go/dev@example.com`,
			accountId: HARNESS_OMP,
			accountLabel: "OMP",
			backend: { kind: "omp" },
			provider: "opencode-go",
			credential: "dev@example.com",
			windows: [],
			state: { state: "refresh_failed", message: "usage endpoint answered 503" },
			source: "omp_stock",
		},
		{
			key: `${HARNESS_OMP}/cursor/dev@example.com`,
			accountId: HARNESS_OMP,
			accountLabel: "OMP",
			backend: { kind: "omp" },
			provider: "cursor",
			credential: "dev@example.com",
			windows: [],
			state: { state: "auth_expired" },
			source: "omp_stock",
		},
	];
}

/** A registered account nothing has measured yet. */
function unmeasured(account: RegisteredAccount, accounts: readonly RegisteredAccount[]): UsageEntry {
	const provider = account.backend.kind === "omp" ? "omp" : account.backend.provider;
	return {
		key: account.id,
		accountId: account.id,
		accountLabel: accountDisplayIdentity(account, accounts),
		backend: account.backend,
		provider,
		windows: [],
		state:
			account.status.state === "needs_auth"
				? { state: "auth_expired" }
				: { state: account.backend.kind === "direct_api" ? "unsupported" : "no_data" },
	};
}

function band(entry: UsageEntry): number {
	if (entry.peak !== undefined) return 0;
	return entry.state.state === "refresh_failed" || entry.state.state === "auth_expired" ? 1 : 2;
}

function sortEntries(entries: UsageEntry[], sort: UsageSort): UsageEntry[] {
	const name = (entry: UsageEntry) => `${entry.provider}\0${entry.accountLabel}\0${entry.credential ?? ""}`;
	const sign = sort.order === "asc" ? 1 : -1;
	return [...entries].sort(
		(a, b) =>
			band(a) - band(b) ||
			(sort.key === "usage" ? sign * ((a.peak ?? 0) - (b.peak ?? 0)) : sign * name(a).localeCompare(name(b))) ||
			name(a).localeCompare(name(b)),
	);
}

export interface OverviewFixtureInput {
	variant: string | null;
	reports: UsageReport[] | null;
	accounts: readonly RegisteredAccount[];
	sort?: UsageSort;
	now?: number;
}

export function fixtureUsageOverview({
	variant,
	reports,
	accounts,
	sort,
	now = Date.now(),
}: OverviewFixtureInput): UsageOverview {
	const order = sort ?? DEFAULT_USAGE_SORT;
	const enabled = accounts.filter(account => account.enabled);
	let entries: UsageEntry[];
	let accountCount = enabled.length;
	if (variant === "empty") {
		entries = [];
		accountCount = 0;
	} else if (variant === "gemini") {
		entries = screenshotEntries(now).filter(entry => entry.accountId !== HARNESS_OMP);
		entries.push(
			finish({
				key: `${HARNESS_OMP}/google-ai-ultra/account`,
				accountId: HARNESS_OMP,
				accountLabel: "OMP",
				backend: { kind: "omp" },
				provider: "google-ai-ultra",
				windows: [
					{
						id: "30d",
						kind: "monthly",
						label: "",
						used: 0.37,
						resetsAtMs: now + 12 * DAY + 8 * HOUR,
						status: "ok",
					},
				],
				state: { state: "ok" },
				fetchedAtMs: now - 120_000,
				source: "omp_stock",
			}),
		);
	} else if (variant === "screenshot") {
		entries = screenshotEntries(now);
		accountCount = 4;
	} else if (reports && reports.length > 0) {
		entries = reports.map(stockEntry);
		accountCount = Math.max(1, accountCount);
	} else {
		entries = enabled.map(account => unmeasured(account, accounts));
	}
	return { entries: sortEntries(entries, order), accountCount, generatedAtMs: now, sort: order };
}

/** Seven days of each measured window climbing toward its share now, sampled every three hours. */
export function fixtureUsageHistory(overview: UsageOverview, key: string | undefined, sinceMs: number): UsageHistory {
	const now = overview.generatedAtMs;
	const samples = overview.entries
		.filter(entry => !key || entry.key === key)
		.flatMap((entry, entryIndex) =>
			entry.windows
				.filter(window => window.used !== undefined)
				.flatMap(window => {
					const length = window.kind === "five_hour" ? 5 * HOUR : 7 * DAY;
					return Array.from({ length: 56 }, (_, step) => {
						const atMs = now - (55 - step) * 3 * HOUR;
						const phase = ((atMs + entryIndex * HOUR) % length) / length;
						const used = Math.round(Math.min(1, (window.used ?? 0) * (0.35 + 0.65 * phase)) * 1000) / 1000;
						return { atMs, key: entry.key, window: window.id, used };
					});
				}),
		)
		.filter(sample => sample.atMs >= sinceMs)
		.sort((a, b) => a.atMs - b.atMs);
	return { samples, sinceMs };
}
