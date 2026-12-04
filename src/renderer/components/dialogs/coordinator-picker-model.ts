/**
 * What the Coordinator model picker lists, pure (no React, no stores): its provider tabs, one deduplicated row per
 * model a tab's accounts offer, the short names of a tab's accounts, and which account a pick runs on.
 *
 * A model's name is the same on every account of a provider ("어차피 모델명은 동일", the owner, 4 Dec 2026), so a
 * tab lists each model once; which account serves it is the account choice's job: `auto` (the default) or one account
 * the person names. Auto keeps the account in use while it has room, else takes the one with the most room left by
 * the usage overview (the rotation `usage/rotation.rs` makes at prompt time), else the first ready one.
 *
 * Tabs: one per Provider CLI and Direct API provider whatever the number of accounts; OMP splits by the sub-provider
 * its models run on (Anthropic, OpenAI, Google, OpenRouter, …), each its own tab. An account on its own endpoint
 * (`customBaseUrl`) is a tab of its own (the host beside the name when it shares one, the path too on a shared host),
 * so Auto never moves a chat to another server: the same boundary the core's rotation keeps (`usage/rotation.rs`
 * `scope_matches`). A chat whose model left its account's catalog opens on that account's tab all the same.
 *
 * Auto reads usage as the rotation does (`usage/rotation.rs`): the account-wide windows only (a model's own cap, such
 * as Fable's, says nothing about another model), a window `exhausted` with or without a share, and for OMP the
 * sign-in of the tab's sub-provider.
 */

import { ipcBackendDisplayName, ipcBackendKey } from "../../../shared/account-channels";
import type { AccountModelDescriptor, RegisteredAccount } from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import type { UsageEntry, UsageWindowInfo } from "../../../shared/usage-overview";

/** A provider tab's name: the brand alone (the mark beside it says the rest); else the backend's display name. */
const PROVIDER_TAB_NAMES: Record<string, string> = {
	claude_code: "Claude",
	codex: "Codex",
	antigravity: "Antigravity",
	anthropic: "Claude API",
	open_ai: "OpenAI API",
	google: "Gemini API",
	open_router: "OpenRouter",
};

/** An OMP sub-provider's brand, by omp provider id; any other is its id capitalized. */
const OMP_PROVIDER_NAMES: Record<string, string> = {
	anthropic: "Anthropic",
	openai: "OpenAI",
	"openai-codex": "ChatGPT",
	google: "Google",
	"google-gemini-cli": "Gemini",
	"google-vertex": "Vertex",
	openrouter: "OpenRouter",
	bedrock: "Bedrock",
	"amazon-bedrock": "Bedrock",
	xai: "xAI",
	"xai-oauth": "Grok",
};

export const AUTO_ACCOUNT = "auto";

/** The account each provider tab's choice holds (`auto` or an account id), by device and tab, while the window lives. */
export const accountChoices = new Map<string, string>();

/** The sub-provider an OMP model runs on. */
export function ompSubProvider(model: AccountModelDescriptor): string {
	return model.subProvider ?? model.provider;
}

/** An account's own endpoint, compared the way a person reads it (no surrounding space or trailing slash). */
function endpointOf(account: RegisteredAccount): string | undefined {
	return account.customBaseUrl?.trim().replace(/\/+$/, "") || undefined;
}

/**
 * The tab a model sits under: its account's runtime and provider, or for OMP the sub-provider it runs on; an account
 * on its own endpoint, that endpoint's tab.
 */
export function modelTabOf(account: RegisteredAccount, model: AccountModelDescriptor): string {
	const base = account.backend.kind === "omp" ? `omp:${ompSubProvider(model)}` : ipcBackendKey(account.backend);
	const endpoint = endpointOf(account);
	return endpoint ? `${base}@${endpoint}` : base;
}

/** Where an endpoint is, as short as tells it apart: its host, or with `path` its host and path. */
function placeOf(endpoint: string, path: boolean): string {
	try {
		const url = new URL(endpoint);
		if (!url.host) return endpoint;
		return path ? `${url.host}${url.pathname.replace(/\/+$/, "")}` : url.host;
	} catch {
		return endpoint;
	}
}

export interface PickerTab {
	id: string;
	label: string;
	/** The first account listed under it: its backend draws the tab's mark. */
	account: RegisteredAccount;
	/** For an OMP tab, the sub-provider its mark draws. */
	subProvider?: string;
	/** Every account with a model under it, in the accounts' order. */
	accounts: RegisteredAccount[];
}

