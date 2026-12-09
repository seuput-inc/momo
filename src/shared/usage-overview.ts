/**
 * The usage overview's wire contract (`native/momo/crates/agent/src/usage/model.rs`, served by the core as
 * `usage:overview` and `usage:history`): one entry per measured registered account (Account-First, #58), with its
 * plan, rate-limit windows, next reset and read state. Dependency-free, so the first screen's status bar and the
 * phone's sidebar import it without schema code.
 */
import type { IpcAgentBackendId } from "./ipc-types";
import type { AccountCredits } from "./rpc-types";

export const USAGE_OVERVIEW = "usage:overview";
export const USAGE_HISTORY = "usage:history";
/** The core reads every Claude Code, Codex and Antigravity account's usage with its own sign-in, then answers the overview. */
export const USAGE_REFRESH = "usage:refresh";

export type UsageWindowKind = "five_hour" | "daily" | "weekly" | "monthly" | "model" | "other";
export type UsageWindowStatus = "ok" | "warning" | "exhausted";
export type UsagePlanTier = "free" | "plus" | "pro" | "max" | "ultra" | "team" | "business" | "enterprise" | "other";
export type UsageSourceKind =
	| "omp_stock"
	| "claude_stream"
	| "codex_rate_limits"
	| "claude_oauth"
	| "codex_usage"
	| "antigravity_cli";

export interface UsageWindowInfo {
	/** Stable within its entry (`5h`, `7d`, `7d:fable`): what history samples name. */
	id: string;
	kind: UsageWindowKind;
	/** A model cap's model ("Fable"); a provider's own label for an `other` window; empty otherwise. */
	label: string;
	/** Share used, 0 and up; absent when the provider gave only a status. */
	used?: number;
	resetsAtMs?: number;
	durationMs?: number;
	status: UsageWindowStatus;
	/** The quota pool when an account has several of each length (Antigravity's "Gemini", "Claude/GPT"). */
	group?: string;
}

export interface UsagePlanInfo {
	tier: UsagePlanTier;
	label: string;
}

export type UsageEntryState =
	| { state: "ok" }
	| { state: "no_data" }
	| { state: "unsupported" }
	| { state: "refresh_failed"; message: string }
	| { state: "auth_expired" };

export interface UsageEntry {
	cooldownUntilMs?: number;
	nextAccountId?: string;
	key: string;
	accountId: string;
	accountLabel: string;
	backend: IpcAgentBackendId;
	/** An omp provider id for an OMP sign-in (`anthropic`, `openai-codex`), the backend's provider otherwise. */
	provider: string;
	/** The sign-in inside an OMP account. */
	credential?: string;
	plan?: UsagePlanInfo;
	windows: UsageWindowInfo[];
	state: UsageEntryState;
	fetchedAtMs?: number;
	/** The tightest share used of any window. */
	peak?: number;
	/** The id of the window the row leads with. */
	primary?: string;
	nextResetMs?: number;
	source?: UsageSourceKind;
	/** What an OMP sign-in has left to spend besides its windows (stock's credits), unchanged. */
	credits?: AccountCredits;
	/** The sign-in its omp runs on now: the one an OMP account's sessions use. */
	active?: boolean;
}

export type UsageSortKey = "usage" | "name";
export type UsageSortOrder = "desc" | "asc";

export interface UsageSort {
	key: UsageSortKey;
	order: UsageSortOrder;
}

export interface UsageOverview {
	entries: UsageEntry[];
	/** Enabled registered accounts: 0 is the "add an account" state. */
	accountCount: number;
	generatedAtMs: number;
	sort: UsageSort;
}

export interface UsageSample {
	atMs: number;
	key: string;
	window: string;
	used: number;
}

/** What `usage:history` takes: one entry's samples (`key`) or every entry's, from `sinceMs` on. */
export interface UsageHistoryRequest {
	key?: string;
	sinceMs?: number;
}

export interface UsageHistory {
	samples: UsageSample[];
	sinceMs: number;
}

/** What `usage:refresh` takes: the order of the overview it answers, the person's refresh (`force`), accounts not read. */
export interface UsageRefreshRequest {
	sort?: UsageSort;
	force?: boolean;
	exclude?: string[];
}

export const DEFAULT_USAGE_SORT: UsageSort = { key: "usage", order: "desc" };

/** The order after `sort` in the header's cycle: most used, least used, by name. */
export function nextUsageSort(sort: UsageSort): UsageSort {
	if (sort.key === "usage")
		return sort.order === "desc" ? { key: "usage", order: "asc" } : { key: "name", order: "asc" };
	return DEFAULT_USAGE_SORT;
}

export function isUsageSort(value: unknown): value is UsageSort {
	if (!value || typeof value !== "object") return false;
	const { key, order } = value as Record<string, unknown>;
	return (key === "usage" || key === "name") && (order === "desc" || order === "asc");
}

/** The window an entry leads with, else its first measured one. */
export function primaryWindow(entry: UsageEntry): UsageWindowInfo | undefined {
	return (
		entry.windows.find(window => window.id === entry.primary) ??
		entry.windows.find(window => window.used !== undefined)
	);
}

/** The tightest model cap of an entry (Claude's weekly Fable cap), shown beside its primary window. */
export function modelWindow(entry: UsageEntry): UsageWindowInfo | undefined {
	return entry.windows
		.filter(window => window.kind === "model" && window.used !== undefined && window.id !== entry.primary)
		.sort((a, b) => (b.used ?? 0) - (a.used ?? 0))[0];
}

const PERMANENT_REFRESH_FAILURE_CODES = new Set([
	"agy_missing",
	"agy_update",
	"binary_missing",
	"signin_scope",
	"no_quota",
]);

/** Whether an entry has at least one measured last-known-good usage window. */
export function hasMeasuredWindows(entry: UsageEntry): boolean {
	return entry.windows.some(window => window.used !== undefined);
}

/** Whether a `refresh_failed` code represents a permanent setup/CLI issue rather than a transient error. */
export function isPermanentRefreshFailure(message: string): boolean {
	const at = message.indexOf(":");
	const code = at < 0 ? message : message.slice(0, at);
	return PERMANENT_REFRESH_FAILURE_CODES.has(code);
}

/**
 * Whether a `refresh_failed` state should stay quiet because valid last-known-good usage figures are already
 * available and the failure is transient (429, 5xx, network, timeout, locked Keychain).
 */
export function isSuppressedTransientFailure(entry: UsageEntry): boolean {
	return (
		entry.state.state === "refresh_failed" &&
		hasMeasuredWindows(entry) &&
		!isPermanentRefreshFailure(entry.state.message)
	);
}

/** An entry the person has to act on: confirmed expired sign-in, permanent setup failure, or first read failed. */
export function usageNeedsAttention(entry: UsageEntry): boolean {
	if (entry.state.state === "auth_expired") return true;
	if (entry.state.state === "refresh_failed") return !isSuppressedTransientFailure(entry);
	return false;
}
