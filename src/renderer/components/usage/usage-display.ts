/**
 * How a usage entry reads on screen: whose it is (provider mark and name, the account that tells two of the same
 * provider apart), what each window is called in the UI language, and its reset countdown. Shared by the status bar
 * strip, the popover and Insights › Usage.
 */
import { ipcBackendDisplayName, ipcBackendProviderMarkId } from "../../../shared/account-channels";
import type { ProviderInfo } from "../../../shared/rpc-types";
import type { UsageEntry, UsageWindowInfo } from "../../../shared/usage-overview";
import { formatSpan, formatSpanCompact } from "../../lib/format";
import { shortProviderName } from "../settings/providers/provider-groups";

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

/** Whose figures an entry holds. */
export function entryIdentity(entry: UsageEntry, providers: readonly ProviderInfo[]): EntryIdentity {
	const account = entry.credential ? `${entry.accountLabel} · ${entry.credential}` : entry.accountLabel;
	if (entry.backend.kind === "omp") {
		if (entry.provider === "omp") {
			return { mark: { id: "omp", name: entry.accountLabel }, name: entry.accountLabel, account };
		}
		const info = providers.find(provider => provider.id === entry.provider);
		const name = shortProviderName(info ?? { id: entry.provider, name: entry.provider });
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
 * The words that tell entries of the same provider apart (1:N accounts): the OMP sign-in's address, else the
 * account's label; nothing for a provider shown once.
 */
export function entryDistinction(entry: UsageEntry, name: string, names: Map<string, number>): string | null {
	if ((names.get(name) ?? 0) < 2) return null;
	if (entry.credential) return shortCredential(entry.credential);
	return entry.accountLabel !== name ? entry.accountLabel : null;
}

/** How many entries go by each name. */
export function nameCounts(names: readonly string[]): Map<string, number> {
	const counts = new Map<string, number>();
	for (const name of names) counts.set(name, (counts.get(name) ?? 0) + 1);
	return counts;
}

/** An address's local part ("avery.2952@example.com" → "avery.2952"); anything else as it is. */
export function shortCredential(credential: string): string {
	const at = credential.indexOf("@");
	return at > 0 ? credential.slice(0, at) : credential;
}

/** A window's short name: "5h", "주간" / "Weekly", the model ("Fable"). */
export function windowLabel(window: UsageWindowInfo, t: Translate): string {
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

/** "5d 22h": the strip's narrow countdown, the same units in every language. */
export function resetCompact(resetsAt: number | undefined, now: number): string | null {
	if (!resetsAt || resetsAt <= now) return null;
	return formatSpanCompact(resetsAt - now);
}

/** The fill a share is drawn in: calm, then warning, then danger (ProgressBar's meter thresholds). */
export function shareTone(used: number | undefined): "ok" | "warning" | "danger" {
	if (used === undefined) return "ok";
	if (used >= 0.9) return "danger";
	if (used >= 0.75) return "warning";
	return "ok";
}
