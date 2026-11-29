/**
 * Renderer Zustand store for Account-First 1:N registered accounts and
 * per-tab Coordinator account/model selections, with cross-window live sync.
 */

import { create } from "zustand";
import type {
	AccountMutationResponse,
	AccountsAddApiRequest,
	AccountsAddCliCancelResponse,
	AccountsAddCliStartRequest,
	AccountsAddCliStartResponse,
	AccountsAddOmpRequest,
	AccountsCliLoginStatusResponse,
	AccountsListResponse,
	AccountsProbeHostResponse,
	AccountsRemoveResponse,
	AccountsUpdateRequest,
	RegisteredAccount,
} from "../../shared/accounts";
import type { AccountModelRef } from "../../shared/orchestration";

export interface AccountsStoreState {
	accounts: RegisteredAccount[];
	revision: number;
	loaded: boolean;
	loading: boolean;
	error: string | null;
	/** Per-tab active Coordinator selection (accountId + modelId). */
	selectionByTab: Record<string, AccountModelRef>;
	/** Load registered accounts once (or force refresh). */
	load(force?: boolean): Promise<RegisteredAccount[]>;
	/** Apply a fresh snapshot pushed from main (cross-window sync), pruning selections for disabled/removed accounts. */
	applySnapshot(snapshot: AccountsListResponse): void;
	probeHost(): Promise<AccountsProbeHostResponse | null>;
	addCliStart(request: AccountsAddCliStartRequest): Promise<AccountsAddCliStartResponse>;
	addCliCancel(loginId: string): Promise<AccountsAddCliCancelResponse>;
	cliLoginStatus(loginId: string): Promise<AccountsCliLoginStatusResponse | null>;
	addApi(request: AccountsAddApiRequest): Promise<AccountMutationResponse>;
	addOmp(request: AccountsAddOmpRequest): Promise<AccountMutationResponse>;
	updateAccount(request: AccountsUpdateRequest): Promise<AccountMutationResponse>;
	verifyAccount(id: string): Promise<AccountMutationResponse>;
	removeAccount(id: string): Promise<AccountsRemoveResponse>;
	/** Record the active Coordinator selection for a tab (after IPC `tabs.setSelection` succeeds). */
	recordTabSelection(tabId: string, selection: AccountModelRef): void;
	reset(): void;
}

function accountsApi() {
	return typeof window !== "undefined" ? window.omp?.accounts : undefined;
}

export function hasAccountsApi(): boolean {
	return Boolean(accountsApi());
}

function pruneSelectionByTab(
	selectionByTab: Record<string, AccountModelRef>,
	accounts: readonly RegisteredAccount[],
): Record<string, AccountModelRef> {
	const enabledIds = new Set(accounts.filter(account => account.enabled).map(account => account.id));
	let changed = false;
	const next: Record<string, AccountModelRef> = {};
	for (const [tabId, ref] of Object.entries(selectionByTab)) {
		if (enabledIds.has(ref.accountId)) {
			next[tabId] = ref;
		} else {
			changed = true;
		}
	}
	return changed ? next : selectionByTab;
}

let boundOnChanged: NonNullable<ReturnType<typeof accountsApi>>["onChanged"] | undefined;
let unsubscribeAccountsSync: (() => void) | null = null;

function ensureAccountsSync(): void {
	const onChanged = accountsApi()?.onChanged;
	if (!onChanged) return;
	if (boundOnChanged === onChanged && unsubscribeAccountsSync) return;
	unsubscribeAccountsSync?.();
	boundOnChanged = onChanged;
	unsubscribeAccountsSync = onChanged(snapshot => {
		useAccountsStore.getState().applySnapshot(snapshot);
	});
}

