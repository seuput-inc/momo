/**
 * Pure model/tab/account derivation for the Coordinator model picker:
 * provider tabs, deduplicated model rows, and automatic account selection.
 */

import { ipcBackendDisplayName } from "../../../shared/account-channels";
import {
	type AccountModelDescriptor,
	accountDisplayIdentity,
	accountModelKey,
	endpointOf,
	modelTabOf,
	type RegisteredAccount,
} from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import type { UsageEntry } from "../../../shared/usage-overview";

import {
	accountProviderName,
	accountRouteLabel,
	compareProviderNames,
	stockRouteLabel,
} from "../settings/providers/provider-marks";

const ompSubProvider = (model: AccountModelDescriptor) => model.subProvider ?? model.provider;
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

interface Route {
	account: RegisteredAccount;
	model: AccountModelDescriptor;
	label: string;
	subProvider?: string;
}

export interface PickerRow {
	key: string;
	tab: string;
	model: AccountModelDescriptor;
	routes: Route[];
}

/** Tabs and search filter the visible models, never the routes available for a match. */
export function pickerRows(
	accounts: readonly RegisteredAccount[],
	tabs: readonly PickerTab[],
	query: string,
	t?: Parameters<typeof accountDisplayIdentity>[2],
): PickerRow[] {
	const q = query.trim().toLowerCase();
	const routes = new Map<string, Route[]>();
	const byTab = new Map(tabs.map(tab => [tab.id, new Map<string, PickerRow>()]));
	const labels = new Map(tabs.map(tab => [tab.id, tab.label]));
	for (const account of accounts) {
		const identity = q ? accountDisplayIdentity(account, accounts, t) : "";
		for (const model of account.cachedModels) {
			const key = accountModelKey(account, model);
			const candidates = routes.get(key) ?? [];
			const label = routeLabel(account, model);
			const subProvider = account.kind === "omp" ? ompSubProvider(model) : undefined;
			candidates.push({ account, model, label, subProvider });
			routes.set(key, candidates);
			const tab = modelTabOf(account, ompSubProvider(model));
			const visible = byTab.get(tab);
			if (!visible || visible.has(key)) continue;
			if (q) {
				const company = labels.get(tab);
				const aliases = subProvider
					? [`OMP · ${company}`, `OMP · ${subProvider === "openai-codex" ? "ChatGPT" : label}`]
					: [label.replace(" · ", " ")];
				if (
					![
						company,
						identity,
						ipcBackendDisplayName(account.backend),
						label,
						model.id,
						model.name,
						model.provider,
						model.subProvider,
						...aliases,
					].some(value => value?.toLowerCase().includes(q))
				)
					continue;
			}
			visible.set(key, { key, tab, model, routes: candidates });
		}
	}
	const rows = new Map<string, PickerRow>();
	for (const visible of byTab.values()) {
		for (const [key, row] of visible) if (!rows.has(key)) rows.set(key, row);
	}
	return [...rows.values()];
}

// The picker has the host's usage snapshot. The core rechecks the live limits when the turn starts.
function routeRank(
	{ account, model, subProvider }: Route,
	current: AccountModelRef | null | undefined,
	entries: readonly UsageEntry[] | undefined,
	now: number,
) {
	const own = entries?.filter(
		e => e.accountId === account.id && (subProvider === undefined || e.provider === subProvider),
	);
	const entry = own?.find(e => e.active) ?? own?.[0];
	let windows = entry?.windows.filter(w => w.kind !== "model") ?? [];
	// Match usage/rotation.rs relevant_windows: Antigravity has two independent pools.
	if (account.backend.kind === "provider_cli" && account.backend.provider === "antigravity") {
		const gemini = /gemini/i.test(model.id);
		if (gemini || /claude|gpt|sonnet|opus|haiku|fable|codex|^o[134]/i.test(model.id)) {
			const scoped = windows.filter(w => !w.group || /gemini/i.test(w.group) === gemini);
			if (scoped.length) windows = scoped;
		}
	}
	const spent =
		entry?.state.state === "auth_expired" ||
		(entry?.cooldownUntilMs ?? 0) > now ||
		windows.some(
			w => (w.status === "exhausted" || (w.used ?? 0) >= 1) && (w.resetsAtMs == null || w.resetsAtMs > now),
		);
	const used = windows.flatMap(w => (w.used === undefined ? [] : [w.used]));
	const held = current?.accountId === account.id && (current.subProvider ?? null) === (subProvider ?? null);
	return [
		account.status.state === "ready" ? 0 : 1,
		spent ? 2 : entry?.state.state === "refresh_failed" ? 1 : 0,
		held ? 0 : 1,
		used.length ? Math.max(...used) : Number.POSITIVE_INFINITY,
	];
}

export function autoRoute(
	row: PickerRow,
	current: AccountModelRef | null | undefined,
	entries: readonly UsageEntry[] | undefined,
	now: number,
): Route {
	if (row.routes.length === 1) return row.routes[0];
	return row.routes
		.map(route => ({ route, rank: routeRank(route, current, entries, now) }))
		.sort(
			(a, b) => a.rank[0] - b.rank[0] || a.rank[1] - b.rank[1] || a.rank[2] - b.rank[2] || a.rank[3] - b.rank[3],
		)[0].route;
}