function ompTabName(subProvider: string): string {
	const known = OMP_PROVIDER_NAMES[subProvider];
	return `OMP · ${known ?? subProvider.charAt(0).toUpperCase() + subProvider.slice(1)}`;
}

/** The provider tabs, in the order accounts and their models are listed. */
export function providerTabsOf(accounts: readonly RegisteredAccount[]): PickerTab[] {
	const tabs: PickerTab[] = [];
	for (const account of accounts) {
		for (const model of account.cachedModels) {
			const id = modelTabOf(account, model);
			const tab = tabs.find(item => item.id === id);
			if (tab) {
				if (!tab.accounts.includes(account)) tab.accounts.push(account);
				continue;
			}
			const { backend } = account;
			const omp = backend.kind === "omp";
			tabs.push({
				id,
				label: omp
					? ompTabName(ompSubProvider(model))
					: (PROVIDER_TAB_NAMES[backend.provider] ?? ipcBackendDisplayName(backend)),
				account,
				subProvider: omp ? ompSubProvider(model) : undefined,
				accounts: [account],
			});
		}
	}
	// Two endpoints of one provider read apart by their host; on one host, by its path too; failing that, by the account.
	const ways = [
		(endpoint: string) => placeOf(endpoint, false),
		(endpoint: string) => placeOf(endpoint, true),
		(endpoint: string, tab: PickerTab) => `${placeOf(endpoint, true)} · ${tab.account.label}`,
	];
	const names = new Map(tabs.map(tab => [tab, tab.label]));
	for (const way of ways) {
		const counts = new Map<string, number>();
		for (const name of names.values()) counts.set(name, (counts.get(name) ?? 0) + 1);
		for (const tab of tabs) {
			const endpoint = endpointOf(tab.account);
			if (endpoint && (counts.get(names.get(tab) ?? "") ?? 0) > 1)
				names.set(tab, `${tab.label} · ${way(endpoint, tab)}`);
		}
	}
	for (const tab of tabs) tab.label = names.get(tab) ?? tab.label;
	return tabs;
}

/**
 * The account and model a local tab's picks start from, the row the picker checks: the tab's own pick, else the saved
 * default coordinator, else the first enabled account's first model (main opens a new tab on the first enabled account
 * too, `defaultCoordinatorSelection`). Each only while its account is among `accounts` (the enabled ones).
 */
export function startingSelection(
	tabRef: AccountModelRef | undefined,
	accounts: readonly RegisteredAccount[],
	defaultCoordinator: AccountModelRef | null | undefined,
): AccountModelRef | null {
	if (tabRef && accounts.some(account => account.id === tabRef.accountId)) return tabRef;
	if (defaultCoordinator && accounts.some(account => account.id === defaultCoordinator.accountId))
		return defaultCoordinator;
	const first = accounts[0];
	const model = first?.cachedModels[0];
	return first && model ? { accountId: first.id, modelId: model.id, subProvider: model.subProvider ?? null } : null;
}

export function isReady(account: RegisteredAccount): boolean {
	return account.status.state === "ready";
}

/** One listed model: the first account's row for it and every account of the tab that offers it. */
export interface PickerRow {
	key: string;
	tab: string;
	model: AccountModelDescriptor;
	accounts: RegisteredAccount[];
}

export function rowKeyOf(tab: string, model: AccountModelDescriptor): string {
	return `${tab}|${model.id}`;
}

/**
 * The rows of `tabs` (a search's matches across every tab, else one tab's), each model once in the order its first
 * account lists it. `choice` narrows a tab to the account the person named (`AUTO_ACCOUNT` lists every account's).
 */
export function pickerRows(
	accounts: readonly RegisteredAccount[],
	tabs: readonly PickerTab[],
	choice: (tab: string) => string,
	query: string,
): PickerRow[] {
	const q = query.trim().toLowerCase();
	const rows: PickerRow[] = [];
	const byKey = new Map<string, PickerRow>();
	for (const tab of tabs) {
		const chosen = choice(tab.id);
		for (const account of accounts) {
			if (!tab.accounts.includes(account)) continue;
			if (chosen !== AUTO_ACCOUNT && account.id !== chosen) continue;
			const haystack = `${tab.label} ${account.label} ${account.identity?.email ?? ""}`.toLowerCase();
			for (const model of account.cachedModels) {
				if (modelTabOf(account, model) !== tab.id) continue;
				if (
					q &&
					!haystack.includes(q) &&
					!model.id.toLowerCase().includes(q) &&
					!model.name.toLowerCase().includes(q) &&
					!model.provider.toLowerCase().includes(q) &&
					!(model.subProvider?.toLowerCase().includes(q) ?? false)
				)
					continue;
				const key = rowKeyOf(tab.id, model);
				const row = byKey.get(key);
				if (row) {
					if (!row.accounts.includes(account)) row.accounts.push(account);
					continue;
				}
				const next = { key, tab: tab.id, model, accounts: [account] };
				byKey.set(key, next);
				rows.push(next);
			}
		}
	}
	return rows;
}

