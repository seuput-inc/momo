import { useMemo } from "react";
import { type UsageEntry, usageNeedsAttention } from "../../../shared/usage-overview";
import { useTabPollKey } from "../../hooks/use-tab-poll";
import { useTabsStore } from "../../stores/tabs";
import { useUsageOverviewStore } from "../../stores/usage-overview";

import { compareProviderNames } from "../settings/providers/provider-marks";
import { compareUsageProviders, geminiPool, hasUsageProvider, usageCompany } from "./usage-display";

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
		const gemini = geminiPool(entry);
		const windows = (gemini ?? entry.windows).filter(window => window.kind !== "model");
		if (windows.some(window => window.status === "exhausted" || (window.used ?? 0) >= 1)) return [];
		const shares = windows.flatMap(window => (window.used === undefined ? [] : [window.used]));
		return [
			{
				entry,
				hasGemini: !!gemini,
				peak: shares.length ? Math.max(...shares) : Infinity,
				recommended: recommendations.get(entry.accountId)?.size ?? 0,
			},
		];
	});
	available.sort(
		(a, b) =>
			Number(b.hasGemini) - Number(a.hasGemini) ||
			Number(Number.isFinite(b.peak)) - Number(Number.isFinite(a.peak)) ||
			Number(!!b.entry.active) - Number(!!a.entry.active) ||
			b.recommended - a.recommended ||
			a.peak - b.peak,
	);
	return available[0]?.entry ?? candidates.find(entry => entry.active) ?? candidates[0];
}

export function useFocusedUsageAccountId() {
	const tabId = useTabPollKey();
	return useTabsStore(s => s.tabs.find(tab => tab.id === tabId)?.accountId);
}

export function useUsageProviderGroups() {
	const entries = useUsageOverviewStore(s => s.overview?.entries);
	const sort = useUsageOverviewStore(s => s.sort);
	const hidden = useUsageOverviewStore(s => s.hidden);
	const selected = useFocusedUsageAccountId();
	return useMemo(() => {
		const groups = new Map<string, ProviderGroup>();
		for (const entry of entries ?? []) {
			if (!hasUsageProvider(entry)) continue;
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
		// Companies always follow Settings A–Z. Within each, the person's chosen
		// order ranks services. The detail panel orders their accounts separately.
		const ordered = (entries ?? []).flatMap(entry => byRepresentative.get(entry) ?? []);
		if (sort.key === "name") ordered.sort((a, b) => compareUsageProviders(a.representative, b.representative));
		return [...Map.groupBy(ordered, group => usageCompany(group.representative))]
			.sort(([a], [b]) => compareProviderNames(a, b))
			.map(([company, services]) => ({ company, services }));
	}, [entries, hidden, selected, sort]);
}
