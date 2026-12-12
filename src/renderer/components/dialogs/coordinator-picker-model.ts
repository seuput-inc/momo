/**
 * Pure model/tab/account derivation for the Coordinator model picker:
 * provider tabs, deduplicated model rows, and automatic account selection.
 */

import { ipcBackendDisplayName, ipcBackendKey } from "../../../shared/account-channels";
import {
	type AccountModelDescriptor,
	accountDisplayIdentity,
	accountListProvider,
	type RegisteredAccount,
} from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import type { UsageEntry, UsageWindowInfo } from "../../../shared/usage-overview";

import {
	accountProviderName,
	accountRouteLabel,
	compareProviderNames,
	stockRouteLabel,
} from "../settings/providers/provider-marks";

const ompSubProvider = (model: AccountModelDescriptor) => model.subProvider ?? model.provider;
const endpointOf = (account: RegisteredAccount) => account.customBaseUrl?.trim().replace(/\/+$/, "") || undefined;

// A tab groups by company, even if the account serves another company's models.
// A custom endpoint remains an explicit destination with its own tab.
export function modelTabOf(account: RegisteredAccount, provider?: string | null): string {
	const endpoint = endpointOf(account);
	if (!endpoint) return accountListProvider(account.backend, provider);
	const base = account.backend.kind === "omp" ? `omp:${provider}` : ipcBackendKey(account.backend);
	return `${base}@${endpoint}`;
}

function routeLabel(account: RegisteredAccount, model: AccountModelDescriptor) {
	const product =
		account.backend.kind === "omp" ? stockRouteLabel(ompSubProvider(model)) : accountRouteLabel(account.backend);
	if (account.kind === "provider_cli" || product === "OMP") return product;
	return `${product} · ${account.kind === "omp" ? "OMP" : "API"}`;
}

function placeOf(endpoint: string, path: boolean): string {
	try {
		const url = new URL(endpoint);
		return url.host ? (path ? `${url.host}${url.pathname.replace(/\/+$/, "")}` : url.host) : endpoint;
	} catch {
		return endpoint;
	}
}

export interface PickerTab {
	id: string;
	label: string;
	account: RegisteredAccount;
	accounts: RegisteredAccount[];
}

export function providerTabsOf(
	accounts: readonly RegisteredAccount[],
	t?: Parameters<typeof accountDisplayIdentity>[2],
): PickerTab[] {
	const byId = new Map<string, PickerTab>();
	for (const account of accounts) {
		for (const model of account.cachedModels) {
			const id = modelTabOf(account, ompSubProvider(model));
			const existing = byId.get(id);
			if (existing) {
				if (!existing.accounts.includes(account)) existing.accounts.push(account);
				continue;
			}
			const label = endpointOf(account) ? ipcBackendDisplayName(account.backend) : accountProviderName(id);
			byId.set(id, { id, label, account, accounts: [account] });
		}
	}
	const tabs = [...byId.values()];
	const ways = [
		(ep: string) => placeOf(ep, false),
		(ep: string) => placeOf(ep, true),
		(ep: string, tab: PickerTab) => `${placeOf(ep, true)} · ${accountDisplayIdentity(tab.account, accounts, t)}`,
	];
	const names = new Map(tabs.map(tab => [tab, tab.label]));
	for (const way of ways) {
		const counts = new Map<string, number>();
		for (const name of names.values()) counts.set(name, (counts.get(name) ?? 0) + 1);
		for (const tab of tabs) {
			const ep = endpointOf(tab.account);
			if (ep && (counts.get(names.get(tab) ?? "") ?? 0) > 1) names.set(tab, `${tab.label} · ${way(ep, tab)}`);
		}
	}
	for (const tab of tabs) tab.label = names.get(tab) ?? tab.label;
	return tabs.sort((a, b) => compareProviderNames(a.label, b.label) || compareProviderNames(a.id, b.id));
}

export function startingSelection(
	tabRef: AccountModelRef | undefined,
	accounts: readonly RegisteredAccount[],
	defaultCoordinator: AccountModelRef | null | undefined,
): AccountModelRef | null {
	if (tabRef && accounts.some(a => a.id === tabRef.accountId)) return tabRef;
	if (defaultCoordinator && accounts.some(a => a.id === defaultCoordinator.accountId)) return defaultCoordinator;
	const first = accounts[0];
	const model = first?.cachedModels[0];
	return first && model ? { accountId: first.id, modelId: model.id, subProvider: model.subProvider ?? null } : null;
}

