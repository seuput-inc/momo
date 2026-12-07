/**
 * Pure model/tab/account derivation for the Coordinator model picker:
 * provider tabs, deduplicated model rows, short account names, and `auto` selection.
 */

import { ipcBackendDisplayName, ipcBackendKey } from "../../../shared/account-channels";
import { type AccountModelDescriptor, accountDisplayIdentity, type RegisteredAccount } from "../../../shared/accounts";
import type { AccountModelRef } from "../../../shared/orchestration";
import type { UsageEntry, UsageWindowInfo } from "../../../shared/usage-overview";

const PROVIDER_TAB_NAMES: Record<string, string> = {
	claude_code: "Claude",
	codex: "Codex",
	antigravity: "Antigravity",
	anthropic: "Claude API",
	open_ai: "OpenAI API",
	google: "Gemini API",
	open_router: "OpenRouter",
};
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
export const accountChoices = new Map<string, string>();

export const ompSubProvider = (model: AccountModelDescriptor) => model.subProvider ?? model.provider;
const endpointOf = (account: RegisteredAccount) => account.customBaseUrl?.trim().replace(/\/+$/, "") || undefined;

export function modelTabOf(account: RegisteredAccount, model: AccountModelDescriptor): string {
	const base = account.backend.kind === "omp" ? `omp:${ompSubProvider(model)}` : ipcBackendKey(account.backend);
	const endpoint = endpointOf(account);
	return endpoint ? `${base}@${endpoint}` : base;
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
	subProvider?: string;
	accounts: RegisteredAccount[];
}

export function providerTabsOf(
	accounts: readonly RegisteredAccount[],
	t?: Parameters<typeof accountDisplayIdentity>[2],
): PickerTab[] {
	const byId = new Map<string, PickerTab>();
	for (const account of accounts) {
		for (const model of account.cachedModels) {
			const id = modelTabOf(account, model);
			const existing = byId.get(id);
			if (existing) {
				if (!existing.accounts.includes(account)) existing.accounts.push(account);
				continue;
			}
			const { backend } = account;
			const sub = backend.kind === "omp" ? ompSubProvider(model) : undefined;
			const label =
				backend.kind === "omp"
					? (() => {
							const key = ompSubProvider(model);
							return `OMP · ${OMP_PROVIDER_NAMES[key] ?? key.charAt(0).toUpperCase() + key.slice(1)}`;
						})()
					: (PROVIDER_TAB_NAMES[backend.provider] ?? ipcBackendDisplayName(backend));
			byId.set(id, { id, label, account, subProvider: sub, accounts: [account] });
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
	return tabs;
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
export const rowKeyOf = (tab: string, model: AccountModelDescriptor) => `${tab}|${model.id}`;

export interface PickerRow {
	key: string;
	tab: string;
	model: AccountModelDescriptor;
	accounts: RegisteredAccount[];
}

export function pickerRows(
	accounts: readonly RegisteredAccount[],
	tabs: readonly PickerTab[],
	choice: (tab: string) => string,
	query: string,
	t?: Parameters<typeof accountDisplayIdentity>[2],
): PickerRow[] {
	const q = query.trim().toLowerCase();
	const byKey = new Map<string, PickerRow>();
	for (const tab of tabs) {
		const chosen = choice(tab.id);
		for (const account of accounts) {
			if (!tab.accounts.includes(account) || (chosen !== AUTO_ACCOUNT && account.id !== chosen)) continue;
			const haystack = `${tab.label} ${accountDisplayIdentity(account, accounts, t)}`.toLowerCase();
			for (const model of account.cachedModels) {
				if (modelTabOf(account, model) !== tab.id) continue;
				if (
					q &&
					![haystack, model.id, model.name, model.provider, model.subProvider].some(v =>
						v?.toLowerCase().includes(q),
					)
				)
					continue;
				const key = rowKeyOf(tab.id, model);
				const row = byKey.get(key);
				if (row) {
					if (!row.accounts.includes(account)) row.accounts.push(account);
				} else {
					byKey.set(key, { key, tab: tab.id, model, accounts: [account] });
				}
			}
		}
	}
	return [...byKey.values()];
}

export const shortAccountLabels = (tab: PickerTab, t?: Parameters<typeof accountDisplayIdentity>[2]) =>
	new Map(tab.accounts.map(a => [a.id, accountDisplayIdentity(a, tab.accounts, t)]));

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
