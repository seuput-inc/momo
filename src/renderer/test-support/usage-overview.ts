/** Made-up `usage:overview` answers for renderer tests (the core's wire shape, `src/shared/usage-overview.ts`). */
import type { UsageEntry, UsageOverview, UsageWindowInfo } from "../../shared/usage-overview";

export const HOUR = 3_600_000;
export const DAY = 24 * HOUR;

/** A whole-account window (`5h`, `7d`) or a model cap (`7d:fable`) `resetsIn` from now. */
export function usageWindow(id: string, used: number, resetsIn = 2 * HOUR): UsageWindowInfo {
	const [span = "", model] = id.split(":");
	return {
		id,
		kind: model ? "model" : span === "5h" ? "five_hour" : span === "7d" ? "weekly" : "other",
		label: model ? model[0]?.toUpperCase() + model.slice(1) : "",
		used,
		resetsAtMs: Date.now() + resetsIn,
		status: used >= 1 ? "exhausted" : "ok",
	};
}

/** A Claude Code account measured by its stream. */
export function cliEntry(
	id: string,
	label: string,
	windows: UsageWindowInfo[],
	rest: Partial<UsageEntry> = {},
): UsageEntry {
	const measured = windows.filter(window => window.used !== undefined);
	const lead = measured.find(window => window.kind !== "model") ?? measured[0];
	return {
		key: id,
		accountId: id,
		accountLabel: label,
		backend: { kind: "provider_cli", provider: "claude_code" },
		provider: "claude_code",
		windows,
		state: { state: windows.length > 0 ? "ok" : "no_data" },
		...(measured.length > 0 ? { peak: Math.max(...measured.map(window => window.used ?? 0)) } : {}),
		...(lead ? { primary: lead.id, nextResetMs: lead.resetsAtMs } : {}),
		fetchedAtMs: Date.now() - 60_000,
		source: "claude_stream",
		...rest,
	};
}

/** One sign-in of an OMP account. */
export function ompEntry(
	provider: string,
	credential: string,
	windows: UsageWindowInfo[],
	rest: Partial<UsageEntry> = {},
): UsageEntry {
	return cliEntry(`acct_omp/${provider}/${credential}`, "OMP", windows, {
		accountId: "acct_omp",
		backend: { kind: "omp" },
		provider,
		credential,
		source: "omp_stock",
		...rest,
	});
}

export function overviewOf(entries: UsageEntry[], accountCount = Math.max(1, entries.length)): UsageOverview {
	return { entries, accountCount, generatedAtMs: Date.now(), sort: { key: "usage", order: "desc" } };
}

/**
 * Antigravity's four pool windows as the core reads them from `agy -p /usage`, in agy's order (`only` keeps those ids,
 * an account that reported fewer pools).
 */
export function antigravityWindows(only?: readonly string[]): UsageWindowInfo[] {
	const pool = (id: string, kind: "weekly" | "five_hour", used: number, group: string, resetsIn?: number) => ({
		id,
		kind,
		label: "",
		used,
		...(resetsIn ? { resetsAtMs: Date.now() + resetsIn } : {}),
		durationMs: kind === "weekly" ? 7 * DAY : 5 * HOUR,
		status: "ok" as const,
		group,
	});
	const all = [
		pool("7d:gemini", "weekly", 0.2, "Gemini", 5 * DAY + 2 * HOUR),
		pool("5h:gemini", "five_hour", 0.01, "Gemini", 4 * HOUR),
		pool("7d:3p", "weekly", 0.5, "Claude/GPT", 2 * DAY + 9 * HOUR),
		pool("5h:3p", "five_hour", 0, "Claude/GPT"),
	];
	return only ? all.filter(window => only.includes(window.id)) : all;
}

/** An Antigravity CLI account with its pool windows, led by the Claude/GPT weekly pool as the core leads it. */
export function antigravityEntry(windows = antigravityWindows(), primary = "7d:3p"): UsageEntry {
	return cliEntry("acct_agy", "Antigravity", windows, {
		backend: { kind: "provider_cli", provider: "antigravity" },
		provider: "antigravity",
		primary,
		source: "antigravity_cli",
	});
}
