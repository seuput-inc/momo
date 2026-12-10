import { useMemo } from "react";
import { type UsageEntry, usageNeedsAttention } from "../../../shared/usage-overview";
import { useTabPollKey } from "../../hooks/use-tab-poll";
import { useTabsStore } from "../../stores/tabs";
import { useUsageOverviewStore } from "../../stores/usage-overview";

interface ProviderGroup {
	key: string;
	entries: UsageEntry[];
	representative: UsageEntry;
	warning?: UsageEntry;
}

function representative(candidates: UsageEntry[], selected: string | undefined, now: number): UsageEntry | undefined {
	const focused = candidates.filter(entry => entry.accountId === selected);
	const inUse = focused.find(entry => entry.active) ?? focused[0];
	if (inUse) return inUse;

	// The core ranks siblings for each account, excluding the account itself. With two accounts
	// each may name the other, so use measured whole-account headroom to break that tie.
	const recommendations = new Map<string, Set<string>>();
	for (const { accountId, nextAccountId } of candidates) {
		if (!nextAccountId) continue;
		const sources = recommendations.get(nextAccountId) ?? new Set<string>();
		sources.add(accountId);
		recommendations.set(nextAccountId, sources);
	}
	const available = candidates.flatMap(entry => {
		if (usageNeedsAttention(entry) || (entry.cooldownUntilMs ?? 0) > now) return [];
		const windows = entry.windows.filter(window => window.kind !== "model");
		if (windows.some(window => window.status === "exhausted" || (window.used ?? 0) >= 1)) return [];
		const shares = windows.flatMap(window => (window.used === undefined ? [] : [window.used]));
		return [
			{
				entry,
				peak: shares.length ? Math.max(...shares) : Infinity,
				recommended: recommendations.get(entry.accountId)?.size ?? 0,
			},
		];
	});
	available.sort(
		(a, b) =>
			Number(Number.isFinite(b.peak)) - Number(Number.isFinite(a.peak)) ||
			Number(!!b.entry.active) - Number(!!a.entry.active) ||
			b.recommended - a.recommended ||
			a.peak - b.peak,
	);
	return available[0]?.entry ?? candidates.find(entry => entry.active) ?? candidates[0];
}

export function useUsageProviderGroups() {
	const entries = useUsageOverviewStore(s => s.overview?.entries);
	const hidden = useUsageOverviewStore(s => s.hidden);
	const tabId = useTabPollKey();
	const selected = useTabsStore(s => s.tabs.find(tab => tab.id === tabId)?.accountId);
	return useMemo(() => {
		const groups = new Map<string, ProviderGroup>();
		for (const entry of entries ?? []) {
			const key = `${entry.backend.kind}:${entry.provider}`;
			const group = groups.get(key);
			if (group) group.entries.push(entry);
			else groups.set(key, { key, entries: [entry], representative: entry });
		}
		const byRepresentative = new Map<UsageEntry, ProviderGroup>();
		const now = Date.now();
		for (const group of groups.values()) {
			const enabled = group.entries.filter(entry => !hidden.includes(entry.accountId));
			const candidates = enabled.length ? enabled : group.entries;
			group.representative = representative(candidates, selected, now) ?? group.representative;
			const warning = enabled.find(usageNeedsAttention);
			if (warning) group.warning = warning;
			byRepresentative.set(group.representative, group);
		}
		// The core sorted the entries by the person's choice. Keep that order for the figures shown.
		return (entries ?? []).flatMap(entry => byRepresentative.get(entry) ?? []);
	}, [entries, hidden, selected]);
}
