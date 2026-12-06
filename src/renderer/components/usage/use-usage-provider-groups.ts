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
		for (const group of groups.values()) {
			const enabled = group.entries.filter(entry => !hidden.includes(entry.accountId));
			const candidates = enabled.length ? enabled : group.entries;
			const focused = candidates.filter(entry => entry.accountId === selected);
			const preferred = focused.length ? focused : candidates;
			group.representative = preferred.find(entry => entry.active) ?? preferred[0] ?? group.representative;
			const warning = enabled.find(usageNeedsAttention);
			if (warning) group.warning = warning;
			byRepresentative.set(group.representative, group);
		}
		// The core sorted the entries by the person's choice. Keep that order for the figures shown.
		return (entries ?? []).flatMap(entry => byRepresentative.get(entry) ?? []);
	}, [entries, hidden, selected]);
}