export const useAccountsStore = create<AccountsStoreState>((set, get) => ({
	accounts: [],
	revision: 0,
	loaded: false,
	loading: false,
	error: null,
	selectionByTab: {},

	applySnapshot: snapshot => {
		set(state => {
			// Strict monotonic revision guard: a stale older snapshot must NEVER overwrite a newer mutation/deletion.
			if (state.loaded && snapshot.revision < state.revision) {
				return state.loading ? { loading: false } : state;
			}
			return {
				accounts: snapshot.accounts,
				revision: snapshot.revision,
				loaded: true,
				loading: false,
				error: null,
				selectionByTab: pruneSelectionByTab(state.selectionByTab, snapshot.accounts),
			};
		});
	},

	load: async (force = false) => {
		const api = accountsApi();
		if (!api) {
			set({ loaded: true, loading: false });
			return get().accounts;
		}
		ensureAccountsSync();
		if (get().loaded && !force && !get().error) {
			return get().accounts;
		}
		const revAtStart = get().revision;
		set({ loading: true, error: null });
		try {
			const result = await api.list();
			const current = get();
			if (
				(current.loaded && result.revision < current.revision) ||
				(current.revision > revAtStart && result.revision <= revAtStart)
			) {
				set({ loading: false });
				return current.accounts;
			}
			get().applySnapshot(result);
			return get().accounts;
		} catch (cause) {
			set({
				loading: false,
				loaded: true,
				error: cause instanceof Error ? cause.message : String(cause),
			});
			return get().accounts;
		}
	},

	probeHost: async () => {
		const api = accountsApi();
		if (!api) return null;
		return api.probeHost();
	},

	addCliStart: async request => {
		const api = accountsApi();
		if (!api) return { loginId: "", status: "error", error: "Accounts API unavailable" };
		ensureAccountsSync();
		const response = await api.addCliStart(request);
		if (response.account) {
			await get().load(true);
		}
		return response;
	},

	addCliCancel: async loginId => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		return api.addCliCancel({ loginId });
	},

	cliLoginStatus: async loginId => {
		const api = accountsApi();
		if (!api || typeof api.cliLoginStatus !== "function") return null;
		return api.cliLoginStatus({ loginId });
	},

	addApi: async request => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		ensureAccountsSync();
		const response = await api.addApi(request);
		if (response.ok) {
			await get().load(true);
		}
		return response;
	},

	addOmp: async request => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		ensureAccountsSync();
		const response = await api.addOmp(request);
		if (response.ok) {
			await get().load(true);
		}
		return response;
	},

	updateAccount: async request => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		ensureAccountsSync();
		const revBefore = get().revision;
		const response = await api.update(request);
		if (response.ok && response.account) {
			const updated = response.account;
			set(state => {
				if (state.revision > revBefore) return state;
				const nextAccounts = state.accounts.map(item => (item.id === updated.id ? updated : item));
				return {
					accounts: nextAccounts,
					revision: state.revision + 1,
					loaded: true,
					selectionByTab: pruneSelectionByTab(state.selectionByTab, nextAccounts),
				};
			});
		}
		return response;
	},

	verifyAccount: async id => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		ensureAccountsSync();
		const revBefore = get().revision;
		const response = await api.verify({ id });
		if (response.ok && response.account) {
			const verified = response.account;
			set(state => {
				if (state.revision > revBefore) return state;
				return {
					accounts: state.accounts.map(item => (item.id === verified.id ? verified : item)),
					revision: state.revision + 1,
					loaded: true,
				};
			});
		}
		return response;
	},

	removeAccount: async id => {
		const api = accountsApi();
		if (!api) return { ok: false, error: "Accounts API unavailable" };
		ensureAccountsSync();
		const revBefore = get().revision;
		const response = await api.remove({ id });
		if (response.ok) {
			set(state => {
				if (state.revision > revBefore) return state;
				const nextAccounts = state.accounts.filter(item => item.id !== id);
				return {
					accounts: nextAccounts,
					revision: state.revision + 1,
					loaded: true,
					selectionByTab: pruneSelectionByTab(state.selectionByTab, nextAccounts),
				};
			});
		}
		return response;
	},

	recordTabSelection: (tabId, selection) => {
		set(state => ({
			selectionByTab: { ...state.selectionByTab, [tabId]: selection },
		}));
	},

	reset: () => {
		unsubscribeAccountsSync?.();
		unsubscribeAccountsSync = null;
		boundOnChanged = undefined;
		set({
			accounts: [],
			revision: 0,
			loaded: false,
			loading: false,
			error: null,
			selectionByTab: {},
		});
	},
}));