const BRAND_LABEL = /^(.+?)\s*\((.+)\)\s*$/;

/**
 * An account's name beside its siblings in the account choice, short: the parenthetical of a "Claude Code (개인)"
 * label, else the label without the tab's brand, else its email's name. Two that would read alike keep their labels.
 */
export function shortAccountLabels(tab: PickerTab): Map<string, string> {
	const brand = tab.label.toLowerCase();
	const short = (account: RegisteredAccount): string => {
		const label = account.label.trim();
		const inner = label.match(BRAND_LABEL)?.[2]?.trim();
		if (inner) return inner;
		const lower = label.toLowerCase();
		const backend = ipcBackendDisplayName(account.backend).toLowerCase();
		const prefix = [backend, brand].find(name => lower.startsWith(name));
		const rest = prefix ? label.slice(prefix.length).replace(/^[\s·:–—-]+/, "") : label;
		if (rest) return rest;
		return account.identity?.email?.split("@")[0] || label;
	};
	const names = new Map(tab.accounts.map(account => [account.id, short(account)]));
	const counts = new Map<string, number>();
	for (const name of names.values()) counts.set(name, (counts.get(name) ?? 0) + 1);
	for (const account of tab.accounts) {
		if ((counts.get(names.get(account.id) ?? "") ?? 0) > 1)
			names.set(account.id, account.identity?.email ?? account.label);
	}
	return names;
}

/** A window that applies to the whole account: not one model's own cap. */
function accountWide(window: UsageWindowInfo): boolean {
	return window.kind !== "model";
}

function windowSpent(window: UsageWindowInfo): boolean {
	return window.status === "exhausted" || (window.used ?? 0) >= 1;
}

/**
 * An account the usage overview says cannot take a turn now: signed out, cooling down, or an account-wide window used
 * up (by its share, or by its status where the provider gave no share).
 */
function spent(entry: UsageEntry | undefined, now: number): boolean {
	if (!entry) return false;
	return (
		entry.state.state === "auth_expired" ||
		(entry.cooldownUntilMs ?? 0) > now ||
		entry.windows.some(window => accountWide(window) && windowSpent(window))
	);
}

/** The most used account-wide window's share: the room the rotation ranks by. */
function accountPeak(entry: UsageEntry | undefined): number | undefined {
	const used = entry?.windows.filter(accountWide).flatMap(window => (window.used === undefined ? [] : [window.used]));
	return used && used.length > 0 ? Math.max(...used) : undefined;
}

/** An account's usage row: for OMP, the sign-in of `subProvider` (its active one first). */
function usageOf(
	entries: readonly UsageEntry[] | undefined,
	accountId: string,
	subProvider: string | undefined,
): UsageEntry | undefined {
	const own =
		entries?.filter(
			entry => entry.accountId === accountId && (subProvider === undefined || entry.provider === subProvider),
		) ?? [];
	return own.find(entry => entry.active) ?? own[0];
}

/**
 * The account `auto` runs a model on among `candidates` (the accounts of one tab offering it, so one endpoint): the
 * one in use while it is ready and has room; else ready before not, room before none, the least used before the more
 * used and before one with no reading, then the listed order. `subProvider` is an OMP tab's.
 */
export function autoAccount(
	candidates: readonly RegisteredAccount[],
	currentAccountId: string | undefined,
	entries: readonly UsageEntry[] | undefined,
	now: number,
	subProvider?: string,
): RegisteredAccount | undefined {
	const usage = (account: RegisteredAccount) => usageOf(entries, account.id, subProvider);
	const current = candidates.find(account => account.id === currentAccountId);
	if (current && isReady(current) && !spent(usage(current), now)) return current;
	const rank = (account: RegisteredAccount) => [
		isReady(account) ? 0 : 1,
		spent(usage(account), now) ? 1 : 0,
		accountPeak(usage(account)) ?? Number.POSITIVE_INFINITY,
	];
	return candidates
		.map((account, index) => ({ account, index, rank: rank(account) }))
		.sort((a, b) => a.rank[0] - b.rank[0] || a.rank[1] - b.rank[1] || a.rank[2] - b.rank[2] || a.index - b.index)[0]
		?.account;
}