export const isReady = (account: RegisteredAccount) => account.status.state === "ready";
// Equal model IDs can use different credentials and effort ladders under the same tab.
export const rowKeyOf = (account: RegisteredAccount, model: AccountModelDescriptor) =>
	JSON.stringify([
		ipcBackendKey(account.backend),
		endpointOf(account),
		account.kind === "omp" ? ompSubProvider(model) : null,
		model.id,
	]);

export interface PickerRow {
	key: string;
	tab: string;
	label: string;
	subProvider?: string;
	model: AccountModelDescriptor;
	accounts: RegisteredAccount[];
}

export function pickerRows(
	accounts: readonly RegisteredAccount[],
	tabs: readonly PickerTab[],
	query: string,
	t?: Parameters<typeof accountDisplayIdentity>[2],
): PickerRow[] {
	const q = query.trim().toLowerCase();
	const byKey = new Map<string, PickerRow>();
	for (const tab of tabs) {
		for (const account of accounts) {
			if (!tab.accounts.includes(account)) continue;
			const haystack = `${tab.label} ${accountDisplayIdentity(account, accounts, t)} ${ipcBackendDisplayName(account.backend)}`;
			for (const model of account.cachedModels) {
				if (modelTabOf(account, ompSubProvider(model)) !== tab.id) continue;
				const label = routeLabel(account, model);
				const subProvider = account.kind === "omp" ? ompSubProvider(model) : undefined;
				if (q) {
					// Preserve searches for the previous tab names, including “Gemini API” and “OMP · ChatGPT”.
					const aliases = subProvider
						? [`OMP · ${tab.label}`, `OMP · ${subProvider === "openai-codex" ? "ChatGPT" : label}`]
						: [label.replace(" · ", " ")];
					if (
						![haystack, label, model.id, model.name, model.provider, model.subProvider, ...aliases].some(value =>
							value?.toLowerCase().includes(q),
						)
					)
						continue;
				}
				const key = rowKeyOf(account, model);
				const row = byKey.get(key);
				if (row) {
					if (!row.accounts.includes(account)) row.accounts.push(account);
				} else {
					byKey.set(key, { key, tab: tab.id, label, subProvider, model, accounts: [account] });
				}
			}
		}
	}
	return [...byKey.values()];
}

const accountWide = (w: UsageWindowInfo) => w.kind !== "model";
const windowSpent = (w: UsageWindowInfo) => w.status === "exhausted" || (w.used ?? 0) >= 1;
const spent = (entry: UsageEntry | undefined, now: number) =>
	Boolean(
		entry &&
			(entry.state.state === "auth_expired" ||
				(entry.cooldownUntilMs ?? 0) > now ||
				entry.windows.some(w => accountWide(w) && windowSpent(w))),
	);
const accountPeak = (entry: UsageEntry | undefined) => {
	const used = entry?.windows.filter(accountWide).flatMap(w => (w.used === undefined ? [] : [w.used]));
	return used?.length ? Math.max(...used) : undefined;
};

export function autoAccount(
	candidates: readonly RegisteredAccount[],
	currentAccountId: string | undefined,
	entries: readonly UsageEntry[] | undefined,
	now: number,
	subProvider?: string,
): RegisteredAccount | undefined {
	const usage = (a: RegisteredAccount) => {
		const own =
			entries?.filter(e => e.accountId === a.id && (subProvider === undefined || e.provider === subProvider)) ?? [];
		return own.find(e => e.active) ?? own[0];
	};
	const current = candidates.find(a => a.id === currentAccountId);
	if (current && isReady(current) && !spent(usage(current), now)) return current;
	return candidates
		.map((account, index) => ({
			account,
			index,
			rank: [
				isReady(account) ? 0 : 1,
				spent(usage(account), now) ? 1 : 0,
				accountPeak(usage(account)) ?? Number.POSITIVE_INFINITY,
			],
		}))
		.sort((a, b) => a.rank[0] - b.rank[0] || a.rank[1] - b.rank[1] || a.rank[2] - b.rank[2] || a.index - b.index)[0]
		?.account;
}
